//! TCP/UDP endpoints with their owning process, from the kernel's protocol
//! control block lists (what `netstat -v` prints). They name the owner of
//! every socket, also of other accounts', without root. Since macOS 27 they
//! hold only the reader's own sockets, so the rest is asked of each process
//! (what `lsof` does): without root, only of this account's.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::ffi::{self, u16_at, u32_at};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TcpState {
    Closed,
    Listen,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    DeleteTcb,
    Unknown(u32),
}

impl TcpState {
    /// From a `TCPS_*` value.
    fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Closed,
            1 => Self::Listen,
            2 => Self::SynSent,
            3 => Self::SynReceived,
            4 => Self::Established,
            5 => Self::CloseWait,
            6 => Self::FinWait1,
            7 => Self::Closing,
            8 => Self::LastAck,
            9 => Self::FinWait2,
            10 => Self::TimeWait,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub protocol: Protocol,
    pub local: SocketAddr,
    /// `None` for UDP and listening TCP sockets.
    pub remote: Option<SocketAddr>,
    pub state: Option<TcpState>,
    pub pid: u32,
}

/// Record kinds of a `pcblist_n` list (XNU's `sys/socketvar.h`).
const XSO_SOCKET: u32 = 0x001;
const XSO_INPCB: u32 = 0x010;
const XSO_TCPCB: u32 = 0x020;

/// `struct xinpgen`, which opens and closes the list.
const HEADER: usize = 24;

/// Offsets in `xinpcb_n`, `xsocket_n` and `xtcpcb_n`, which are packed to
/// four bytes.
const INP_FPORT: usize = 16;
const INP_LPORT: usize = 18;
const INP_VFLAG: usize = 44;
const INP_FADDR: usize = 48;
const INP_LADDR: usize = 64;
const SO_LAST_PID: usize = 68;
const TCP_STATE: usize = 36;
const INP_IPV4: u8 = 1;

/// One socket as the records describe it.
#[derive(Debug, Clone, Copy)]
struct Pcb {
    local: SocketAddr,
    remote: SocketAddr,
    pid: u32,
    tcp_state: Option<u32>,
}

fn address(record: &[u8], at: usize, v4: bool) -> Option<IpAddr> {
    let bytes: [u8; 16] = record.get(at..at + 16)?.try_into().ok()?;
    Some(if v4 {
        IpAddr::V4(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]))
    } else {
        IpAddr::V6(Ipv6Addr::from(bytes))
    })
}

fn endpoints(record: &[u8]) -> Option<Pcb> {
    let v4 = record.get(INP_VFLAG)? & INP_IPV4 != 0;
    let port = |at| u16_at(record, at).map(u16::from_be);
    Some(Pcb {
        local: SocketAddr::new(address(record, INP_LADDR, v4)?, port(INP_LPORT)?),
        remote: SocketAddr::new(address(record, INP_FADDR, v4)?, port(INP_FPORT)?),
        pid: 0,
        tcp_state: None,
    })
}

/// Each socket's records follow each other, its `xinpcb_n` first.
fn parse(list: &[u8]) -> Vec<Pcb> {
    let mut out: Vec<Pcb> = Vec::new();
    let mut open = false;
    let mut rest = list.get(HEADER..).unwrap_or_default();
    while let (Some(len), Some(kind)) = (u32_at(rest, 0), u32_at(rest, 4)) {
        let len = len as usize;
        if len <= HEADER || len > rest.len() {
            break;
        }
        let record = &rest[..len];
        match kind {
            XSO_INPCB => {
                let pcb = endpoints(record);
                open = pcb.is_some();
                out.extend(pcb);
            }
            XSO_SOCKET if open => {
                if let (Some(p), Some(pid)) = (out.last_mut(), u32_at(record, SO_LAST_PID)) {
                    p.pid = pid;
                }
            }
            XSO_TCPCB if open => {
                if let Some(p) = out.last_mut() {
                    p.tcp_state = u32_at(record, TCP_STATE);
                }
            }
            _ => {}
        }
        rest = &rest[len.next_multiple_of(8).min(rest.len())..];
    }
    out
}

