//! Clean-room shlwapi.dll path helper subset for Win2000+ desktop programs.
use crate::{win::ansi, Machine, Result};

fn stem(n: &str) -> Option<&str> {
    n.strip_suffix('A').or_else(|| n.strip_suffix('W'))
}

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match stem(n)? {
        "PathRemoveFileSpec"
        | "PathFindFileName"
        | "PathFindExtension"
        | "PathStripPath"
        | "PathFileExists"
        | "PathIsRelative"
        | "PathAddBackslash"
        | "PathRemoveExtension"
        | "PathGetDriveNumber"
        | "PathIsRoot"
        | "PathIsUNC"
        | "PathIsUNCServer"
        | "PathIsUNCServerShare"
        | "PathIsDirectory"
        | "PathIsFileSpec"
        | "PathSkipRoot"
        | "PathStripToRoot"
        | "PathRemoveBackslash"
        | "PathGetArgs"
        | "PathRemoveArgs"
        | "PathQuoteSpaces"
        | "PathUnquoteSpaces"
        | "PathRemoveBlanks"
        | "PathFindNextComponent" => 1,
        "PathAppend"
        | "PathAddExtension"
        | "PathRenameExtension"
        | "PathIsSameRoot"
        | "PathBuildRoot"
        | "PathCanonicalize" => 2,
        "PathCombine" => 3,
        _ => return None,
    })
}

fn drive(s: &str) -> Option<u8> {
    let b = s.as_bytes();
    (b.get(1) == Some(&b':') && b[0].is_ascii_alphabetic())
        .then(|| b[0].to_ascii_uppercase() - b'A')
}

// Offsets here index UTF-8 until the final conversion to a guest pointer.
// Parse UNC server/share as one root, never pop it on a ".." component.
fn root_len(s: &str) -> Option<usize> {
    if drive(s).is_some() && s[2..].starts_with('\\') {
        return Some(3);
    }
    if let Some(net) = s.strip_prefix(r"\\") {
        let (server, tail) = net.split_once('\\')?;
        let share = tail.split('\\').next()?;
        if server.is_empty() || share.is_empty() {
            return None;
        }
        let len = 2 + server.len() + 1 + share.len();
        return Some(len + usize::from(s[len..].starts_with('\\')));
    }
    s.starts_with('\\').then_some(1)
}

fn is_root(s: &str) -> bool {
    root_len(s) == Some(s.len())
        || s.strip_prefix(r"\\")
            .is_some_and(|host| !host.is_empty() && !host.contains('\\'))
}

fn arguments(s: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        if c == ' ' && !quoted {
            return Some(i);
        }
    }
    None
}

fn canonical(raw: &str) -> String {
    let path = raw.replace('/', "\\");
    let root = root_len(&path).unwrap_or_else(|| if drive(&path).is_some() { 2 } else { 0 });
    let mut parts = Vec::new();
    for c in path[root..].split('\\') {
        match c {
            "" | "." => {}
            ".." if parts.last().is_some_and(|&s| s != "..") => {
                parts.pop();
            }
            ".." if root > 0 => {}
            _ => parts.push(c),
        }
    }
    let mut result = path[..root].to_owned();
    result.push_str(&parts.join("\\"));
    if result.is_empty() || (result.len() == 2 && drive(&result).is_some()) {
        result.push('\\');
    }
    result
}

fn read_s(m: &Machine, ptr: u32, wide: bool) -> Result<String> {
    if ptr == 0 {
        return Ok(String::new());
    }
    if wide {
        m.memory.string(ptr, true)
    } else {
        ansi(m, ptr)
    }
}

fn write_s(m: &mut Machine, ptr: u32, s: &str, wide: bool) -> Result<u32> {
    if ptr == 0 {
        return Ok(0);
    }
    if wide {
        let bytes: Vec<u8> = s
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        m.memory.write(ptr, &bytes)?;
        Ok(bytes.len() as u32 / 2 - 1)
    } else {
        let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(s);
        let slice = m.memory.bytes_mut(ptr, bytes.len() + 1)?;
        slice[..bytes.len()].copy_from_slice(&bytes);
        slice[bytes.len()] = 0;
        Ok(bytes.len() as u32)
    }
}

fn unit_offset(s: &str, byte_idx: usize, wide: bool) -> u32 {
    let prefix = &s[..byte_idx];
    if wide {
        (prefix.encode_utf16().count() * 2) as u32
    } else {
        encoding_rs::SHIFT_JIS.encode(prefix).0.len() as u32
    }
}

pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let wide = n.ends_with('W');
    let p = a[0];
    let name = stem(n).ok_or("missing path ABI suffix")?;
    if p == 0 {
        return Ok(if name == "PathGetDriveNumber" {
            u32::MAX
        } else {
            0
        });
    }
    let fits = |s: &str| unit_offset(s, s.len(), wide) < 260 * if wide { 2 } else { 1 };
    if name == "PathBuildRoot" {
        if a[1] >= 26 {
            return Ok(0);
        }
        write_s(m, p, &format!("{}:\\", char::from(b'A' + a[1] as u8)), wide)?;
        return Ok(p);
    }
    if name == "PathCombine" || name == "PathCanonicalize" {
        if a[1] == 0 && (name == "PathCanonicalize" || a[2] == 0) {
            return Ok(0);
        }
        let base = read_s(m, a[1], wide)?;
        let raw = if name == "PathCanonicalize" {
            base
        } else {
            let tail = read_s(m, a[2], wide)?;
            if drive(&tail).is_some() || tail.starts_with(r"\\") || base.is_empty() {
                tail
            } else if tail.starts_with(['\\', '/']) {
                let root = root_len(&base).unwrap_or(0);
                format!("{}{}", base[..root].trim_end_matches('\\'), tail)
            } else if tail.is_empty() {
                base
            } else {
                format!("{}\\{tail}", base.trim_end_matches(['\\', '/']))
            }
        };
        let result = canonical(&raw);
        if !fits(&result) {
            return Ok(0);
        }
        write_s(m, p, &result, wide)?;
        return Ok(if name == "PathCombine" { p } else { 1 });
    }
    let s = read_s(m, p, wide)?;
    let at = |i| p + unit_offset(&s, i, wide);
    let base = s.rfind(['\\', '/']).map_or(0, |i| i + 1);
    let ext = s[base..].rfind('.').map_or(s.len(), |i| base + i);
    let ret = match name {
        "PathFindFileName" => at(base),
        "PathFindExtension" => at(ext),
        "PathGetDriveNumber" => drive(&s).map_or(u32::MAX, u32::from),
        "PathIsFileSpec" => u32::from(!s.contains(['\\', ':'])),
        "PathIsRelative" => u32::from(!s.starts_with(['\\', '/']) && drive(&s).is_none()),
        "PathIsUNC" => u32::from(s.starts_with(r"\\")),
        "PathIsUNCServer" => u32::from(
            s.strip_prefix(r"\\")
                .is_some_and(|v| !v.is_empty() && !v.contains('\\')),
        ),
        "PathIsUNCServerShare" => {
            u32::from(s.starts_with(r"\\") && root_len(&s) == Some(s.len()) && !s.ends_with('\\'))
        }
        "PathIsRoot" => u32::from(is_root(&s)),
        "PathSkipRoot" => root_len(&s).map_or(0, at),
        "PathGetArgs" => at(arguments(&s).map_or(s.len(), |i| i + 1)),
        "PathFindNextComponent" => {
            let start = if s.starts_with(r"\\") { 2 } else { 0 };
            if s.is_empty() {
                0
            } else {
                at(s[start..].find('\\').map_or(s.len(), |i| i + start + 1))
            }
        }
        "PathIsSameRoot" => {
            let other = read_s(m, a[1], wide)?;
            match (root_len(&s), root_len(&other)) {
                (Some(l), Some(r)) => u32::from(
                    s[..l]
                        .trim_end_matches('\\')
                        .eq_ignore_ascii_case(other[..r].trim_end_matches('\\')),
                ),
                _ => 0,
            }
        }
        "PathFileExists" | "PathIsDirectory" => {
            if s.is_empty() {
                return Ok(0);
            }
            let key = m.vfs.resolve(&s);
            u32::from(m.vfs.is_dir(&key) || (name == "PathFileExists" && m.vfs.exists(&key)))
        }
        "PathRemoveBackslash" => {
            let last = s.char_indices().last().map_or(0, |(i, _)| i);
            if s.ends_with('\\') && !is_root(&s) {
                write_s(m, p, &s[..last], wide)?;
            }
            at(last)
        }
        "PathStripToRoot" => {
            let Some(len) = root_len(&s) else {
                return Ok(0);
            };
            write_s(m, p, &s[..len], wide)?;
            1
        }
        "PathRemoveFileSpec" => {
            if s.is_empty() || is_root(&s) {
                return Ok(0);
            }
            let cut = base.saturating_sub(1).max(root_len(&s).unwrap_or(0));
            write_s(m, p, &s[..cut], wide)?;
            1
        }
        "PathAddBackslash" => {
            let mut result = s.clone();
            if !s.is_empty() && !s.ends_with(['\\', '/']) {
                result.push('\\');
            }
            if !fits(&result) {
                return Ok(0);
            }
            p + write_s(m, p, &result, wide)? * if wide { 2 } else { 1 }
        }
        "PathAddExtension" | "PathRenameExtension" => {
            if name == "PathAddExtension" && ext != s.len() {
                return Ok(0);
            }
            let mut suffix = read_s(m, a[1], wide)?;
            if suffix.is_empty() && name == "PathAddExtension" {
                suffix = ".exe".into();
            }
            let result = format!("{}{}", &s[..ext], suffix);
            if !fits(&result) {
                return Ok(0);
            }
            write_s(m, p, &result, wide)?;
            1
        }
        "PathAppend" => {
            if a[1] == 0 {
                return Ok(0);
            }
            let more = read_s(m, a[1], wide)?;
            let more = more.trim_start_matches(['\\', '/']);
            let result = if s.is_empty() {
                more.to_owned()
            } else {
                canonical(&format!("{}\\{more}", s.trim_end_matches(['\\', '/'])))
            };
            if !fits(&result) {
                return Ok(0);
            }
            write_s(m, p, &result, wide)?;
            1
        }
        "PathQuoteSpaces" => {
            let quoted = format!("\"{s}\"");
            if s.contains(' ') && !s.starts_with('"') && fits(&quoted) {
                write_s(m, p, &quoted, wide)?;
            }
            0
        }
        "PathRemoveBlanks"
        | "PathRemoveExtension"
        | "PathRemoveArgs"
        | "PathUnquoteSpaces"
        | "PathStripPath" => {
            let result = match name {
                "PathRemoveBlanks" => s.trim_matches(' '),
                "PathRemoveExtension" => &s[..ext],
                "PathRemoveArgs" => &s[..arguments(&s).unwrap_or(s.len())],
                "PathUnquoteSpaces" => s
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(&s),
                _ => &s[base..],
            };
            write_s(m, p, result, wide)?;
            0
        }
        _ => return Err(format!("unimplemented API shlwapi.dll!{n}")),
    };
    Ok(ret)
}
