//! Claude through Anthropic's Messages API, over plain HTTP (there is no Rust
//! SDK). Streams one turn of an agent loop and gives back the reply's content
//! blocks exactly as the API sent them, so the loop can pass them back
//! unchanged (thinking blocks carry signatures and must not be edited).

use anyhow::{bail, Result};
use serde_json::{json, Map, Value};

pub const API: &str = "https://api.anthropic.com/v1/messages";
pub const VERSION: &str = "2026-10-21";

/// What happened during a turn, for the person watching.
pub enum Ev<'a> {
    /// A piece of the readable thinking summary.
    Thinking(&'a str),
    /// A piece of text the model wrote between tool calls.
    Text(&'a str),
    /// A tool call has started (its name).
    Tool(&'a str),
    /// Bytes of tool input so far in this turn, and the start of the current
    /// tool's input (where a caption like `doing` usually sits).
    Writing(usize, &'a str),
}

pub struct Turn {
    /// The assistant's content blocks, as sent.
    pub content: Vec<Value>,
    pub stop_reason: String,
    /// Merged usage: input, cache writes and reads, output.
    pub usage: Value,
}

pub struct Claude {
    key: String,
    agent: ureq::Agent,
    /// Where the calls go: `API`, or a test server.
    api: String,
    /// How long Claude may send nothing before a call is given up.
    idle: std::time::Duration,
}

impl Claude {
    pub fn new(key: String) -> Self {
        let idle = crate::stream::idle(false);
        Claude {
            key,
            agent: crate::stream::agent(idle, true, 0),
            api: API.into(),
            idle,
        }
    }

    /// Claude at a test server's address.
    #[cfg(test)]
    pub(crate) fn at(api: String) -> Self {
        let idle = crate::stream::IDLE;
        Claude {
            key: "k".into(),
            agent: crate::stream::agent(idle, false, 0),
            api,
            idle,
        }
    }

    /// One streamed request. `body` is the full Messages request without
    /// `stream`. Returning an error from `on` stops the request.
    pub fn turn(&self, body: Value, on: &mut dyn FnMut(Ev) -> Result<()>) -> Result<Turn> {
        self.turn_until(&body, on, &|| false)
    }

    /// `turn`, ended at once (with "Stopped.") when `stopped` says so, even
    /// while Claude is silent. A refusal that may pass comes back as
    /// `stream::Retry`.
    pub fn turn_until(
        &self,
        body: &Value,
        on: &mut dyn FnMut(Ev) -> Result<()>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Turn> {
        let mut body = serde_json::to_value(body)?;
        body["stream"] = json!(true);
        let call = self
            .agent
            .post(&self.api)
            .header("x-api-key", &self.key)
            .header("anthropic-version", VERSION);
        let mut answer =
            crate::stream::send(call, serde_json::to_vec(&body)?, "Anthropic", stopped)?;
        // A reply cut off part way is billed even so: what it used as far as
        // Claude said (its input comes with message_start), else a guess.
        let guess = crate::stream::estimated_usage(&body);
        let spent = |usage: &Map<String, Value>| {
            if usage.is_empty() {
                guess.clone()
            } else {
                Value::Object(usage.clone())
            }
        };
        drop(body);
        let status = answer.status;
        if status != 200 {
            let v: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let words = crate::oai::plain_error("Anthropic", status, &msg);
            // Rate-limited, overloaded (529) or a problem on its side.
            if status == 429 || (500..=599).contains(&status) {
                return Err(crate::stream::Retry::soon(words, answer.retry_after).into());
            }
            bail!("{words}");
        }
        let mut blocks: Vec<Value> = vec![];
        let mut partial: Vec<String> = vec![];
        let mut usage = Map::new();
        let mut stop_reason = String::new();
        let mut written = 0usize;
        let mut event = String::new();
        let mut ended = false;
        loop {
            let line = match answer.line(stopped)? {
                Ok(l) => l,
                Err(crate::stream::End::Done) => break,
                Err(crate::stream::End::Cut { silent: true }) => {
                    let words = crate::stream::cut_words(true, self.idle);
                    return Err(crate::stream::Retry::silent(words)
                        .spent(spent(&usage))
                        .into());
                }
                Err(crate::stream::End::Cut { silent: false }) => {
                    let words = crate::stream::cut_words(false, self.idle);
                    return Err(crate::stream::Retry::cut(words).spent(spent(&usage)).into());
                }
            };
            if let Some(e) = line.strip_prefix("event:") {
                event = e.trim().to_string();
                continue;
            }
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let kind = v
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or(&event)
                .to_string();
            match kind.as_str() {
                "message_start" => {
                    if let Some(u) = v.pointer("/message/usage").and_then(Value::as_object) {
                        for (k, x) in u {
                            usage.insert(k.clone(), x.clone());
                        }
                    }
                }
                "content_block_start" => {
                    let i = v
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or(blocks.len() as u64) as usize;
                    let b = v.get("content_block").cloned().unwrap_or(Value::Null);
                    if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                        on(Ev::Tool(
                            b.get("name").and_then(Value::as_str).unwrap_or(""),
                        ))?;
                    }
                    while blocks.len() <= i {
                        blocks.push(Value::Null);
                        partial.push(String::new());
                    }
                    blocks[i] = b;
                }
                "content_block_delta" => {
                    let i = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let d = v.get("delta").cloned().unwrap_or(Value::Null);
                    let Some(b) = blocks.get_mut(i) else { continue };
                    match d.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            let t = d.get("text").and_then(Value::as_str).unwrap_or("");
                            append(b, "text", t);
                            written += t.len();
                            on(Ev::Text(t))?;
                        }
                        "thinking_delta" => {
                            let t = d.get("thinking").and_then(Value::as_str).unwrap_or("");
                            append(b, "thinking", t);
                            on(Ev::Thinking(t))?;
                        }
                        "signature_delta" => {
                            append(
                                b,
                                "signature",
                                d.get("signature").and_then(Value::as_str).unwrap_or(""),
                            );
                        }
                        "input_json_delta" => {
                            let t = d.get("partial_json").and_then(Value::as_str).unwrap_or("");
                            partial[i].push_str(t);
                            written += t.len();
                            let head = &partial[i][..partial[i]
                                .char_indices()
                                .nth(400)
                                .map(|(k, _)| k)
                                .unwrap_or(partial[i].len())];
                            on(Ev::Writing(written, head))?;
                        }
                        _ => {}
                    }
                }
                "content_block_stop" => {
                    let i = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(b) = blocks.get_mut(i) {
                        if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                            let raw = partial[i].trim();
                            // A cut-off or invalid input stays visible as such;
                            // the loop answers it with an error result.
                            b["input"] = if raw.is_empty() {
                                json!({})
                            } else {
                                serde_json::from_str(raw)
                                    .unwrap_or_else(|_| json!({ "__invalid_json": true }))
                            };
                        }
                    }
                }
                "message_stop" => ended = true,
                "message_delta" => {
                    if let Some(r) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                        stop_reason = r.to_string();
                    }
                    if let Some(u) = v.get("usage").and_then(Value::as_object) {
                        for (k, x) in u {
                            if !x.is_null() {
                                usage.insert(k.clone(), x.clone());
                            }
                        }
                    }
                }
                "error" => {
                    let m = v
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("error");
                    return Err(crate::stream::Retry::cut(format!("Claude stopped: {m}."))
                        .spent(spent(&usage))
                        .into());
                }
                _ => {}
            }
        }
        // Closed before the end of the message: cut off, not finished.
        if !ended {
            let words = crate::stream::cut_words(false, self.idle);
            return Err(crate::stream::Retry::cut(words).spent(spent(&usage)).into());
        }
        // A tool_use whose input never closed (cut off) still needs an input.
        for (i, b) in blocks.iter_mut().enumerate() {
            if b.get("type").and_then(Value::as_str) == Some("tool_use") && b.get("input").is_none()
            {
                b["input"] = if partial[i].trim().is_empty() {
                    json!({})
                } else {
                    json!({ "__invalid_json": true })
                };
            }
        }
        blocks.retain(|b| !b.is_null());
        Ok(Turn {
            content: blocks,
            stop_reason,
            usage: Value::Object(usage),
        })
    }
}

