//! Explicitly granted, outbound IPv4 peers. The guest never receives a host
//! descriptor and may not nominate a hostname, listener or local bind address.
use crate::{memory::Memory, Machine};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Error, ErrorKind as Kind, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, UdpSocket},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(3);
const FAULT: u32 = 10014;
const INVALID: u32 = 10022;
const NO_SOCKET: u32 = 10038;
const NOT_CONNECTED: u32 = 10057;
const UNSUPPORTED: u32 = 10045;
const DENIED: u32 = 10013;
const TOO_LARGE: u32 = 10040;
type Wsa<T> = std::result::Result<T, u32>;

#[derive(Default)]
pub(crate) struct Sockets {
    tcp: BTreeSet<SocketAddrV4>,
    udp: BTreeSet<SocketAddrV4>,
    handles: BTreeMap<u32, Socket>,
    seq: u32,
}

enum Socket {
    Stream(Option<TcpStream>),
    Datagram(Option<UdpSocket>),
}

impl Machine {
    /// Grant one literal remote address to this VM only. Called by the host.
    pub fn allow_tcp(&mut self, peer: SocketAddrV4) -> crate::Result<()> {
        grant(&mut self.win.sockets.tcp, peer)
    }
    pub fn allow_udp(&mut self, peer: SocketAddrV4) -> crate::Result<()> {
        grant(&mut self.win.sockets.udp, peer)
    }
}

fn grant(peers: &mut BTreeSet<SocketAddrV4>, peer: SocketAddrV4) -> crate::Result<()> {
    if peer.port() == 0
        || peer.ip().is_unspecified()
        || peer.ip().is_broadcast()
        || peer.ip().is_multicast()
    {
        return Err("expected a single unicast IPv4 peer and nonzero port".into());
    }
    peers.insert(peer);
    Ok(())
}

fn wsa(e: Error) -> u32 {
    match e.kind() {
        Kind::WouldBlock | Kind::TimedOut => 10060,
        Kind::PermissionDenied => DENIED,
        Kind::ConnectionRefused => 10061,
        Kind::ConnectionAborted => 10053,
        Kind::BrokenPipe | Kind::ConnectionReset => 10054,
        Kind::NotConnected => NOT_CONNECTED,
        Kind::AddrInUse => 10048,
        Kind::AddrNotAvailable => 10049,
        Kind::InvalidInput => INVALID,
        _ => 10051,
    }
}

fn address(mem: &Memory, p: u32, len: u32) -> Wsa<SocketAddrV4> {
    if p == 0 || (len as i32) < 16 {
        return Err(FAULT);
    }
    let s = mem.bytes(p, 16).map_err(|_| FAULT)?;
    if s[..2] != [2, 0] {
        return Err(10047);
    }
    Ok(SocketAddrV4::new(
        Ipv4Addr::new(s[4], s[5], s[6], s[7]),
        u16::from_be_bytes([s[2], s[3]]),
    ))
}

fn check_output(mem: &mut Memory, p: u32, lp: u32) -> Wsa<()> {
    if p == 0 || lp == 0 || (mem.read_u32(lp).map_err(|_| FAULT)? as i32) < 16 {
        return Err(FAULT);
    }
    mem.bytes_mut(lp, 4).map_err(|_| FAULT)?;
    mem.bytes_mut(p, 16).map_err(|_| FAULT)?;
    Ok(())
}

fn put_address(mem: &mut Memory, p: u32, lp: u32, peer: SocketAddr) -> Wsa<()> {
    let SocketAddr::V4(addr) = peer else {
        return Err(10047);
    };
    mem.write(p, &super::sockaddr(addr)).map_err(|_| FAULT)?;
    mem.write_u32(lp, 16).map_err(|_| FAULT)
}

fn datagram(peer: SocketAddrV4) -> Wsa<UdpSocket> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(wsa)?;
    s.set_read_timeout(Some(TIMEOUT)).map_err(wsa)?;
    s.set_write_timeout(Some(TIMEOUT)).map_err(wsa)?;
    // Connecting the OS socket filters incoming datagrams by the approved peer.
    s.connect(peer).map_err(wsa)?;
    Ok(s)
}

impl Sockets {
    pub fn enabled(&self) -> bool {
        !self.tcp.is_empty() || !self.udp.is_empty()
    }
    pub fn clear(&mut self) {
        self.handles.clear();
    }

    fn open(&mut self, a: &[u32]) -> Wsa<u32> {
        if a[0] != 2 {
            return Err(10047);
        }
        if a.len() > 3 && (a[3] != 0 || a[4] != 0 || a[5] & !1 != 0) {
            return Err(UNSUPPORTED);
        }
        if self.handles.len() >= 32 {
            return Err(10024);
        }
        let s = match (a[1], a[2]) {
            (1, 0 | 6) if !self.tcp.is_empty() => Socket::Stream(None),
            (2, 0 | 17) if !self.udp.is_empty() => Socket::Datagram(None),
            (1, 0 | 6) | (2, 0 | 17) => return Err(DENIED),
            _ => return Err(10043),
        };
        loop {
            self.seq = self.seq.wrapping_add(1) & 0xff_ffff;
            let h = 0x5300_0000 | self.seq;
            if let std::collections::btree_map::Entry::Vacant(v) = self.handles.entry(h) {
                v.insert(s);
                return Ok(h);
            }
        }
    }

