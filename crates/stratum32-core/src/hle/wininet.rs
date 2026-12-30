//! Synchronous WinINet over an asynchronous host request. Nothing in this module
//! opens a socket. The host must opt in and independently authorize each URL.
use crate::{bridge::Action, win::fail, Machine, Result};
use std::collections::BTreeMap;

const MAX_BODY: usize = 8 << 20;
const MAX_HANDLES: usize = 64;
const WRONG_TYPE: u32 = 12018;
const WRONG_STATE: u32 = 12019;
const UNSUPPORTED: u32 = 50;
const INVALID: u32 = 87;
const NO_HEADER: u32 = 12150;

struct Response {
    status: u32,
    content_type: String,
    bytes: Vec<u8>,
    pos: usize,
}
enum Kind {
    Session,
    Connection(String, u16),
    Request {
        url: String,
        method: String,
        reply: Option<Response>,
    },
}
struct Handle {
    parent: u32,
    kind: Kind,
}
struct Transfer {
    handle: u32,
    url: String,
    method: String,
    headers: String,
    data: Vec<u8>,
    result: Option<std::result::Result<Response, u32>>,
}
#[derive(Default)]
pub(crate) struct Internet {
    enabled: bool,
    full: bool,
    next: u32,
    handles: BTreeMap<u32, Handle>,
    pending: Option<Transfer>,
}

impl Internet {
    fn insert(&mut self, parent: u32, kind: Kind) -> u32 {
        loop {
            self.next = self.next.wrapping_add(1) & 0xff_ffff;
            let id = 0x5700_0000 | self.next;
            if let std::collections::btree_map::Entry::Vacant(entry) = self.handles.entry(id) {
                entry.insert(Handle { parent, kind });
                return id;
            }
        }
    }

    fn close(&mut self, id: u32) {
        self.handles.remove(&id);
        while let Some(child) = self
            .handles
            .iter()
            .find_map(|(&h, obj)| (obj.parent == id).then_some(h))
        {
            self.close(child);
        }
    }
}
impl Machine {
    pub fn set_internet_enabled(&mut self, enabled: bool) {
        self.set_internet_access(enabled, false);
    }

    /// Only the host can grant access. Revoking while a thunk is suspended
    /// must not reissue its upload after another grant.
    pub fn set_internet_access(&mut self, enabled: bool, full: bool) {
        let net = &mut self.internet;
        if let Some(pending) = net.pending.as_mut() {
            pending.result = Some(Err(12017));
        }
        net.enabled = enabled;
        net.full = enabled && full;
    }

    pub fn internet_full(&self) -> bool {
        self.internet.full
    }

    pub fn internet_method(&self) -> Option<&str> {
        self.internet.pending.as_ref().map(|p| p.method.as_str())
    }
    pub fn internet_headers(&self) -> Option<&str> {
        self.internet.pending.as_ref().map(|p| p.headers.as_str())
    }
    pub fn internet_upload(&self) -> Option<&[u8]> {
        self.internet.pending.as_ref().map(|p| p.data.as_slice())
    }

    pub fn internet_enabled(&self) -> bool {
        self.internet.enabled
    }

    pub fn internet_request(&self) -> Option<&str> {
        let pending = self.internet.pending.as_ref()?;
        pending.result.is_none().then_some(&pending.url)
    }

