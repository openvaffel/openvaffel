//! Open models through any OpenAI-compatible chat endpoint (the Hugging Face
//! router by default), driving the same builder loop as Claude.
//!
//! The loop speaks in Messages-API shapes (content blocks, tool_use,
//! tool_result). This module turns a request in that shape into a chat
//! completion request, streams the reply, and turns it back into content
//! blocks, so the loop doesn't know which kind of model it is talking to.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::claude::{Ev, Turn};

pub struct Oai {
    base: String,
    key: String,
    agent: ureq::Agent,
    /// Whether the model can look at screenshots.
    pub vision: bool,
    /// $ per million tokens (input, output), fixed for the run.
    pub price: (f64, f64),
    /// Whether the model is served from elsewhere through the local server
    /// (Ollama's cloud models: `…:cloud`, `…-cloud` tags).
    forwarded: bool,
    /// OpenVaffel's own model (`account`): the build's id, sent with each
    /// call. Its server meters the calls and refuses them in its own codes.
    build: Option<String>,
    /// How long the server may send nothing before a call is given up.
    idle: Duration,
}

/// $ per million tokens (input, output) for a model. On the Hugging Face
/// router the price is read from its live model list, taking the dearest
/// provider that supports tools (the router may pick any of them), so the
/// ledger can only overcount. Elsewhere OPENVAFFEL_AGENT_PRICE="in,out", or a
/// high default so the caps still hold.
pub fn price(base: &str, model: &str) -> (f64, f64) {
    known_price(base, model).unwrap_or((10.0, 50.0))
}

/// The real price if it can be found: the env override, the Hugging Face
/// router's or OpenRouter's live lists, or free for a model on this Mac.
pub fn known_price(base: &str, model: &str) -> Option<(f64, f64)> {
    if let Some((i, o)) = openvaffel_platform::names::var("AGENT_PRICE")
        .ok()
        .and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
        })
    {
        return Some((i, o));
    }
    if local_base(base) && !forwarded(model) {
        return Some((0.0, 0.0));
    }
    if base.contains("openrouter.ai") {
        let list: Option<Value> = ureq::get(&format!("{}/models", base.trim_end_matches('/')))
            .call()
            .ok()
            .and_then(|mut r| r.body_mut().read_json().ok());
        let m = list.as_ref().and_then(|l| {
            l.get("data")?
                .as_array()?
                .iter()
                .find(|m| m["id"] == model)
                .cloned()
        })?;
        let per = |k: &str| {
            m.pointer(&format!("/pricing/{k}")).and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or(v.as_f64())
            })
        };
        return Some((per("prompt")? * 1e6, per("completion")? * 1e6));
    }
    if base.contains("router.huggingface.co") {
        let id = model.split(':').next().unwrap_or(model);
        let cheapest = model.ends_with(":cheapest");
        let list: Option<Value> = ureq::get(&format!("{}/models", base.trim_end_matches('/')))
            .call()
            .ok()
            .and_then(|mut r| r.body_mut().read_json().ok());
        let found = list.as_ref().and_then(|l| {
            l.get("data")?
                .as_array()?
                .iter()
                .find(|m| m["id"] == id)
                .cloned()
        });
        if let Some(m) = found {
            let mut worst: Option<(f64, f64)> = None;
            for p in m["providers"].as_array().into_iter().flatten() {
                if p.get("supports_tools").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let (Some(i), Some(o)) = (
                    p.pointer("/pricing/input").and_then(Value::as_f64),
                    p.pointer("/pricing/output").and_then(Value::as_f64),
                ) else {
                    continue;
                };
                // ":cheapest" asks the router for the cheapest provider, so it is
                // priced at that one; otherwise at the dearest, which may be picked.
                worst = Some(worst.map_or((i, o), |(a, b)| {
                    if cheapest {
                        (a.min(i), b.min(o))
                    } else {
                        (a.max(i), b.max(o))
                    }
                }));
            }
            if let Some(w) = worst {
                return Some(w);
            }
        }
    }
    None
}

/// The most tool calls one answer may hold (more is a broken server).
const MAX_TOOL_CALLS: usize = 64;

