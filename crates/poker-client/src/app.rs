//! egui application: renders the table, hole cards, board, pot, opponents, action
//! bar. All UI work happens on the main thread inside [`PokerApp::update`].
//!
//! Layout (3-handed, 800×600 baseline):
//!
//! ```text
//!  ┌────────────────────────────────────────────┐
//!  │  status bar (connection / hand info)       │
//!  ├──────────────────────────────────────┬─────┤
//!  │              opponent seats          │     │
//!  │                                      │ log │
//!  │            board cards               │     │
//!  │              pot total               │     │
//!  │                                      │     │
//!  │              your seat               │     │
//!  ├──────────────────────────────────────┴─────┤
//!  │  action bar — visible when it's your turn  │
//!  └────────────────────────────────────────────┘
//! ```

use std::net::SocketAddr;

use eframe::App;
use egui::{Align, Color32, FontId, Layout, RichText, Rounding, Sense, Stroke, TextEdit, Ui, Vec2};
use poker_engine::{
    card::{Card, Rank, Suit},
    state::{Action, PlayerId},
};
use poker_protocol::ServerMsg;

use crate::net::{spawn_network_thread, GuiToNet, NetHandle, NetToGui};
use crate::state::{AppState, ConnState, SeatView};

/// Top-level eframe app.
pub struct PokerApp {
    state: AppState,
    net: NetHandle,
    // Inputs for the connect screen.
    server_input: String,
    player_id_input: String,
    // Raise sizing input (in chips).
    raise_amount: u64,
}