fn list(name: &str) -> Result<Vec<Pcb>> {
    ffi::sysctl_named(name)
        .map(|b| parse(&b))
        .ok_or_else(|| crate::Error::last("pcblist"))
}

/// macOS lets only the owner close its connections.
pub fn close_tcp(_local: SocketAddr, _remote: SocketAddr) -> Result<()> {
    Err(crate::unsupported())
}

/// How many sockets a list says there are, given or not.
fn announced(list: &[u8]) -> usize {
    u32_at(list, 4).unwrap_or(0) as usize
}

const PROC_PIDLISTFDS: i32 = 1;
const PROC_PIDFDSOCKETINFO: i32 = 3;
const FD_SOCKET: u32 = 2;
/// Most open files looked at in one process.
const MOST_FILES: usize = 65_536;

/// Size of `struct socket_fdinfo` and offsets in it.
const SOCKET_SIZE: usize = 792;
const SOCKET_ID: usize = 160;
const SOCKET_KIND: usize = 256;
const SOCKET_FPORT: usize = 264;
const SOCKET_LPORT: usize = 268;
const SOCKET_VFLAG: usize = 288;
const SOCKET_FADDR: usize = 296;
const SOCKET_LADDR: usize = 312;
const SOCKET_TCP_STATE: usize = 344;
const KIND_IN: u32 = 1;
const KIND_TCP: u32 = 2;
/// `IPPROTO_UDP`, at `SOCKET_PROTOCOL`: other datagram sockets are left out.
const SOCKET_PROTOCOL: usize = 180;
const UDP: u32 = 17;

/// The socket of a file descriptor: the kernel's ID for it and the rest.
fn socket(record: &[u8], pid: u32) -> Option<(u64, Connection)> {
    let kind = u32_at(record, SOCKET_KIND)?;
    let tcp = kind == KIND_TCP;
    if !tcp && !(kind == KIND_IN && u32_at(record, SOCKET_PROTOCOL)? == UDP) {
        return None;
    }
    let v4 = record.get(SOCKET_VFLAG)? & INP_IPV4 != 0;
    let port = |at| u16_at(record, at).map(u16::from_be);
    let local = SocketAddr::new(address(record, SOCKET_LADDR, v4)?, port(SOCKET_LPORT)?);
    let remote = SocketAddr::new(address(record, SOCKET_FADDR, v4)?, port(SOCKET_FPORT)?);
    let state = tcp
        .then(|| u32_at(record, SOCKET_TCP_STATE).map(TcpState::from_raw))
        .flatten();
    Some((
        ffi::u64_at(record, SOCKET_ID)?,
        Connection {
            protocol: if tcp { Protocol::Tcp } else { Protocol::Udp },
            local,
            remote: (tcp && state != Some(TcpState::Listen)).then_some(remote),
            state,
            pid,
        },
    ))
}

/// The sockets of every process that may be asked.
fn of_processes() -> Result<Vec<Connection>> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut processes = crate::process::table()?;
    // The one that opened a socket comes before those it handed it to.
    processes.sort_by_key(|p| p.create_time);
    for p in processes {
        // Refused for other accounts' processes, and for those just ended.
        let Ok(files) = ffi::pid_list::<libc::proc_fdinfo>(p.pid, PROC_PIDLISTFDS, 256, MOST_FILES)
        else {
            continue;
        };
        for f in files.iter().filter(|f| f.proc_fdtype == FD_SOCKET) {
            let Some((id, connection)) =
                ffi::fd_info_bytes(p.pid, f.proc_fd, PROC_PIDFDSOCKETINFO, SOCKET_SIZE)
                    .and_then(|r| socket(&r, p.pid))
            else {
                continue;
            };
            // One socket can be open twice, or in several processes.
            if connection.local.port() != 0 && (id == 0 || seen.insert(id)) {
                out.push(connection);
            }
        }
    }
    Ok(out)
}

