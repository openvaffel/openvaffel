//! The page's own road to the web. An app with the internet may load
//! pictures and open live feeds (wss) itself, and its content policy can only
//! say "any https address": it can't tell a public server from this computer
//! or the local network, where a page could reach a router, a printer or a
//! server on localhost (wss has no cross-origin check at all).
//!
//! So the app's webviews go through this proxy, on 127.0.0.1, which takes
//! only `CONNECT host:port` (the page's https and wss; its plain http is
//! refused by the content policy already) and opens the tunnel only to a
//! public address, checked at the moment of connecting, as `web::fetch` does.
//! While no page here may use the internet, it opens nothing.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Tunnels open at once; more are refused, so a loop can't use up threads.
const MAX_OPEN: usize = 128;
/// The longest a request line and its headers may be.
const MAX_HEAD: usize = 8 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether a page here may use the internet now (asked for every tunnel).
pub type Open = Arc<dyn Fn() -> bool + Send + Sync>;

/// Starts the proxy; its address, for the webviews.
pub fn start(open: Open) -> io::Result<SocketAddr> {
    start_with(open, crate::web::blocked)
}

fn start_with(open: Open, blocked: fn(IpAddr) -> bool) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    let going = Arc::new(AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("gate".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                if going.fetch_add(1, Ordering::SeqCst) >= MAX_OPEN {
                    going.fetch_sub(1, Ordering::SeqCst);
                    let _ = answer(&conn, 503);
                    continue;
                }
                let (open, going) = (open.clone(), going.clone());
                let spawned = std::thread::Builder::new().name("gate-conn".into()).spawn({
                    let going = going.clone();
                    move || {
                        let _ = tunnel(conn, &open, blocked);
                        going.fetch_sub(1, Ordering::SeqCst);
                    }
                });
                if spawned.is_err() {
                    going.fetch_sub(1, Ordering::SeqCst);
                }
            }
        })?;
    Ok(addr)
}

fn answer(mut conn: &TcpStream, status: u16) -> io::Result<()> {
    let reason = match status {
        200 => "Connection Established",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        502 => "Bad Gateway",
        _ => "Service Unavailable",
    };
    conn.write_all(format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\n\r\n").as_bytes())
}

/// The request's head, read a byte at a time so nothing after it is taken.
fn head(conn: &mut TcpStream) -> io::Result<String> {
    let mut buf = Vec::with_capacity(512);
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() >= MAX_HEAD || conn.read(&mut b)? == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        buf.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// "CONNECT host:port HTTP/1.1": the host (without brackets) and port.
fn target(head: &str) -> Option<(String, u16)> {
    let mut words = head.lines().next()?.split_whitespace();
    if words.next()? != "CONNECT" {
        return None;
    }
    let (host, port) = words.next()?.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port.parse().ok()?))
}

/// Where a tunnel may go: the host's public addresses only.
fn public(host: &str, port: u16, blocked: fn(IpAddr) -> bool) -> Vec<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .map(|a| a.filter(|a| !blocked(a.ip())).collect())
        .unwrap_or_default()
}

fn tunnel(mut conn: TcpStream, open: &Open, blocked: fn(IpAddr) -> bool) -> io::Result<()> {
    conn.set_read_timeout(Some(CONNECT_TIMEOUT))?;
    let head = head(&mut conn)?;
    let Some((host, port)) = target(&head) else {
        return answer(&conn, 405);
    };
    if !open() {
        return answer(&conn, 403);
    }
    let addrs = public(&host, port, blocked);
    if addrs.is_empty() {
        return answer(&conn, 403);
    }
    let Some(up) = addrs
        .iter()
        .find_map(|a| TcpStream::connect_timeout(a, CONNECT_TIMEOUT).ok())
    else {
        return answer(&conn, 502);
    };
    answer(&conn, 200)?;
    conn.set_read_timeout(None)?;
    let (mut up_r, mut conn_w) = (up.try_clone()?, conn.try_clone()?);
    let back = std::thread::spawn(move || {
        let _ = io::copy(&mut up_r, &mut conn_w);
        let _ = conn_w.shutdown(Shutdown::Write);
    });
    let (mut conn_r, mut up_w) = (conn, up);
    let _ = io::copy(&mut conn_r, &mut up_w);
    let _ = up_w.shutdown(Shutdown::Write);
    let _ = back.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(proxy: SocketAddr, line: &str) -> (String, TcpStream) {
        let mut s = TcpStream::connect(proxy).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(format!("{line}\r\nHost: x\r\n\r\n").as_bytes())
            .unwrap();
        let mut got = vec![];
        let mut b = [0u8; 1];
        while !got.ends_with(b"\r\n\r\n") && s.read(&mut b).unwrap_or(0) == 1 {
            got.push(b[0]);
        }
        (String::from_utf8_lossy(&got).into_owned(), s)
    }

    fn echo() -> SocketAddr {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let a = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut buf = [0u8; 64];
                    if let Ok(n) = c.read(&mut buf) {
                        let _ = c.write_all(&buf[..n]);
                    }
                });
            }
        });
        a
    }

    #[test]
    fn this_computer_and_the_local_network_are_never_reached() {
        let open: Open = Arc::new(|| true);
        let p = start(open).unwrap();
        let local = echo();
        for to in [
            format!("127.0.0.1:{}", local.port()),
            format!("localhost:{}", local.port()),
            format!("[::1]:{}", local.port()),
            "192.168.1.1:443".into(),
            "10.0.0.1:443".into(),
            "169.254.169.254:443".into(),
            "0.0.0.0:443".into(),
        ] {
            let (head, _) = ask(p, &format!("CONNECT {to} HTTP/1.1"));
            assert!(head.starts_with("HTTP/1.1 403"), "{to}: {head}");
        }
    }

    #[test]
    fn only_connect_and_only_while_open() {
        let open: Open = Arc::new(|| false);
        let p = start_with(open, |_| false).unwrap();
        let local = echo();
        let (head, _) = ask(p, &format!("CONNECT 127.0.0.1:{} HTTP/1.1", local.port()));
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        let open: Open = Arc::new(|| true);
        let p = start_with(open, |_| false).unwrap();
        let (head, _) = ask(p, "GET http://example.com/ HTTP/1.1");
        assert!(head.starts_with("HTTP/1.1 405"), "{head}");
        let (head, _) = ask(p, "CONNECT nonsense HTTP/1.1");
        assert!(head.starts_with("HTTP/1.1 405"), "{head}");
    }

    /// An allowed address gets a working tunnel, both ways.
    #[test]
    fn a_tunnel_carries_bytes_both_ways() {
        let open: Open = Arc::new(|| true);
        let p = start_with(open, |_| false).unwrap();
        let local = echo();
        let (head, mut s) = ask(p, &format!("CONNECT 127.0.0.1:{} HTTP/1.1", local.port()));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        s.write_all(b"hello").unwrap();
        let mut got = [0u8; 5];
        s.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
    }

    #[test]
    fn targets_are_read_as_written() {
        let t = |l: &str| target(&format!("{l}\r\n\r\n"));
        assert_eq!(
            t("CONNECT a.example:443 HTTP/1.1"),
            Some(("a.example".into(), 443))
        );
        assert_eq!(t("CONNECT [::1]:8443 HTTP/1.1"), Some(("::1".into(), 8443)));
        assert_eq!(t("CONNECT a.example HTTP/1.1"), None);
        assert_eq!(t("CONNECT :443 HTTP/1.1"), None);
        assert_eq!(t("GET / HTTP/1.1"), None);
    }
}
