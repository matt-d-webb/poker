//! Async transport helpers built on `tokio-tungstenite`.
//!
//! Both sides use the same machinery: `WsRead<S>` reads frames and decodes,
//! `WsWrite<S>` encodes and writes. `S` is any `AsyncRead + AsyncWrite + Unpin`
//! — typically `TcpStream` for plain ws://, or `TlsStream<TcpStream>` for wss://.
//!
//! The codec only cares about binary frames. Text frames are rejected as
//! protocol errors; control frames (ping/pong/close) are handled transparently
//! by `tokio-tungstenite`.

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::FrameError;

/// Read half of a WebSocket connection split into reader + writer halves.
pub type WsRead<S> = futures_util::stream::SplitStream<WebSocketStream<S>>;

/// Write half of a WebSocket connection split into reader + writer halves.
pub type WsWrite<S> = futures_util::stream::SplitSink<WebSocketStream<S>, Message>;

impl From<tokio_tungstenite::tungstenite::Error> for FrameError {
    fn from(e: tokio_tungstenite::tungstenite::Error) -> Self {
        match e {
            tokio_tungstenite::tungstenite::Error::ConnectionClosed
            | tokio_tungstenite::tungstenite::Error::AlreadyClosed => Self::Closed,
            other => Self::Transport(other.to_string()),
        }
    }
}

impl From<std::io::Error> for FrameError {
    fn from(e: std::io::Error) -> Self {
        Self::Transport(e.to_string())
    }
}

/// Read one application message from the WebSocket. Skips control frames.
pub async fn read_msg<S, M>(reader: &mut WsRead<S>) -> Result<M, FrameError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    M: serde::de::DeserializeOwned,
{
    loop {
        let msg = match reader.next().await {
            Some(r) => r?,
            None => return Err(FrameError::Closed),
        };
        match msg {
            Message::Binary(bytes) => return crate::decode(&bytes),
            Message::Close(_) => return Err(FrameError::Closed),
            // Ping/Pong handled by tungstenite; anything else here is wrong.
            Message::Text(_) => return Err(FrameError::UnexpectedFrameKind),
            // Loop continues for control frames.
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
}

/// Encode `msg` and send it as a binary WebSocket frame.
pub async fn write_msg<S, M>(writer: &mut WsWrite<S>, msg: &M) -> Result<(), FrameError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
    M: serde::Serialize + Sync,
{
    let bytes = crate::encode(msg).map_err(FrameError::Decode)?;
    writer.send(Message::Binary(bytes)).await.map_err(FrameError::from)?;
    Ok(())
}