/// The model ids a provider offers (its `/models` list), for the picker.
pub fn list_models(base: &str, key: Option<&str>) -> Result<Vec<String>> {
    // A provider that takes the call and never answers can't hold the picker up.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(15)))
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .into();
    let mut req = agent.get(&format!("{}/models", base.trim_end_matches('/')));
    if let Some(k) = key {
        req = req.header("Authorization", &format!("Bearer {k}"));
    }
    let v: Value = req
        .call()
        .context("couldn't reach the provider")?
        .body_mut()
        .read_json()?;
    let mut ids: Vec<String> = v
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    ids.sort();
    ids.truncate(800);
    Ok(ids)
}

/// Who the provider is, in words, from its address.
/// A model a local server only passes on to the cloud (Ollama's cloud
/// models: `…:cloud`, `…-cloud` tags). It isn't local, and isn't free.
/// A cloud model copied under another name, or any proxy on this computer,
/// can't be told apart from a local model.
fn forwarded(model: &str) -> bool {
    let tag = model.rsplit(':').next().unwrap_or("").to_ascii_lowercase();
    tag == "cloud" || tag.ends_with("-cloud")
}

fn who(base: &str, forwarded: bool) -> String {
    let named = [
        ("huggingface", "Hugging Face"),
        ("openrouter", "OpenRouter"),
        ("together", "Together"),
        ("groq", "Groq"),
        ("fireworks", "Fireworks"),
    ];
    if local_base(base) {
        return if forwarded {
            "The cloud model your local server passes on to".into()
        } else {
            "The model on this Mac".into()
        };
    }
    named
        .iter()
        .find(|(k, _)| base.contains(k))
        .map_or("The model's provider".into(), |(_, n)| n.to_string())
}

/// A provider's refusal in words the person can act on; anything unusual
/// keeps the provider's own message.
pub fn plain_error(who: &str, status: u16, msg: &str) -> String {
    match status {
        401 | 403 => format!(
            "{who} didn't accept the key. Click the model name in the OpenVaffel window to change it."
        ),
        402 => {
            format!("{who} says the account has no credit left. Add credit there, then try again.")
        }
        404 => format!("{who} doesn't have that model any more. Choose another one in OpenVaffel."),
        429 => format!("{who} is busy or rate-limited. Try again in a minute."),
        500..=599 => format!("{who} had a problem on its side ({status}). Try again in a minute."),
        _ => format!("{who} answered {status}: {msg}"),
    }
}

pub fn sees_images(model: &str) -> bool {
    if let Ok(v) = openvaffel_platform::names::var("AGENT_VISION") {
        return v == "1";
    }
    let m = model.split(':').next().unwrap_or(model);
    matches!(
        m,
        "deepseek-ai/DeepSeek-V4.1-Flash"
            | "deepseek-ai/DeepSeek-V4.1-Flash-1017"
            | "moonshotai/Kimi-K3.1-Pro"
            | "moonshotai/Kimi-K3"
            | "moonshotai/Kimi-K2.6"
            | "zai-org/GLM-5.3-Flash"
            | "MiniMaxAI/MiniMax-M3"
    )
}

/// What a call to OpenVaffel's model cost in credits, as its usage says
/// (`openvaffel_credits`): a number 0 or more, else None (a server from
/// before credits, or something unreadable).
pub fn credits_of(usage: &Value) -> Option<f64> {
    usage
        .get("openvaffel_credits")
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c >= 0.0)
}

pub fn cost((i, o): (f64, f64), u: &Value) -> f64 {
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0) as f64 / 1e6;
    // Cached input is billed by some providers at a discount; count it at
    // full price so the ledger never undercounts.
    (n("input_tokens") + n("cache_read_input_tokens")) * i + n("output_tokens") * o
}

