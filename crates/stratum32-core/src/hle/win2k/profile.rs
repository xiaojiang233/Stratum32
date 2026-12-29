//! Profile APIs share VFS overlays, on-demand mounting and encoding rules.
//! Preserve UTF-16LE files with a BOM. Other INI files use the guest ACP.
use super::*;
use crate::bridge::Action;

pub(crate) fn argc(n: &str) -> Option<u32> {
    let base = n.strip_suffix('A').or_else(|| n.strip_suffix('W'))?;
    Some(match base {
        "WriteProfileSection" => 2,
        "GetProfileInt"
        | "WriteProfileString"
        | "GetProfileSection"
        | "GetPrivateProfileSectionNames"
        | "WritePrivateProfileSection" => 3,
        "GetPrivateProfileInt" | "WritePrivateProfileString" | "GetPrivateProfileSection" => 4,
        "GetProfileString" => 5,
        "GetPrivateProfileString" => 6,
        _ => return None,
    })
}

fn parse_ini_section(text: &str, section: &str) -> Vec<(String, String)> {
    let target = section.to_ascii_lowercase();
    let mut active = false;
    let mut pairs = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            active = rest.trim().to_ascii_lowercase() == target;
            continue;
        }
        if active {
            if let Some((k, v)) = t.split_once('=') {
                pairs.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    pairs
}

fn ini_write(text: &str, section: &str, key: Option<&str>, val: Option<&str>) -> String {
    let target = section.to_ascii_lowercase();
    let mut out = Vec::<String>::new();
    let mut in_sec = false;
    let mut saw_sec = false;
    let mut wrote_key = false;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if in_sec && !wrote_key {
                if let (Some(k), Some(v)) = (key, val) {
                    out.push(format!("{k}={v}"));
                    wrote_key = true;
                }
            }
            in_sec = rest.trim().to_ascii_lowercase() == target;
            if in_sec {
                saw_sec = true;
                if key.is_none() {
                    // Delete entire section.
                    continue;
                }
            }
            out.push(line.to_string());
            continue;
        }
        if in_sec {
            if key.is_none() {
                continue;
            }
            if let (Some(k), Some(v)) = (key, t.split_once('=')) {
                if v.0.trim().eq_ignore_ascii_case(k) {
                    if let Some(new_v) = val {
                        out.push(format!("{k}={new_v}"));
                    }
                    wrote_key = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    if in_sec && !wrote_key {
        if let (Some(k), Some(v)) = (key, val) {
            out.push(format!("{k}={v}"));
        }
    } else if !saw_sec {
        if let (Some(k), Some(v)) = (key, val) {
            out.push(format!("[{section}]"));
            out.push(format!("{k}={v}"));
        }
    }
    let mut s = out.join("\r\n");
    if !s.is_empty() {
        s.push_str("\r\n");
    }
    s
}

fn sections(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix('[')?
                .strip_suffix(']')
                .map(str::trim)
        })
        .filter(|s| !s.is_empty())
}

fn value(text: &str, section: &str, key: &str) -> Option<String> {
    let (_, v) = parse_ini_section(text, section)
        .into_iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))?;
    for q in ['\'', '"'] {
        if let Some(s) = v.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return Some(s.to_owned());
        }
    }
    Some(v)
}

fn multisz(parts: impl IntoIterator<Item = String>) -> String {
    let mut out = String::new();
    for part in parts {
        out.push_str(&part);
        out.push('\0');
    }
    out
}

// Return the count before the final terminator. Truncated enumerations
// reserve two terminators and return nSize-2 in WCHARs or ANSI bytes.
fn output(m: &mut Machine, p: u32, cap: u32, s: &str, wide: bool, multi: bool) -> Result<u32> {
    if p == 0 || cap == 0 {
        return Ok(0);
    }
    let unit = if wide { 2 } else { 1 };
    let mut bytes = if wide {
        s.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<u8>>()
    } else {
        encoding_rs::SHIFT_JIS.encode(s).0.into_owned()
    };
    let len = bytes.len() / unit;
    let cap = cap as usize;
    let n = if len >= cap {
        cap.saturating_sub(if multi { 2 } else { 1 })
    } else {
        len
    };
    bytes.truncate(n * unit);
    let reserved = if multi && (len >= cap || len == 0) {
        2
    } else {
        1
    };
    bytes.resize((n + reserved).min(cap) * unit, 0);
    m.memory.write(p, &bytes)?;
    Ok(n as u32)
}

