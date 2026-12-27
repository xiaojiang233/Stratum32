//! Process-private ANSI/Unicode registry. Absent configuration is ERROR_FILE_NOT_FOUND.
use crate::{vfs::Handle, win::ansi, Machine, Result};
pub fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "RegCloseKey" | "RegFlushKey" => 1,
        "RegDeleteValueA" | "RegDeleteValueW" | "RegDeleteKeyA" | "RegDeleteKeyW"
        | "GetUserNameA" => 2,
        "RegOpenKeyA" | "RegOpenKeyW" | "RegCreateKeyA" | "RegCreateKeyW" => 3,
        "RegQueryValueA" | "RegQueryValueW" | "RegEnumKeyA" | "RegEnumKeyW" => 4,
        "RegOpenKeyExA" | "RegOpenKeyExW" | "RegSetValueA" | "RegSetValueW" => 5,
        "RegQueryValueExA"
        | "RegQueryValueExW"
        | "RegSetValueExA"
        | "RegSetValueExW"
        | "AdjustTokenPrivileges" => 6,
        "OpenProcessToken" | "LookupPrivilegeValueA" => 3,
        "RegEnumValueA" | "RegEnumValueW" | "RegEnumKeyExA" => 8,
        "RegCreateKeyExA" | "RegCreateKeyExW" => 9,
        "RegQueryInfoKeyA" => 12,
        _ => return None,
    })
}

fn read_str(m: &Machine, p: u32, wide: bool) -> Result<String> {
    if p == 0 {
        return Ok(String::new());
    }
    if wide {
        m.memory.string(p, true)
    } else {
        ansi(m, p)
    }
}