/// A base URL that points at this Mac: http or https, then exactly
/// `localhost`, `127.0.0.1` or `[::1]` with an optional port, and nothing
/// else in the address (no user info, no longer host). Anything unclear is
/// not local, since a wrong yes would send real data out.
pub fn local_base(base: &str) -> bool {
    let Some((scheme, rest)) = base.trim().split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = &rest[..end];
    let (host, port) = if let Some(r) = auth.strip_prefix("[::1]") {
        ("[::1]", r)
    } else {
        auth.split_at(auth.find(':').unwrap_or(auth.len()))
    };
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|p| {
            !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit())
        });
    port_ok && (host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]")
}

impl Oai {
    /// A model served from this computer (nothing sent leaves it). A local
    /// server passing a cloud model on doesn't count.
    pub fn is_local(&self) -> bool {
        self.build.is_none() && local_base(&self.base) && !self.forwarded
    }

    /// OpenVaffel's own model, metered by its server.
    pub fn is_account(&self) -> bool {
        self.build.is_some()
    }

    /// OpenVaffel's own model at `base` (`account::Server::model_base`),
    /// with the account's session as the key, for the build `build`.
    pub fn for_account(base: String, session: String, model: &str, build: &str) -> Self {
        let mut o = Oai::new(base, session, model);
        o.build = Some(build.to_string());
        // Like `account::Server`: the build is never re-sent elsewhere.
        o.agent = crate::stream::agent(o.idle, o.base.starts_with("https://"), 0);
        o
    }

    pub fn new(base: String, key: String, model: &str) -> Self {
        let vision = sees_images(model);
        let price = price(&base, model);
        let forwarded = forwarded(model);
        let idle = crate::stream::idle(local_base(&base) && !forwarded);
        Oai {
            base,
            key,
            agent: crate::stream::agent(idle, false, 10),
            vision,
            price,
            forwarded,
            build: None,
            idle,
        }
    }

    /// One streamed turn. `body` is a Messages-API request.
    pub fn turn(&self, body: Value, on: &mut dyn FnMut(Ev) -> Result<()>) -> Result<Turn> {
        self.turn_until(&body, on, &|| false)
    }

