//! Isolated guest handles. Fixed peers are the default policy. Only an
//! explicit full grant enables DNS, arbitrary IPv4 destinations and UDP bind.
use crate::{memory::Memory, Machine};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Error, ErrorKind as Kind, Read, Write},
    net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket},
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
    handles: BTreeMap<u32, Handle>,
    seq: u32,
    full: bool,
    // gethostbyname returns thread-local guest pointers, valid until the next lookup.
    hostents: BTreeMap<u32, u32>,
}

// A guest can configure its socket before bind or connect creates a host
// endpoint. Keep these settings on the handle across endpoint replacement.
struct Handle {
    socket: Socket,
    nonblocking: bool,
    broadcast: bool,
    nodelay: bool,
}

enum Socket {
    Stream(Option<TcpStream>),
    Datagram(Option<UdpSocket>),
}

impl Handle {
    fn option(&mut self, mem: &mut Memory, a: &[u32], set: bool, full: bool) -> Wsa<u32> {
        const SOL_SOCKET: u32 = 0xffff;
        const SO_TYPE: u32 = 0x1008;
        const SO_ERROR: u32 = 0x1007;
        const SO_BROADCAST: u32 = 0x20;
        const TCP_NODELAY: u32 = 1;
        const NO_OPTION: u32 = 10042;
        let (level, opt, ptr, len) = (a[1], a[2], a[3], a[4]);
        if ptr == 0 || len == 0 {
            return Err(FAULT);
        }
        if set {
            if (len as i32) < 4 {
                return Err(FAULT);
            }
            let on = mem.read_u32(ptr).map_err(|_| FAULT)? != 0;
            match (&self.socket, level, opt) {
                (Socket::Datagram(sock), SOL_SOCKET, SO_BROADCAST) => {
                    if on && !full {
                        return Err(DENIED);
                    }
                    if let Some(s) = sock {
                        s.set_broadcast(on).map_err(wsa)?
                    }
                    self.broadcast = on;
                }
                (Socket::Stream(sock), 6, TCP_NODELAY) => {
                    if let Some(s) = sock {
                        s.set_nodelay(on).map_err(wsa)?
                    }
                    self.nodelay = on;
                }
                _ => return Err(NO_OPTION),
            }
            return Ok(0);
        }
        // Validate both out parameters before take_error clears host state.
        if (mem.read_u32(len).map_err(|_| FAULT)? as i32) < 4 {
            return Err(FAULT);
        }
        mem.bytes_mut(len, 4).map_err(|_| FAULT)?;
        mem.bytes_mut(ptr, 4).map_err(|_| FAULT)?;
        let value = match (&self.socket, level, opt) {
            (Socket::Stream(_), SOL_SOCKET, SO_TYPE) => 1,
            (Socket::Datagram(_), SOL_SOCKET, SO_TYPE) => 2,
            (Socket::Datagram(_), SOL_SOCKET, SO_BROADCAST) => self.broadcast as u32,
            (Socket::Stream(_), 6, TCP_NODELAY) => self.nodelay as u32,
            (socket, SOL_SOCKET, SO_ERROR) => match socket {
                Socket::Datagram(Some(s)) => s.take_error(),
                Socket::Stream(Some(s)) => s.take_error(),
                _ => Ok(None),
            }
            .map_err(wsa)?
            .map_or(0, wsa),
            _ => return Err(NO_OPTION),
        };
        mem.write_u32(ptr, value).map_err(|_| FAULT)?;
        mem.write_u32(len, 4).map_err(|_| FAULT)?;
        Ok(0)
    }
}

