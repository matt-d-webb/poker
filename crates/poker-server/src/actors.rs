//! Lobby and Table actors.
//!
//! Both follow the standard `(Handle + Cmd enum + Actor)` pattern:
//! - A `Handle` is the only way to talk to the actor; it wraps an `mpsc::Sender`.
//! - The actor runs in a tokio task, draining its `mpsc::Receiver` of commands.
//! - All mutable state lives inside the actor's struct. No locks, no `Arc<Mutex>`.
//!
//! Why this matters for the product: each table is one task. Concurrency between
//! tables is zero-coordination. Sharding by `table_id` across N machines is the same
//! pattern with the inbox routed over the network instead of locally.
//!
//! ## Lint policy
//!
//! Same policy as `poker_engine::state::table`: `.expect("…")` is acceptable here
//! for actor-internal invariants (the lobby never hands a non-existent player to
//! `spawn_for`; the state is always `Some` between hand-start and hand-complete; …).
//! Boundary methods (anything called from outside this module) return `Result`s.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};

use poker_engine::state::{Action, HandEvent, NewSeat, PlayerId, SeatId, Stakes, TableState};
use poker_protocol::ServerMsg;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

// Default table parameters for the MVP. These will become configurable per table later.
const DEFAULT_STAKES: Stakes = Stakes { small_blind: 10, big_blind: 20 };
const DEFAULT_STACK: u64 = 1_000;
const DEFAULT_TABLE_SIZE: usize = 3;
const ACTOR_CHANNEL_CAPACITY: usize = 64;

/// How many players the lobby waits for before seating a table. Exposed so tests can
/// assert against the same constant the server uses.
#[must_use]
pub const fn lobby_target_size() -> usize {
    DEFAULT_TABLE_SIZE
}

// ====================================================================================
// Lobby
// ====================================================================================

/// Handle to the lobby actor. Cheap to clone.
#[derive(Debug, Clone)]
pub struct LobbyHandle {
    tx: mpsc::Sender<LobbyMsg>,
}

impl LobbyHandle {
    /// Ask the lobby to seat the player. Returns the assigned [`SeatId`] on success.
    /// `out` is the per-connection sender the table will use to push server messages
    /// back to the client.
    pub async fn seat(
        &self,
        player_id: PlayerId,
        out: mpsc::Sender<ServerMsg>,
    ) -> Result<SeatId, String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(LobbyMsg::Seat { player_id, out, reply: reply_tx })
            .await
            .map_err(|_| "lobby unavailable".to_owned())?;
        reply_rx.await.map_err(|_| "lobby response dropped".to_owned())?
    }

    /// Forward an action to whichever table is hosting the player.
    ///
    /// For MVP the lobby is the single dispatch point: a small `HashMap` lookup
    /// and a forward. Once we scale past one box this routing becomes a hash on
    /// `table_id`, but the per-table actor model stays identical.
    pub async fn forward_act(&self, player_id: PlayerId, action: Action) -> Result<(), String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(LobbyMsg::Act { player_id, action, reply: reply_tx })
            .await
            .map_err(|_| "lobby unavailable".to_owned())?;
        reply_rx.await.map_err(|_| "lobby response dropped".to_owned())?
    }

    /// Attach a spectator to the most recently spawned table.
    ///
    /// Returns `Err` if no table has been spawned yet (the lobby is still
    /// filling up its first batch of seated players).
    pub async fn spectate(&self, out: mpsc::Sender<ServerMsg>) -> Result<(), String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(LobbyMsg::Spectate { out, reply: reply_tx })
            .await
            .map_err(|_| "lobby unavailable".to_owned())?;
        reply_rx.await.map_err(|_| "lobby response dropped".to_owned())?
    }

    /// Tell the lobby a player's connection has dropped. Fire-and-forget.
    ///
    /// This is the proactive signal — relying on `mpsc::Sender::send` to fail
    /// when the receiver dies is too slow under TCP buffering and lets the
    /// per-seat queue fill up before the table notices. With this notification
    /// the table can auto-fold the seat on its very next turn.
    pub async fn disconnect(&self, player_id: PlayerId) {
        let _ = self.tx.send(LobbyMsg::Disconnect { player_id }).await;
    }
}

