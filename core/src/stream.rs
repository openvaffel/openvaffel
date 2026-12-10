//! One streamed model call, shared by claude.rs and oai.rs. The call is sent
//! and read on a thread of its own, and the builder waits for its lines a
//! moment at a time, so Stop is seen within a quarter second even while the
//! model is silent. A server that sends nothing for `idle` ends the call
//! (and its connection, so it no longer counts as a call going). A refusal
//! that may pass (busy, rate-limited, a problem on the server's side, no
//! connection) comes back as `Retry`, for the builder to try again.

use std::io::{BufRead, BufReader, Read};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{bail, Result};

/// How long a model's server may send nothing before the call is given up.
/// A reasoning model may think for minutes without a word, and OpenVaffel's
/// server passes on only the lines that carry the answer; a model on this
/// computer may take far longer still to read a long conversation before it
/// writes its first word.
pub(crate) const IDLE: Duration = Duration::from_secs(300);
pub(crate) const IDLE_LOCAL: Duration = Duration::from_secs(600);

/// How long a call may wait in silence: OPENVAFFEL_IDLE_SECS when set (any
/// model), else `IDLE`, or `IDLE_LOCAL` for a model on this computer.
pub(crate) fn idle(local: bool) -> Duration {
    idle_from(openvaffel_platform::names::var("IDLE_SECS").ok(), local)
}

fn idle_from(set: Option<String>, local: bool) -> Duration {
    set.and_then(|v| v.trim().parse().ok())
        .filter(|&s: &u64| s > 0)
        .map(Duration::from_secs)
        .unwrap_or(if local { IDLE_LOCAL } else { IDLE })
}
/// How often a waiting call looks at Stop.
const TICK: Duration = Duration::from_millis(250);

/// The longest line a model server may send (an answer's event is far smaller).
const MAX_LINE: usize = 4 << 20;

/// Like `lines()`, but a line longer than `max` bytes is an error (and the
/// last item), so a server that never ends one can't grow it without end.
fn capped_lines<R: BufRead>(mut r: R, max: usize) -> impl Iterator<Item = std::io::Result<String>> {
    use std::io::{Error, ErrorKind};
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let mut buf = Vec::new();
        let line = match (&mut r).take(max as u64 + 1).read_until(b'\n', &mut buf) {
            Ok(0) => None,
            Err(e) => Some(Err(e)),
            Ok(_) if buf.len() > max && !buf.ends_with(b"\n") => Some(Err(Error::new(
                ErrorKind::InvalidData,
                "the model server sent a line that was too long",
            ))),
            Ok(_) => {
                if buf.ends_with(b"\n") {
                    buf.pop();
                    if buf.ends_with(b"\r") {
                        buf.pop();
                    }
                }
                Some(String::from_utf8(buf).map_err(|e| Error::new(ErrorKind::InvalidData, e)))
            }
        };
        done = !matches!(line, Some(Ok(_)));
        line
    })
}

/// An agent for streamed model calls: no read may wait longer than `idle`.
pub(crate) fn agent(idle: Duration, https_only: bool, redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(1800)))
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(idle))
        .http_status_as_error(false)
        .https_only(https_only)
        .max_redirects(redirects)
        .build()
        .into()
}

/// A call that didn't get through but may on another try: the same request
/// sent again. `words` say what happened; `after` is how long the server
/// asked to wait (Retry-After); `tries` how many more tries it is worth;
/// `usage` what the try that didn't get through cost, in the shape a whole
/// turn's usage has, when it may have cost anything (null when not).
#[derive(Debug)]
pub struct Retry {
    pub words: String,
    pub after: Option<Duration>,
    pub tries: u32,
    pub usage: serde_json::Value,
}

impl std::fmt::Display for Retry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.words)
    }
}

impl std::error::Error for Retry {}

impl Retry {
    /// A reply cut off part way (the connection dropped, or the server
    /// ended it with an error): nothing of it was used, so it is asked again.
    pub fn cut(words: String) -> Self {
        Retry {
            words,
            after: None,
            tries: 2,
            usage: serde_json::Value::Null,
        }
    }