    /// Complete the one suspended thunk. Do not re-enter guest code here.
    pub fn complete_internet(
        &mut self,
        status: u32,
        content_type: &str,
        body: &[u8],
        error: u32,
    ) -> bool {
        let Some(p) = self.internet.pending.as_mut() else {
            return false;
        };
        if p.result.is_some() {
            return false;
        }
        let used: usize = self
            .internet
            .handles
            .iter()
            .filter_map(|(&h, handle)| match &handle.kind {
                Kind::Request { reply: Some(r), .. } if p.handle != h => Some(r.bytes.len()),
                _ => None,
            })
            .sum();
        p.result = Some(if error != 0 {
            Err(error)
        } else if body.len() > MAX_BODY.saturating_sub(used) || content_type.len() > 1024 {
            Err(8)
        } else if !(100..600).contains(&status) {
            Err(12029)
        } else {
            Ok(Response {
                status,
                content_type: content_type.to_owned(),
                bytes: body.to_vec(),
                pos: 0,
            })
        });
        true
    }
}

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "InternetOpenA"
        | "InternetOpenW"
        | "HttpSendRequestA"
        | "HttpSendRequestW"
        | "HttpQueryInfoA"
        | "HttpQueryInfoW"
        | "InternetSetFilePointer" => 5,
        "InternetOpenUrlA" | "InternetOpenUrlW" => 6,
        "InternetConnectA" | "InternetConnectW" | "HttpOpenRequestA" | "HttpOpenRequestW" => 8,
        "InternetReadFile" | "InternetQueryDataAvailable" => 4,
        "InternetCloseHandle" => 1,
        "InternetGetConnectedState" => 2,
        _ => return None,
    })
}

fn error(m: &mut Machine, e: u32) -> Result<Action> {
    fail(m, e, 0).map(Action::Return)
}

const MAX_HEADERS: usize = 16384;

fn headers(m: &Machine, ptr: u32, len: u32, wide: bool) -> Option<String> {
    if len == 0 || ptr == 0 {
        return Some(String::new());
    }
    let raw = if len == u32::MAX {
        m.memory.string(ptr, wide).ok()?
    } else {
        if len as usize > MAX_HEADERS {
            return None;
        }
        let bytes = m
            .memory
            .bytes(ptr, len as usize * (1 + usize::from(wide)))
            .ok()?;
        if wide {
            String::from_utf16(
                &bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|x| u16::from_le_bytes(*x))
                    .collect::<Vec<_>>(),
            )
            .ok()?
        } else {
            bytes.iter().copied().map(char::from).collect()
        }
    };
    if raw.len() > MAX_HEADERS {
        return None;
    }
    let mut lines = Vec::new();
    for line in raw.lines().filter(|s| !s.is_empty()) {
        let (key, value) = line.split_once(':')?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || value.chars().any(|c| c.is_control() && c != '\t')
        {
            return None;
        }
        let k = key.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "cookie"
                | "cookie2"
                | "host"
                | "content-length"
                | "origin"
                | "referer"
                | "authorization"
                | "connection"
                | "transfer-encoding"
        ) || k.starts_with("proxy-")
            || k.starts_with("sec-")
        {
            return None;
        }
        lines.push(line);
    }
    Some(lines.join("\r\n"))
}

fn transfer(
    m: &mut Machine,
    url: String,
    method: String,
    a: &[u32],
    open: bool,
    wide: bool,
) -> Result<Action> {
    let id = a[0];
    let Some(p) = m.internet.pending.as_mut() else {
        if !m.internet.enabled {
            return error(m, 12029);
        }
        if url.len() > 4096 || url.contains(['\r', '\n', '\\']) {
            return error(m, 12005);
        }
        let https = url
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
        let http = url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"));
        if !(https || m.internet.full && http) {
            return error(m, 12006);
        }
        let (head, len, ptr, size) = if open {
            (a[2], a[3], 0, 0)
        } else {
            (a[1], a[2], a[3], a[4] as usize)
        };
        // Re-check on every send, including handles created before a downgrade.
        if !m.internet.full && (method != "GET" || head != 0 && len != 0 || size != 0) {
            return error(m, UNSUPPORTED);
        }
        if size > MAX_BODY {
            return error(m, 8);
        }
        if size != 0 && (ptr == 0 || matches!(method.as_str(), "GET" | "HEAD")) {
            return error(m, INVALID);
        }
        let Some(headers) = headers(m, head, len, wide) else {
            return error(m, INVALID);
        };
        let data = if size == 0 {
            Vec::new()
        } else {
            let Ok(data) = m.memory.bytes(ptr, size) else {
                return error(m, 998);
            };
            data.to_vec()
        };
        m.internet.pending = Some(Transfer {
            handle: id,
            url,
            method,
            headers,
            data,
            result: None,
        });
        return Ok(Action::Wait);
    };
    if p.handle != id || p.url != url || p.method != method {
        return error(m, WRONG_STATE);
    }
    let Some(result) = p.result.take() else {
        return Ok(Action::Wait);
    };
    m.internet.pending = None;
    let reply = match result {
        Ok(r) => Some(r),
        Err(e) => return error(m, e),
    };
    if open {
        Ok(Action::Return(
            m.internet.insert(id, Kind::Request { url, method, reply }),
        ))
    } else {
        let Some(Handle {
            kind: Kind::Request { reply: dest, .. },
            ..
        }) = m.internet.handles.get_mut(&id)
        else {
            return error(m, WRONG_TYPE);
        };
        *dest = reply;
        Ok(Action::Return(1))
    }
}