fn read_section(m: &Machine, p: u32, wide: bool) -> Result<Option<Vec<String>>> {
    let mut parts = Vec::new();
    let mut start = 0;
    for i in 0..32768u32 {
        let off = i * if wide { 2 } else { 1 };
        let Some(addr) = p.checked_add(off) else {
            return Ok(None);
        };
        let end = if wide {
            m.memory.read_u16(addr)? == 0
        } else {
            m.memory.read_u8(addr)? == 0
        };
        if !end {
            continue;
        }
        if off == start {
            return Ok(Some(parts));
        }
        let line = read_str(m, p + start, wide)?;
        if !line.contains('=') || line.contains(['\r', '\n']) {
            return Ok(None);
        }
        parts.push(line);
        start = off + if wide { 2 } else { 1 };
    }
    Ok(None)
}

pub(crate) fn dispatch(m: &mut Machine, n: &str, a: &[u32]) -> Result<Action> {
    let wide = n.ends_with('W');
    let path = if n.contains("Private") {
        let p = *a.last().unwrap();
        if p == 0 {
            return fail(m, 87, 0).map(Action::Return);
        }
        read_str(m, p, wide)?
    } else {
        r"C:\WINDOWS\win.ini".to_owned()
    };
    if m.vfs.request_if_deferred(&path) {
        return Ok(Action::Wait);
    }
    let path = m.vfs.resolve(&path);
    if m.vfs.materialize(&path).is_err() {
        return fail(m, 30, 0).map(Action::Return);
    }
    let raw = m.vfs.files.get(&path).map_or(&[][..], Vec::as_slice);
    let utf16 = raw.starts_with(&[0xff, 0xfe]);
    let text = if utf16 {
        let units = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        String::from_utf16_lossy(&units)
    } else {
        encoding_rs::SHIFT_JIS
            .decode_without_bom_handling(raw)
            .0
            .into_owned()
    };
    invoke(m, n, a, wide, &path, &text, utf16).map(Action::Return)
}

fn invoke(
    m: &mut Machine,
    n: &str,
    a: &[u32],
    wide: bool,
    path: &str,
    text: &str,
    utf16: bool,
) -> Result<u32> {
    let read = |p: u32| {
        if p == 0 {
            Ok(String::new())
        } else {
            read_str(m, p, wide)
        }
    };
    if n.starts_with("GetPrivateProfileSectionNames") {
        let all = multisz(sections(text).map(str::to_owned));
        return output(m, a[0], a[1], &all, wide, true);
    }
    let section = read(a[0])?;
    if n.starts_with("Get") {
        if n.contains("Section") {
            let entries = multisz(
                parse_ini_section(text, &section)
                    .into_iter()
                    .map(|(k, v)| format!("{k}={v}")),
            );
            return output(m, a[1], a[2], &entries, wide, true);
        }
        if n.contains("Int") {
            let Some(s) = value(text, &section, &read(a[1])?) else {
                return Ok(a[2]);
            };
            if s.is_empty() {
                return Ok(a[2]);
            }
            return Ok(
                if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                    u32::from_str_radix(hex, 16).unwrap_or(0)
                } else {
                    s.parse::<i64>().unwrap_or(0) as u32
                },
            );
        }
        let found = if a[0] == 0 {
            multisz(sections(text).map(str::to_owned))
        } else if a[1] == 0 {
            multisz(
                parse_ini_section(text, &section)
                    .into_iter()
                    .map(|(k, _)| k),
            )
        } else if let Some(v) = value(text, &section, &read(a[1])?) {
            v
        } else {
            read(a[2])?.trim_end_matches(' ').to_owned()
        };
        return output(m, a[3], a[4], &found, wide, a[0] == 0 || a[1] == 0);
    }
    if a[0] == 0 {
        return Ok(0);
    } // No write-back cache to flush.
    let updated = if n.contains("Section") {
        let mut dst = ini_write(text, &section, None, None);
        if a[1] != 0 {
            let Some(lines) = read_section(m, a[1], wide)? else {
                return fail(m, 87, 0);
            };
            dst.push_str(&format!("[{section}]\r\n"));
            for line in lines {
                dst.push_str(&line);
                dst.push_str("\r\n");
            }
        }
        dst
    } else {
        let key = (a[1] != 0).then(|| read(a[1])).transpose()?;
        let val = (a[1] != 0 && a[2] != 0).then(|| read(a[2])).transpose()?;
        ini_write(text, &section, key.as_deref(), val.as_deref())
    };
    let bytes = if utf16 {
        std::iter::once(0xfeff)
            .chain(updated.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        encoding_rs::SHIFT_JIS.encode(&updated).0.into_owned()
    };
    if m.vfs.write_overlay(path, bytes).is_err() {
        return fail(m, 112, 0);
    }
    Ok(1)
}
