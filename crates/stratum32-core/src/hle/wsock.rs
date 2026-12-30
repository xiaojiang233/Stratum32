//! Winsock is offline by default. Only native hosts can grant outbound peers.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod native;
use crate::{Machine, Result};
use std::net::{Ipv4Addr, SocketAddrV4};

const INVALID_SOCKET: u32 = u32::MAX;
const SOCKET_ERROR: u32 = u32::MAX;
const WSAEWOULDBLOCK: u32 = 10035;
const WSAENOTSOCK: u32 = 10038;
const WSAENETUNREACH: u32 = 10051;
const WSAHOST_NOT_FOUND: u32 = 11001;
const WSANOTINITIALISED: u32 = 10093;

fn canonical(n: &str) -> &str {
    match n {
        "#1" => "accept",
        "#2" => "bind",
        "#3" => "closesocket",
        "#4" => "connect",
        "#5" => "getpeername",
        "#6" => "getsockname",
        "#7" => "getsockopt",
        "#8" => "htonl",
        "#9" => "htons",
        "#10" => "inet_addr",
        "#11" => "inet_ntoa",
        "#12" => "ioctlsocket",
        "#13" => "listen",
        "#14" => "ntohl",
        "#15" => "ntohs",
        "#16" => "recv",
        "#17" => "recvfrom",
        "#18" => "select",
        "#19" => "send",
        "#20" => "sendto",
        "#21" => "setsockopt",
        "#22" => "shutdown",
        "#23" => "socket",
        "#51" => "gethostbyaddr",
        "#52" => "gethostbyname",
        "#53" => "getprotobyname",
        "#54" => "getprotobynumber",
        "#55" => "getservbyname",
        "#56" => "getservbyport",
        "#57" => "gethostname",
        "#101" => "WSAAsyncSelect",
        "#102" => "WSAAsyncGetHostByAddr",
        "#103" => "WSAAsyncGetHostByName",
        "#108" => "WSACancelAsyncRequest",
        "#111" => "WSAGetLastError",
        "#112" => "WSASetLastError",
        "#115" => "WSAStartup",
        "#116" => "WSACleanup",
        "#1111" => "EnumProtocolsA",
        "#1112" => "EnumProtocolsW",
        other => other,
    }
}

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match canonical(n) {
        "WSAGetLastError" | "WSACleanup" | "WSACreateEvent" => 0,
        "closesocket"
        | "htonl"
        | "htons"
        | "ntohl"
        | "ntohs"
        | "inet_addr"
        | "inet_ntoa"
        | "gethostbyname"
        | "getprotobyname"
        | "getprotobynumber"
        | "WSASetLastError"
        | "WSACancelAsyncRequest"
        | "WSACloseEvent"
        | "WSAResetEvent"
        | "WSASetEvent" => 1,
        "listen" | "shutdown" | "gethostname" | "getservbyname" | "getservbyport"
        | "WSAStartup" => 2,
        "accept"
        | "bind"
        | "connect"
        | "getpeername"
        | "getsockname"
        | "ioctlsocket"
        | "socket"
        | "gethostbyaddr"
        | "WSAEnumProtocolsA"
        | "EnumProtocolsA"
        | "EnumProtocolsW"
        | "WSAEventSelect"
        | "WSAEnumNetworkEvents" => 3,
        "recv" | "send" | "WSAAsyncSelect" => 4,
        "getsockopt"
        | "setsockopt"
        | "select"
        | "WSAWaitForMultipleEvents"
        | "WSAGetOverlappedResult" => 5,
        "recvfrom" | "sendto" | "WSASocketA" | "WSASocketW" => 6,
        "WSAAddressToStringA"
        | "WSAAddressToStringW"
        | "WSAStringToAddressA"
        | "WSAStringToAddressW" => 5,
        "WSAIoctl" => 9,
        _ => return None,
    })
}

fn set_err(m: &mut Machine, err: u32) -> Result<()> {
    m.memory.write_u32(m.cpu.fs_base + 0x34, err)
}

