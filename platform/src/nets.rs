//! This computer's own networks: its addresses and the prefixes they sit in
//! (`web::blocked`). The ranges `web` knows can't name them all: a public
//! IPv6 prefix a home router hands out, or a public IPv4 address on this
//! computer, holds this computer and its neighbours just the same.

use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// An address of this computer and the length of its network's prefix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Net {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Net {
    /// Whether `ip` is this address or on its network. A prefix wider than
    /// a network normally is (a tunnel's /0) counts as the address alone.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let bits = |a: IpAddr| -> (u128, u8) {
            match a {
                IpAddr::V4(v) => (u32::from(v) as u128, 32),
                IpAddr::V6(v) => (u128::from(v), 128),
            }
        };
        let ((a, width), (b, width_b)) = (bits(self.addr), bits(ip));
        if width != width_b {
            return false;
        }
        let narrowest = if width == 32 { 8 } else { 32 };
        let prefix = if self.prefix < narrowest {
            width
        } else {
            self.prefix.min(width)
        };
        let shift = (width - prefix) as u32;
        let keep = |x: u128| x.checked_shr(shift).unwrap_or(0);
        keep(a) == keep(b)
    }
}

/// How long the list is kept before it is read again (networks change as
/// a laptop moves).
const KEEP: Duration = Duration::from_secs(10);

static CACHE: Mutex<Option<(Instant, Vec<Net>)>> = Mutex::new(None);

/// This computer's networks now (read again every few seconds).
pub fn local() -> Vec<Net> {
    let mut c = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, nets)) = c.as_ref() {
        if at.elapsed() < KEEP {
            return nets.clone();
        }
    }
    let nets = read();
    *c = Some((Instant::now(), nets.clone()));
    nets
}

/// Whether `ip` is this computer or on one of its networks.
pub fn is_local(ip: IpAddr) -> bool {
    local().iter().any(|n| n.contains(ip))
}

#[cfg(target_os = "macos")]
fn read() -> Vec<Net> {
    use std::net::{Ipv4Addr, Ipv6Addr};
    let mut out = vec![];
    // SAFETY: getifaddrs fills a list we free once with freeifaddrs; every
    // pointer read is checked for null and cast by its family.
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut cur = list;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() {
                continue;
            }
            let (addr, mask) = match (*ifa.ifa_addr).sa_family as i32 {
                libc::AF_INET => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let m = (!ifa.ifa_netmask.is_null()).then(|| {
                        (*(ifa.ifa_netmask as *const libc::sockaddr_in))
                            .sin_addr
                            .s_addr
                    });
                    (
                        IpAddr::V4(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr))),
                        m.map_or(32, |m| u32::from_be(m).count_ones() as u8),
                    )
                }
                libc::AF_INET6 => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    let m = (!ifa.ifa_netmask.is_null()).then(|| {
                        (*(ifa.ifa_netmask as *const libc::sockaddr_in6))
                            .sin6_addr
                            .s6_addr
                    });
                    (
                        IpAddr::V6(Ipv6Addr::from(a.sin6_addr.s6_addr)),
                        m.map_or(128, |m| u128::from_be_bytes(m).count_ones() as u8),
                    )
                }
                _ => continue,
            };
            out.push(Net { addr, prefix: mask });
        }
        libc::freeifaddrs(list);
    }
    out
}

#[cfg(windows)]
fn read() -> Vec<Net> {
    use std::net::{Ipv4Addr, Ipv6Addr};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
    };
    let mut out = vec![];
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    for _ in 0..3 {
        // u64s, so the buffer is aligned for the structures written into it.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        // SAFETY: the buffer is `size` bytes and ours; the list the call
        // writes into it lives as long as `buf`, and every pointer in it is
        // checked for null and read by its family.
        unsafe {
            let r = GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(first), &mut size);
            if r == 111 {
                // ERROR_BUFFER_OVERFLOW: `size` now says how much it needs.
                continue;
            }
            if r != 0 {
                return out;
            }
            let mut a = first;
            while !a.is_null() {
                let mut u = (*a).FirstUnicastAddress;
                while !u.is_null() {
                    let sa = (*u).Address.lpSockaddr;
                    let prefix = (*u).OnLinkPrefixLength;
                    if !sa.is_null() {
                        if (*sa).sa_family == AF_INET {
                            let s = &*(sa as *const SOCKADDR_IN);
                            let ip = Ipv4Addr::from(u32::from_be(s.sin_addr.S_un.S_addr));
                            out.push(Net {
                                addr: IpAddr::V4(ip),
                                prefix,
                            });
                        } else if (*sa).sa_family == AF_INET6 {
                            let s = &*(sa as *const SOCKADDR_IN6);
                            let ip = Ipv6Addr::from(s.sin6_addr.u.Byte);
                            out.push(Net {
                                addr: IpAddr::V6(ip),
                                prefix,
                            });
                        }
                    }
                    u = (*u).Next;
                }
                a = (*a).Next;
            }
        }
        return out;
    }
    out
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read() -> Vec<Net> {
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(a: &str, prefix: u8) -> Net {
        Net {
            addr: a.parse().unwrap(),
            prefix,
        }
    }

    #[test]
    fn a_network_holds_its_neighbours() {
        let v6 = net("2a02:fe1:e77e:4600:6e:2667:750f:feda", 64);
        assert!(v6.contains("2a02:fe1:e77e:4600::1".parse().unwrap()));
        assert!(v6.contains("2a02:fe1:e77e:4600:d2d:a742:718a:90d4".parse().unwrap()));
        assert!(!v6.contains("2a02:fe1:e77e:4601::1".parse().unwrap()));
        assert!(!v6.contains("1.2.3.4".parse().unwrap()));
        let v4 = net("84.1.2.3", 24);
        assert!(v4.contains("84.1.2.200".parse().unwrap()));
        assert!(!v4.contains("84.1.3.1".parse().unwrap()));
        // A tunnel's /0 is its own address only.
        let wide = net("100.101.1.2", 0);
        assert!(wide.contains("100.101.1.2".parse().unwrap()));
        assert!(!wide.contains("8.8.8.8".parse().unwrap()));
        let wide6 = net("2001:db8::5", 3);
        assert!(!wide6.contains("2606:4700::1111".parse().unwrap()));
        assert!(net("1.2.3.4", 32).contains("1.2.3.4".parse().unwrap()));
    }

    /// This computer's own addresses are on its own networks.
    #[test]
    #[cfg(target_os = "macos")]
    fn own_addresses_are_local() {
        let nets = local();
        assert!(!nets.is_empty());
        for n in &nets {
            assert!(is_local(n.addr), "{n:?}");
        }
    }
}
