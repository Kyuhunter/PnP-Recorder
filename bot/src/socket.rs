//! A WebSocket that can be polled, for connections that also need heartbeats.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use tungstenite::http::Uri;
use tungstenite::protocol::CloseFrame;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error, Message, WebSocket, client_tls};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a read waits, and so how quickly we notice other work.
const POLL: Duration = Duration::from_millis(50);

pub struct Socket(WebSocket<MaybeTlsStream<TcpStream>>);

pub enum Received {
    Text(String),
    Binary(Vec<u8>),
    Nothing,
    Closed(u16, String),
}

impl Socket {
    pub fn connect(url: &str) -> Result<Self, String> {
        let uri: Uri = url.parse().map_err(|e| format!("bad address {url}: {e}"))?;
        let host = uri.host().ok_or("address without a host")?;
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("ws") { 80 } else { 443 });
        let mut error = format!("{host} was not found");
        for address in (host, port).to_socket_addrs().map_err(|e| e.to_string())? {
            let stream = match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                Ok(stream) => stream,
                Err(e) => { error = e.to_string(); continue }
            };
            let set_up = || {
                stream.set_nodelay(true)?;
                stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
                stream.set_read_timeout(Some(CONNECT_TIMEOUT))?;
                stream.try_clone()
            };
            let handle = set_up().map_err(|e| e.to_string())?;
            let (socket, _) = client_tls(url, stream).map_err(|e| e.to_string())?;
            handle.set_read_timeout(Some(POLL)).map_err(|e| e.to_string())?;
            return Ok(Self(socket));
        }
        Err(error)
    }

    pub fn receive(&mut self) -> Received {
        match self.0.read() {
            Ok(Message::Text(text)) => Received::Text(text.as_str().to_owned()),
            Ok(Message::Binary(data)) => Received::Binary(data.to_vec()),
            Ok(Message::Close(frame)) => {
                let (code, reason) = frame.map_or((1005, String::new()),
                    |CloseFrame { code, reason }| (code.into(), reason.as_str().to_owned()));
                Received::Closed(code, reason)
            }
            Ok(_) => Received::Nothing,
            Err(Error::Io(e)) if matches!(e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Received::Nothing,
            Err(e) => Received::Closed(1006, e.to_string()),
        }
    }

    // Failures to send show up as a closed connection on the next receive.

    pub fn send(&mut self, json: &serde_json::Value) {
        let _ = self.0.send(Message::text(json.to_string()));
    }

    pub fn send_binary(&mut self, opcode: u8, payload: &[u8]) {
        let _ = self.0.send(Message::binary([&[opcode], payload].concat()));
    }

    /// Close cleanly, ending the session on the server too.
    pub fn close(&mut self) {
        let _ = self.0.close(Some(CloseFrame { code: 1000.into(), reason: "".into() }));
        let _ = self.0.flush();
    }
}