    /// A call that went silent part way: not sent again by itself.
    pub fn silent(words: String) -> Self {
        Retry {
            tries: 0,
            ..Retry::cut(words)
        }
    }

    /// A refusal or failure that usually passes in seconds.
    pub fn soon(words: String, after: Option<Duration>) -> Self {
        Retry {
            words,
            after,
            tries: 3,
            usage: serde_json::Value::Null,
        }
    }

    /// The same, with what the try cost (it was answered part way, and the
    /// model's server bills what it read and wrote even so).
    pub fn spent(self, usage: serde_json::Value) -> Self {
        Retry { usage, ..self }
    }
}

/// The text in a request or conversation, in bytes, leaving out pictures.
pub(crate) fn text_size(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    match v {
        Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("image") => 0,
        Value::Object(o) => o.iter().map(|(k, x)| k.len() + text_size(x)).sum(),
        Value::Array(a) => a.iter().map(text_size).sum(),
        Value::String(t) => t.len(),
        _ => 8,
    }
}

/// A guess at what a request cut off before its server said what it used
/// cost: its input only, at about four bytes of text a token (pictures left
/// out), marked `estimated` in the ledger. A guess, so that a cut try counts
/// for something rather than nothing.
pub(crate) fn estimated_usage(request: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "input_tokens": text_size(request).div_ceil(4),
        "estimated": true,
    })
}

/// What the worker thread sends: the answer's status (with its body when it
/// isn't 200), then the lines of a 200 answer, then nothing (the end).
enum Msg {
    Status {
        status: u16,
        retry_after: Option<Duration>,
        body: String,
    },
    Line(String),
    /// The connection failed or went silent (`silent`); `unsent`: before
    /// any of the request went out.
    Failed {
        error: String,
        silent: bool,
        unsent: bool,
    },
}

/// The answer to a call: its status, and for a 200 its lines as they come.
pub(crate) struct Answer {
    rx: mpsc::Receiver<Msg>,
    pub status: u16,
    pub retry_after: Option<Duration>,
    /// The body of an answer that isn't 200.
    pub body: String,
    /// Some line has come (a cut-off reply can be told from no reply).
    pub any: bool,
}

/// What reading the answer's lines came to, when it isn't a line.
pub(crate) enum End {
    /// The server closed the answer.
    Done,
    /// The connection dropped, or went silent, part way.
    Cut { silent: bool },
}

impl Answer {
    /// The next line, or how the answer ended. Stop ends it at once.
    pub fn line(&mut self, stopped: &dyn Fn() -> bool) -> Result<std::result::Result<String, End>> {
        match recv(&self.rx, stopped)? {
            Some(Msg::Line(l)) => {
                self.any = true;
                Ok(Ok(l))
            }
            Some(Msg::Failed { silent, .. }) => Ok(Err(End::Cut { silent })),
            Some(Msg::Status { .. }) | None => Ok(Err(End::Done)),
        }
    }
}