impl PokerApp {
    /// Build a new app. Spawns the network thread immediately.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: AppState::default(),
            net: spawn_network_thread(),
            server_input: std::env::var("SERVER").unwrap_or_else(|_| "127.0.0.1:9999".to_owned()),
            player_id_input: "101".to_owned(),
            raise_amount: 60,
        }
    }

    /// Pump the network channel into `AppState`.
    fn drain_network(&mut self) {
        while let Ok(msg) = self.net.rx.try_recv() {
            match msg {
                NetToGui::Status(s) => {
                    self.state.conn = match s.as_str() {
                        "connected" => ConnState::Lobby,
                        _ => ConnState::Connecting,
                    };
                    self.state.log(format!("[net] {s}"));
                }
                NetToGui::Disconnected(e) => {
                    self.state.conn = ConnState::Disconnected(e.clone());
                    self.state.log(format!("[net] disconnected: {e}"));
                }
                NetToGui::Server(server_msg) => self.handle_server_msg(&server_msg),
            }
        }
    }

    fn handle_server_msg(&mut self, msg: &ServerMsg) {
        match msg {
            ServerMsg::Welcome { server_protocol_version: _, player_id } => {
                self.state.my_player_id = Some(*player_id);
                self.state.log(format!("welcome, player {player_id:?}"));
                // Auto-join the open table.
                let _ = self.net.tx.send(GuiToNet::JoinTable);
            }
            ServerMsg::Seated { seat_id } => {
                self.state.my_seat = Some(*seat_id);
                self.state.conn = ConnState::Seated;
                self.state.log(format!("seated at {seat_id:?}"));
            }
            ServerMsg::HoleCards { hand_id: _, cards } => {
                if let Some(my_seat) = self.state.my_seat {
                    if let Some(s) = self.state.seats.get_mut(&my_seat) {
                        s.hole_cards = Some(*cards);
                    }
                }
            }
            ServerMsg::Event(event) => self.state.apply_event(event),
            ServerMsg::ActionRequired { hand_id: _, seat_id } => {
                self.state.to_act = Some(*seat_id);
            }
            ServerMsg::Pong => {}
            ServerMsg::Error(e) => {
                self.state.error = Some(e.clone());
                self.state.log(format!("server error: {e}"));
            }
        }
    }

    fn send(&self, msg: GuiToNet) {
        let _ = self.net.tx.send(msg);
    }

    fn is_my_turn(&self) -> bool {
        match (self.state.to_act, self.state.my_seat) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    fn min_raise_to(&self) -> u64 {
        // The engine's min raise = current_bet + last_raise. We don't see those over
        // the wire today, so we approximate with the big blind: a player can always
        // raise to at least 2× BB. The server validates exactness.
        self.state.big_blind * 2
    }

    // ----- UI sections -----

    fn ui_status_bar(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("pp").color(Color32::LIGHT_GREEN).strong());
            ui.separator();
            ui.label(format!("conn: {:?}", self.state.conn));
            ui.separator();
            if let Some(h) = self.state.hand_id {
                ui.label(format!("hand #{h}"));
            }
            ui.separator();
            if let Some(seat) = self.state.my_seat {
                ui.label(format!("you: seat {}", seat.as_u8()));
            }
            if let Some(err) = &self.state.error {
                ui.separator();
                ui.colored_label(Color32::LIGHT_RED, err);
            }
        });
    }

    fn ui_connect_screen(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(60.0);
            ui.label(RichText::new("Connect to a poker server").size(20.0));
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                ui.label("server:");
                ui.add(TextEdit::singleline(&mut self.server_input).desired_width(200.0));
            });
            ui.horizontal(|ui| {
                ui.label("player id:");
                ui.add(TextEdit::singleline(&mut self.player_id_input).desired_width(80.0));
            });
            ui.add_space(20.0);
            if ui.button(RichText::new("Connect").size(16.0)).clicked() {
                if let (Ok(addr), Ok(pid)) =
                    (self.server_input.parse::<SocketAddr>(), self.player_id_input.parse::<u64>())
                {
                    self.state.conn = ConnState::Connecting;
                    self.send(GuiToNet::Connect { addr, player_id: PlayerId(pid) });
                } else {
                    self.state.error = Some("invalid server addr or player id".to_owned());
                }
            }
        });
    }

    fn ui_table(&self, ui: &mut Ui) {
        let my_seat = self.state.my_seat;

        // Opponent strip across the top.
        ui.horizontal(|ui| {
            let mut sorted: Vec<&SeatView> = self.state.seats.values().collect();
            sorted.sort_by_key(|s| s.seat_id.0);
            for s in sorted {
                if Some(s.seat_id) == my_seat {
                    continue;
                }
                ui.add_space(10.0);
                self.ui_opponent_seat(ui, s);
            }
        });

        ui.add_space(20.0);

        // Board + pot
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("BOARD").size(12.0));
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() / 2.0 - 130.0);
                for c in &self.state.board {
                    Self::render_card(ui, Some(*c), false);
                }
                // Pad to 5 slots
                for _ in self.state.board.len()..5 {
                    Self::render_card(ui, None, false);
                }
            });
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("POT  {}", self.state.pot)).size(18.0).color(Color32::YELLOW),
            );
        });

        ui.add_space(30.0);

        // Our own seat at the bottom.
        if let Some(seat_id) = my_seat {
            if let Some(seat) = self.state.seats.get(&seat_id).cloned() {
                ui.vertical_centered(|ui| {
                    Self::render_seat_box(ui, &seat, true, self.is_my_turn());
                });
            }
        } else {
            ui.label("waiting for a seat…");
        }
    }

    fn ui_opponent_seat(&self, ui: &mut Ui, seat: &SeatView) {
        Self::render_seat_box(ui, seat, false, self.state.to_act == Some(seat.seat_id));
    }

    fn render_seat_box(ui: &mut Ui, seat: &SeatView, is_self: bool, highlighted: bool) {
        let stroke = if highlighted {
            Stroke::new(2.5, Color32::LIGHT_YELLOW)
        } else if seat.folded {
            Stroke::new(1.0, Color32::DARK_GRAY)
        } else {
            Stroke::new(1.0, Color32::GRAY)
        };
        egui::Frame::none().rounding(Rounding::same(8.0)).stroke(stroke).inner_margin(8.0).show(
            ui,
            |ui| {
                ui.vertical(|ui| {
                    let label = if seat.folded {
                        format!(
                            "seat {}  (folded)  player {:?}",
                            seat.seat_id.as_u8(),
                            seat.player_id
                        )
                    } else {
                        format!("seat {}  player {:?}", seat.seat_id.as_u8(), seat.player_id)
                    };
                    ui.label(RichText::new(label).size(13.0));
                    ui.label(RichText::new(format!("stack {}", seat.stack)).size(12.0));
                    if let Some(la) = &seat.last_action_label {
                        ui.label(RichText::new(la).size(11.0).color(Color32::LIGHT_BLUE));
                    }
                    ui.horizontal(|ui| {
                        match seat.hole_cards {
                            Some(cs) => {
                                Self::render_card(ui, Some(cs[0]), false);
                                Self::render_card(ui, Some(cs[1]), false);
                            }
                            None => {
                                // Show face-down cards for active players; nothing for folded.
                                if !seat.folded {
                                    Self::render_card(ui, None, true);
                                    Self::render_card(ui, None, true);
                                }
                            }
                        }
                    });
                    if let Some(rank) = seat.showdown_rank {
                        ui.label(
                            RichText::new(format!("{:?}", rank.category))
                                .size(11.0)
                                .color(Color32::LIGHT_GREEN),
                        );
                    }
                    if is_self {
                        ui.label(RichText::new("(you)").size(10.0).color(Color32::LIGHT_YELLOW));
                    }
                });
            },
        );
    }

    /// Draw a 40x60 card. `Some(_)` shows the face, `None + face_down=true` shows
    /// a back, `None + face_down=false` shows an empty placeholder.
    fn render_card(ui: &mut Ui, card: Option<Card>, face_down: bool) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(40.0, 60.0), Sense::hover());
        let painter = ui.painter_at(rect);
        let bg = if face_down {
            Color32::from_rgb(40, 60, 120)
        } else if card.is_some() {
            Color32::WHITE
        } else {
            Color32::from_gray(40)
        };
        painter.rect_filled(rect, Rounding::same(4.0), bg);
        painter.rect_stroke(rect, Rounding::same(4.0), Stroke::new(1.0, Color32::BLACK));
        if let Some(c) = card {
            let color = suit_color(c.suit);
            let text = format!("{}{}", c.rank.as_char(), suit_glyph(c.suit));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                FontId::proportional(16.0),
                color,
            );
        }
    }

    fn ui_action_bar(&mut self, ui: &mut Ui) {
        let my_turn = self.is_my_turn();
        ui.add_enabled_ui(my_turn, |ui| {
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Fold").size(16.0)).clicked() {
                    self.send(GuiToNet::Act(Action::Fold));
                }
                if ui.button(RichText::new("Check / Call").size(16.0)).clicked() {
                    // The engine resolves Check vs Call based on current bet.
                    // For UX simplicity we just send Call — if no bet, the server
                    // will reject and we fall back to Check.
                    self.send(GuiToNet::Act(Action::Call));
                }
                ui.separator();
                ui.label("raise to:");
                let min_raise = self.min_raise_to();
                if self.raise_amount < min_raise {
                    self.raise_amount = min_raise;
                }
                ui.add(
                    egui::DragValue::new(&mut self.raise_amount).range(min_raise..=u64::MAX).speed(
                        f64::from(u32::try_from(self.state.big_blind.max(1)).unwrap_or(u32::MAX)),
                    ),
                );
                if ui.button(RichText::new("Raise").size(16.0)).clicked() {
                    self.send(GuiToNet::Act(Action::Raise(self.raise_amount)));
                }
                ui.separator();
                if ui.button(RichText::new("All-in").size(16.0)).clicked() {
                    self.send(GuiToNet::Act(Action::AllIn));
                }
            });
        });
        if !my_turn {
            ui.label(
                RichText::new(match self.state.to_act {
                    Some(s) => format!("waiting for seat {}…", s.as_u8()),
                    None => "waiting for hand to start…".to_owned(),
                })
                .color(Color32::GRAY),
            );
        }
    }

    fn ui_log(&self, ui: &mut Ui) {
        ui.label(RichText::new("event log").size(12.0).strong());
        egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
            for line in &self.state.event_log {
                ui.label(RichText::new(line).size(11.0));
            }
        });
    }
}