fn sockaddr(peer: SocketAddrV4) -> [u8; 16] {
    let mut s = [0; 16];
    s[0] = 2;
    s[2..4].copy_from_slice(&peer.port().to_be_bytes());
    s[4..8].copy_from_slice(&peer.ip().octets());
    s
}

fn convert(m: &mut Machine, op: &str, a: &[u32]) -> Result<u32> {
    let error = |m: &mut Machine, code| crate::win::fail(m, code, SOCKET_ERROR);
    if m.win.wsa_started == 0 {
        return error(m, WSANOTINITIALISED);
    }
    if a[2] != 0 {
        return error(m, 10045);
    }
    if a[0] == 0 || a[4] == 0 {
        return error(m, 10014);
    }
    let Ok(cap) = m.memory.read_u32(a[4]) else {
        return error(m, 10014);
    };
    let wide = op.ends_with('W');
    let (bytes, needed) = if op.starts_with("WSAString") {
        if a[1] != 2 {
            return error(m, 10047);
        }
        let Ok(s) = m.memory.string(a[0], wide) else {
            return error(m, 10014);
        };
        let peer = if let Ok(addr) = s.parse::<Ipv4Addr>() {
            SocketAddrV4::new(addr, 0)
        } else if let Ok(peer) = s.parse::<SocketAddrV4>() {
            peer
        } else {
            return error(m, 10022);
        };
        (sockaddr(peer).to_vec(), 16)
    } else {
        if a[1] < 16 {
            return error(m, 10014);
        }
        let Ok(s) = m.memory.bytes(a[0], 16) else {
            return error(m, 10014);
        };
        if s[..2] != [2, 0] {
            return error(m, 10047);
        }
        let ip = Ipv4Addr::new(s[4], s[5], s[6], s[7]);
        let port = u16::from_be_bytes([s[2], s[3]]);
        let mut value = if port == 0 {
            ip.to_string()
        } else {
            SocketAddrV4::new(ip, port).to_string()
        };
        value.push('\0');
        // The text length is in characters (including the terminator), even for W.
        let needed = value.len() as u32;
        let bytes = if wide {
            value.encode_utf16().flat_map(u16::to_le_bytes).collect()
        } else {
            value.into_bytes()
        };
        (bytes, needed)
    };
    if m.memory.write_u32(a[4], needed).is_err()
        || cap < needed
        || a[3] == 0
        || m.memory.write(a[3], &bytes).is_err()
    {
        return error(m, 10014);
    }
    Ok(0)
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let op = canonical(n);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(value) = native::invoke(m, op, a) {
        return value;
    }
    match op {
        "WSAStartup" => {
            let low = a[0] & 255;
            let high = (a[0] >> 8) & 255;
            let ver = match low {
                0 => return Ok(10092),
                1 => 1 | high.min(1) << 8,
                2 => 2 | high.min(2) << 8,
                _ => 0x0202,
            };
            if a[1] == 0 {
                return Ok(10014);
            }
            let Ok(out) = m.memory.bytes_mut(a[1], 400) else {
                return Ok(10014);
            };
            out.fill(0);
            out[..2].copy_from_slice(&(ver as u16).to_le_bytes());
            out[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
            #[cfg(not(target_arch = "wasm32"))]
            let online = m.win.sockets.enabled();
            #[cfg(target_arch = "wasm32")]
            let online = false;
            let description = b"Stratum32 WinSock";
            out[4..4 + description.len()].copy_from_slice(description);
            let status: &[u8] = if online { b"Ready" } else { b"Offline" };
            out[261..261 + status.len()].copy_from_slice(status);
            m.win.wsa_started = m.win.wsa_started.saturating_add(1);
            set_err(m, 0)?;
            Ok(0)
        }
        "WSACleanup" => {
            if m.win.wsa_started == 0 {
                set_err(m, WSANOTINITIALISED)?;
                return Ok(SOCKET_ERROR);
            }
            m.win.wsa_started -= 1;
            #[cfg(not(target_arch = "wasm32"))]
            if m.win.wsa_started == 0 {
                m.win.sockets.clear();
            }
            set_err(m, 0)?;
            Ok(0)
        }
        "WSAGetLastError" => m.memory.read_u32(m.cpu.fs_base + 0x34),
        "WSASetLastError" => {
            set_err(m, a[0])?;
            Ok(0)
        }
        "htonl" | "ntohl" => Ok(a[0].swap_bytes()),
        "htons" | "ntohs" => Ok((a[0] as u16).swap_bytes() as u32),
        "inet_addr" => {
            let s = m.memory.string(a[0], false)?;
            let parts: Vec<&str> = s.split('.').collect();
            if parts.len() != 4 {
                return Ok(u32::MAX);
            }
            let mut out = [0u8; 4];
            for (i, p) in parts.iter().enumerate() {
                let Ok(v) = p.parse::<u8>() else {
                    return Ok(u32::MAX);
                };
                out[i] = v;
            }
            Ok(u32::from_le_bytes(out))
        }
        "inet_ntoa" => {
            let b = a[0].to_le_bytes();
            let s = format!("{}.{}.{}.{}\0", b[0], b[1], b[2], b[3]);
            let p = m.heap.alloc(&mut m.memory, s.len() as u32, false)?;
            if p != 0 {
                m.memory.write(p, s.as_bytes())?;
            }
            Ok(p)
        }
        "gethostname" => {
            if m.win.wsa_started == 0 {
                set_err(m, WSANOTINITIALISED)?;
                return Ok(SOCKET_ERROR);
            }
            let name = b"STRATUM32\0";
            if (a[1] as usize) < name.len() {
                set_err(m, 10014)?;
                return Ok(SOCKET_ERROR);
            }
            m.memory.write(a[0], name)?;
            set_err(m, 0)?;
            Ok(0)
        }
        "gethostbyname" | "gethostbyaddr" | "getprotobyname" | "getprotobynumber"
        | "getservbyname" | "getservbyport" => {
            set_err(
                m,
                if m.win.wsa_started != 0 {
                    WSAHOST_NOT_FOUND
                } else {
                    WSANOTINITIALISED
                },
            )?;
            Ok(0)
        }
        "socket" | "WSASocketA" | "WSASocketW" => {
            set_err(
                m,
                if m.win.wsa_started != 0 {
                    WSAENETUNREACH
                } else {
                    WSANOTINITIALISED
                },
            )?;
            Ok(INVALID_SOCKET)
        }
        "closesocket" | "shutdown" => {
            set_err(m, WSAENOTSOCK)?;
            Ok(SOCKET_ERROR)
        }
        "bind" | "connect" | "listen" | "accept" | "send" | "sendto" | "recv" | "recvfrom"
        | "getsockopt" | "setsockopt" | "ioctlsocket" | "getsockname" | "getpeername" => {
            set_err(
                m,
                if m.win.wsa_started != 0 {
                    WSAENETUNREACH
                } else {
                    WSANOTINITIALISED
                },
            )?;
            Ok(SOCKET_ERROR)
        }
        "select" => {
            set_err(m, 0)?;
            Ok(0)
        }
        "WSAAsyncSelect" | "WSACancelAsyncRequest" => {
            set_err(m, WSAEWOULDBLOCK)?;
            Ok(SOCKET_ERROR)
        }
        "WSAEnumProtocolsA" | "EnumProtocolsA" | "EnumProtocolsW" => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 0)?;
            }
            set_err(m, 0)?;
            Ok(0)
        }
        "WSAAddressToStringA"
        | "WSAAddressToStringW"
        | "WSAStringToAddressA"
        | "WSAStringToAddressW" => convert(m, op, a),
        "WSACreateEvent" => Ok(0),
        "WSACloseEvent" | "WSAResetEvent" | "WSASetEvent" => {
            set_err(m, WSAENETUNREACH)?;
            Ok(0)
        }
        "WSAEventSelect" | "WSAEnumNetworkEvents" | "WSAIoctl" | "WSAGetOverlappedResult" => {
            set_err(m, WSAENOTSOCK)?;
            Ok(SOCKET_ERROR)
        }
        "WSAWaitForMultipleEvents" => {
            set_err(m, 0)?;
            Ok(258) // WSA_WAIT_TIMEOUT
        }
        _ => Err(format!("unimplemented WinSock API {n}")),
    }
}
