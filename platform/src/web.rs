//! The web, for an app that may use the internet (`app.fetch`). A page's own
//! `fetch` can only read answers from services that allow pages from other
//! sites to (cross-origin headers), and when one doesn't, the page learns
//! nothing but "Load failed". Many public sources don't (stock quotes, news),
//! so apps fetch through here instead: OpenVaffel makes the request, and a
//! failure says what happened.
//!
//! A request from here could reach what a page can't read: this computer and
//! the local network (a router's admin page, a printer, a server on
//! localhost). So it goes only to public addresses, checked at the moment of
//! connecting (the address checked is the one used, on redirects too), over
//! https, with no cookies or system credentials, no proxy, and limits on size
//! and time.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;
use std::time::Duration;

use ureq::config::Config;
use ureq::http::{self, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::ResponseExt;

/// The most an answer may be.
pub const MAX_BODY: u64 = 10 * 1024 * 1024;
/// The longest a request may take, redirects and all.
pub const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: u32 = 5;
const METHODS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];
/// Headers a page can't set: OpenVaffel's own, or ones that would carry
/// someone's identity from elsewhere.
const DROPPED: [&str; 9] = [
    "host",
    "cookie",
    "connection",
    "content-length",
    "transfer-encoding",
    "proxy-authorization",
    "keep-alive",
    "upgrade",
    "te",
];

/// Headers that say nothing about who is asking: a request with only these
/// follows redirects.
const PLAIN: [&str; 9] = [
    "accept",
    "accept-language",
    "content-language",
    "content-type",
    "cache-control",
    "pragma",
    "range",
    "if-none-match",
    "if-modified-since",
];

/// What the app asks for.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// What came back. Any status is an answer (a 404 too); only a request that
/// got no answer is an error.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// Where the answer came from, after redirects.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Whether an address is off limits: anything that isn't the public
/// internet, and anything on this computer's own networks, whatever range
/// it is in (`nets`).
pub fn blocked(ip: IpAddr) -> bool {
    blocked_with(ip, crate::nets::is_local)
}

/// `blocked`, with `local` saying what is on this computer's networks. An
/// IPv4 address carried inside IPv6 is asked about as itself too.
fn blocked_with(ip: IpAddr, local: fn(IpAddr) -> bool) -> bool {
    let by_range = match ip {
        IpAddr::V4(v4) => blocked_v4(v4),
        IpAddr::V6(v6) => blocked_v6(v6),
    };
    let inside = match ip {
        IpAddr::V6(v6) => embedded_v4(v6),
        IpAddr::V4(_) => None,
    };
    by_range || local(ip) || inside.is_some_and(|v4| local(IpAddr::V4(v4)))
}

/// The IPv4 address an IPv6 one carries: mapped (::ffff:a.b.c.d),
/// compatible (::a.b.c.d), translated (::ffff:0:a.b.c.d), NAT64
/// (64:ff9b::a.b.c.d) and 6to4 (2002:a.b.c.d::).
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
    if let Some(v4) = ip.to_ipv4_mapped() {
        return Some(v4);
    }
    if s[..6] == [0; 6] || s[..6] == [0, 0, 0, 0, 0xffff, 0] || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0]
    {
        return Some(v4(s[6], s[7]));
    }
    (s[0] == 0x2002).then(|| v4(s[1], s[2]))
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        // Shared address space (carrier-grade NAT), 100.64.0.0/10.
        || (a == 100 && (64..128).contains(&b))
        // IETF protocol assignments, 192.0.0.0/24.
        || (a == 192 && b == 0 && c == 0)
        // Benchmarking, 198.18.0.0/15.
        || (a == 198 && (b == 18 || b == 19))
        // Reserved, 240.0.0.0/4.
        || a >= 240
}

fn blocked_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // An IPv4 address carried inside IPv6 is judged as itself.
    if let Some(v4) = ip.to_ipv4_mapped() {
        return blocked_v4(v4);
    }
    let embedded = || Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8);
    // IPv4-compatible (::a.b.c.d) and NAT64 (64:ff9b::a.b.c.d).
    if s[..6] == [0; 6] && !ip.is_loopback() && !ip.is_unspecified() {
        return blocked_v4(embedded());
    }
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return blocked_v4(embedded());
    }
    // Local-use NAT64 (64:ff9b:1::/48) can reach any IPv4 address on the
    // network; IPv4-translated (::ffff:0:a.b.c.d) is judged as itself.
    if s[..3] == [0x64, 0xff9b, 1] {
        return true;
    }
    if s[..6] == [0, 0, 0, 0, 0xffff, 0] {
        return blocked_v4(embedded());
    }
    // 6to4 (2002:a.b.c.d::).
    if s[0] == 0x2002 {
        let v4 = Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8);
        return blocked_v4(v4);
    }
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        // Unique local, fc00::/7.
        || (s[0] & 0xfe00) == 0xfc00
        // Link-local, fe80::/10, and the old site-local, fec0::/10.
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        // Teredo (2001::/32) hides an IPv4 address; documentation, 2001:db8::/32.
        || (s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8))
}

