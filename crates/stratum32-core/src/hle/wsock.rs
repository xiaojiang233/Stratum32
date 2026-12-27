//! Clean-room offline ws2_32.dll / wsock32.dll subset.
//! Reports honest WinSock offline errors (WSAENETUNREACH / WSAHOST_NOT_FOUND)
//! with zero host network access.
use crate::{Machine, Result};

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

fn set_err(m: &mut Machine, err: u32) -> u32 {
    m.win.wsa_error = err;
    err
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let op = canonical(n);
    match op {
        "WSAStartup" => {
            let ver = a[0] & 0xffff;
            let out = a[1];
            if out == 0 {
                return Ok(10014); // WSAEFAULT
            }
            m.memory.bytes_mut(out, 400)?.fill(0);
            m.memory.write_u16(out, ver as u16)?; // wVersion
            m.memory.write_u16(out + 2, 0x0202)?; // wHighVersion (2.2)
            let desc = b"Stratum32 Offline WinSock\0";
            m.memory.write(out + 4, desc)?;
            let status = b"Offline\0";
            m.memory.write(out + 261, status)?;
            m.win.wsa_started = true;
            set_err(m, 0);
            Ok(0)
        }
        "WSACleanup" => {
            m.win.wsa_started = false;
            set_err(m, 0);
            Ok(0)
        }
        "WSAGetLastError" => Ok(m.win.wsa_error),
        "WSASetLastError" => {
            set_err(m, a[0]);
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
            if !m.win.wsa_started {
                set_err(m, WSANOTINITIALISED);
                return Ok(SOCKET_ERROR);
            }
            let name = b"STRATUM32\0";
            if (a[1] as usize) < name.len() {
                set_err(m, 10014);
                return Ok(SOCKET_ERROR);
            }
            m.memory.write(a[0], name)?;
            set_err(m, 0);
            Ok(0)
        }
        "gethostbyname" | "gethostbyaddr" | "getprotobyname" | "getprotobynumber"
        | "getservbyname" | "getservbyport" => {
            set_err(
                m,
                if m.win.wsa_started {
                    WSAHOST_NOT_FOUND
                } else {
                    WSANOTINITIALISED
                },
            );
            Ok(0)
        }
        "socket" | "WSASocketA" | "WSASocketW" => {
            set_err(
                m,
                if m.win.wsa_started {
                    WSAENETUNREACH
                } else {
                    WSANOTINITIALISED
                },
            );
            Ok(INVALID_SOCKET)
        }
        "closesocket" | "shutdown" => {
            set_err(m, WSAENOTSOCK);
            Ok(SOCKET_ERROR)
        }
        "bind" | "connect" | "listen" | "accept" | "send" | "sendto" | "recv" | "recvfrom"
        | "getsockopt" | "setsockopt" | "ioctlsocket" | "getsockname" | "getpeername" => {
            set_err(
                m,
                if m.win.wsa_started {
                    WSAENETUNREACH
                } else {
                    WSANOTINITIALISED
                },
            );
            Ok(SOCKET_ERROR)
        }
        "select" => {
            set_err(m, 0);
            Ok(0)
        }
        "WSAAsyncSelect" | "WSACancelAsyncRequest" => {
            set_err(m, WSAEWOULDBLOCK);
            Ok(SOCKET_ERROR)
        }
        "WSAEnumProtocolsA" | "EnumProtocolsA" | "EnumProtocolsW" => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 0)?;
            }
            set_err(m, 0);
            Ok(0)
        }
        "WSAAddressToStringA"
        | "WSAAddressToStringW"
        | "WSAStringToAddressA"
        | "WSAStringToAddressW" => {
            set_err(m, WSAENETUNREACH);
            Ok(SOCKET_ERROR)
        }
        "WSACreateEvent" => Ok(0),
        "WSACloseEvent" | "WSAResetEvent" | "WSASetEvent" => {
            set_err(m, WSAENETUNREACH);
            Ok(0)
        }
        "WSAEventSelect" | "WSAEnumNetworkEvents" | "WSAIoctl" | "WSAGetOverlappedResult" => {
            set_err(m, WSAENOTSOCK);
            Ok(SOCKET_ERROR)
        }
        "WSAWaitForMultipleEvents" => {
            set_err(m, 0);
            Ok(258) // WSA_WAIT_TIMEOUT
        }
        _ => Err(format!("unimplemented WinSock API {n}")),
    }
}