    fn call(&mut self, mem: &mut Memory, n: &str, a: &[u32]) -> Wsa<u32> {
        if matches!(n, "socket" | "WSASocketA" | "WSASocketW") {
            return self.open(a);
        }
        if n == "closesocket" {
            self.handles.remove(&a[0]).ok_or(NO_SOCKET)?;
            return Ok(0);
        }
        if n == "select" {
            return Err(UNSUPPORTED);
        }
        let s = self.handles.get_mut(&a[0]).ok_or(NO_SOCKET)?;
        match n {
            "connect" => {
                let peer = address(mem, a[1], a[2])?;
                match s {
                    Socket::Stream(slot) => {
                        if !self.tcp.contains(&peer) {
                            return Err(DENIED);
                        }
                        if slot.is_some() {
                            return Err(10056);
                        }
                        let socket =
                            TcpStream::connect_timeout(&peer.into(), TIMEOUT).map_err(wsa)?;
                        socket.set_read_timeout(Some(TIMEOUT)).map_err(wsa)?;
                        socket.set_write_timeout(Some(TIMEOUT)).map_err(wsa)?;
                        *slot = Some(socket);
                    }
                    Socket::Datagram(slot) => {
                        if !self.udp.contains(&peer) {
                            return Err(DENIED);
                        }
                        *slot = Some(datagram(peer)?);
                    }
                }
            }
            "shutdown" => {
                let Socket::Stream(Some(sock)) = s else {
                    return Err(NOT_CONNECTED);
                };
                let how = match a[1] {
                    0 => Shutdown::Read,
                    1 => Shutdown::Write,
                    2 => Shutdown::Both,
                    _ => return Err(INVALID),
                };
                sock.shutdown(how).map_err(wsa)?;
            }
            "getpeername" | "getsockname" => {
                check_output(mem, a[1], a[2])?;
                let remote = n == "getpeername";
                let peer = match s {
                    Socket::Stream(Some(sock)) => {
                        if remote {
                            sock.peer_addr()
                        } else {
                            sock.local_addr()
                        }
                    }
                    Socket::Datagram(Some(sock)) => {
                        if remote {
                            sock.peer_addr()
                        } else {
                            sock.local_addr()
                        }
                    }
                    _ => return Err(NOT_CONNECTED),
                }
                .map_err(wsa)?;
                put_address(mem, a[1], a[2], peer)?;
            }
            "send" | "sendto" | "recv" | "recvfrom" => {
                let len = a[2] as usize;
                if len > 1024 * 1024
                    || matches!(s, Socket::Datagram(_)) && len > 65507 && n.starts_with("send")
                {
                    return Err(TOO_LARGE);
                }
                if a[3] != 0 {
                    return Err(UNSUPPORTED);
                }
                if a[1] == 0 && len != 0 {
                    return Err(FAULT);
                }
                if n.starts_with("send") {
                    let data = mem.bytes(a[1], len).map_err(|_| FAULT)?;
                    if n == "sendto" && a[4] != 0 {
                        let peer = address(mem, a[4], a[5])?;
                        if !self.udp.contains(&peer) {
                            return Err(DENIED);
                        }
                        let Socket::Datagram(slot) = s else {
                            return Err(UNSUPPORTED);
                        };
                        if !slot
                            .as_ref()
                            .is_some_and(|udp| udp.peer_addr().ok() == Some(peer.into()))
                        {
                            *slot = Some(datagram(peer)?);
                        }
                    }
                    return match s {
                        Socket::Stream(Some(sock)) => sock.write(data),
                        Socket::Datagram(Some(sock)) => sock.send(data),
                        _ => return Err(NOT_CONNECTED),
                    }
                    .map(|v| v as u32)
                    .map_err(wsa);
                }
                let from = n == "recvfrom" && a[4] != 0;
                if from {
                    check_output(mem, a[4], a[5])?;
                }
                // Validate the complete destination before consuming any host data.
                let dst = mem.bytes_mut(a[1], len).map_err(|_| FAULT)?;
                if let Socket::Stream(Some(sock)) = s {
                    if from {
                        return Err(UNSUPPORTED);
                    }
                    return sock.read(dst).map(|v| v as u32).map_err(wsa);
                }
                let Socket::Datagram(Some(sock)) = s else {
                    return Err(NOT_CONNECTED);
                };
                let mut buffer = vec![0; len.saturating_add(1).min(65536)];
                let (count, peer) = sock.recv_from(&mut buffer).map_err(wsa)?;
                let copy = count.min(len);
                dst[..copy].copy_from_slice(&buffer[..copy]);
                if from {
                    put_address(mem, a[4], a[5], peer)?;
                }
                if count > len {
                    return Err(TOO_LARGE);
                }
                return Ok(count as u32);
            }
            _ => return Err(UNSUPPORTED),
        }
        Ok(0)
    }
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Option<crate::Result<u32>> {
    if !m.win.sockets.enabled()
        || !matches!(
            n,
            "socket"
                | "WSASocketA"
                | "WSASocketW"
                | "closesocket"
                | "connect"
                | "shutdown"
                | "getpeername"
                | "getsockname"
                | "send"
                | "sendto"
                | "recv"
                | "recvfrom"
                | "select"
                | "bind"
                | "listen"
                | "accept"
                | "getsockopt"
                | "setsockopt"
                | "ioctlsocket"
        )
    {
        return None;
    }
    let result = if m.win.wsa_started == 0 {
        Err(super::WSANOTINITIALISED)
    } else {
        m.win.sockets.call(&mut m.memory, n, a)
    };
    Some(match result {
        Ok(v) => Ok(v),
        Err(err) => crate::win::fail(m, err, super::SOCKET_ERROR),
    })
}