/// A host that resolves only to addresses an app may not reach.
#[derive(Debug)]
struct Local(String);

impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is on this computer or its local network", self.0)
    }
}

impl std::error::Error for Local {}

/// Looks the host up as usual and keeps only public addresses. ureq connects
/// to what this returns, so no second lookup can swap in a local one.
#[derive(Debug, Default)]
struct PublicOnly(DefaultResolver);

impl Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let all = self.0.resolve(uri, config, timeout)?;
        let mut kept = self.empty();
        for a in all.iter().filter(|a| !blocked(a.ip())) {
            kept.push(*a);
        }
        if kept.is_empty() {
            let host = uri.host().unwrap_or_default().to_string();
            return Err(ureq::Error::Other(Box::new(Local(host))));
        }
        Ok(kept)
    }
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(MAX_REDIRECTS)
            // Each hop is checked again (https_only, and the resolver for its
            // address). ureq drops only Authorization and Cookie on a hop, so
            // a request with the page's own headers isn't followed (`fetch`).
            .redirect_auth_headers(ureq::config::RedirectAuthHeaders::Never)
            .http_status_as_error(false)
            .timeout_global(Some(TIMEOUT))
            .user_agent(concat!("OpenVaffel/", env!("CARGO_PKG_VERSION")))
            .build();
        ureq::Agent::with_parts(config, DefaultConnector::new(), PublicOnly::default())
    })
}

/// Whether a header the page set goes out.
fn kept(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    !DROPPED.contains(&lower.as_str()) && !lower.starts_with("proxy-")
}

/// Checks what the app asked for before anything goes out.
fn prepare(req: &Request) -> Result<(http::Method, Uri, String), String> {
    let method = req.method.trim().to_ascii_uppercase();
    let method = if method.is_empty() {
        "GET".into()
    } else {
        method
    };
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("{method} requests aren't supported"));
    }
    if req.body.len() as u64 > MAX_BODY {
        return Err("the request's body is over 10 MB".into());
    }
    let uri: Uri = req
        .url
        .trim()
        .parse()
        .map_err(|_| format!("{} isn't a web address", req.url))?;
    if uri.scheme_str() != Some("https") {
        return Err(format!("{} isn't https: apps use https only", req.url));
    }
    let host = uri.host().unwrap_or_default().to_string();
    if host.is_empty() {
        return Err(format!("{} has no host", req.url));
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        if blocked(ip) {
            return Err(Local(host).to_string());
        }
    }
    let m = http::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
    Ok((m, uri, host))
}

/// Makes the request. The error, when there is no answer, is a sentence the
/// app (and the builder) can show: what went wrong, and where.
pub fn fetch(req: &Request) -> Result<Response, String> {
    let (method, uri, host) = prepare(req)?;
    let mut b = http::Request::builder().method(method.clone()).uri(uri);
    let mut own = false;
    for (k, v) in req.headers.iter().filter(|(k, _)| kept(k)) {
        own |= !PLAIN.contains(&k.trim().to_ascii_lowercase().as_str());
        b = b.header(k.trim(), v);
    }
    // A key the page set (X-Api-Key and the like) must never go to wherever
    // a redirect points: such a request isn't followed, and the page gets
    // the redirect itself, as fetch's `redirect: "manual"` would.
    let hops = if own { 0 } else { MAX_REDIRECTS };
    let sent = if req.body.is_empty() && matches!(method.as_str(), "GET" | "HEAD" | "DELETE") {
        b.body(())
            .map_err(|e| e.to_string())
            .map(|r| send(r, hops))?
    } else {
        b.body(req.body.clone())
            .map_err(|e| e.to_string())
            .map(|r| send(r, hops))?
    };
    let mut res = sent.map_err(|e| explain(&e, &host))?;
    let status = res.status().as_u16();
    let url = res.get_uri().to_string();
    let headers = res
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    let body = if method == http::Method::HEAD {
        vec![]
    } else {
        res.body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| explain(&e, &host))?
    };
    Ok(Response {
        status,
        url,
        headers,
        body,
    })
}

/// Runs a request through the agent, following at most `hops` redirects.
fn send<S: ureq::AsSendBody>(
    r: http::Request<S>,
    hops: u32,
) -> Result<http::Response<ureq::Body>, ureq::Error> {
    use ureq::RequestExt;
    r.with_agent(agent())
        .configure()
        .max_redirects(hops)
        .build()
        .run()
}

