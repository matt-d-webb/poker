//! # poker-protocol
//!
//! Wire types shared between [`poker_client`] and [`poker_server`].
//!
//! ## Frame format
//!
//! Each TCP frame is `u32 length || u16 version || postcard(message)` where:
//!
//! - `length` is a big-endian byte count for the payload that follows (excluding
//!   itself). Receivers reject frames over [`MAX_FRAME_BYTES`] before reading the body.
//! - `version` is [`PROTOCOL_VERSION`]; receivers reject mismatched versions.
//! - `postcard(message)` is the binary-serialised [`ClientMsg`] or [`ServerMsg`].
//!
//! Postcard is a compact, schema-stable, no_std-friendly format. Versioning sits at
//! the frame level so we can evolve message shapes without breaking the codec.
//!
//! ## Why postcard
//!
//! - Tiny binary footprint (vs JSON / CBOR).
//! - Uses `serde` derives, so message structs/enums are ergonomic Rust.
//! - Cross-platform-stable encoding (no float-endianness surprises, no
//!   implementation-defined varint widths).

#![forbid(unsafe_code)]

use std::io;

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

/// Maximum bytes for a single frame *payload* (not counting the length prefix).
///
/// Defends the server against an attacker who tries to make us allocate huge buffers.
/// 64 KiB is far more than the largest sensible message (a whole hand event log fits).
pub const MAX_FRAME_BYTES: u32 = 64 * 1024;

// ====================================================================================
// Messages
// ====================================================================================

/// Anything a client can send to the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First message in any connection. v1 trusts the client's claimed `player_id`;
    /// real auth (signed tokens) lands in a later phase.
    Hello {
        /// Protocol version the client speaks.
        protocol_version: u16,
        /// The player this connection acts as.
        player_id: PlayerId,
    },
    /// Take the next available seat at the lobby's open table.
    JoinTable,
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
// Frame codec
// ====================================================================================

/// Encoding / decoding errors.
#[derive(Debug, Error)]
pub enum FrameError {
    /// IO failure on the underlying transport.
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// Frame length exceeded [`MAX_FRAME_BYTES`].
    #[error("frame too large: {0} bytes (max {MAX_FRAME_BYTES})")]
    FrameTooLarge(u32),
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
    /// Connection closed cleanly while waiting for the next frame.
    #[error("peer closed connection")]
    Closed,
}

/// Encode a message into a `Vec<u8>` ready to be written to the wire (length prefix +
/// version + payload).
pub fn encode<M: Serialize>(msg: &M) -> Result<Vec<u8>, postcard::Error> {
    let body = postcard::to_stdvec(msg)?;
    // 4 length + 2 version + body.len() payload.
    let mut frame = Vec::with_capacity(4 + 2 + body.len());
    let payload_len_usize = 2 + body.len();
    let payload_len: u32 =
        payload_len_usize.try_into().map_err(|_| postcard::Error::SerializeBufferFull)?;
    frame.extend_from_slice(&payload_len.to_be_bytes());
    frame.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Decode a frame body (everything *after* the 4-byte length prefix) into a message.
/// The first two bytes are the protocol version; the rest is the postcard body.
pub fn decode<M: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<M, FrameError> {
    if payload.len() < 2 {
        return Err(FrameError::Decode(postcard::Error::DeserializeUnexpectedEnd));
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
// Async read/write helpers
// ====================================================================================

#[cfg(feature = "tokio")]
mod async_codec {
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    use super::{FrameError, MAX_FRAME_BYTES};

    /// Read one length-prefixed frame from `reader` and decode it.
    pub async fn read_frame<R, M>(reader: &mut R) -> Result<M, FrameError>
    where
        R: AsyncRead + Unpin,
        M: serde::de::DeserializeOwned,
    {
        let mut len_buf = [0u8; 4];
        match reader.read_exact(&mut len_buf).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(FrameError::Closed)
            }
            Err(e) => return Err(FrameError::Io(e)),
        }
        let len = u32::from_be_bytes(len_buf);
        if len > MAX_FRAME_BYTES {
            return Err(FrameError::FrameTooLarge(len));
        }
        let mut payload = vec![0u8; len as usize];
        reader.read_exact(&mut payload).await?;
        super::decode(&payload)
    }

    /// Encode `msg` and write it as a single frame to `writer`.
    ///
    /// `M: Sync` is required so the returned future is `Send` (clippy's
    /// `future_not_send` rule catches the otherwise-easy mistake of accidentally
    /// holding non-Sync references across an `.await`).
    pub async fn write_frame<W, M>(writer: &mut W, msg: &M) -> Result<(), FrameError>
    where
        W: AsyncWrite + Unpin + Send,
        M: serde::Serialize + Sync,
    {
        let bytes = super::encode(msg)?;
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok(())
    }
}

#[cfg(feature = "tokio")]
pub use async_codec::{read_frame, write_frame};

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn client_msg_roundtrip() {
        let msg = ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, player_id: PlayerId(42) };
        let bytes = encode(&msg).unwrap();
        // Strip the length prefix; decode handles version + body.
        let payload = &bytes[4..];
        let back: ClientMsg = decode(payload).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn server_msg_roundtrip() {
        let msg = ServerMsg::Welcome { server_protocol_version: 1, player_id: PlayerId(7) };
        let bytes = encode(&msg).unwrap();
        let payload = &bytes[4..];
        let back: ServerMsg = decode(payload).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn action_act_roundtrip() {
        let msg = ClientMsg::Act(Action::Raise(80));
        let bytes = encode(&msg).unwrap();
        let payload = &bytes[4..];
        let back: ClientMsg = decode(payload).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn rejects_wrong_protocol_version() {
        // Hand-build a payload with a bogus version.
        let mut payload = Vec::new();
        payload.extend_from_slice(&9999u16.to_be_bytes());
        payload.push(0);
        let err = decode::<ClientMsg>(&payload).unwrap_err();
        assert!(matches!(err, FrameError::VersionMismatch { got: 9999, expected: 1 }));
    }

    #[test]
    fn length_prefix_is_payload_length() {
        // The 4-byte length prefix counts payload bytes (version + postcard body),
        // NOT including itself.
        let msg = ClientMsg::Ping;
        let bytes = encode(&msg).unwrap();
        let prefix = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        assert_eq!(prefix as usize, bytes.len() - 4);
    }
}