/// Commands the lobby accepts.
#[derive(Debug)]
pub enum LobbyMsg {
    /// Seat the player at the next available table.
    Seat {
        /// Player id (client-claimed in v1).
        player_id: PlayerId,
        /// Sender the table will use to push messages back to the client.
        out: mpsc::Sender<ServerMsg>,
        /// Oneshot to return the seat id (or an error).
        reply: oneshot::Sender<Result<SeatId, String>>,
    },
    /// Forward an action from a player to whichever table they're at.
    Act {
        /// The player taking the action.
        player_id: PlayerId,
        /// What they're doing.
        action: Action,
        /// Oneshot for any error.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Attach a spectator to the most recent table.
    Spectate {
        /// Sender to deliver public events to.
        out: mpsc::Sender<ServerMsg>,
        /// Oneshot acknowledging attachment (or returning an error).
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// A player's connection dropped. The lobby forwards to the right table.
    Disconnect {
        /// The departing player.
        player_id: PlayerId,
    },
}

/// State of one pending lobby that's still gathering players.
struct PendingTable {
    seats: Vec<NewSeat>,
    outs: Vec<(PlayerId, mpsc::Sender<ServerMsg>)>,
}

impl PendingTable {
    fn new() -> Self {
        Self {
            seats: Vec::with_capacity(DEFAULT_TABLE_SIZE),
            outs: Vec::with_capacity(DEFAULT_TABLE_SIZE),
        }
    }
    fn next_seat_id(&self) -> SeatId {
        // The pending table holds at most `DEFAULT_TABLE_SIZE` (≤ 9 in any realistic
        // configuration), well within u8. `u8::try_from` documents that intent.
        SeatId(u8::try_from(self.seats.len()).expect("pending table size fits in u8"))
    }
}

/// The lobby itself. One per process for the MVP.
pub struct LobbyActor {
    pending: PendingTable,
    /// Player → table they're playing at. Populated when a table actor spawns.
    /// Entries remain after the hand ends — `Act` to a dead table just returns an
    /// "actor unavailable" error.
    tables: HashMap<PlayerId, TableHandle>,
    /// Most recently spawned table — spectators attach here. Replaced each
    /// time a fresh batch fills.
    latest_table: Option<TableHandle>,
}

impl LobbyActor {
    /// Spawn the lobby and return a handle.
    #[must_use]
    pub fn spawn() -> LobbyHandle {
        let (tx, rx) = mpsc::channel(ACTOR_CHANNEL_CAPACITY);
        let actor =
            Self { pending: PendingTable::new(), tables: HashMap::new(), latest_table: None };
        tokio::spawn(actor.run(rx));
        LobbyHandle { tx }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<LobbyMsg>) {
        info!("lobby running");
        while let Some(msg) = rx.recv().await {
            self.handle(msg).await;
        }
    }

    async fn handle(&mut self, msg: LobbyMsg) {
        match msg {
            LobbyMsg::Seat { player_id, out, reply } => {
                // Reject duplicate player ids in the same pending table.
                if self.pending.seats.iter().any(|s| s.player_id == player_id) {
                    let _ = reply.send(Err(format!("player {player_id:?} already pending")));
                    return;
                }
                let seat_id = self.pending.next_seat_id();
                self.pending.seats.push(NewSeat { id: seat_id, player_id, stack: DEFAULT_STACK });
                self.pending.outs.push((player_id, out.clone()));
                let _ = reply.send(Ok(seat_id));
                // Tell the player they're seated.
                let _ = out.send(ServerMsg::Seated { seat_id }).await;
                if self.pending.seats.len() >= DEFAULT_TABLE_SIZE {
                    let taken = std::mem::replace(&mut self.pending, PendingTable::new());
                    let player_ids: Vec<PlayerId> =
                        taken.seats.iter().map(|s| s.player_id).collect();
                    let handle = TableActor::spawn_for(&taken.seats, DEFAULT_STAKES, taken.outs);
                    for pid in player_ids {
                        self.tables.insert(pid, handle.clone());
                    }
                    self.latest_table = Some(handle);
                }
            }
            LobbyMsg::Act { player_id, action, reply } => match self.tables.get(&player_id) {
                Some(handle) => {
                    let r = handle.act(player_id, action).await;
                    let _ = reply.send(r);
                }
                None => {
                    let _ = reply.send(Err(format!("no table for player {player_id:?}")));
                }
            },
            LobbyMsg::Spectate { out, reply } => match &self.latest_table {
                Some(handle) => {
                    let r = handle.spectate(out).await;
                    let _ = reply.send(r);
                }
                None => {
                    let _ = reply.send(Err("no active table to spectate yet".to_owned()));
                }
            },
            LobbyMsg::Disconnect { player_id } => {
                if let Some(handle) = self.tables.get(&player_id) {
                    handle.disconnect(player_id).await;
                }
                // Either way we remove the player from the routing map; they
                // can't act after dropping.
                self.tables.remove(&player_id);
            }
        }
    }
}

// ====================================================================================
// Table
// ====================================================================================

/// Commands the table actor accepts.
#[derive(Debug)]
pub enum TableMsg {
    /// A player took an action.
    Act {
        /// The player who acted (server resolves this to a seat).
        player_id: PlayerId,
        /// What they did.
        action: Action,
    },
    /// Subscribe a connection to receive all public events from this table
    /// without taking a seat. The connection sees Events but not private
    /// `HoleCards`.
    Spectate {
        /// Sender to deliver `ServerMsg::Event(_)` to.
        out: mpsc::Sender<ServerMsg>,
        /// Acknowledge once the spectator is attached.
        reply: oneshot::Sender<()>,
    },
    /// A player's connection has dropped. Auto-fold them on their next turn.
    Disconnect {
        /// The departing player.
        player_id: PlayerId,
    },
}

/// Handle to a table actor. Held by the lobby (for the lifetime of the hand) and by
/// the per-connection tasks of every seated player so they can forward `Act` commands.
#[derive(Debug, Clone)]
pub struct TableHandle {
    tx: mpsc::Sender<TableMsg>,
}

impl TableHandle {
    /// Forward an action from a player to the table actor.
    pub async fn act(&self, player_id: PlayerId, action: Action) -> Result<(), String> {
        self.tx
            .send(TableMsg::Act { player_id, action })
            .await
            .map_err(|_| "table actor unavailable".to_owned())
    }

    /// Subscribe a connection to receive public events from this table.
    pub async fn spectate(&self, out: mpsc::Sender<ServerMsg>) -> Result<(), String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(TableMsg::Spectate { out, reply: reply_tx })
            .await
            .map_err(|_| "table actor unavailable".to_owned())?;
        reply_rx.await.map_err(|_| "table response dropped".to_owned())
    }

    /// Inform the table that a player's connection has dropped.
    pub async fn disconnect(&self, player_id: PlayerId) {
        let _ = self.tx.send(TableMsg::Disconnect { player_id }).await;
    }
}

/// The table actor: owns a `TableState` and drives a single hand.
///
/// For the MVP we run one hand and exit. Multi-hand sessions, sit-outs, re-buys, and
/// time banks are subsequent work.
///
/// State is held in an `Option` because the engine's `start_hand`/`apply` consume
/// `self` by value (the functional API that makes replays trivial). To use that API
/// from a `&mut self` actor we `.take()` the inner state, transition, and put the new
/// state back. On error the state is preserved by short-circuiting before the take.
struct TableActor {
    state: Option<TableState>,
    /// Map seat → outbound sender so we can deliver hole cards privately.
    out_by_seat: HashMap<SeatId, mpsc::Sender<ServerMsg>>,
    /// Reverse map for inbound commands.
    seat_by_player: HashMap<PlayerId, SeatId>,
    /// Seats whose connection has dropped. They are auto-folded on their
    /// next turn. Reset is impossible — once you disconnect, you sit out
    /// for the rest of the table's life (re-connect would need a new seat).
    disconnected_seats: HashSet<SeatId>,
    /// Spectators get every public `Event`; hole cards stay private.
    spectators: Vec<mpsc::Sender<ServerMsg>>,
}

impl TableActor {
    /// Construct a table from seated players, spawn the actor task, and post the
    /// `TableHandle` to every player so they can act. Also kicks off the first hand.
    fn spawn_for(
        seats: &[NewSeat],
        stakes: Stakes,
        outs: Vec<(PlayerId, mpsc::Sender<ServerMsg>)>,
    ) -> TableHandle {
        let button = seats[0].id;
        let state = TableState::new(seats.to_vec(), stakes, button)
            .expect("lobby produced a valid seat list");

        let (tx, rx) = mpsc::channel(ACTOR_CHANNEL_CAPACITY);
        let handle = TableHandle { tx };

        // Build the per-seat output map.
        let mut out_by_seat = HashMap::new();
        let mut seat_by_player = HashMap::new();
        for (player_id, out) in outs {
            let seat_id = seats
                .iter()
                .find(|s| s.player_id == player_id)
                .map(|s| s.id)
                .expect("player_id matches a seat we just created");
            out_by_seat.insert(seat_id, out);
            seat_by_player.insert(player_id, seat_id);
        }

        let actor = Self {
            state: Some(state),
            out_by_seat,
            seat_by_player,
            disconnected_seats: HashSet::new(),
            spectators: Vec::new(),
        };

        tokio::spawn(actor.run(rx));
        handle
    }

