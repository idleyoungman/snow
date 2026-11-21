//! The Model Context Protocol over stdio, for a server that offers tools:
//! JSON-RPC 2.0 messages, one to a line.
//!
//! Only what tools need is here: `initialize`, `ping`, `tools/list` and
//! `tools/call`, and the notifications that need no answer.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

/// The protocol version used if the client names none
const DEFAULT_VERSION: &str = "2025-06-18";

/// A tool, as `tools/list` describes it
pub struct ToolSpec {
    /// Letters, digits, `_` and `-`
    pub name: &'static str,
    pub description: String,
    /// A JSON Schema of the arguments, an object
    pub schema: Value,
}

/// A piece of what a tool returns
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    /// A PNG image
    Png(Vec<u8>),
}

/// What a tool returns. An error is still a result, which the model reads and
/// can act on; the protocol's own errors are for requests that make no sense.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub content: Vec<Content>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text(text.into())],
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            is_error: true,
            ..Self::text(text)
        }
    }

    fn to_json(&self) -> Value {
        let content: Vec<Value> = self
            .content
            .iter()
            .map(|c| match c {
                Content::Text(text) => json!({"type": "text", "text": text}),
                Content::Png(bytes) => {
                    json!({"type": "image", "mimeType": "image/png", "data": base64(bytes)})
                }
            })
            .collect();
        json!({"content": content, "isError": self.is_error})
    }
}

/// What a server offers
pub trait Tools {
    fn tools(&self) -> Vec<ToolSpec>;
    fn call(&mut self, name: &str, arguments: &Value) -> ToolResult;
}

/// Standard JSON-RPC error codes
mod code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
}

/// Reads messages from `input` until it ends, and writes the answers to
/// `output`
pub fn serve(
    tools: &mut impl Tools,
    server: (&str, &str),
    input: impl BufRead,
    mut output: impl Write,
) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = handle(tools, server, &line) {
            writeln!(output, "{answer}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The answer to one message, if it needs one
fn handle(tools: &mut impl Tools, server: (&str, &str), line: &str) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(e) => return Some(error(&Value::Null, code::PARSE_ERROR, &e.to_string())),
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // A response to something we never asked, or not a message
        return message
            .get("id")
            .filter(|_| message.get("result").is_none() && message.get("error").is_none())
            .map(|id| error(id, code::INVALID_REQUEST, "no method"));
    };
    // A notification has no id and gets no answer
    let id = message.get("id")?;
    let params = message.get("params").unwrap_or(&Value::Null);
    Some(match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_VERSION);
            result(
                id,
                &json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": server.0, "version": server.1},
                }),
            )
        }
        "ping" => result(id, &json!({})),
        "tools/list" => {
            let list: Vec<Value> = tools
                .tools()
                .iter()
                .map(|t| {
                    json!({"name": t.name, "description": t.description, "inputSchema": t.schema})
                })
                .collect();
            result(id, &json!({"tools": list}))
        }
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(error(id, code::INVALID_PARAMS, "tools/call needs a name"));
            };
            if !tools.tools().iter().any(|t| t.name == name) {
                return Some(error(id, code::INVALID_PARAMS, &format!("no tool {name}")));
            }
            let arguments = params.get("arguments").unwrap_or(&Value::Null);
            result(id, &tools.call(name, arguments).to_json())
        }
        _ => error(id, code::METHOD_NOT_FOUND, &format!("no method {method}")),
    })
}

fn result(id: &Value, result: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Standard base64, with padding
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Tools for Echo {
        fn tools(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "echo",
                description: "Returns its text".into(),
                schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
            }]
        }

        fn call(&mut self, _name: &str, arguments: &Value) -> ToolResult {
            match arguments.get("text").and_then(Value::as_str) {
                Some("png") => ToolResult {
                    content: vec![Content::Png(b"Ma".to_vec())],
                    is_error: false,
                },
                Some(text) => ToolResult::text(text),
                None => ToolResult::error("no text"),
            }
        }
    }

    fn talk(input: &str) -> Vec<Value> {
        let mut output = vec![];
        serve(&mut Echo, ("test", "1"), input.as_bytes(), &mut output).unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn initialize_echoes_the_clients_version() {
        let out = talk(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], 1);
        assert_eq!(out[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(out[0]["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(out[0]["result"]["serverInfo"]["name"], "test");
    }

    #[test]
    fn notifications_get_no_answer() {
        let out = talk(
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
             {\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"ping\"}\n",
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], "a");
        assert_eq!(out[0]["result"], json!({}));
    }

    #[test]
    fn lists_tools() {
        let out = talk(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let tools = &out[0]["result"]["tools"];
        assert_eq!(tools[0]["name"], "echo");
        assert_eq!(tools[0]["inputSchema"]["type"], "object");
    }

    #[test]
    fn calls_a_tool() {
        let out = talk(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"echo","arguments":{"text":"hi"}}}"#,
        );
        assert_eq!(
            out[0]["result"],
            json!({"content": [{"type": "text", "text": "hi"}], "isError": false})
        );
    }

    #[test]
    fn a_tool_error_is_a_result() {
        let out =
            talk(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"echo"}}"#);
        assert_eq!(out[0]["result"]["isError"], true);
        assert!(out[0].get("error").is_none());
    }

    #[test]
    fn an_image() {
        let out = talk(
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"echo","arguments":{"text":"png"}}}"#,
        );
        assert_eq!(
            out[0]["result"]["content"][0],
            json!({"type": "image", "mimeType": "image/png", "data": "TWE="})
        );
    }

    #[test]
    fn protocol_errors() {
        let out = talk(
            "not json\n\
             {\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"nope\"}\n\
             {\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"nope\"}}\n\
             {\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"tools/call\",\"params\":{}}\n",
        );
        assert_eq!(out[0]["error"]["code"], -32700);
        assert_eq!(out[0]["id"], Value::Null);
        assert_eq!(out[1]["error"]["code"], -32601);
        assert_eq!(out[2]["error"]["code"], -32602);
        assert_eq!(out[3]["error"]["code"], -32602);
    }

    #[test]
    fn blank_lines_and_stray_responses_are_ignored() {
        let out = talk("\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n");
        assert!(out.is_empty());
    }

    #[test]
    fn base64_with_every_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }
}