impl Machine {
    /// Opt this machine into unrestricted destination selection. Invalidate
    /// all open sockets on a change so a revoked peer cannot remain usable.
    pub fn set_network_full(&mut self, enabled: bool) {
        let sockets = &mut self.win.sockets;
        if sockets.full != enabled {
            sockets.clear();
            sockets.full = enabled;
        }
    }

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

fn datagram(local: SocketAddrV4, nonblocking: bool, broadcast: bool) -> Wsa<UdpSocket> {
    let s = UdpSocket::bind(local).map_err(wsa)?;
    s.set_nonblocking(nonblocking).map_err(wsa)?;
    if broadcast {
        s.set_broadcast(true).map_err(wsa)?;
    }
    s.set_read_timeout(Some(TIMEOUT)).map_err(wsa)?;
    s.set_write_timeout(Some(TIMEOUT)).map_err(wsa)?;
    Ok(s)
}

impl Sockets {
    pub fn enabled(&self) -> bool {
        self.full || !self.tcp.is_empty() || !self.udp.is_empty()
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
            (1, 0 | 6) if self.full || !self.tcp.is_empty() => Socket::Stream(None),
            (2, 0 | 17) if self.full || !self.udp.is_empty() => Socket::Datagram(None),
            (1, 0 | 6) | (2, 0 | 17) => return Err(DENIED),
            _ => return Err(10043),
        };
        loop {
            self.seq = self.seq.wrapping_add(1) & 0xff_ffff;
            let h = 0x5300_0000 | self.seq;
            if let std::collections::btree_map::Entry::Vacant(v) = self.handles.entry(h) {
                v.insert(Handle {
                    socket: s,
                    nonblocking: false,
                    broadcast: false,
                    nodelay: false,
                });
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
        let handle = self.handles.get_mut(&a[0]).ok_or(NO_SOCKET)?;
        if n == "setsockopt" || n == "getsockopt" {
            return handle.option(mem, a, n == "setsockopt", self.full);
        }
        let s = &mut handle.socket;
        let nonblocking = handle.nonblocking;
        let ephemeral = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        let io_error = |err: Error| {
            if nonblocking && err.kind() == Kind::WouldBlock {
                super::WSAEWOULDBLOCK
            } else {
                wsa(err)
            }
        };
        match n {
            "ioctlsocket" if a[1] == 0x8004667e => {
                // FIONBIO
                if a[2] == 0 {
                    return Err(FAULT);
                }
                let on = mem.read_u32(a[2]).map_err(|_| FAULT)? != 0;
                match &*s {
                    Socket::Datagram(Some(sock)) => sock.set_nonblocking(on).map_err(wsa)?,
                    Socket::Stream(Some(sock)) => sock.set_nonblocking(on).map_err(wsa)?,
                    Socket::Stream(None) if on => return Err(UNSUPPORTED),
                    _ => {}
                }
                handle.nonblocking = on;
            }
            "bind" if self.full => {
                let Socket::Datagram(slot) = s else {
                    return Err(UNSUPPORTED);
                };
                if slot.is_some() {
                    return Err(INVALID);
                }
                *slot = Some(datagram(
                    address(mem, a[1], a[2])?,
                    nonblocking,
                    handle.broadcast,
                )?);
            }
            "connect" => {
                let peer = address(mem, a[1], a[2])?;
                match s {
                    Socket::Stream(slot) => {
                        if !self.full && !self.tcp.contains(&peer) {
                            return Err(DENIED);
                        }
                        if slot.is_some() {
                            return Err(10056);
                        }
                        let socket =
                            TcpStream::connect_timeout(&peer.into(), TIMEOUT).map_err(wsa)?;
                        socket.set_read_timeout(Some(TIMEOUT)).map_err(wsa)?;
                        socket.set_write_timeout(Some(TIMEOUT)).map_err(wsa)?;
                        if handle.nodelay {
                            socket.set_nodelay(true).map_err(wsa)?;
                        }
                        *slot = Some(socket);
                    }
                    Socket::Datagram(slot) => {
                        if !self.full && !self.udp.contains(&peer) {
                            return Err(DENIED);
                        }
                        if self.full {
                            if slot.is_none() {
                                *slot = Some(datagram(ephemeral, nonblocking, handle.broadcast)?);
                            }
                            slot.as_ref().unwrap().connect(peer).map_err(wsa)?;
                        } else {
                            // An OS-connected socket only receives from the authorized peer.
                            let sock = datagram(ephemeral, nonblocking, handle.broadcast)?;
                            sock.connect(peer).map_err(wsa)?;
                            *slot = Some(sock);
                        }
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
                let peek = a[3] == 2 && n.starts_with("recv"); // MSG_PEEK
                if a[3] != 0 && !peek {
                    return Err(UNSUPPORTED);
                }
                if a[1] == 0 && len != 0 {
                    return Err(FAULT);
                }
                if n.starts_with("send") {
                    let data = mem.bytes(a[1], len).map_err(|_| FAULT)?;
                    if n == "sendto" && a[4] != 0 {
                        let peer = address(mem, a[4], a[5])?;
                        if !self.full && !self.udp.contains(&peer) {
                            return Err(DENIED);
                        }
                        let Socket::Datagram(slot) = s else {
                            return Err(UNSUPPORTED);
                        };
                        if self.full {
                            if slot.is_none() {
                                *slot = Some(datagram(ephemeral, nonblocking, handle.broadcast)?);
                            }
                            return slot
                                .as_ref()
                                .unwrap()
                                .send_to(data, peer)
                                .map(|n| n as u32)
                                .map_err(io_error);
                        }
                        if !slot
                            .as_ref()
                            .is_some_and(|udp| udp.peer_addr().ok() == Some(peer.into()))
                        {
                            let sock = datagram(ephemeral, nonblocking, handle.broadcast)?;
                            sock.connect(peer).map_err(wsa)?;
                            *slot = Some(sock);
                        }
                    }
                    return match s {
                        Socket::Stream(Some(sock)) => sock.write(data),
                        Socket::Datagram(Some(sock)) => sock.send(data),
                        _ => return Err(NOT_CONNECTED),
                    }
                    .map(|v| v as u32)
                    .map_err(io_error);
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
                    return if peek { sock.peek(dst) } else { sock.read(dst) }
                        .map(|v| v as u32)
                        .map_err(io_error);
                }
                let Socket::Datagram(Some(sock)) = s else {
                    return Err(NOT_CONNECTED);
                };
                let mut buffer = vec![0; len.saturating_add(1).min(65536)];
                let (count, peer) = if peek {
                    sock.peek_from(&mut buffer)
                } else {
                    sock.recv_from(&mut buffer)
                }
                .map_err(io_error)?;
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

fn lookup(m: &mut Machine, ptr: u32) -> Wsa<u32> {
    if m.win.wsa_started == 0 {
        return Err(super::WSANOTINITIALISED);
    }
    if ptr == 0 {
        return Err(FAULT);
    }
    let name = m.memory.string(ptr, false).map_err(|_| FAULT)?;
    if name.is_empty()
        || name.len() > 253
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(super::WSAHOST_NOT_FOUND);
    }
    let addresses: Vec<_> = (name.as_str(), 0)
        .to_socket_addrs()
        .map_err(|_| super::WSAHOST_NOT_FOUND)?
        .filter_map(|a| {
            if let SocketAddr::V4(a) = a {
                Some(a.ip().octets())
            } else {
                None
            }
        })
        .take(16)
        .collect();
    if addresses.is_empty() {
        return Err(super::WSAHOST_NOT_FOUND);
    }
    // 16-byte hostent, empty alias list, 17 address pointers, 16 IPv4s, name.
    const SIZE: u32 = 416;
    let slot = m.win.sockets.hostents.entry(m.cpu.fs_base).or_default();
    if m.heap.size(*slot).is_none_or(|n| n < SIZE) {
        *slot = m
            .heap
            .alloc(&mut m.memory, SIZE, true)
            .map_err(|_| 10055u32)?;
        if *slot == 0 {
            return Err(10055);
        }
    }
    let base = *slot;
    let buf = m.memory.bytes_mut(base, SIZE as usize).map_err(|_| FAULT)?;
    buf.fill(0);
    for (i, n) in [base + 152, base + 16, 0x00040002, base + 20]
        .into_iter()
        .enumerate()
    {
        buf[i * 4..][..4].copy_from_slice(&n.to_le_bytes());
    }
    for (i, addr) in addresses.iter().enumerate() {
        let at = 88 + i * 4;
        buf[20 + i * 4..][..4].copy_from_slice(&(base + at as u32).to_le_bytes());
        buf[at..][..4].copy_from_slice(addr);
    }
    buf[152..][..name.len()].copy_from_slice(name.as_bytes());
    Ok(base)
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Option<crate::Result<u32>> {
    if n == "gethostbyname" && m.win.sockets.full {
        return Some(match lookup(m, a[0]) {
            Ok(address) => Ok(address),
            Err(e) => crate::win::fail(m, e, 0),
        });
    }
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