    /// `turn`, ended at once (with "Stopped.") when `stopped` says so, even
    /// while the model is silent. A refusal that may pass comes back as
    /// `stream::Retry`.
    pub fn turn_until(
        &self,
        body: &Value,
        on: &mut dyn FnMut(Ev) -> Result<()>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Turn> {
        let req = to_chat(body, self.vision);
        let who = who(&self.base, self.forwarded);
        let mut call = self
            .agent
            .post(&format!(
                "{}/chat/completions",
                self.base.trim_end_matches('/')
            ))
            .header("authorization", &format!("Bearer {}", self.key));
        if let Some(b) = &self.build {
            call = call.header("OpenVaffel-Build", b);
        }
        let mut answer = crate::stream::send(call, serde_json::to_vec(&req)?, &who, stopped)?;
        // A reply cut off part way is billed even so, but such servers say
        // what a call used only at its end: a guess from what was sent.
        // (From the request as the loop wrote it, where pictures are marked
        // as such and left out.)
        let guess = || crate::stream::estimated_usage(body);
        let status = answer.status;
        if status != 200 {
            let t = std::mem::take(&mut answer.body);
            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
            let after = answer.retry_after;
            if self.is_account() {
                // An ended session is forgotten, so OpenVaffel asks to sign in.
                if status == 401 {
                    use crate::account::Vault;
                    crate::account::Keychain.forget(&self.key);
                }
                let words =
                    crate::account::model_refusal(status, &v, || crate::account::is_pro(&self.key));
                let code = v.pointer("/error/code").and_then(Value::as_str);
                // Pro's other builds hold the month's room; the first to end
                // gives it back, within minutes: waited out for five.
                if code == Some("pro_busy") {
                    return Err(crate::stream::Retry {
                        after: Some(after.unwrap_or(Duration::from_secs(30))),
                        tries: 10,
                        ..crate::stream::Retry::soon(words, None)
                    }
                    .into());
                }
                // Its other calls (two at once per account) end in moments.
                if code == Some("busy") {
                    return Err(crate::stream::Retry {
                        after: Some(after.unwrap_or(Duration::from_secs(10))),
                        tries: 18,
                        ..crate::stream::Retry::soon(words, None)
                    }
                    .into());
                }
                if (500..=599).contains(&status) {
                    return Err(crate::stream::Retry::soon(words, after).into());
                }
                bail!("{words}");
            }
            let msg = v
                .pointer("/error/message")
                .or_else(|| v.get("error"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| t.chars().take(300).collect());
            let words = plain_error(&who, status, &msg);
            if status == 429 || (500..=599).contains(&status) {
                return Err(crate::stream::Retry::soon(words, after).into());
            }
            bail!("{words}");
        }
        let mut text = String::new();
        // (id, name, arguments) per tool call index.
        let mut calls: Vec<(String, String, String)> = vec![];
        let mut finish = String::new();
        let mut usage = Value::Null;
        let mut written = 0usize;
        // Whether any event came, and whether the stream said it was done.
        let (mut events, mut done) = (false, false);
        let mut refused = false;
        loop {
            let line = match answer.line(stopped)? {
                Ok(l) => l,
                Err(crate::stream::End::Done) => break,
                Err(crate::stream::End::Cut { silent: true }) => {
                    let words = crate::stream::cut_words(true, self.idle);
                    return Err(crate::stream::Retry::silent(words).spent(guess()).into());
                }
                Err(crate::stream::End::Cut { silent: false }) => {
                    let words = crate::stream::cut_words(false, self.idle);
                    return Err(crate::stream::Retry::cut(words).spent(guess()).into());
                }
            };
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data == "[DONE]" {
                done = true;
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            events = true;
            if let Some(e) = v.get("error") {
                let m = e.get("message").and_then(Value::as_str).unwrap_or("error");
                return Err(
                    crate::stream::Retry::cut(format!("The model stopped: {m}."))
                        .spent(guess())
                        .into(),
                );
            }
            if v.get("usage").is_some_and(|u| !u.is_null()) {
                usage = v["usage"].clone();
            }
            let Some(c) = v.pointer("/choices/0") else {
                continue;
            };
            if let Some(r) = c.get("finish_reason").and_then(Value::as_str) {
                finish = r.to_string();
                done = true;
            }
            let d = c.get("delta").cloned().unwrap_or(Value::Null);
            // OpenAI's way of declining: words in `refusal`, not `content`.
            if d.get("refusal")
                .and_then(Value::as_str)
                .is_some_and(|r| !r.is_empty())
            {
                refused = true;
            }
            for k in ["reasoning_content", "reasoning"] {
                if let Some(t) = d.get(k).and_then(Value::as_str) {
                    if !t.is_empty() {
                        on(Ev::Thinking(t))?;
                    }
                }
            }
            if let Some(t) = d.get("content").and_then(Value::as_str) {
                if !t.is_empty() {
                    text.push_str(t);
                    written += t.len();
                    on(Ev::Text(t))?;
                }
            }
            for tc in d
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let i = tc
                    .get("index")
                    .and_then(Value::as_u64)
                    .unwrap_or(calls.len() as u64);
                // From the server: a huge index must not grow the list without end.
                let Ok(i) = usize::try_from(i) else { continue };
                if i >= MAX_TOOL_CALLS {
                    continue;
                }
                while calls.len() <= i {
                    calls.push(Default::default());
                }
                if let Some(id) = tc.get("id").and_then(Value::as_str) {
                    calls[i].0 = id.to_string();
                }
                if let Some(n) = tc.pointer("/function/name").and_then(Value::as_str) {
                    if !n.is_empty() && calls[i].1.is_empty() {
                        calls[i].1 = n.to_string();
                        on(Ev::Tool(n))?;
                    }
                }
                if let Some(a) = tc.pointer("/function/arguments").and_then(Value::as_str) {
                    calls[i].2.push_str(a);
                    written += a.len();
                    let s = &calls[i].2;
                    let head = &s[..s.char_indices().nth(400).map(|(k, _)| k).unwrap_or(s.len())];
                    on(Ev::Writing(written, head))?;
                }
            }
        }
        // No usage means no way to count the cost: stop rather than count it
        // as free. Said by what went wrong.
        if usage.get("prompt_tokens").and_then(Value::as_u64).is_none() {
            if !events {
                bail!("{who} sent something OpenVaffel can't read, not the model's answer. Try again, or choose another model.");
            }
            if !done {
                let words = crate::stream::cut_words(false, self.idle);
                return Err(crate::stream::Retry::cut(words).spent(guess()).into());
            }
            bail!("{who} didn't say how much the answer cost, so OpenVaffel stopped rather than count it as free.");
        }
        let mut content = vec![];
        if !text.trim().is_empty() {
            content.push(json!({ "type": "text", "text": text }));
        }
        for (n, (id, name, args)) in calls.into_iter().enumerate() {
            let input = if args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&args)
                    .unwrap_or_else(|_| json!({ "__invalid_json": true }))
            };
            let id = if id.is_empty() {
                format!("call_{n}")
            } else {
                id
            };
            content.push(json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
        }
        let has_tools = content.iter().any(|b| b["type"] == "tool_use");
        let stop_reason = match finish.as_str() {
            // The provider's filter, or the model, declined.
            "content_filter" => "refusal",
            _ if refused && !has_tools => "refusal",
            "length" => "max_tokens",
            _ if has_tools => "tool_use",
            _ => "end_turn",
        }
        .to_string();
        let cached = usage
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let prompt = usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut counted = json!({
            "input_tokens": prompt.saturating_sub(cached),
            "cache_read_input_tokens": cached,
            "output_tokens": usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
        });
        // What the call cost, in dollars, when the server says (OpenRouter,
        // and OpenVaffel's model if its provider reports it).
        if let Some(c) = usage.get("cost").filter(|c| c.is_number()) {
            counted["cost"] = c.clone();
        }
        // What the call cost in credits, from OpenVaffel's own model only.
        if let Some(c) = self.is_account().then(|| credits_of(&usage)).flatten() {
            counted["openvaffel_credits"] = json!(c);
        }
        let usage = counted;
        Ok(Turn {
            content,
            stop_reason,
            usage,
        })
    }
}

/// A Messages-API request as a chat-completions request.
pub fn to_chat(body: &Value, vision: bool) -> Value {
    let mut msgs = vec![];
    let system: String = match body.get("system") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    };
    if !system.is_empty() {
        msgs.push(json!({ "role": "system", "content": system }));
    }
    for m in body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
        let blocks: Vec<Value> = match m.get("content") {
            Some(Value::String(s)) => vec![json!({ "type": "text", "text": s })],
            Some(Value::Array(a)) => a.clone(),
            _ => vec![],
        };
        if role == "assistant" {
            let text: String = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let calls: Vec<Value> = blocks
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .map(|b| json!({ "id": b["id"], "type": "function", "function": { "name": b["name"], "arguments": b["input"].to_string() } }))
                .collect();
            let mut a = json!({ "role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) } });
            if !calls.is_empty() {
                a["tool_calls"] = json!(calls);
            }
            msgs.push(a);
            continue;
        }
        // A user turn: tool results become tool messages; their images, and
        // any plain text, follow in one user message.
        let mut after: Vec<Value> = vec![];
        for b in &blocks {
            match b["type"].as_str() {
                Some("tool_result") => {
                    let parts: Vec<Value> = match &b["content"] {
                        Value::String(s) => vec![json!({ "type": "text", "text": s })],
                        Value::Array(a) => a.clone(),
                        _ => vec![],
                    };
                    let mut t: String = parts
                        .iter()
                        .filter(|p| p["type"] == "text")
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if b.get("is_error").and_then(Value::as_bool) == Some(true) {
                        t = format!("Error: {t}");
                    }
                    let imgs: Vec<&Value> = parts.iter().filter(|p| p["type"] == "image").collect();
                    if !imgs.is_empty() {
                        if vision {
                            after.push(json!({ "type": "text", "text": "The screenshot from that check:" }));
                            for p in imgs {
                                let url = format!(
                                    "data:{};base64,{}",
                                    p["source"]["media_type"].as_str().unwrap_or("image/png"),
                                    p["source"]["data"].as_str().unwrap_or("")
                                );
                                after.push(
                                    json!({ "type": "image_url", "image_url": { "url": url } }),
                                );
                            }
                        } else {
                            t.push_str("\n(A screenshot was taken, but this model can't see images. Verify with the script's return value instead.)");
                        }
                    }
                    msgs.push(json!({ "role": "tool", "tool_call_id": b["tool_use_id"], "content": if t.is_empty() { "Done.".to_string() } else { t } }));
                }
                Some("text") => after.push(json!({ "type": "text", "text": b["text"] })),
                Some("image") if vision => {
                    let url = format!(
                        "data:{};base64,{}",
                        b["source"]["media_type"].as_str().unwrap_or("image/png"),
                        b["source"]["data"].as_str().unwrap_or("")
                    );
                    after.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                }
                _ => {}
            }
        }
        if !after.is_empty() {
            let only_text = after.iter().all(|p| p["type"] == "text");
            let content = if only_text {
                json!(after
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"))
            } else {
                json!(after)
            };
            msgs.push(json!({ "role": "user", "content": content }));
        }
    }
    let tools: Vec<Value> = body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|t| json!({ "type": "function", "function": { "name": t["name"], "description": t["description"], "parameters": t["input_schema"] } }))
        .collect();
    json!({
        "model": body["model"],
        "messages": msgs,
        "tools": tools,
        "tool_choice": "auto",
        "stream": true,
        "stream_options": { "include_usage": true },
        "max_tokens": 32000,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_models_through_a_local_server_are_not_local() {
        let local =
            |m: &str| Oai::new("http://localhost:11434/v1".into(), String::new(), m).is_local();
        assert!(local("qwen3:14b"));
        assert!(local("llama3"));
        assert!(!local("gpt-oss:120b-cloud"));
        assert!(!local("kimi-k2:cloud"));
        assert!(!Oai::new(
            "https://openrouter.ai/api/v1".into(),
            String::new(),
            "qwen3:14b"
        )
        .is_local());
    }

    #[test]
    fn a_calls_credits_are_read_from_openvaffels_model_only() {
        // The pure read: a number 0 or more, else none.
        assert_eq!(
            credits_of(&json!({ "openvaffel_credits": 0.437 })),
            Some(0.437)
        );
        assert_eq!(credits_of(&json!({ "openvaffel_credits": 0 })), Some(0.0));
        for odd in [
            json!({}),
            json!({ "openvaffel_credits": null }),
            json!({ "openvaffel_credits": "0.4" }),
            json!({ "openvaffel_credits": -1 }),
            Value::Null,
        ] {
            assert_eq!(credits_of(&odd), None, "{odd}");
        }

        use crate::account::test_server::serve;
        let with = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"openvaffel_credits\":0.437}}\n\n",
            "data: [DONE]\n\n"
        );
        let without = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        let (base, _seen) = serve(vec![
            (200, "text/event-stream", with.into()),
            (200, "text/event-stream", without.into()),
            (200, "text/event-stream", with.into()),
        ]);
        let body =
            json!({ "model": "openvaffel", "messages": [{ "role": "user", "content": "hi" }] });
        let ours = Oai::for_account(format!("{base}/v1"), "ab".repeat(32), "openvaffel", "b");
        let t = ours.turn(body.clone(), &mut |_| Ok(())).unwrap();
        assert_eq!(t.usage["openvaffel_credits"], json!(0.437));
        // A server from before credits: no count, never "0".
        let t = ours.turn(body.clone(), &mut |_| Ok(())).unwrap();
        assert!(t.usage.get("openvaffel_credits").is_none());
        // Some other server saying it doesn't make it OpenVaffel's.
        let mine = Oai::new(format!("{base}/v1"), "key".into(), "m");
        let t = mine.turn(body, &mut |_| Ok(())).unwrap();
        assert!(t.usage.get("openvaffel_credits").is_none());
    }

    #[test]
    fn openvaffels_model_gets_each_builds_id_and_its_refusals_in_words() {
        use crate::account::test_server::serve;
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"cost\":0.001}}\n\n",
            "data: [DONE]\n\n"
        );
        let refused = json!({ "error": { "code": "free_cap", "message": "x" } }).to_string();
        let (base, seen) = serve(vec![
            (200, "text/event-stream", sse.into()),
            (200, "text/event-stream", sse.into()),
            (200, "text/event-stream", sse.into()),
            (402, "application/json", refused),
        ]);
        let body =
            json!({ "model": "openvaffel", "messages": [{ "role": "user", "content": "hi" }] });
        let session = "ab".repeat(32);
        let ours = Oai::for_account(
            format!("{base}/v1"),
            session.clone(),
            "openvaffel",
            "build-1",
        );
        // A local test server is still not "on this computer" for the checks.
        assert!(ours.is_account() && !ours.is_local());
        for _ in 0..2 {
            let t = ours.turn(body.clone(), &mut |_| Ok(())).unwrap();
            assert_eq!(t.usage["cost"], json!(0.001));
            let r = seen.recv().unwrap();
            assert_eq!(r.path, "/v1/chat/completions");
            // Every call of the build carries the same id.
            assert_eq!(r.header("openvaffel-build"), Some("build-1"));
            assert_eq!(
                r.header("authorization"),
                Some(format!("Bearer {session}").as_str())
            );
        }
        // Your own provider never gets it.
        let mine = Oai::new(format!("{base}/v1"), "key".into(), "m");
        assert!(!mine.is_account());
        mine.turn(body.clone(), &mut |_| Ok(())).unwrap();
        assert_eq!(seen.recv().unwrap().header("openvaffel-build"), None);
        // A refusal in OpenVaffel's words, not the provider's.
        let e = ours.turn(body, &mut |_| Ok(())).err().unwrap().to_string();
        assert_eq!(
            e,
            "Free use is at today's limit for everyone. Get Pro, or use your own key."
        );
    }

    #[test]
    fn a_reply_that_goes_wrong_is_said_by_what_went_wrong() {
        use crate::account::test_server::serve;
        let part = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        let end =
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let usage =
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n";
        let filtered =
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\n";
        let (base, _seen) = serve(vec![
            // Cut off: no end, no usage.
            (200, "text/event-stream", part.into()),
            // Not a stream at all.
            (200, "text/html", "<html>gateway says hi</html>".into()),
            // Whole, but without usage.
            (200, "text/event-stream", format!("{part}{end}")),
            // The provider's filter stopped it.
            (
                200,
                "text/event-stream",
                format!("{filtered}{usage}data: [DONE]\n\n"),
            ),
            // Busy for a moment, and a refusal that won't pass.
            (429, "application/json", "{}".into()),
            (401, "application/json", "{}".into()),
        ]);
        let o = Oai::new(format!("{base}/v1"), "k".into(), "m");
        let body = json!({ "model": "m", "messages": [{ "role": "user", "content": "hi" }] });
        let words = || o.turn(body.clone(), &mut |_| Ok(())).err().unwrap();
        // Cut off part way: asked again (nothing of it was used).
        let cut = words();
        assert!(cut
            .to_string()
            .starts_with("The connection to the model dropped"));
        assert_eq!(
            cut.downcast_ref::<crate::stream::Retry>().map(|r| r.tries),
            Some(2)
        );
        // Billed even so: a guess from what was sent.
        let used = &cut.downcast_ref::<crate::stream::Retry>().unwrap().usage;
        assert_eq!(used["estimated"], true);
        assert!(used["input_tokens"].as_u64().unwrap() > 0);
        assert!(words().to_string().contains("can't read"));
        assert!(words()
            .to_string()
            .contains("didn't say how much the answer cost"));
        let t = o.turn(body.clone(), &mut |_| Ok(())).unwrap();
        assert_eq!(t.stop_reason, "refusal");
        let busy = o.turn(body.clone(), &mut |_| Ok(())).err().unwrap();
        assert!(busy.downcast_ref::<crate::stream::Retry>().is_some());
        let key = o.turn(body.clone(), &mut |_| Ok(())).err().unwrap();
        assert!(key.downcast_ref::<crate::stream::Retry>().is_none());
    }

    #[test]
    fn openvaffels_server_busy_is_waited_out_and_its_limits_are_not() {
        use crate::account::test_server::serve;
        let busy = json!({ "error": { "code": "busy", "message": "Still answering your other requests." } });
        let spent = json!({ "error": { "code": "build_limit", "message": "x" } });
        let (base, _seen) = serve(vec![
            (429, "application/json", busy.to_string()),
            (402, "application/json", spent.to_string()),
        ]);
        let o = Oai::for_account(format!("{base}/v1"), "s".into(), "openvaffel", "b");
        let body = json!({ "model": "openvaffel", "messages": [] });
        let e = o.turn(body.clone(), &mut |_| Ok(())).err().unwrap();
        let r = e.downcast_ref::<crate::stream::Retry>().unwrap();
        assert!(r.tries >= 10 && r.after.is_some());
        let e = o.turn(body, &mut |_| Ok(())).err().unwrap();
        assert!(e.downcast_ref::<crate::stream::Retry>().is_none());
    }

    #[test]
    fn too_many_pro_builds_at_once_is_said_plainly_and_waited_out() {
        use crate::account::test_server::serve;
        let busy = json!({ "error": { "code": "pro_busy", "message": "x\ny" } });
        let (base, _seen) = serve(vec![(429, "application/json", busy.to_string())]);
        let o = Oai::for_account(format!("{base}/v1"), "s".into(), "openvaffel", "b");
        let body = json!({ "model": "openvaffel", "messages": [] });
        let e = o.turn(body, &mut |_| Ok(())).err().unwrap();
        let r = e.downcast_ref::<crate::stream::Retry>().unwrap();
        assert_eq!(
            r.words,
            "Too many builds at once. Try again in a few minutes."
        );
        assert!(r.tries >= 10 && r.after >= Some(Duration::from_secs(30)));
        assert!(r.usage.is_null());
    }

    #[test]
    fn local_base_needs_the_exact_host() {
        for yes in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:1234",
            "http://localhost",
            "https://LOCALHOST/v1?x=1",
            "http://[::1]:8080/v1",
        ] {
            assert!(local_base(yes), "{yes}");
        }
        for no in [
            "http://localhost.example.com",
            "http://127.0.0.1.nip.io",
            "http://127.0.0.1@evil.com",
            "http://localhost@evil.com/v1",
            "http://user@localhost:1234",
            "https://gw/x?u=://localhost",
            "https://gw/x#://127.0.0.1",
            "http://localhost.:1234",
            "http://localhost:12ab",
            "http://localhost:",
            "http://localhost\\@evil.com",
            "ftp://localhost",
            "localhost:1234",
            "http://[::1].evil.com",
        ] {
            assert!(!local_base(no), "{no}");
        }
    }