fn append(b: &mut Value, field: &str, t: &str) {
    let cur = b
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    b[field] = json!(cur + t);
}

/// Dollars for one turn's usage on Claude Opus 5.5: $4 in, $20 out per
/// million tokens; cache writes (5 minutes) 1.25x input, reads $0.20.
pub fn cost(model: &str, u: &Value) -> f64 {
    let (inp, out, read) = match model {
        "claude-opus-5-5" => (4.0, 20.0, 0.20),
        "claude-sonnet-5-5" => (2.0, 10.0, 0.10),
        "claude-haiku-5-5" => (0.10, 0.50, 0.01),
        // Unknown: price it as the dearest current model so a cap still holds.
        _ => (10.0, 50.0, 1.0),
    };
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0) as f64 / 1e6;
    n("input_tokens") * inp
        + n("cache_creation_input_tokens") * inp * 1.25
        + n("cache_read_input_tokens") * read
        + n("output_tokens") * out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::test_server::serve;

    const WHOLE: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"view\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
    );

    #[test]
    fn reads_a_stream_and_tells_a_cut_one_and_a_busy_one() {
        let whole = format!("{WHOLE}event: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n");
        let (base, seen) = serve(vec![
            (200, "text/event-stream", whole),
            (200, "text/event-stream", WHOLE.into()),
            (
                529,
                "application/json",
                "{\"error\":{\"message\":\"Overloaded\"}}".into(),
            ),
        ]);
        let c = Claude::at(format!("{base}/v1/messages"));
        let body = json!({ "model": "claude-opus-5-5", "messages": [] });
        let t = c.turn(body.clone(), &mut |_| Ok(())).unwrap();
        assert_eq!(t.stop_reason, "tool_use");
        assert_eq!(t.content[0]["input"]["path"], "a");
        assert_eq!(
            (
                t.usage["input_tokens"].as_u64(),
                t.usage["output_tokens"].as_u64()
            ),
            (Some(10), Some(5))
        );
        let r = seen.recv().unwrap();
        assert!(r.body.contains("\"stream\":true"));
        let cut = c.turn(body.clone(), &mut |_| Ok(())).err().unwrap();
        assert!(
            cut.to_string()
                .starts_with("The connection to the model dropped"),
            "{cut}"
        );
        let busy = c.turn(body, &mut |_| Ok(())).err().unwrap();
        assert!(busy.downcast_ref::<crate::stream::Retry>().is_some());
    }

    #[test]
    fn a_cut_off_reply_carries_what_it_used() {
        let start = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":900}}}\n\n";
        let (base, _seen) = serve(vec![
            (200, "text/event-stream", start.into()),
            (200, "text/event-stream", "event: ping\ndata: {}\n\n".into()),
            (
                529,
                "application/json",
                "{\"error\":{\"message\":\"Overloaded\"}}".into(),
            ),
        ]);
        let c = Claude::at(format!("{base}/v1/messages"));
        let body = json!({ "model": "claude-opus-5-5", "messages": [{ "role": "user", "content": "x".repeat(4000) }] });
        let retry = |e: anyhow::Error| e.downcast::<crate::stream::Retry>().unwrap();
        // What Claude said it read, as it said it.
        let r = retry(c.turn(body.clone(), &mut |_| Ok(())).err().unwrap());
        assert_eq!(r.usage["input_tokens"], 10);
        assert_eq!(r.usage["cache_read_input_tokens"], 900);
        // Cut before it said: a guess from the request, marked so.
        let r = retry(c.turn(body.clone(), &mut |_| Ok(())).err().unwrap());
        assert_eq!(r.usage["estimated"], true);
        assert!(r.usage["input_tokens"].as_u64().unwrap() >= 1000);
        // Refused: nothing used.
        let r = retry(c.turn(body, &mut |_| Ok(())).err().unwrap());
        assert!(r.usage.is_null());
    }
}
