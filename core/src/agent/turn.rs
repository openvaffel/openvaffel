use super::*;

// ---- The loop -----------------------------------------------------------------

/// Builds (or changes) the app in `ws` until the model calls finish.
/// `job` names the ledger line (one per app).
pub fn run(
    ws: &Path,
    state_dir: &Path,
    request: &str,
    job: &str,
    ev: &make::Events,
) -> Result<Finished> {
    let new_app = !ws.join("app/index.html").exists();
    run_shown(ws, state_dir, request, request, job, new_app, ev)
}

/// `run`, with `shown` as what the person asked, in the conversation, when
/// the model is told more than that (carrying on after a stop). `new_app`:
/// it makes a new app (carried on after a stop or not), not a change to a
/// finished one, whatever files it has already written.
pub fn run_shown(
    ws: &Path,
    state_dir: &Path,
    request: &str,
    shown: &str,
    job: &str,
    new_app: bool,
    ev: &make::Events,
) -> Result<Finished> {
    let live = Live::new(state_dir, shown, if new_app { "new" } else { "change" });
    // Which model really builds it, shown in the column.
    live.set("model", json!(model()));
    let r = run_live(ws, request, job, new_app, ev, &live);
    match &r {
        Ok(f) => {
            let st = live
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let started = st["started"].as_u64().unwrap_or(now());
            live.set("phase", json!("done"));
            live.set("summary", json!(f.summary));
            live.set("unfinished", json!(f.unfinished));
            live.set("name", json!(f.name));
            live.set(
                "minutes",
                json!((now().saturating_sub(started) as f64 / 60.0)
                    .round()
                    .max(1.0)),
            );
            let parts = st["plan"]["parts"].as_array().map(|a| a.len()).unwrap_or(0);
            live.set_now("part", json!(parts + 1));
            // The app's story: each request and what came of it.
            let entry = json!({ "kind": st["kind"], "request": shown, "summary": f.summary, "name": f.name, "t": now(),
                                "minutes": live.get("minutes"), "steps": st["step"], "usd": live.get("usd"),
                                "credits": live.get("credits"), "notes": st["notes"] });
            use std::io::Write;
            if let Ok(mut o) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(state_dir.join("story.jsonl"))
            {
                let _ = writeln!(o, "{entry}");
            }
        }
        Err(e) => {
            let stopped = e.to_string().starts_with("Stopped");
            live.set("error", json!(e.to_string()));
            live.set("limit", json!(e.downcast_ref::<LimitReached>().is_some()));
            live.set_now("phase", json!(if stopped { "stopped" } else { "failed" }));
        }
    }
    r
}

/// Claude, or an open model through an OpenAI-compatible endpoint
/// (OPENVAFFEL_AGENT_BASE, default the Hugging Face router; the key named by
/// OPENVAFFEL_AGENT_KEY in the Keychain, default "huggingface").
pub(super) enum Backend {
    Claude(Claude),
    Open(crate::oai::Oai),
}

impl Backend {
    /// A model running on this Mac: its price is zero.
    fn is_free(&self) -> bool {
        matches!(self, Backend::Open(o) if o.price == (0.0, 0.0))
    }

    /// Whether what the builder sends stays on this Mac.
    fn is_local(&self) -> bool {
        matches!(self, Backend::Open(o) if o.is_local())
    }

    /// OpenVaffel's own model: its server meters what it costs.
    fn is_account(&self) -> bool {
        matches!(self, Backend::Open(o) if o.is_account())
    }