fn info(m: &mut Machine, a: &[u32], wide: bool) -> Result<u32> {
    let Some(Handle {
        kind: Kind::Request { reply: Some(r), .. },
        ..
    }) = m.internet.handles.get(&a[0])
    else {
        return fail(m, WRONG_STATE, 0);
    };
    if a[3] == 0 {
        return fail(m, INVALID, 0);
    }
    if a[4] != 0 && m.memory.read_u32(a[4])? != 0 {
        return fail(m, NO_HEADER, 0);
    }
    let numeric = a[1] & 0x2000_0000 != 0;
    let field = a[1] & !0x2000_0000;
    let number = match field {
        19 => r.status,
        5 => r.bytes.len() as u32,
        1 if !numeric && !r.content_type.is_empty() => 0,
        _ => return fail(m, NO_HEADER, 0),
    };
    let value = if field == 1 {
        r.content_type.clone()
    } else {
        number.to_string()
    };
    let (mut bytes, term) = if numeric {
        (number.to_le_bytes().to_vec(), 0)
    } else if wide {
        (value.encode_utf16().flat_map(u16::to_le_bytes).collect(), 2)
    } else {
        (value.into_bytes(), 1)
    };
    let len = bytes.len() as u32;
    bytes.resize(bytes.len() + term, 0);
    if a[2] == 0 || m.memory.read_u32(a[3])? < bytes.len() as u32 {
        m.memory.write_u32(a[3], bytes.len() as u32)?;
        return fail(m, 122, 0);
    }
    m.memory.write(a[2], &bytes)?;
    m.memory.write_u32(a[3], len)?;
    if a[4] != 0 {
        m.memory.write_u32(a[4], 1)?;
    }
    Ok(1)
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<Action> {
    let id = a[0];
    let wide = n.ends_with('W');
    if n == "InternetGetConnectedState" {
        if id != 0 {
            m.memory
                .write_u32(id, if m.internet.enabled { 2 } else { 0x20 })?;
        }
        return Ok(Action::Return(m.internet.enabled as u32));
    }
    if m.internet.handles.len() >= MAX_HANDLES
        && matches!(
            n.trim_end_matches(['A', 'W']),
            "InternetOpen" | "InternetOpenUrl" | "InternetConnect" | "HttpOpenRequest"
        )
    {
        return error(m, 8);
    }
    if matches!(n, "InternetOpenA" | "InternetOpenW") {
        if !matches!(a[1], 0 | 1 | 4) || a[4] & 0x1000_0000 != 0 {
            return error(m, UNSUPPORTED);
        }
        return Ok(Action::Return(m.internet.insert(0, Kind::Session)));
    }
    if n == "InternetReadFile" {
        if a[3] == 0 {
            return error(m, INVALID);
        }
        m.memory.write_u32(a[3], 0)?;
    }
    let failure = if n == "InternetSetFilePointer" {
        u32::MAX
    } else {
        0
    };
    let Some(handle) = m.internet.handles.get_mut(&id) else {
        return fail(m, 6, failure).map(Action::Return);
    };
    let result = match n {
        "InternetCloseHandle" => {
            m.internet.close(id);
            1
        }
        "InternetOpenUrlA" | "InternetOpenUrlW" => {
            if !matches!(handle.kind, Kind::Session) {
                return error(m, WRONG_TYPE);
            }
            let url = m.memory.string(a[1], wide)?;
            return transfer(m, url, "GET".into(), a, true, wide);
        }
        "InternetConnectA" | "InternetConnectW" => {
            if !matches!(handle.kind, Kind::Session) {
                return error(m, WRONG_TYPE);
            }
            if a[3] != 0
                || a[4] != 0
                || a[5] != 3
                || a[2] > 65535
                || (!m.internet.full && !matches!(a[2], 0 | 443))
            {
                return error(m, UNSUPPORTED);
            }
            let host = m.memory.string(a[1], wide)?;
            if host.is_empty()
                || host.len() > 253
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            {
                return error(m, 12005);
            }
            m.internet.insert(id, Kind::Connection(host, a[2] as u16))
        }
        "HttpOpenRequestA" | "HttpOpenRequestW" => {
            let Kind::Connection(host, port) = &handle.kind else {
                return error(m, WRONG_TYPE);
            };
            let secure = a[6] & 0x0080_0000 != 0;
            let method = if a[1] == 0 {
                "GET".into()
            } else {
                m.memory.string(a[1], wide)?.to_ascii_uppercase()
            };
            if (!m.internet.full && (!secure || method != "GET"))
                || !matches!(
                    method.as_str(),
                    "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
                )
            {
                return error(m, UNSUPPORTED);
            }
            let path = if a[2] == 0 {
                "/".into()
            } else {
                m.memory.string(a[2], wide)?
            };
            if !path.starts_with('/') || path.len() > 4096 {
                return error(m, 12005);
            }
            let scheme = if secure { "https" } else { "http" };
            let port = if *port == 0 || *port == if secure { 443 } else { 80 } {
                String::new()
            } else {
                format!(":{port}")
            };
            let url = format!("{scheme}://{host}{port}{path}");
            m.internet.insert(
                id,
                Kind::Request {
                    url,
                    method,
                    reply: None,
                },
            )
        }
        "HttpSendRequestA" | "HttpSendRequestW" => {
            let Kind::Request { url, method, reply } = &mut handle.kind else {
                return error(m, WRONG_TYPE);
            };
            *reply = None;
            let url = url.clone();
            let method = method.clone();
            return transfer(m, url, method, a, false, wide);
        }
        "HttpQueryInfoA" | "HttpQueryInfoW" => return info(m, a, wide).map(Action::Return),
        "InternetQueryDataAvailable" | "InternetReadFile" | "InternetSetFilePointer" => {
            let Kind::Request { reply, .. } = &mut handle.kind else {
                return fail(m, WRONG_TYPE, failure).map(Action::Return);
            };
            let Some(r) = reply else {
                return fail(m, WRONG_STATE, failure).map(Action::Return);
            };
            let left = r.bytes.len() - r.pos;
            if n == "InternetQueryDataAvailable" {
                if a[1] == 0 || a[2] != 0 || a[3] != 0 {
                    return error(m, INVALID);
                }
                m.memory.write_u32(a[1], left as u32)?;
                1
            } else if n == "InternetReadFile" {
                let count = left.min(a[2] as usize);
                if count != 0 {
                    m.memory.write(a[1], &r.bytes[r.pos..r.pos + count])?;
                    m.memory.write_u32(a[3], count as u32)?;
                    r.pos += count;
                }
                1
            } else {
                let start = match a[3] {
                    0 => 0,
                    1 => r.pos,
                    2 => r.bytes.len(),
                    _ => usize::MAX,
                };
                let next = start.checked_add_signed(a[1] as i32 as isize);
                if a[2] != 0 || a[4] != 0 || next.is_none_or(|i| i > r.bytes.len()) {
                    return fail(m, INVALID, u32::MAX).map(Action::Return);
                }
                r.pos = next.unwrap();
                r.pos as u32
            }
        }
        _ => return error(m, UNSUPPORTED),
    };
    Ok(Action::Return(result))
}