/// Waits for the worker's next message, looking at Stop between.
fn recv(rx: &mpsc::Receiver<Msg>, stopped: &dyn Fn() -> bool) -> Result<Option<Msg>> {
    loop {
        if stopped() {
            bail!("Stopped.");
        }
        match rx.recv_timeout(TICK) {
            Ok(m) => return Ok(Some(m)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

/// Whether a failed read or call is the server going silent.
fn is_timeout(e: &ureq::Error) -> bool {
    matches!(e, ureq::Error::Timeout(_)) || matches!(e, ureq::Error::Io(io) if io_timeout(io))
}

/// Whether a failed read is the server going silent (ureq wraps its own
/// timeout in the reader's error).
fn io_timeout(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::TimedOut
        || e.get_ref()
            .and_then(|x| x.downcast_ref::<ureq::Error>())
            .is_some_and(is_timeout)
}

/// Whether a call failed before any of its request went out: no address,
/// no connection, or none made in time. Only such a call can be sent again
/// without perhaps running (and being billed) twice.
fn unsent(e: &ureq::Error) -> bool {
    use std::io::ErrorKind as K;
    match e {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => true,
        ureq::Error::Timeout(t) => {
            matches!(t, ureq::Timeout::Connect | ureq::Timeout::Resolve)
        }
        ureq::Error::Io(io) => matches!(
            io.kind(),
            K::ConnectionRefused | K::HostUnreachable | K::NetworkUnreachable | K::AddrNotAvailable
        ),
        _ => false,
    }
}

/// Sends `body` (JSON) and waits for the answer's status. A call that never
/// got an answer (no connection, or none in `idle`) is a `Retry`; Stop ends
/// the wait at once. The call goes on in the background until its
/// connection closes, which it does by itself when the answer is dropped.
pub(crate) fn send(
    req: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: Vec<u8>,
    who: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Answer> {
    // A few lines' room: a fast stream waits for the reader, never piles up.
    let (tx, rx) = mpsc::sync_channel(256);
    std::thread::spawn(move || {
        let resp = req
            .header("content-type", "application/json")
            .send(&body[..]);
        let mut resp = match resp {
            Ok(r) => r,
            Err(e) => {
                let unsent = unsent(&e);
                let _ = tx.send(Msg::Failed {
                    error: e.to_string(),
                    silent: is_timeout(&e) && !unsent,
                    unsent,
                });
                return;
            }
        };
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        if status != 200 {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            let _ = tx.send(Msg::Status {
                status,
                retry_after,
                body,
            });
            return;
        }
        let open = Msg::Status {
            status,
            retry_after,
            body: String::new(),
        };
        if tx.send(open).is_err() {
            return;
        }
        for line in capped_lines(BufReader::new(resp.body_mut().as_reader()), MAX_LINE) {
            let m = match line {
                Ok(l) => Msg::Line(l),
                Err(e) => Msg::Failed {
                    silent: io_timeout(&e),
                    error: e.to_string(),
                    unsent: false,
                },
            };
            let last = matches!(m, Msg::Failed { .. });
            // The reader is gone (stopped, or done with it): so is the call.
            if tx.send(m).is_err() || last {
                return;
            }
        }
    });
    match recv(&rx, stopped)? {
        Some(Msg::Status {
            status,
            retry_after,
            body,
        }) => Ok(Answer {
            rx,
            status,
            retry_after,
            body,
            any: false,
        }),
        // The request went out and may still be running (and billed): not
        // sent again.
        Some(Msg::Failed { silent: true, .. }) => {
            Err(Retry::silent(format!("{who} didn't answer. Try again.")).into())
        }
        Some(Msg::Failed {
            error,
            unsent: true,
            ..
        }) => Err(Retry::soon(
            format!("Couldn't reach {who} ({error}). Check the connection and try again."),
            None,
        )
        .into()),
        // The connection went after the request went out: it may be running
        // (and billed) still, so it isn't sent again by itself.
        Some(Msg::Failed { error, .. }) => Err(Retry::silent(format!(
            "The connection to {who} dropped before it answered ({error}). Try again."
        ))
        .into()),
        Some(Msg::Line(_)) | None => {
            Err(Retry::soon(format!("Couldn't reach {who}."), None).into())
        }
    }
}

/// What a call that was cut off part way says.
pub(crate) fn cut_words(silent: bool, idle: Duration) -> String {
    if silent {
        let s = idle.as_secs();
        let long = match s {
            0..=59 => format!("{s} seconds"),
            60..=119 => "a minute".into(),
            _ => format!("{} minutes", s / 60),
        };
        format!("The model stopped answering (nothing for {long}). Try again.")
    } else {
        "The connection to the model dropped before its answer was complete. Try again.".into()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn lines_are_capped() {
        let read = |data: &[u8], max| {
            super::capped_lines(std::io::Cursor::new(data.to_vec()), max)
                .map(|l| l.map_err(|e| e.kind()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            read(b"a\r\nbb\nccc", 3),
            vec![Ok("a".into()), Ok("bb".into()), Ok("ccc".into())]
        );
        // Exactly `max` is fine, with or without its newline.
        assert_eq!(
            read(b"abc\nabc", 3),
            vec![Ok("abc".into()), Ok("abc".into())]
        );
        // One more is an error, and the end.
        assert_eq!(
            read(b"ok\nabcd\nnever", 3),
            vec![Ok("ok".into()), Err(std::io::ErrorKind::InvalidData)]
        );
        assert_eq!(read(b"", 3), vec![]);
    }

    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    /// A server that answers one call with `head`, then each of `parts`
    /// after its wait, then holds the connection open for `hold`.
    pub(crate) fn serve_slowly(
        head: &'static str,
        parts: Vec<(Duration, String)>,
        hold: Duration,
    ) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            let mut buf = [0u8; 65536];
            let mut got = Vec::new();
            // The request: headers, then content-length bytes.
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    return;
                }
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got).to_string();
                if let Some(i) = t.find("\r\n\r\n") {
                    let len = t[..i]
                        .lines()
                        .find_map(|h| {
                            h.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if got.len() >= i + 4 + len {
                        break;
                    }
                }
            }
            if !head.is_empty() {
                let _ = s.write_all(head.as_bytes());
            }
            for (wait, p) in parts {
                std::thread::sleep(wait);
                if s.write_all(p.as_bytes()).is_err() {
                    return;
                }
            }
            std::thread::sleep(hold);
        });
        base
    }

    const SSE: &str =
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";

    fn call(base: &str, idle: Duration) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
        agent(idle, false, 0).post(&format!("{base}/x"))
    }

    #[test]
    fn a_guess_at_a_cut_tries_input_leaves_pictures_out() {
        let text =
            serde_json::json!({ "messages": [{ "role": "user", "content": "x".repeat(4000) }] });
        let n = estimated_usage(&text)["input_tokens"].as_u64().unwrap();
        assert!((1000..1100).contains(&n), "{n}");
        let picture = serde_json::json!({ "messages": [{ "role": "user", "content": [
            { "type": "image", "source": { "type": "base64", "data": "A".repeat(4_000_000) } },
        ] }] });
        assert!(estimated_usage(&picture)["input_tokens"].as_u64().unwrap() < 100);
    }

    #[test]
    fn the_silence_allowed_is_minutes_and_can_be_set() {
        assert_eq!(idle_from(None, false), Duration::from_secs(300));
        assert_eq!(idle_from(None, true), Duration::from_secs(600));
        assert_eq!(idle_from(Some("45".into()), false), Duration::from_secs(45));
        assert_eq!(idle_from(Some("45".into()), true), Duration::from_secs(45));
        assert_eq!(idle_from(Some("x".into()), false), IDLE);
        assert_eq!(idle_from(Some("0".into()), true), IDLE_LOCAL);
    }

    #[test]
    fn stop_ends_a_silent_call_at_once() {
        // Headers and one line, then nothing.
        let base = serve_slowly(
            SSE,
            vec![(Duration::ZERO, "data: {}\n".into())],
            Duration::from_secs(30),
        );
        let t0 = Instant::now();
        let stop_at = t0 + Duration::from_millis(600);
        let stopped = || Instant::now() > stop_at;
        let mut a = send(call(&base, IDLE), b"{}".to_vec(), "x", &stopped).unwrap();
        assert!(a.line(&stopped).unwrap().is_ok());
        let e = a.line(&stopped).err().unwrap();
        assert_eq!(e.to_string(), "Stopped.");
        assert!(t0.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn stop_ends_a_call_with_no_answer_at_all() {
        let base = serve_slowly("", vec![], Duration::from_secs(30));
        let t0 = Instant::now();
        let stopped = || t0.elapsed() > Duration::from_millis(500);
        let e = send(call(&base, IDLE), b"{}".to_vec(), "x", &stopped)
            .err()
            .unwrap();
        assert_eq!(e.to_string(), "Stopped.");
        assert!(t0.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn a_silent_server_ends_the_call_and_one_that_trickles_does_not() {
        let idle = Duration::from_millis(700);
        let never = || false;
        // Silent after its first line: cut, as silent.
        let base = serve_slowly(
            SSE,
            vec![(Duration::ZERO, "data: {}\n".into())],
            Duration::from_secs(30),
        );
        let t0 = Instant::now();
        let mut a = send(call(&base, idle), b"{}".to_vec(), "x", &never).unwrap();
        assert!(a.line(&never).unwrap().is_ok());
        assert!(matches!(
            a.line(&never).unwrap(),
            Err(End::Cut { silent: true })
        ));
        assert!(t0.elapsed() < Duration::from_secs(3));
        // No answer at all: worth one more try.
        let base = serve_slowly("", vec![], Duration::from_secs(30));
        let e = send(call(&base, idle), b"{}".to_vec(), "x", &never)
            .err()
            .unwrap();
        assert_eq!(e.downcast_ref::<Retry>().map(|r| r.tries), Some(0));
        // A line every half the limit, for three times the limit: all of it.
        let parts = (0..6).map(|i| (idle / 2, format!("data: {i}\n"))).collect();
        let base = serve_slowly(SSE, parts, Duration::ZERO);
        let mut a = send(call(&base, idle), b"{}".to_vec(), "x", &never).unwrap();
        let mut got = 0;
        while let Ok(l) = a.line(&never).unwrap() {
            assert!(l.starts_with("data: "));
            got += 1;
        }
        assert_eq!(got, 6);
    }

    #[test]
    fn no_connection_is_worth_another_try() {
        // A port nothing listens on.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        drop(l);
        let e = send(call(&base, IDLE), b"{}".to_vec(), "The model", &|| false)
            .err()
            .unwrap();
        let r = e.downcast_ref::<Retry>().unwrap();
        assert!(
            r.words.starts_with("Couldn't reach The model"),
            "{}",
            r.words
        );
        assert_eq!(r.tries, 3);
    }

    #[test]
    fn a_connection_lost_after_the_request_went_out_is_not_sent_again() {
        // Reads the whole request, then closes without a word.
        let base = serve_slowly("", vec![], Duration::ZERO);
        let e = send(call(&base, IDLE), b"{}".to_vec(), "The model", &|| false)
            .err()
            .unwrap();
        let r = e.downcast_ref::<Retry>().unwrap();
        assert_eq!(r.tries, 0, "{}", r.words);
        assert!(
            r.words.starts_with("The connection to The model dropped"),
            "{}",
            r.words
        );
    }

    #[test]
    fn only_failures_before_sending_count_as_unsent() {
        use std::io::{Error, ErrorKind as K};
        assert!(unsent(&ureq::Error::HostNotFound));
        assert!(unsent(&ureq::Error::Timeout(ureq::Timeout::Connect)));
        assert!(unsent(&ureq::Error::Io(Error::from(K::ConnectionRefused))));
        assert!(!unsent(&ureq::Error::Io(Error::from(K::ConnectionReset))));
        assert!(!unsent(&ureq::Error::Io(Error::from(K::BrokenPipe))));
        assert!(!unsent(&ureq::Error::Timeout(ureq::Timeout::RecvResponse)));
        assert!(!unsent(&ureq::Error::Timeout(ureq::Timeout::SendBody)));
    }

    #[test]
    fn a_refusal_comes_back_with_its_body_and_retry_after() {
        let base = serve_slowly(
            "HTTP/1.1 429 Too Many Requests\r\nretry-after: 7\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            vec![],
            Duration::ZERO,
        );
        let a = send(call(&base, IDLE), b"{}".to_vec(), "x", &|| false).unwrap();
        assert_eq!(
            (a.status, a.retry_after, a.body.as_str()),
            (429, Some(Duration::from_secs(7)), "{}")
        );
    }
}