pub fn connections() -> Result<Vec<Connection>> {
    let tcp =
        ffi::sysctl_named("net.inet.tcp.pcblist_n").ok_or_else(|| crate::Error::last("pcblist"))?;
    // The list changes while it is read, so a few may be missing.
    if parse(&tcp).len() * 2 < announced(&tcp) {
        return of_processes();
    }
    from_lists()
}

fn from_lists() -> Result<Vec<Connection>> {
    let mut out: Vec<Connection> = list("net.inet.tcp.pcblist_n")?
        .into_iter()
        .map(|p| {
            let state = TcpState::from_raw(p.tcp_state.unwrap_or(u32::MAX));
            Connection {
                protocol: Protocol::Tcp,
                local: p.local,
                remote: (state != TcpState::Listen).then_some(p.remote),
                state: Some(state),
                pid: p.pid,
            }
        })
        // Sockets that were never connected have no port yet.
        .filter(|c| c.local.port() != 0)
        .collect();
    out.extend(
        list("net.inet.udp.pcblist_n")?
            .into_iter()
            .filter(|p| p.local.port() != 0)
            .map(|p| Connection {
                protocol: Protocol::Udp,
                local: p.local,
                remote: None,
                state: None,
                pid: p.pid,
            }),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    #[test]
    fn processes_tell_the_same_as_the_lists() {
        let me = std::process::id();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = UdpSocket::bind("[::1]:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _server = listener.accept().unwrap();
        let ports = [
            listener.local_addr().unwrap(),
            udp.local_addr().unwrap(),
            client.local_addr().unwrap(),
        ];
        let own = |all: Vec<Connection>| {
            let mut own: Vec<String> = all
                .iter()
                .filter(|c| c.pid == me && ports.contains(&c.local))
                .map(|c| format!("{c:?}"))
                .collect();
            own.sort();
            own
        };
        let told = own(of_processes().unwrap());
        assert_eq!(told.len(), 4, "{told:?}");
        assert_eq!(told, own(from_lists().unwrap()));
    }

    #[test]
    fn a_shared_socket_belongs_to_the_older_process() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .stdin(std::os::fd::OwnedFd::from(listener.try_clone().unwrap()))
            .spawn()
            .unwrap();
        let all = of_processes();
        let _ = child.kill();
        let _ = child.wait();
        let owners: Vec<u32> = all
            .unwrap()
            .iter()
            .filter(|c| c.local == at)
            .map(|c| c.pid)
            .collect();
        assert_eq!(owners, [std::process::id()]);
    }

    #[test]
    fn finds_own_sockets() {
        let me = std::process::id();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let v6 = TcpListener::bind("[::1]:0").unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _server = listener.accept().unwrap();
        let all = connections().unwrap();
        let find = |protocol, local| {
            all.iter()
                .find(|c| c.protocol == protocol && c.local == local && c.pid == me)
                .unwrap_or_else(|| panic!("{local} not among {} sockets", all.len()))
        };
        // The accepted connection has the listener's address too.
        let at_listener: Vec<_> = all
            .iter()
            .filter(|c| c.pid == me && c.local == listener.local_addr().unwrap())
            .map(|c| (c.state, c.remote))
            .collect();
        assert_eq!(at_listener.len(), 2, "{at_listener:?}");
        assert!(at_listener.contains(&(Some(TcpState::Listen), None)));
        assert!(at_listener.contains(&(
            Some(TcpState::Established),
            Some(client.local_addr().unwrap())
        )));
        find(Protocol::Tcp, v6.local_addr().unwrap());
        find(Protocol::Udp, udp.local_addr().unwrap());
        let c = find(Protocol::Tcp, client.local_addr().unwrap());
        assert_eq!(c.state, Some(TcpState::Established));
        assert_eq!(c.remote, Some(listener.local_addr().unwrap()));
    }

    #[test]
    fn stops_at_a_damaged_list() {
        assert!(parse(&[]).is_empty());
        assert!(parse(&[0; 200]).is_empty());
        let mut d = vec![0u8; 24];
        d.extend(10_000u32.to_le_bytes());
        d.extend(XSO_INPCB.to_le_bytes());
        assert!(parse(&d).is_empty());
    }
}