impl Default for PokerApp {
    fn default() -> Self {
        Self::new()
    }
}

impl App for PokerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_network();
        // Request a repaint at a steady cadence so messages arrive on the UI thread
        // even when the user isn't moving the mouse.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));

        egui::TopBottomPanel::top("status").show(ctx, |ui| self.ui_status_bar(ui));

        if matches!(self.state.conn, ConnState::Idle | ConnState::Disconnected(_)) {
            egui::CentralPanel::default().show(ctx, |ui| self.ui_connect_screen(ui));
            return;
        }

        egui::SidePanel::right("log_panel").default_width(220.0).show(ctx, |ui| self.ui_log(ui));
        egui::TopBottomPanel::bottom("actions").show(ctx, |ui| self.ui_action_bar(ui));
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::Frame::none().fill(Color32::from_rgb(20, 60, 40)).show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.add_space(16.0);
                    self.ui_table(ui);
                });
            });
        });
    }
}

fn suit_color(s: Suit) -> Color32 {
    match s {
        Suit::Clubs | Suit::Spades => Color32::BLACK,
        Suit::Diamonds | Suit::Hearts => Color32::from_rgb(180, 0, 0),
    }
}

fn suit_glyph(s: Suit) -> char {
    match s {
        Suit::Clubs => '♣',
        Suit::Diamonds => '♦',
        Suit::Hearts => '♥',
        Suit::Spades => '♠',
    }
}

#[allow(dead_code)]
fn _ensure_rank_in_use(_r: Rank) {}