    /// The backend for model `m`, for the build `build` (`account::new_build_id`).
    fn for_model(m: &str, build: &str) -> Result<Self> {
        if m.starts_with("claude-") {
            let key = crate::model::key_for("anthropic", "ANTHROPIC_API_KEY").ok_or_else(|| {
                anyhow!("No Anthropic key yet. Choose a model in OpenVaffel first.")
            })?;
            return Ok(Backend::Claude(Claude::new(key)));
        }
        // Scripts may point anywhere; otherwise the provider the person chose.
        if let Ok(base) = openvaffel_platform::names::var("AGENT_BASE") {
            let name = openvaffel_platform::names::var("AGENT_KEY")
                .unwrap_or_else(|_| "huggingface".into());
            let key = keys::get(&name).ok_or_else(|| anyhow!("no {name} key in the Keychain"))?;
            return Ok(Backend::Open(crate::oai::Oai::new(base, key, m)));
        }
        let id = crate::model::settings().provider;
        if id == crate::account::PROVIDER {
            use crate::account::Vault;
            let session = crate::account::Keychain
                .get()
                .ok_or_else(|| anyhow!(crate::account::SIGNED_OUT))?;
            let base = crate::account::Server::current()?.model_base();
            return Ok(Backend::Open(crate::oai::Oai::for_account(
                base, session, m, build,
            )));
        }
        let p = crate::model::providers()?
            .get(&id)
            .cloned()
            .ok_or_else(|| anyhow!("no provider called {id}"))?;
        let key = match &p.key_env {
            Some(var) => crate::model::key_for(&id, var).ok_or_else(|| {
                anyhow!("No {} key yet. Choose a model in OpenVaffel first.", p.name)
            })?,
            None => String::new(),
        };
        Ok(Backend::Open(crate::oai::Oai::new(
            p.base_url.clone(),
            key,
            m,
        )))
    }
    fn turn(
        &self,
        body: &Value,
        on: &mut dyn FnMut(Ev) -> Result<()>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<claude::Turn> {
        match self {
            Backend::Claude(c) => c.turn_until(body, on, stopped),
            Backend::Open(o) => o.turn_until(body, on, stopped),
        }
    }
    fn cost(&self, m: &str, u: &Value) -> f64 {
        match self {
            Backend::Claude(_) => claude::cost(m, u),
            // Not the person's money: its server meters the account's
            // budget. Any cost it reports stays in the usage, for the record.
            Backend::Open(o) if o.is_account() => 0.0,
            Backend::Open(o) => {
                let _ = m;
                crate::oai::cost(o.price, u)
            }
        }
    }
}

pub(super) fn run_live(
    ws: &Path,
    request: &str,
    job: &str,
    new_app: bool,
    ev: &make::Events,
    live: &Live,
) -> Result<Finished> {
    let (cap, build_cap) = limits();
    let client = Backend::for_model(&model(), &crate::account::new_build_id())?;
    // A model on this Mac costs nothing, so no limit applies to it. Nor to
    // OpenVaffel's model: its server meters the account's budget, and none
    // of it counts towards the person's own limits.
    let free = client.is_free() || client.is_account();
    // Whether what the checks show goes to a model on this computer, and so
    // whether they may show the app's saved data (`check::shows_real_data`).
    let local = client.is_local();
    let hidden = ws.join("data/store.json").exists() && !crate::check::shows_real_data(ws, local);
    std::fs::create_dir_all(ws.join("app"))?;
    let log_path = ws.join("agent.jsonl");
    let log = |v: &Value| {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let _ = writeln!(f, "{v}");
        }
    };
    let existing = ws.join("app/index.html").exists();
    let first = if new_app && existing {
        format!("You started building this app before and stopped (use `list` and `view` to see what is there).\n\n{request}")
    } else if existing {
        format!("This app already exists (use `list` and `view` to see it). The person asks for this change:\n\n{request}\n\nMake the change carefully, keep everything else working and keep the person's saved data (same store keys). Check it, then call finish (keep the name unless the person asked otherwise).{}", if hidden { "\n\nThe saved data in your checks is a stand-in: the same keys and shape as the person's, with made-up values (their real data stays on their computer). Don't change how data is stored to suit it." } else { "" })
    } else {
        format!("The person describes the app they want:\n\n{request}")
    };
    let mut messages: Vec<Value> =
        vec![json!({ "role": "user", "content": [{ "type": "text", "text": first }] })];
    log(&json!({ "request": request, "model": model() }));
    let mut finished: Option<Finished> = None;
    // What this build has spent: each build (a new app, or one change) has
    // the safety limit to itself, checked before every call.
    let mut run_spent = 0.0;
    // Turns in a row with words but no tool call.
    let mut talked = 0usize;
    let stopped = || (ev.stopped)() || live.stopped();
    let mut usd = 0.0;
    // What this build cost in credits, on OpenVaffel's model: None until a
    // call says (a server from before credits never does).
    let mut credits: Option<f64> = None;
    // Progress: the last failing call and how often it repeated, and steps
    // since a file last changed.
    let (mut last_fail, mut same_fail, mut idle) = (String::new(), 0usize, 0usize);
    let mut think = super::live::ThinkClock::default();
    for turn in 1..=MAX_TURNS {
        if stopped() {
            bail!("Stopped.");
        }
        live.set_now("step", json!(turn));
        let month = spent_this_month();
        if !free && month >= cap {
            return Err(LimitReached::month(month, cap).into());
        }
        if !free && run_spent >= build_cap {
            return Err(LimitReached::build(build_cap).into());
        }
        // The whole conversation goes with every call: old file bodies and
        // pictures are cut down once it grows large, and a build whose
        // conversation is still too large to send stops.
        if serde_json::to_string(&messages).map_or(0, |t| t.len()) > HISTORY_SOFT {
            compact(&mut messages);
            if text_size(&json!(messages)) > HISTORY_HARD {
                bail!("This build's conversation grew too large to send to the model. Continue starts afresh from what it has made so far.");
            }
        }
        let mut tools = tool_schemas();
        // Big file contents stream as they're written, not in one burst at the end.
        for t in tools.as_array_mut().into_iter().flatten() {
            t["eager_input_streaming"] = json!(true);
        }
        let body = json!({
            "model": model(),
            "max_tokens": 64000,
            "thinking": { "type": "adaptive", "display": "summarized" },
            "output_config": { "effort": "high" },
            "cache_control": { "type": "ephemeral" },
            "system": [{ "type": "text", "text": builder_prompt(), "cache_control": { "type": "ephemeral" } }],
            "tools": tools,
            "messages": messages,
        });
        let mut thought = String::new();
        let mut last_say = std::time::Instant::now() - std::time::Duration::from_secs(5);
        let doing_re = &*DOING_RE;
        let mut said = String::new();
        let mut tries = 0;
        let t = loop {
            let got = client.turn(
                &body,
                &mut |e| {
                    let at = std::time::Instant::now();
                    match e {
                        Ev::Thinking(_) => think.thinking(at),
                        _ => think.other(at),
                    }
                    match e {
                        Ev::Thinking(t) => {
                            thought.push_str(t);
                            let tail: String = thought
                                .chars()
                                .rev()
                                .take(1500)
                                .collect::<String>()
                                .chars()
                                .rev()
                                .collect();
                            (ev.thought)(
                                &tail
                                    .chars()
                                    .rev()
                                    .take(400)
                                    .collect::<String>()
                                    .chars()
                                    .rev()
                                    .collect::<String>(),
                            );
                            live.set("think_ms", json!(think.ms(at)));
                            live.set("thinking", json!(tail));
                        }
                        Ev::Text(t) => {
                            said.push_str(t);
                            live.set("said", json!(said));
                        }
                        Ev::Tool(n) => {
                            (ev.say)(&format!("Step {turn}: {n}"));
                            live.set_now("tool", json!(n));
                            live.set("kb", json!(0));
                        }
                        Ev::Writing(n, head) => {
                            if let Some(c) = doing_re.captures(head) {
                                live.set("doing", json!(c[1].replace("\\\"", "\"")));
                            }
                            live.set("kb", json!(n / 1024));
                            if last_say.elapsed().as_millis() > 1500 {
                                (ev.say)(&format!("Step {turn}: writing… {} KB", n / 1024));
                                last_say = std::time::Instant::now();
                            }
                        }
                    }
                    if stopped() {
                        bail!("Stopped.");
                    }
                    Ok(())
                },
                &stopped,
            );
            // A try cut off part way was billed even so: it counts, whether
            // or not it goes again.
            if let Some((dollars, usage)) = got
                .as_ref()
                .err()
                .and_then(|e| cut_cost(&client, &model(), e))
            {
                add_spend(job, dollars, usage)?;
                run_spent += dollars;
                usd += dollars;
            }
            // A call refused for a moment (busy, rate-limited, no connection)
            // goes again, the same request, after a wait. Nothing of it was
            // shown yet.
            let retry = match &got {
                Err(e) => e.downcast_ref::<crate::stream::Retry>(),
                Ok(_) => None,
            };
            let Some(r) = retry.filter(|r| tries < r.tries) else {
                break got?;
            };
            // The limits hold for the next try as for any call.
            if !free && spent_this_month() >= cap {
                return Err(LimitReached::month(spent_this_month(), cap).into());
            }
            if !free && run_spent >= build_cap {
                return Err(LimitReached::build(build_cap).into());
            }
            tries += 1;
            // A reply cut off part way is asked again from the start: what
            // it showed so far goes.
            said.clear();
            thought.clear();
            live.set("said", json!(""));
            let wait = r
                .after
                .unwrap_or(std::time::Duration::from_secs(2 << tries.min(4)))
                .min(std::time::Duration::from_secs(60));
            // What happened, without the advice to try again: it does.
            let what = r
                .words
                .split_inclusive(". ")
                .next()
                .unwrap_or(&r.words)
                .trim();
            (ev.say)(&format!(
                "Step {turn}: {what} Trying again in {} s.",
                wait.as_secs()
            ));
            live.set_now("waiting", json!(r.words));
            log(&json!({ "retry": r.words, "turn": turn, "wait_s": wait.as_secs() }));
            let until = std::time::Instant::now() + wait;
            while std::time::Instant::now() < until {
                if stopped() {
                    bail!("Stopped.");
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            live.set("waiting", Value::Null);
        };
        let at = std::time::Instant::now();
        think.other(at);
        live.set("think_ms", json!(think.ms(at)));
        live.ack_notes(&said);
        let dollars = client.cost(&model(), &t.usage);
        add_spend(job, dollars, &t.usage)?;
        run_spent += dollars;
        usd += dollars;
        // OpenVaffel's model costs the person no money here, no "$0.00":
        // credits, when its server counts them.
        if client.is_account() {
            if let Some(c) = add_credits(&mut credits, &t.usage) {
                live.set("credits", json!(c));
            }
            (ev.say)(&format!("Step {turn} done"));
        } else {
            live.set("usd", json!((usd * 100.0).round() / 100.0));
            (ev.say)(&format!(
                "Step {turn} done · this build ${run_spent:.2} · this month ${:.2}",
                spent_this_month()
            ));
        }
        log(
            &json!({ "turn": turn, "stop": t.stop_reason, "usd": dollars, "usage": t.usage,
                     "content": t.content.iter().map(|b| { let mut b = cut_strings(b, LOGGED); if b.get("signature").is_some() { b["signature"] = json!("…"); } b }).collect::<Vec<_>>() }),
        );
        match t.stop_reason.as_str() {
            "refusal" => bail!("The model declined this request. Try asking in other words, or choose another model."),
            "pause_turn" => {
                messages.push(json!({ "role": "assistant", "content": t.content }));
                continue;
            }
            _ => {}
        }
        let calls: Vec<Value> = t
            .content
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            .cloned()
            .collect();
        messages.push(json!({ "role": "assistant", "content": t.content }));
        if calls.is_empty() {
            if finished.is_some() {
                break;
            }
            // Words without building (a refusal in words, chat, answers cut
            // off at the output limit) don't get 200 more turns.
            talked += 1;
            idle += 1;
            if talked >= TALK_STOP {
                let why = if t.stop_reason == "max_tokens" {
                    "The model's answers kept getting cut off at its output limit."
                } else {
                    "The model kept answering in words instead of building."
                };
                log(&json!({ "stuck": why, "turn": turn }));
                return keep_what_was_made(ws, new_app, why);
            }
            if t.stop_reason == "max_tokens" {
                messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": "You reached the output limit. Continue, in smaller pieces." }] }));
            } else {
                messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": "Continue working with the tools until the app is done, then call finish." }] }));
            }
            continue;
        }
        talked = 0;
        let mut results = vec![];
        let mut changed = false;
        for c in &calls {
            let id = c.get("id").cloned().unwrap_or(Value::Null);
            let name = c.get("name").and_then(Value::as_str).unwrap_or("");
            let input = c.get("input").cloned().unwrap_or(json!({}));
            let r = run_tool(ws, name, &input, &mut finished, ev, live, local);
            if r.is_ok() && matches!(name, "create" | "replace" | "insert") {
                changed = true;
                let part = input
                    .get("part")
                    .and_then(Value::as_u64)
                    .or(live.get("part").as_u64())
                    .unwrap_or(0);
                live.note_step(
                    part,
                    input.get("doing").and_then(Value::as_str),
                    input.get("path").and_then(Value::as_str),
                );
                live.bump("files_seq");
                live.flush(true);
            }
            match r {
                Ok(content) => results
                    .push(json!({ "type": "tool_result", "tool_use_id": id, "content": content })),
                Err(e) => {
                    let key = format!("{name}{input}");
                    same_fail = if key == last_fail { same_fail + 1 } else { 1 };
                    last_fail = key;
                    log(&json!({ "tool_error": name, "message": e.to_string() }));
                    results.push(json!({ "type": "tool_result", "tool_use_id": id, "content": e.to_string(), "is_error": true }))
                }
            }
        }
        idle = if changed { 0 } else { idle + 1 };
        if changed {
            same_fail = 0;
        }
        if finished.is_none() {
            let stuck = if same_fail >= SAME_FAIL_STOP {
                Some("It kept repeating a step that didn't work.")
            } else if idle >= IDLE_STOP {
                Some("It went a long time without changing anything.")
            } else {
                None
            };
            if let Some(why) = stuck {
                log(&json!({ "stuck": why, "turn": turn }));
                return keep_what_was_made(ws, new_app, why);
            }
            if same_fail == SAME_FAIL_NUDGE {
                results.push(json!({ "type": "text", "text": "You have sent the same call several times and it failed each time. Don't send it again: view the file to see what is really there, or take another approach." }));
            }
            if idle == IDLE_NUDGE {
                results.push(json!({ "type": "text", "text": format!("{IDLE_NUDGE} steps without changing a file. If the app works, call finish now; otherwise fix the one thing that is broken.") }));
            }
        }
        if turn == MAX_TURNS - WRAP_UP && finished.is_none() {
            let icon = if ws.join("icon.svg").exists() {
                ""
            } else {
                " Create icon.svg first;"
            };
            results.push(json!({ "type": "text", "text": format!("You have {WRAP_UP} steps left.{icon} Stop polishing: fix only what is broken, then call finish.") }));
        }
        // Notes the person typed while it worked go in with the results. One
        // that came in as it finished reopens the build, so none goes unread.
        let fresh = live.new_notes();
        let first = live.get("notes").as_array().map_or(0, Vec::len) - fresh.len();
        if !fresh.is_empty() && turn < MAX_TURNS && finished.take().is_some() {
            results.push(json!({ "type": "text", "text": "Not finished yet: the person added a note just now. Handle it, then call finish again." }));
        }
        for (i, n) in fresh.iter().enumerate() {
            let k = first + i + 1;
            log(&json!({ "note": k, "turn": turn, "text": n }));
            results.push(json!({ "type": "text", "text": format!("Note {k} from the person: \"{n}\"\nStart your reply with one line on how you read it. Answer it in finish.") }));
        }
        messages.push(json!({ "role": "user", "content": results }));
        if finished.is_some() && t.stop_reason != "max_tokens" {
            // Let the model see "Done." only if it wants another turn; a
            // finish is final.
            break;
        }
    }
    match finished {
        Some(f) => Ok(f),
        None => keep_what_was_made(ws, new_app, "It reached the step limit before finishing."),
    }
}

/// How large (as JSON) the conversation may grow before old file bodies
/// and pictures in it are cut down (well before a model's context fills),
/// and how much text it may hold after that. OpenVaffel's server takes
/// requests up to 4 MiB.
const HISTORY_SOFT: usize = 600_000;
const HISTORY_HARD: usize = 3_500_000;
/// The longest text kept whole in agent.jsonl.
const LOGGED: usize = 4000;
/// The messages at the end that are always sent whole (the last two turns).
const KEPT_WHOLE: usize = 4;

/// Adds a call's credits (`oai::credits_of`) to the build's total, kept to
/// 3 decimals; the new total, or None when the call didn't say.
fn add_credits(total: &mut Option<f64>, usage: &Value) -> Option<f64> {
    let c = crate::oai::credits_of(usage)?;
    let t = ((total.unwrap_or(0.0) + c) * 1000.0).round() / 1000.0;
    *total = Some(t);
    Some(t)
}

/// What a call that didn't get through cost, and its usage, when it may
/// have cost anything (a reply cut off part way). Its usage is a guess, so
/// it carries no credits: a build's credits leave out tries cut off part way.
fn cut_cost<'a>(client: &Backend, m: &str, e: &'a anyhow::Error) -> Option<(f64, &'a Value)> {
    let r = e.downcast_ref::<crate::stream::Retry>()?;
    if r.usage.is_null() {
        return None;
    }
    Some((client.cost(m, &r.usage), &r.usage))
}

/// About how many bytes of text `v` holds, pictures left out: what a
/// model that sees no pictures is sent (OpenVaffel's server takes up to 4
/// MiB), and what any model's context fills with.
pub(super) fn text_size(v: &Value) -> usize {
    crate::stream::text_size(v)
}

/// `v` with every string longer than `max` cut, saying how long it was.
pub(super) fn cut_strings(v: &Value, max: usize) -> Value {
    match v {
        // Cut short enough that, with its note, it is within `max`: cutting
        // again leaves it as it is (and the history the model saw before).
        Value::String(t) if t.len() > max => {
            let mut end = max.saturating_sub(40);
            while !t.is_char_boundary(end) {
                end -= 1;
            }
            json!(format!("{}… ({} KB in all)", &t[..end], t.len() / 1024))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| cut_strings(x, max)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (k.clone(), cut_strings(x, max)))
                .collect(),
        ),
        _ => v.clone(),
    }
}