    #[test]
    fn converts_a_tool_round_trip() {
        let body = json!({
            "model": "m", "system": [{ "type": "text", "text": "S" }],
            "tools": [{ "name": "view", "description": "d", "input_schema": { "type": "object" } }],
            "messages": [
                { "role": "user", "content": [{ "type": "text", "text": "make it" }] },
                { "role": "assistant", "content": [{ "type": "thinking", "thinking": "x", "signature": "s" }, { "type": "text", "text": "ok" },
                    { "type": "tool_use", "id": "c1", "name": "view", "input": { "path": "a" } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "c1", "content": [{ "type": "text", "text": "R" },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } }] },
                    { "type": "text", "text": "a note" }] }
            ]
        });
        let c = to_chat(&body, true);
        let m = c["messages"].as_array().unwrap();
        assert_eq!(m[0]["role"], "system");
        assert_eq!(
            m[2]["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"a\"}"
        );
        assert_eq!(m[3]["role"], "tool");
        assert_eq!(m[3]["content"], "R");
        assert_eq!(m[4]["role"], "user");
        assert!(m[4]["content"].to_string().contains("image_url"));
        let blind = to_chat(&body, false);
        assert!(blind["messages"][3]["content"]
            .as_str()
            .unwrap()
            .contains("can't see images"));
        assert_eq!(blind["messages"][4]["content"], "a note");
        assert_eq!(c["tools"][0]["function"]["parameters"]["type"], "object");
    }
}