pub fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    match n {
        "OpenProcessToken" => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 0x5700_0001)?;
            }
            return Ok(1);
        }
        "LookupPrivilegeValueA" => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 1)?;
                m.memory.write_u32(a[2] + 4, 0)?;
            }
            return Ok(1);
        }
        "AdjustTokenPrivileges" => {
            if a[5] != 0 {
                m.memory.write_u32(a[5], 0)?;
            }
            return crate::win::fail(m, 0, 1);
        }
        "GetUserNameA" => {
            let user = "User";
            let cap = if a[1] != 0 {
                m.memory.read_u32(a[1])?
            } else {
                0
            };
            if a[1] != 0 {
                m.memory.write_u32(a[1], user.len() as u32 + 1)?;
            }
            if cap < user.len() as u32 + 1 {
                return crate::win::fail(m, 122, 0); // ERROR_INSUFFICIENT_BUFFER
            }
            crate::win::copy_a(m, user, a[0], cap)?;
            return Ok(1);
        }
        _ => {}
    }
    let wide = n.ends_with('W');
    let root = match a[0] {
        k @ 0x80000000..=0x80000005 => format!("{k:x}"),
        k => {
            if let Some(Handle::Registry(s)) = m.handles.table.get(&k) {
                s.clone()
            } else {
                return Ok(6);
            }
        }
    };
    if n == "RegCloseKey" {
        m.handles.table.remove(&a[0]);
        return Ok(0);
    }
    if n == "RegFlushKey" {
        return Ok(0);
    }
    let name = if matches!(
        n,
        "RegEnumKeyA"
            | "RegEnumKeyW"
            | "RegEnumKeyExA"
            | "RegEnumValueA"
            | "RegEnumValueW"
            | "RegQueryInfoKeyA"
    ) {
        String::new()
    } else {
        read_str(m, a[1], wide)?.to_lowercase()
    };
    match n {
        "RegOpenKeyA" | "RegOpenKeyW" | "RegCreateKeyA" | "RegCreateKeyW" => {
            let path = if name.is_empty() {
                root
            } else {
                format!("{root}\\{name}")
            };
            let create = n.starts_with("RegCreate");
            let exists = m.win.registry.contains_key(&path);
            m.memory.write_u32(a[2], 0)?;
            if !exists && !create {
                return Ok(2);
            }
            m.win.registry.entry(path.clone()).or_default();
            m.memory
                .write_u32(a[2], m.handles.insert(Handle::Registry(path)))?;
        }
        "RegOpenKeyExA" | "RegOpenKeyExW" | "RegCreateKeyExA" | "RegCreateKeyExW" => {
            let path = if name.is_empty() {
                root
            } else {
                format!("{root}\\{name}")
            };
            let exists = m.win.registry.contains_key(&path);
            let create = n.starts_with("RegCreate");
            let ptr = if create { a[7] } else { a[4] };
            m.memory.write_u32(ptr, 0)?;
            if !exists && !create {
                return Ok(2);
            }
            if create && a[8] != 0 {
                m.memory.write_u32(a[8], if exists { 2 } else { 1 })?;
            }
            m.win.registry.entry(path.clone()).or_default();
            m.memory
                .write_u32(ptr, m.handles.insert(Handle::Registry(path)))?;
        }
        "RegDeleteValueA" | "RegDeleteValueW" => {
            if let Some(map) = m.win.registry.get_mut(&root) {
                if map.remove(&name).is_some() {
                    return Ok(0);
                }
            }
            return Ok(2);
        }
        "RegDeleteKeyA" | "RegDeleteKeyW" => {
            let path = format!("{root}\\{name}");
            m.win.registry.remove(&path);
        }
        "RegSetValueA" | "RegSetValueW" => {
            let path = if name.is_empty() {
                root
            } else {
                format!("{root}\\{name}")
            };
            let data = m.memory.bytes(a[3], a[4] as usize)?.to_vec();
            m.win
                .registry
                .entry(path)
                .or_default()
                .insert(String::new(), (1, data));
        }
        "RegSetValueExA" | "RegSetValueExW" => {
            if a[5] > 1 << 20 {
                return Ok(8);
            }
            let data = m.memory.bytes(a[4], a[5] as usize)?.to_vec();
            m.win
                .registry
                .entry(root)
                .or_default()
                .insert(name, (a[3], data));
        }
        "RegQueryValueA" | "RegQueryValueW" => {
            let path = if name.is_empty() {
                root
            } else {
                format!("{root}\\{name}")
            };
            let Some((_, bytes)) = m.win.registry.get(&path).and_then(|v| v.get("")) else {
                return Ok(2);
            };
            if a[3] != 0 {
                let cap = m.memory.read_u32(a[3])?;
                m.memory.write_u32(a[3], bytes.len() as u32)?;
                if a[2] != 0 {
                    if cap < bytes.len() as u32 {
                        return Ok(234);
                    }
                    m.memory.write(a[2], bytes)?;
                }
            }
        }
        "RegQueryValueExA" | "RegQueryValueExW" => {
            let Some((kind, bytes)) = m.win.registry.get(&root).and_then(|v| v.get(&name)) else {
                return Ok(2);
            };
            if a[3] != 0 {
                m.memory.write_u32(a[3], *kind)?;
            }
            if a[5] != 0 {
                let capacity = m.memory.read_u32(a[5])?;
                m.memory.write_u32(a[5], bytes.len() as u32)?;
                if a[4] != 0 {
                    if capacity < bytes.len() as u32 {
                        return Ok(234);
                    }
                    m.memory.write(a[4], bytes)?;
                }
            } else if a[4] != 0 {
                return Ok(87);
            }
        }
        "RegEnumKeyA" | "RegEnumKeyW" | "RegEnumKeyExA" => {
            let prefix = format!("{root}\\");
            let mut kids = Vec::new();
            for k in m.win.registry.keys() {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    if !rest.contains('\\') {
                        kids.push(rest.to_string());
                    }
                }
            }
            let Some(kid) = kids.get(a[1] as usize) else {
                return Ok(259);
            };
            if n == "RegEnumKeyExA" {
                let cap = if a[3] != 0 {
                    m.memory.read_u32(a[3])?
                } else {
                    0
                };
                if a[2] != 0 && cap > 0 {
                    let written = crate::win::copy_a(m, kid, a[2], cap)?;
                    if a[3] != 0 {
                        m.memory.write_u32(a[3], written)?;
                    }
                }
                if a[5] != 0 && a[6] != 0 {
                    let ccap = m.memory.read_u32(a[6])?;
                    if ccap > 0 {
                        m.memory.write_u8(a[5], 0)?;
                        m.memory.write_u32(a[6], 0)?;
                    }
                }
                if a[7] != 0 {
                    m.memory.bytes_mut(a[7], 8)?.fill(0);
                }
            } else if wide {
                let units: Vec<u16> = kid.encode_utf16().chain(std::iter::once(0)).collect();
                for (i, u) in units.iter().take(a[3] as usize).enumerate() {
                    m.memory.write_u16(a[2] + i as u32 * 2, *u)?;
                }
            } else {
                crate::win::copy_a(m, kid, a[2], a[3])?;
            }
        }
        "RegQueryInfoKeyA" => {
            let prefix = format!("{root}\\");
            let mut subkeys = 0u32;
            let mut max_sub = 0u32;
            for k in m.win.registry.keys() {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    if !rest.contains('\\') {
                        subkeys += 1;
                        max_sub = max_sub.max(rest.len() as u32);
                    }
                }
            }
            let (vals, max_val, max_data) = m.win.registry.get(&root).map_or((0, 0, 0), |map| {
                let mv = map.keys().map(|s| s.len() as u32).max().unwrap_or(0);
                let md = map.values().map(|(_, b)| b.len() as u32).max().unwrap_or(0);
                (map.len() as u32, mv, md)
            });
            for (ptr, val) in [
                (a[3], subkeys),
                (a[4], max_sub),
                (a[5], 0),
                (a[6], vals),
                (a[7], max_val),
                (a[8], max_data),
                (a[9], 0),
            ] {
                if ptr != 0 {
                    m.memory.write_u32(ptr, val)?;
                }
            }
            if a[10] != 0 {
                m.memory.bytes_mut(a[10], 8)?.fill(0);
            }
            if a[1] != 0 && a[2] != 0 {
                let cap = m.memory.read_u32(a[2])?;
                if cap > 0 {
                    m.memory.write_u8(a[1], 0)?;
                }
                m.memory.write_u32(a[2], 0)?;
            }
        }
        "RegEnumValueA" | "RegEnumValueW" => {
            let Some((k, kind, bytes)) = m
                .win
                .registry
                .get(&root)
                .and_then(|map| map.iter().nth(a[1] as usize))
                .map(|(k, (kind, bytes))| (k.clone(), *kind, bytes.clone()))
            else {
                return Ok(259);
            };
            if a[3] != 0 {
                let cap = m.memory.read_u32(a[3])?;
                if wide {
                    let units: Vec<u16> = k.encode_utf16().collect();
                    let take = units.len().min(cap.saturating_sub(1) as usize);
                    for (i, u) in units[..take].iter().enumerate() {
                        m.memory.write_u16(a[2] + i as u32 * 2, *u)?;
                    }
                    if cap > 0 {
                        m.memory.write_u16(a[2] + take as u32 * 2, 0)?;
                    }
                    m.memory.write_u32(a[3], take as u32)?;
                } else {
                    let n = crate::win::copy_a(m, &k, a[2], cap)?;
                    m.memory.write_u32(a[3], n)?;
                }
            }
            if a[5] != 0 {
                m.memory.write_u32(a[5], kind)?;
            }
            if a[7] != 0 {
                let cap = m.memory.read_u32(a[7])?;
                m.memory.write_u32(a[7], bytes.len() as u32)?;
                if a[6] != 0 && cap >= bytes.len() as u32 {
                    m.memory.write(a[6], &bytes)?;
                }
            }
        }
        _ => return Err(format!("unimplemented advapi32.dll!{n}")),
    }
    Ok(0)
}