/// Cuts down what earlier turns sent and got back: the bodies of files
/// written, long tool results, and screenshots. The model can `view` any
/// file again. The last turns stay whole (but for a write too large to be
/// made), and thinking is never touched (Claude's carries a signature).
pub(super) fn compact(messages: &mut [Value]) {
    let old = messages.len().saturating_sub(KEPT_WHOLE);
    for (i, m) in messages.iter_mut().enumerate() {
        // A write too large to be made is never sent back whole, however new.
        let (written, results) = if i < old {
            (2000, true)
        } else {
            (MAX_WRITE, false)
        };
        let Some(blocks) = m.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    if let Some(input) = b.get_mut("input").and_then(Value::as_object_mut) {
                        for k in ["content", "new", "old", "text"] {
                            if let Some(t) = input.get(k).and_then(Value::as_str) {
                                if t.len() > written {
                                    let said = format!(
                                        "(written, {} KB; view the file to see it)",
                                        t.len() / 1024
                                    );
                                    input.insert(k.into(), json!(said));
                                }
                            }
                        }
                    }
                }
                Some("tool_result") if results => {
                    let c = b.get("content").cloned().unwrap_or(Value::Null);
                    b["content"] = match c {
                        Value::Array(parts) => Value::Array(
                            parts
                                .into_iter()
                                .map(|p| {
                                    if p.get("type").and_then(Value::as_str) == Some("image") {
                                        json!({ "type": "text", "text": "(a screenshot, no longer shown)" })
                                    } else {
                                        cut_strings(&p, 8000)
                                    }
                                })
                                .collect(),
                        ),
                        other => cut_strings(&other, 8000),
                    };
                }
                _ => {}
            }
        }
    }
}