/// A failed request in words.
fn explain(e: &ureq::Error, host: &str) -> String {
    use ureq::Error as E;
    match e {
        E::Other(inner) if inner.is::<Local>() => format!("{inner}, which apps can't reach"),
        E::HostNotFound => format!("couldn't find {host}: check the address and the connection"),
        E::Timeout(_) => format!("{host} didn't answer within {} seconds", TIMEOUT.as_secs()),
        E::ConnectionFailed => format!("couldn't connect to {host}"),
        E::TooManyRedirects => format!("{host} redirected too many times"),
        E::RequireHttpsOnly(_) => format!("{host} redirected to an address without https"),
        E::BodyExceedsLimit(_) => format!(
            "the answer from {host} is over {} MB, the most an app can fetch",
            MAX_BODY / (1024 * 1024)
        ),
        E::Tls(_) | E::Rustls(_) => format!("{host}'s secure connection failed"),
        E::Io(io) => format!("the connection to {host} failed ({io})"),
        other => format!("the request to {host} failed ({other})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This computer's own addresses and networks are refused, in whatever
    /// form they are written.
    #[test]
    fn this_computers_own_networks_are_refused() {
        for n in crate::nets::local() {
            assert!(blocked(n.addr), "{n:?}");
        }
        fn mine(ip: IpAddr) -> bool {
            ip == "84.1.2.3".parse::<IpAddr>().unwrap()
                || crate::nets::Net {
                    addr: "2a02:fe1:e77e:4600::1".parse().unwrap(),
                    prefix: 64,
                }
                .contains(ip)
        }
        for a in [
            "84.1.2.3",
            "::ffff:84.1.2.3",
            "::ffff:0:5401:203",
            "64:ff9b::5401:203",
            "2002:5401:203::1",
            "2a02:fe1:e77e:4600:d2d:a742:718a:90d4",
        ] {
            assert!(blocked_with(ip(a), mine), "{a}");
        }
        for a in ["8.8.8.8", "2606:4700::1111", "2a02:fe1:e77e:4601::1"] {
            assert!(!blocked_with(ip(a), mine), "{a}");
        }
    }

    #[test]
    fn nat64_local_use_and_translated_forms_are_judged() {
        for a in [
            "64:ff9b:1::a00:1",
            "64:ff9b:1::808:808",
            "::ffff:0:a00:1",
            "::ffff:0:7f00:1",
        ] {
            assert!(blocked(a.parse().unwrap()), "{a}");
        }
        assert!(!blocked("::ffff:0:808:808".parse().unwrap()));
    }

    #[test]
    fn a_body_over_the_limit_is_refused() {
        let req = Request {
            method: "POST".into(),
            url: "https://example.com/".into(),
            body: vec![0; MAX_BODY as usize + 1],
            ..Request::default()
        };
        assert!(prepare(&req).is_err());
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_public_addresses_are_reachable() {
        for s in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "0.1.2.3",
            "192.0.0.8",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.0.1",
            "::127.0.0.1",
            "64:ff9b::10.0.0.1",
            "2002:c0a8:0101::1",
            "2001:0:4136:e378::1",
        ] {
            assert!(blocked(ip(s)), "{s} should be blocked");
        }
        for s in [
            "1.1.1.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "151.101.1.69",
            "2606:4700::1111",
            "2a00:1450:4001::200e",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:0808:0808::1",
        ] {
            assert!(!blocked(ip(s)), "{s} should be reachable");
        }
    }

    fn req(method: &str, url: &str) -> Request {
        Request {
            method: method.into(),
            url: url.into(),
            ..Default::default()
        }
    }

    #[test]
    fn requests_are_checked_before_anything_goes_out() {
        assert!(prepare(&req("", "https://example.com/a?b=1")).is_ok());
        assert!(prepare(&req("post", "https://example.com/")).is_ok());
        let no = |r: Request| prepare(&r).unwrap_err();
        assert!(no(req("GET", "http://example.com/")).contains("https only"));
        assert!(prepare(&req("GET", "file:///etc/passwd")).is_err());
        assert!(no(req("CONNECT", "https://example.com/")).contains("aren't supported"));
        assert!(no(req("GET", "not a url")).contains("isn't"));
        assert!(no(req("GET", "https://127.0.0.1/")).contains("local network"));
        assert!(no(req("GET", "https://[::1]:8080/")).contains("local network"));
        assert!(no(req("GET", "https://192.168.0.1/admin")).contains("local network"));
    }

    #[test]
    fn headers_that_carry_identity_or_framing_are_dropped() {
        for h in [
            "Cookie",
            "host",
            " Connection",
            "Content-Length",
            "Proxy-Authorization",
            "proxy-anything",
            "TE",
        ] {
            assert!(!kept(h), "{h}");
        }
        for h in [
            "Accept",
            "Authorization",
            "Content-Type",
            "X-Api-Key",
            "User-Agent",
        ] {
            assert!(kept(h), "{h}");
        }
    }

    #[test]
    fn a_name_for_a_local_address_is_refused_when_connecting() {
        // "localhost" passes the address check (it's a name) and is refused by
        // the resolver, before any connection.
        let e = fetch(&req("GET", "https://localhost:9/")).unwrap_err();
        assert!(e.contains("local network"), "{e}");
    }
}

#[cfg(test)]
mod live {
    /// Reaches the real internet: run by hand (`cargo test -p openvaffel-platform web::live -- --ignored`).
    #[test]
    #[ignore]
    fn a_source_pages_cant_read_answers_here() {
        let r = super::fetch(&super::Request {
            url: "https://query1.finance.yahoo.com/v8/finance/chart/EQNR.OL?range=5d&interval=1d"
                .into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert!(String::from_utf8_lossy(&r.body).contains("regularMarketPrice"));
    }
}
