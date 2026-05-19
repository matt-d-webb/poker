//! # poker-protocol
//!
//! Wire types shared between [`poker_client`] and [`poker_server`].
//!
//! ## Wire format
//!
//! Each application message is a single WebSocket binary frame carrying
//! `u16 version || postcard(message)`:
//!
//! - `version` is [`PROTOCOL_VERSION`]; receivers reject mismatched versions
//!   before they decode the body.
//! - `postcard(message)` is the binary-serialised [`ClientMsg`] or [`ServerMsg`].
//!
//! WebSocket handles framing for us (length-prefixing, fragmentation, control
//! frames). The transport layer is `WSS://` only — TLS is mandatory and
//! managed by [`tokio_rustls`]. Plain-TCP framing was retired in favour of a
//! single secure-by-default transport.
//!
//! ## Why postcard
//!
//! - Tiny binary footprint (vs JSON / CBOR).
//! - Uses `serde` derives, so message structs/enums are ergonomic Rust.
//! - Cross-platform-stable encoding.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use poker_engine::{
    card::Card,
    hand::HandRank,
    state::{Action, HandEvent, PlayerId, SeatId},
};

/// Current protocol version. Bumped on every breaking change to message shapes.
/// Both sides reject unknown versions on the wire.
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum WebSocket message size accepted by either side. Defends against an
/// attacker who tries to make us allocate huge buffers. A whole hand event log
/// fits comfortably under 64 KiB.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

// ====================================================================================
// Messages
// ====================================================================================

/// Anything a client can send to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First message in any connection.
    ///
    /// `token` carries auth material:
    /// - **Prod mode** (server has a JWT signing key configured): a signed
    ///   JWT issued by the server's signup/signin flow. Server validates the
    ///   signature + expiry and extracts the player id.
    /// - **Dev mode** (no signing key configured): a literal decimal `player_id`
    ///   as a string (e.g. `"101"`). Server parses and trusts it. This is the
    ///   path used by integration tests and local hand-on play.
    Hello {
        /// Protocol version the client speaks.
        protocol_version: u16,
        /// Auth token. See variant docs for prod vs dev mode.
        token: String,
    },
    /// Take the next available seat at the lobby's open table.
    JoinTable,
    /// Watch the most recently spawned table without taking a seat. The server
    /// streams all public `Event`s to the connection but no private hole cards.
    /// Spectators cannot send `Act` (the server will reject if they try).
    Spectate,
    /// Take an action in the current hand. Must be sitting at a table with a hand
    /// in progress where it's this seat's turn.
    Act(Action),
    /// Keepalive.
    Ping,
}

/// Anything the server can send to the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// Response to `Hello`. Confirms the protocol handshake.
    Welcome {
        /// Protocol version the server speaks.
        server_protocol_version: u16,
        /// The player id the server recognises this connection as.
        player_id: PlayerId,
    },
    /// You've been seated at a table.
    Seated {
        /// Your seat at the table.
        seat_id: SeatId,
    },
    /// Public event from the engine — broadcast to every connection at the table.
    Event(HandEvent),
    /// Private to this connection: your hole cards for the given hand. Sent
    /// immediately after [`HandEvent::HoleCardsDealt`].
    HoleCards {
        /// Hand identifier these cards belong to.
        hand_id: u64,
        /// Your two hole cards.
        cards: [Card; 2],
    },
    /// Broadcast after every state advance whenever a seat must act next. Clients
    /// use this to know when to send `ClientMsg::Act`. Servers send it instead of
    /// requiring clients to maintain a shadow `TableState`.
    ActionRequired {
        /// Hand this is for.
        hand_id: u64,
        /// Whose turn it is.
        seat_id: SeatId,
    },
    /// Response to `Ping`.
    Pong,
    /// Something went wrong on the server side (or this side rejected something).
    Error(String),
}

// ====================================================================================
// Encoding
// ====================================================================================