/// The builder stopped without calling finish. A new app that has its page
/// is still offered, marked as unfinished, so the work isn't lost; a change
/// to an existing app is never applied half done.
pub(super) fn keep_what_was_made(ws: &Path, new_app: bool, why: &str) -> Result<Finished> {
    let page = std::fs::read_to_string(ws.join("app/index.html")).unwrap_or_default();
    if !new_app || page.trim().is_empty() {
        bail!("{why}");
    }
    // The page's own title is the best name it gave the app.
    let title = page
        .split_once("<title>")
        .and_then(|(_, t)| t.split_once("</title>"))
        .map(|(t, _)| t.trim().to_string())
        .filter(|t| !t.is_empty() && t.len() <= 40);
    Ok(Finished {
        name: title.unwrap_or_else(|| "New App".into()),
        summary: String::new(),
        unfinished: Some(why.to_string()),
    })
}

#[cfg(test)]
mod cost_tests {
    use super::Backend;
    use serde_json::json;

    #[test]
    fn openvaffels_model_costs_nothing_here_whatever_it_reports() {
        let u = json!({ "input_tokens": 1000, "output_tokens": 100, "cost": 0.5 });
        let ours = Backend::Open(crate::oai::Oai::for_account(
            "http://127.0.0.1:1/v1".into(),
            String::new(),
            "openvaffel",
            "b",
        ));
        assert!(ours.is_account() && !ours.is_local());
        assert_eq!(ours.cost("openvaffel", &u), 0.0);
        // Your own provider is still counted by its price.
        let mine = Backend::Open(crate::oai::Oai::new(
            "http://127.0.0.1:1/v1".into(),
            String::new(),
            "m",
        ));
        assert!(!mine.is_account());
    }

