//! A small WebDriver BiDi client: JSON messages over a WebSocket to a local Firefox.
//! <https://w3c.github.io/webdriver-bidi/>
use std::{net::TcpStream, time::Duration};

use anyhow::Context;
use serde_json::{json, Value};
use tungstenite::{
    protocol::{Role, WebSocketConfig},
    Message, WebSocket,
};

/// The sending half of the connection. What Firefox says arrives through the callback
/// given to [`connect`].
pub(super) struct Bidi {
    socket: WebSocket<TcpStream>,
    last_id: u64,
}

/// Connect to the address Firefox announced (`ws://127.0.0.1:port`). `on_message` gets
/// every message on a thread of its own, and `None` once the connection ends.
pub(super) fn connect(
    address: &str,
    mut on_message: impl FnMut(Option<Value>) + Send + 'static,
) -> anyhow::Result<Bidi> {
    let host = address
        .strip_prefix("ws://")
        .context("an unexpected address from Firefox")?;
    let stream = TcpStream::connect(host).context("connecting to Firefox")?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let (socket, _) = tungstenite::client(format!("{address}/session"), stream)
        .map_err(|e| anyhow::anyhow!("connecting to Firefox: {e}"))?;
    socket.get_ref().set_read_timeout(None)?;
    // Firefox speaks only when spoken to, so nothing is buffered yet: a second socket
    // over the same stream can do the reading while this one writes.
    let reading = socket.get_ref().try_clone()?;
    // A page decides how long its messages are, and one over the limit would end the
    // connection for every page.
    let any_size = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    std::thread::spawn(move || {
        let mut reader = WebSocket::from_raw_socket(reading, Role::Client, Some(any_size));
        while let Ok(message) = reader.read() {
            let Message::Text(text) = message else {
                continue;
            };
            if let Ok(value) = serde_json::from_str(text.as_str()) {
                on_message(Some(value));
            }
        }
        on_message(None);
    });
    Ok(Bidi { socket, last_id: 0 })
}

impl Bidi {
    /// Send a command; its reply carries the returned `id`.
    pub(super) fn send(&mut self, method: &str, params: Value) -> anyhow::Result<u64> {
        self.last_id += 1;
        let id = self.last_id;
        let text = json!({ "id": id, "method": method, "params": params }).to_string();
        self.socket
            .send(Message::text(text))
            .with_context(|| format!("sending {method} to Firefox"))?;
        Ok(id)
    }
}

/// A reply's result, or its error as text.
pub(super) fn outcome(reply: &Value) -> Result<&Value, String> {
    if reply["type"] == "error" {
        let text = |key: &str| reply[key].as_str().unwrap_or_default().to_string();
        return Err(format!("{}: {}", text("error"), text("message")));
    }
    Ok(&reply["result"])
}

/// A script's result as text: what `answer` carries.
pub(super) fn script_text(reply: &Value) -> Result<String, String> {
    let result = outcome(reply)?;
    if result["type"] == "exception" {
        let text = result["exceptionDetails"]["text"].as_str();
        return Err(text.unwrap_or("the script failed").into());
    }
    let value = &result["result"];
    Ok(match &value["value"] {
        Value::String(s) => s.clone(),
        // `undefined` and `null` have a type but no value.
        Value::Null => value["type"].as_str().unwrap_or("undefined").into(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_results_become_text() {
        let text = |result: Value| script_text(&json!({ "type": "success", "result": result }));
        let value = |v: Value| text(json!({ "type": "success", "result": v }));
        assert_eq!(
            value(json!({"type": "string", "value": "a"})),
            Ok("a".into())
        );
        assert_eq!(value(json!({"type": "number", "value": 2})), Ok("2".into()));
        assert_eq!(
            value(json!({"type": "boolean", "value": true})),
            Ok("true".into())
        );
        assert_eq!(value(json!({"type": "undefined"})), Ok("undefined".into()));
        assert_eq!(
            text(json!({"type": "exception", "exceptionDetails": {"text": "Error: no"}})),
            Err("Error: no".into())
        );
        assert_eq!(
            script_text(&json!({"type": "error", "error": "no such frame", "message": "gone"})),
            Err("no such frame: gone".into())
        );
    }
}
