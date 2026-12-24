//! What Task Manager lists under a network adapter's graph: its IP
//! addresses and DNS suffix, and for Wi-Fi the network name, signal
//! quality and radio standard. Keyed by the interface LUID that
//! [`crate::system::net_adapters`] reports.

use std::net::{Ipv4Addr, Ipv6Addr};
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Addresses {
    pub luid: u64,
    pub ipv4: Vec<Ipv4Addr>,
    pub ipv6: Vec<Ipv6Addr>,
    pub dns_suffix: String,
    /// Hardware (MAC) address, such as "00-1A-2B-3C-4D-5E"; empty when the
    /// adapter has none.
    #[serde(default)]
    pub mac: String,
}

/// A hardware address in text ("00-1A-2B-3C-4D-5E"); empty
/// when it has no bytes or only zeros.
pub fn mac_text(bytes: &[u8]) -> String {
    if bytes.iter().all(|b| *b == 0) {
        return String::new();
    }
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join("-")
}

/// Whether the interface has a link: a cable with something at its other
/// end, or a Wi-Fi network. `None` when it does not say.
pub fn link_active(interface: &str) -> Option<bool> {
    /// `struct ifmediareq`.
    #[repr(C, packed(4))]
    struct Request {
        name: [u8; libc::IFNAMSIZ],
        current: i32,
        mask: i32,
        status: i32,
        active: i32,
        count: i32,
        list: *mut i32,
    }
    const SIOCGIFMEDIA: libc::c_ulong = 0xc02c_6938;
    const VALID: i32 = 1;
    const ACTIVE: i32 = 2;
    const _: () = assert!(size_of::<Request>() == 0x2c);
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    if interface.len() >= libc::IFNAMSIZ {
        return None;
    }
    let mut request = Request {
        name: [0; libc::IFNAMSIZ],
        current: 0,
        mask: 0,
        status: 0,
        active: 0,
        count: 0,
        list: std::ptr::null_mut(),
    };
    request.name[..interface.len()].copy_from_slice(interface.as_bytes());
    // SAFETY: a new socket this value owns; the request has the size the
    // call's number says, and no list is asked for.
    let r = unsafe {
        let raw = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        if raw < 0 {
            return None;
        }
        let socket = OwnedFd::from_raw_fd(raw);
        libc::ioctl(socket.as_raw_fd(), SIOCGIFMEDIA, &raw mut request)
    };
    let status = request.status;
    (r == 0 && status & VALID != 0).then_some(status & ACTIVE != 0)
}

/// The addresses of every interface that is up.
pub fn addresses() -> crate::Result<Vec<Addresses>> {
    let mut first = std::ptr::null_mut();
    // SAFETY: fills a list that is freed below.
    if unsafe { libc::getifaddrs(&mut first) } != 0 {
        return Err(crate::Error::last("getifaddrs"));
    }
    let mut out: Vec<Addresses> = Vec::new();
    let mut next = first;
    while !next.is_null() {
        // SAFETY: a live entry of the list; its name is a C string and its
        // address, when present, has the type its family says.
        unsafe {
            let entry = &*next;
            next = entry.ifa_next;
            let luid = u64::from(libc::if_nametoindex(entry.ifa_name));
            if luid == 0 || entry.ifa_addr.is_null() {
                continue;
            }
            let i = out.iter().position(|a| a.luid == luid).unwrap_or_else(|| {
                out.push(Addresses {
                    luid,
                    ..Default::default()
                });
                out.len() - 1
            });
            match i32::from((*entry.ifa_addr).sa_family) {
                libc::AF_INET => {
                    let a = std::ptr::read_unaligned(entry.ifa_addr.cast::<libc::sockaddr_in>());
                    out[i]
                        .ipv4
                        .push(Ipv4Addr::from(a.sin_addr.s_addr.to_ne_bytes()));
                }
                libc::AF_INET6 => {
                    let a = std::ptr::read_unaligned(entry.ifa_addr.cast::<libc::sockaddr_in6>());
                    out[i].ipv6.push(Ipv6Addr::from(a.sin6_addr.s6_addr));
                }
                libc::AF_LINK => {
                    // sockaddr_dl: name and address lengths at 5 and 6, the
                    // name and then the address from 8.
                    let raw = entry.ifa_addr.cast::<u8>();
                    let whole = std::slice::from_raw_parts(raw, usize::from(*raw));
                    if let (Some(name), Some(len)) = (whole.get(5), whole.get(6)) {
                        let start = 8 + usize::from(*name);
                        out[i].mac = whole
                            .get(start..start + usize::from(*len))
                            .map(mac_text)
                            .unwrap_or_default();
                    }
                }
                _ => {}
            }
        }
    }
    // SAFETY: the list from getifaddrs, not used again.
    unsafe { libc::freeifaddrs(first) };
    Ok(out)
}

/// The network a Wi-Fi adapter is connected to.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WifiLink {
    pub luid: u64,
    /// Network name; empty when the system withholds it (location access).
    pub ssid: String,
    /// Signal quality, 0..=100.
    pub signal: u32,
    /// The radio standard, such as "802.11ax".
    pub standard: Option<&'static str>,
}

/// macOS tells the network's name only to apps with location access, which
/// this program does not ask for.
pub fn wifi_links() -> Vec<WifiLink> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_loopback() {
        let all = addresses().unwrap();
        let lo = all.iter().find(|a| a.ipv4.contains(&Ipv4Addr::LOCALHOST));
        assert!(lo.is_some_and(|a| a.mac.is_empty()), "{all:?}");
        assert_eq!(mac_text(&[0, 0x1a]), "00-1A");
    }

    #[test]
    fn asks_an_interface_for_its_link() {
        assert_eq!(link_active("lo0"), None, "no medium");
        assert_eq!(link_active("no-such-interface"), None);
        for a in crate::system::net_adapters().unwrap() {
            // Must answer or say it does not know, never fail.
            let _ = link_active(&a.description);
        }
    }
}