    #[test]
    fn a_cut_off_try_counts_and_a_refused_one_does_not() {
        use crate::stream::Retry;
        let mine = Backend::Open(crate::oai::Oai::new(
            "http://example.invalid/v1".into(),
            String::new(),
            "m",
        ));
        let (i, _) = match &mine {
            Backend::Open(o) => o.price,
            _ => unreachable!(),
        };
        let cut: anyhow::Error = Retry::cut("cut".into())
            .spent(json!({ "input_tokens": 100_000 }))
            .into();
        let (usd, usage) = super::cut_cost(&mine, "m", &cut).unwrap();
        assert!((usd - 0.1 * i).abs() < 1e-9, "{usd}");
        assert_eq!(usage["input_tokens"], 100_000);
        // Busy, or no connection: nothing was used.
        let busy: anyhow::Error = Retry::soon("busy".into(), None).into();
        assert!(super::cut_cost(&mine, "m", &busy).is_none());
        assert!(super::cut_cost(&mine, "m", &anyhow::anyhow!("no")).is_none());
    }

    #[test]
    fn a_builds_credits_add_up_and_none_said_is_none() {
        let mut total = None;
        // A server from before credits: no total at all, never 0.
        assert_eq!(
            super::add_credits(&mut total, &json!({ "input_tokens": 9 })),
            None
        );
        assert_eq!(total, None);
        assert_eq!(
            super::add_credits(&mut total, &json!({ "openvaffel_credits": 0.1 })),
            Some(0.1)
        );
        assert_eq!(
            super::add_credits(&mut total, &json!({ "openvaffel_credits": 0.2 })),
            Some(0.3)
        );
        // A call that doesn't say leaves the total as it was.
        assert_eq!(super::add_credits(&mut total, &json!({})), None);
        assert_eq!(total, Some(0.3));
        assert_eq!(
            super::add_credits(&mut total, &json!({ "openvaffel_credits": 4.1234 })),
            Some(4.423)
        );
    }
}

