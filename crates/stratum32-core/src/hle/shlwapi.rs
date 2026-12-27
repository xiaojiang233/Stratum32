//! Clean-room shlwapi.dll path helper subset for Win2000+ desktop programs.
use crate::{win::ansi, Machine, Result};

pub(super) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "PathRemoveFileSpecA"
        | "PathRemoveFileSpecW"
        | "PathFindFileNameA"
        | "PathFindFileNameW"
        | "PathFindExtensionA"
        | "PathFindExtensionW"
        | "PathStripPathA"
        | "PathStripPathW"
        | "PathFileExistsA"
        | "PathFileExistsW"
        | "PathIsRelativeA"
        | "PathIsRelativeW"
        | "PathAddBackslashA"
        | "PathAddBackslashW" => 1,
        "PathAppendA" | "PathAppendW" | "PathRemoveExtensionA" | "PathRemoveExtensionW" => 2,
        "PathCombineA" | "PathCombineW" => 3,
        _ => return None,
    })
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
        let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        for (i, u) in units.iter().enumerate() {
            m.memory.write_u16(ptr + i as u32 * 2, *u)?;
        }
        Ok(units.len() as u32 - 1)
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
    match n {
        "PathRemoveFileSpecA" | "PathRemoveFileSpecW" => {
            if a[0] == 0 {
                return Ok(0);
            }
            let s = read_s(m, a[0], wide)?;
            let Some(pos) = s.rfind(['\\', '/']) else {
                return Ok(0);
            };
            let cut = if pos == 2 && s.as_bytes().get(1) == Some(&b':') {
                3
            } else {
                pos
            };
            if cut == s.len() {
                return Ok(0);
            }
            let new_s = &s[..cut];
            write_s(m, a[0], new_s, wide)?;
            Ok(1)
        }
        "PathFindFileNameA" | "PathFindFileNameW" => {
            if a[0] == 0 {
                return Ok(0);
            }
            let s = read_s(m, a[0], wide)?;
            let start = s.rfind(['\\', '/']).map_or(0, |i| i + 1);
            Ok(a[0] + unit_offset(&s, start, wide))
        }
        "PathFindExtensionA" | "PathFindExtensionW" => {
            if a[0] == 0 {
                return Ok(0);
            }
            let s = read_s(m, a[0], wide)?;
            let base = s.rfind(['\\', '/']).map_or(0, |i| i + 1);
            let off = s[base..].rfind('.').map_or(s.len(), |i| base + i);
            Ok(a[0] + unit_offset(&s, off, wide))
        }
        "PathStripPathA" | "PathStripPathW" => {
            if a[0] != 0 {
                let s = read_s(m, a[0], wide)?;
                if let Some(i) = s.rfind(['\\', '/']) {
                    let tail = s[i + 1..].to_string();
                    write_s(m, a[0], &tail, wide)?;
                }
            }
            Ok(0)
        }
        "PathRemoveExtensionA" | "PathRemoveExtensionW" => {
            if a[0] != 0 {
                let s = read_s(m, a[0], wide)?;
                let base = s.rfind(['\\', '/']).map_or(0, |i| i + 1);
                if let Some(dot) = s[base..].rfind('.') {
                    let cut = s[..base + dot].to_string();
                    write_s(m, a[0], &cut, wide)?;
                }
            }
            Ok(0)
        }
        "PathFileExistsA" | "PathFileExistsW" => {
            let raw = read_s(m, a[0], wide)?;
            let path = m.vfs.resolve(&raw);
            Ok(m.vfs.exists(&path) as u32)
        }
        "PathIsRelativeA" | "PathIsRelativeW" => {
            let s = read_s(m, a[0], wide)?;
            let abs = s.starts_with(['\\', '/']) || s.as_bytes().get(1) == Some(&b':');
            Ok((!abs) as u32)
        }
        "PathAddBackslashA" | "PathAddBackslashW" => {
            if a[0] == 0 {
                return Ok(0);
            }
            let mut s = read_s(m, a[0], wide)?;
            if !s.is_empty() && !s.ends_with(['\\', '/']) {
                s.push('\\');
                write_s(m, a[0], &s, wide)?;
            }
            Ok(a[0] + unit_offset(&s, s.len(), wide))
        }
        "PathAppendA" | "PathAppendW" => {
            if a[0] == 0 || a[1] == 0 {
                return Ok(0);
            }
            let mut base = read_s(m, a[0], wide)?;
            let more = read_s(m, a[1], wide)?;
            let more = more.trim_start_matches(['\\', '/']);
            if !base.is_empty() && !base.ends_with(['\\', '/']) {
                base.push('\\');
            }
            base.push_str(more);
            write_s(m, a[0], &base, wide)?;
            Ok(1)
        }
        "PathCombineA" | "PathCombineW" => {
            if a[0] == 0 {
                return Ok(0);
            }
            let dir = read_s(m, a[1], wide)?;
            let file = read_s(m, a[2], wide)?;
            let combined = if file.starts_with(['\\', '/'])
                || file.as_bytes().get(1) == Some(&b':')
                || dir.is_empty()
            {
                file
            } else if dir.ends_with(['\\', '/']) {
                format!("{dir}{file}")
            } else {
                format!("{dir}\\{file}")
            };
            write_s(m, a[0], &combined, wide)?;
            Ok(a[0])
        }
        _ => Err(format!("unimplemented API shlwapi.dll!{n}")),
    }
}