    async fn run(mut self, mut rx: mpsc::Receiver<TableMsg>) {
        info!(table_size = self.out_by_seat.len(), "table actor running");

        // Outer loop: one iteration = one hand. Continues until fewer than two
        // seats have chips, at which point the table closes for good.
        loop {
            if !self.start_next_hand().await {
                info!("table closing — not enough chipped seats");
                return;
            }
            // Inner loop: drive actions until the hand completes.
            let hand_finished = loop {
                let Some(cmd) = rx.recv().await else {
                    info!("all connections dropped; closing table");
                    return;
                };
                match cmd {
                    TableMsg::Act { player_id, action } => {
                        let Some(&seat_id) = self.seat_by_player.get(&player_id) else {
                            warn!(?player_id, "action from unknown player");
                            continue;
                        };
                        let current_to_act = self.state.as_ref().and_then(|s| s.to_act);
                        if current_to_act != Some(seat_id) {
                            self.send_to(
                                seat_id,
                                ServerMsg::Error(format!(
                                    "not your turn; expected seat {current_to_act:?}"
                                )),
                            )
                            .await;
                            continue;
                        }
                        let owned = self.state.take().expect("state present mid-hand");
                        let (new_state, events) = match owned.apply(action) {
                            Ok(r) => r,
                            Err(e) => {
                                self.send_to(seat_id, ServerMsg::Error(format!("{e}"))).await;
                                // `apply` consumed the state; we can't recover the hand.
                                // Abort this table — the connection layer will see the
                                // dropped senders and clean up.
                                return;
                            }
                        };
                        self.state = Some(new_state);
                        self.dispatch_events(events).await;
                        if self.hand_is_complete() {
                            break true;
                        }
                    }
                    TableMsg::Spectate { out, reply } => {
                        self.spectators.push(out);
                        let _ = reply.send(());
                        info!(total = self.spectators.len(), "spectator attached");
                    }
                    TableMsg::Disconnect { player_id } => {
                        if let Some(&seat_id) = self.seat_by_player.get(&player_id) {
                            if self.disconnected_seats.insert(seat_id) {
                                info!(?seat_id, "player dropped — seat will auto-fold");
                            }
                            self.out_by_seat.remove(&seat_id);
                            // If it's now this seat's turn we may have just unblocked
                            // the hand — kick the auto-fold loop by re-dispatching an
                            // empty event batch.
                            self.dispatch_events(Vec::new()).await;
                            if self.hand_is_complete() {
                                break true;
                            }
                        }
                    }
                }
            };
            if !hand_finished {
                return;
            }
            // Short breather between hands so observers see the gap. Real product
            // would also wait for sit-out / re-buy decisions here.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }

    /// Start the next hand. Returns `false` if fewer than 2 seats have chips.
    async fn start_next_hand(&mut self) -> bool {
        let chipped = self
            .state
            .as_ref()
            .map_or(self.out_by_seat.len(), |s| s.seats.iter().filter(|x| x.stack > 0).count());
        if chipped < 2 {
            return false;
        }
        let mut seed = [0u8; 32];
        if let Err(e) = getrandom::getrandom(&mut seed) {
            warn!(?e, "getrandom failed; using zeroed seed (TEST ONLY)");
        }
        let owned = self.state.take().expect("state present between hands");
        let (state, events) = match owned.start_hand(seed) {
            Ok(r) => r,
            Err(e) => {
                self.broadcast(ServerMsg::Error(format!("start_hand failed: {e}"))).await;
                return false;
            }
        };
        self.state = Some(state);
        self.dispatch_events(events).await;
        true
    }

    fn hand_is_complete(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| matches!(s.street, poker_engine::state::Street::Complete))
    }

    /// Broadcast a single `ServerMsg` to every seat and spectator.
    ///
    /// A failed send tells us the connection is gone. Seated players that
    /// drop are marked for auto-fold; spectators are pruned silently.
    async fn broadcast(&mut self, msg: ServerMsg) {
        let mut dropped_seats: Vec<SeatId> = Vec::new();
        for (seat_id, out) in &self.out_by_seat {
            if out.send(msg.clone()).await.is_err() {
                dropped_seats.push(*seat_id);
            }
        }
        for seat_id in dropped_seats {
            if self.disconnected_seats.insert(seat_id) {
                info!(?seat_id, "seat disconnected — auto-folding on next turn");
            }
            self.out_by_seat.remove(&seat_id);
        }
        // Prune dead spectators in-place.
        self.spectators.retain(|tx| !tx.is_closed());
        let mut still_live = Vec::with_capacity(self.spectators.len());
        for tx in std::mem::take(&mut self.spectators) {
            if tx.send(msg.clone()).await.is_ok() {
                still_live.push(tx);
            }
        }
        self.spectators = still_live;
    }

    async fn send_to(&self, seat: SeatId, msg: ServerMsg) {
        if let Some(out) = self.out_by_seat.get(&seat) {
            let _ = out.send(msg).await;
        }
    }

    /// Forward engine events to the right subscribers. Public events go to everyone;
    /// hole cards are private to their owner.
    ///
    /// If after a batch the seat-to-act is disconnected, auto-fold for them and
    /// loop until either a connected seat is to act or the hand completes. This
    /// is what keeps the table moving when a player drops mid-hand.
    async fn dispatch_events(&mut self, events: Vec<HandEvent>) {
        let mut pending = events;
        loop {
            for event in std::mem::take(&mut pending) {
                self.broadcast(ServerMsg::Event(event.clone())).await;
                if matches!(event, HandEvent::HoleCardsDealt) {
                    self.deal_hole_cards_privately().await;
                }
            }
            let Some(state) = &self.state else { return };
            let Some(seat_id) = state.to_act else { return };
            if self.disconnected_seats.contains(&seat_id) {
                // Auto-fold for the dropped seat, generate more events, loop.
                let owned = self.state.take().expect("state present mid-hand");
                match owned.apply(poker_engine::state::Action::Fold) {
                    Ok((s, ev)) => {
                        self.state = Some(s);
                        pending = ev;
                        continue;
                    }
                    Err(e) => {
                        warn!(?seat_id, "auto-fold for dropped seat failed: {e}");
                        return;
                    }
                }
            }
            // A connected seat is up. Tell everyone whose turn it is and stop.
            self.broadcast(ServerMsg::ActionRequired { hand_id: state.hand_id, seat_id }).await;
            return;
        }
    }

    async fn deal_hole_cards_privately(&mut self) {
        let Some(state) = self.state.as_ref() else { return };
        // Collect (seat_id, cards) first so we can drop the &state borrow before
        // taking the &mut self for broadcasting via `out_by_seat`.
        let to_send: Vec<(SeatId, [poker_engine::card::Card; 2], u64)> = state
            .seats
            .iter()
            .filter_map(|s| s.hole_cards.map(|c| (s.id, [c[0], c[1]], state.hand_id)))
            .collect();
        let mut dropped: Vec<SeatId> = Vec::new();
        for (seat_id, cards, hand_id) in to_send {
            if let Some(out) = self.out_by_seat.get(&seat_id) {
                if out.send(ServerMsg::HoleCards { hand_id, cards }).await.is_err() {
                    dropped.push(seat_id);
                }
            }
        }
        for seat_id in dropped {
            self.disconnected_seats.insert(seat_id);
            self.out_by_seat.remove(&seat_id);
        }
    }
}