#[cfg(test)]
mod size_tests {
    use super::{compact, cut_strings, text_size};
    use serde_json::json;

    #[test]
    fn old_turns_are_cut_down_and_the_last_ones_kept_whole() {
        let big = "x".repeat(50_000);
        let turn = || {
            vec![
                json!({ "role": "assistant", "content": [
                    { "type": "thinking", "thinking": big.clone(), "signature": "s" },
                    { "type": "tool_use", "id": "1", "name": "create", "input": { "path": "a.js", "content": big.clone(), "part": 1 } }] }),
                json!({ "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "1", "content": [
                        { "type": "text", "text": big.clone() },
                        { "type": "image", "source": { "type": "base64", "data": big.clone() } }] }] }),
            ]
        };
        let mut m: Vec<_> = (0..4).flat_map(|_| turn()).collect();
        let before = serde_json::to_string(&m).unwrap().len();
        compact(&mut m);
        let after = serde_json::to_string(&m).unwrap().len();
        // Four bodies of 50 KB gone from the two old turns (thinking stays).
        assert!(after < before - 190_000, "{before} -> {after}");
        // An old turn: the file body and picture gone, thinking as it was.
        assert_eq!(
            m[0]["content"][0]["thinking"].as_str().unwrap().len(),
            50_000
        );
        assert!(m[0]["content"][1]["input"]["content"]
            .as_str()
            .unwrap()
            .starts_with("(written, 48 KB"));
        assert_eq!(m[0]["content"][1]["input"]["path"], "a.js");
        assert_eq!(m[1]["content"][0]["content"][1]["type"], "text");
        // The last two turns whole.
        assert_eq!(
            m[6]["content"][1]["input"]["content"]
                .as_str()
                .unwrap()
                .len(),
            50_000
        );
        assert_eq!(m[7]["content"][0]["content"][1]["type"], "image");
        assert!(cut_strings(&json!(big), 10)
            .as_str()
            .unwrap()
            .ends_with("(48 KB in all)"));
        // Cutting again changes nothing, multi-byte text too.
        let once = cut_strings(&json!("é".repeat(6000)), 8000);
        assert!(once.as_str().unwrap().len() <= 8000);
        assert_eq!(cut_strings(&once, 8000), once);
        // Pictures don't count towards what a blind model is sent.
        let with_picture = json!([{ "type": "text", "text": "ab" }, { "type": "image", "source": { "data": big } }]);
        assert!(text_size(&with_picture) < 100);
    }
}

#[cfg(test)]
mod keep_tests {
    use super::keep_what_was_made;

    /// A folder of its own for each test (the clock alone can repeat when
    /// tests start together), removed when the test is done with it.
    struct Draft(std::path::PathBuf);

    impl Drop for Draft {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl std::ops::Deref for Draft {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    fn draft(page: Option<&str>) -> Draft {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("oa-keep-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("app")).unwrap();
        if let Some(p) = page {
            std::fs::write(d.join("app/index.html"), p).unwrap();
        }
        Draft(d)
    }

    #[test]
    fn a_new_app_with_a_page_is_kept_under_its_title() {
        let d = draft(Some(
            "<html><head><title>Mood Journal</title></head></html>",
        ));
        let f =
            keep_what_was_made(&d, true, "It reached the step limit before finishing.").unwrap();
        assert_eq!(f.name, "Mood Journal");
        assert!(f.unfinished.is_some());
    }

    #[test]
    fn no_page_means_nothing_to_keep() {
        assert!(keep_what_was_made(&draft(None), true, "x").is_err());
    }

    #[test]
    fn a_half_done_change_is_never_kept() {
        assert!(keep_what_was_made(&draft(Some("<title>A</title>")), false, "x").is_err());
    }
}