/// Encoding / decoding errors.
#[derive(Debug, Error)]
pub enum FrameError {
    /// Frame exceeded [`MAX_FRAME_BYTES`].
    #[error("frame too large: {0} bytes (max {MAX_FRAME_BYTES})")]
    FrameTooLarge(usize),
    /// Protocol version on the wire didn't match [`PROTOCOL_VERSION`].
    #[error("protocol version mismatch: peer sent {got}, we speak {expected}")]
    VersionMismatch {
        /// Version we saw on the wire.
        got: u16,
        /// Version we expected.
        expected: u16,
    },
    /// Postcard couldn't decode the body.
    #[error("decode: {0}")]
    Decode(#[from] postcard::Error),
    /// Got a non-binary WebSocket frame (text, close, etc.) where a binary was required.
    #[error("unexpected non-binary frame")]
    UnexpectedFrameKind,
    /// IO / transport error while reading or writing.
    #[error("transport: {0}")]
    Transport(String),
    /// Peer closed cleanly.
    #[error("peer closed")]
    Closed,
}

/// Encode a message into the payload of a single WebSocket binary frame.
/// Output is `u16 version || postcard(msg)`.
pub fn encode<M: Serialize>(msg: &M) -> Result<Vec<u8>, postcard::Error> {
    let body = postcard::to_stdvec(msg)?;
    let mut buf = Vec::with_capacity(2 + body.len());
    buf.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    buf.extend_from_slice(&body);
    Ok(buf)
}

/// Decode a frame payload (the bytes of a single WebSocket binary frame) into a
/// message. The first two bytes are the protocol version; the rest is the
/// postcard body.
pub fn decode<M: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<M, FrameError> {
    if payload.len() < 2 {
        return Err(FrameError::Decode(postcard::Error::DeserializeUnexpectedEnd));
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(FrameError::FrameTooLarge(payload.len()));
    }
    let version = u16::from_be_bytes([payload[0], payload[1]]);
    if version != PROTOCOL_VERSION {
        return Err(FrameError::VersionMismatch { got: version, expected: PROTOCOL_VERSION });
    }
    let body = &payload[2..];
    let msg: M = postcard::from_bytes(body)?;
    Ok(msg)
}

// ====================================================================================
// Async transport (WebSocket + TLS)
// ====================================================================================

#[cfg(feature = "transport")]
pub mod transport;

#[cfg(feature = "transport")]
pub use transport::{read_msg, write_msg, WsRead, WsWrite};

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn client_msg_roundtrip() {
        let msg = ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, token: "42".to_owned() };
        let bytes = encode(&msg).unwrap();
        let back: ClientMsg = decode(&bytes).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn server_msg_roundtrip() {
        let msg = ServerMsg::Welcome { server_protocol_version: 1, player_id: PlayerId(7) };
        let bytes = encode(&msg).unwrap();
        let back: ServerMsg = decode(&bytes).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn action_act_roundtrip() {
        let msg = ClientMsg::Act(Action::Raise(80));
        let bytes = encode(&msg).unwrap();
        let back: ClientMsg = decode(&bytes).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn rejects_wrong_protocol_version() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&9999u16.to_be_bytes());
        payload.push(0);
        let err = decode::<ClientMsg>(&payload).unwrap_err();
        assert!(matches!(err, FrameError::VersionMismatch { got: 9999, expected: 1 }));
    }

    #[test]
    fn rejects_oversize_frame() {
        let huge = vec![0u8; MAX_FRAME_BYTES + 1];
        let err = decode::<ClientMsg>(&huge).unwrap_err();
        assert!(matches!(err, FrameError::FrameTooLarge(_)));
    }

    #[test]
    fn encoded_starts_with_version() {
        let msg = ClientMsg::Ping;
        let bytes = encode(&msg).unwrap();
        assert_eq!(&bytes[0..2], &PROTOCOL_VERSION.to_be_bytes());
    }
}
