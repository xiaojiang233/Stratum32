//! Minimal Windows 2000 ole32.dll services including registry-backed in-process COM activation.
use crate::{
    bridge::{Abi, Action, Call, InvokeOutcome},
    win::ComActivation,
    Machine, Output, Result,
};

// {00000001-0000-0000-C000-000000000046}
const IID_ICLASSFACTORY: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

pub(crate) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "OleUninitialize" | "CoUninitialize" => 0,
        "OleInitialize"
        | "CoInitialize"
        | "CoTaskMemFree"
        | "OleRun"
        | "CoFileTimeNow"
        | "CoRevokeClassObject" => 1,
        "CoGetMalloc" | "StringFromCLSID" | "CLSIDFromString" | "CoDisconnectObject"
        | "OleSaveToStream" => 2,
        "StringFromGUID2" | "OleLoadFromStream" => 3,
        "DoDragDrop" | "StgCreateDocfile" => 4,
        "CoCreateInstance" | "CoRegisterClassObject" => 5,
        "StgOpenStorage" => 6,
        _ => return None,
    })
}

fn format_guid(m: &Machine, ptr: u32) -> Result<String> {
    let b = m.memory.bytes(ptr, 16)?;
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    Ok(format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        d1, d2, d3, b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

fn parse_guid(s: &str) -> Option<[u8; 16]> {
    let t = s.trim();
    let inner = t.strip_prefix('{')?.strip_suffix('}')?;
    let parts: Vec<&str> = inner.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    for i in 0..2 {
        out[8 + i] = u8::from_str_radix(&parts[3][i * 2..i * 2 + 2], 16).ok()?;
    }
    for i in 0..6 {
        out[10 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn com_step(m: &mut Machine, _call: &Call, result: u32) -> Result<InvokeOutcome> {
    let Some(mut act) = m.win.com_stack.pop() else {
        return Ok(InvokeOutcome::Done(result));
    };
    let finish_err = |m: &mut Machine, scratch: u32, hr: u32| {
        m.heap.free(scratch);
        Ok(InvokeOutcome::Done(hr))
    };
    match act.stage {
        0 => {
            if result == 0 {
                return finish_err(m, act.scratch, 0x8004_0111); // CLASS_E_CLASSNOTAVAILABLE
            }
            if !act.pending_dll.is_empty() {
                let next = act.pending_dll.remove(0);
                let entry = m.win.loader.by_base(next).map_or(0, |md| md.entry);
                if entry != 0 {
                    m.win.com_stack.push(act);
                    return Ok(InvokeOutcome::Next {
                        addr: entry,
                        args: vec![next, 1, 0],
                        abi: Abi::Stdcall,
                    });
                }
            }
            act.stage = 1;
            let (addr, rclsid, iid_cf, cf_out) =
                (act.dll_get_cf, act.rclsid, act.scratch + 4, act.scratch);
            m.win.com_stack.push(act);
            Ok(InvokeOutcome::Next {
                addr,
                args: vec![rclsid, iid_cf, cf_out],
                abi: Abi::Stdcall,
            })
        }
        1 => {
            if result != 0 {
                return finish_err(m, act.scratch, result);
            }
            let cf = m.memory.read_u32(act.scratch)?;
            if cf == 0 {
                return finish_err(m, act.scratch, 0x8004_0111);
            }
            let vtbl = m.memory.read_u32(cf)?;
            let create_fn = m.memory.read_u32(vtbl + 12)?;
            act.cf = cf;
            act.stage = 2;
            let (unk, riid, ppv) = (act.unk_outer, act.riid, act.ppv);
            m.win.com_stack.push(act);
            Ok(InvokeOutcome::Next {
                addr: create_fn,
                args: vec![cf, unk, riid, ppv],
                abi: Abi::Stdcall,
            })
        }
        2 => {
            act.hr = result;
            let vtbl = m.memory.read_u32(act.cf)?;
            let release_fn = m.memory.read_u32(vtbl + 8)?;
            let cf = act.cf;
            act.stage = 3;
            m.win.com_stack.push(act);
            Ok(InvokeOutcome::Next {
                addr: release_fn,
                args: vec![cf],
                abi: Abi::Stdcall,
            })
        }
        _ => finish_err(m, act.scratch, act.hr),
    }
}

pub(crate) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<Action> {
    let val = match n {
        "OleInitialize" | "CoInitialize" | "OleUninitialize" | "CoUninitialize" => 0,
        "OleRun" => {
            if a[0] == 0 {
                0x8007_0057
            } else {
                0
            }
        }
        "CoFileTimeNow" => {
            if a[0] == 0 {
                return Ok(Action::Return(0x8007_0057));
            }
            let ft: u64 = 125_911_584_000_000_000 + m.clock_us * 10;
            m.memory.write_u32(a[0], ft as u32)?;
            m.memory.write_u32(a[0] + 4, (ft >> 32) as u32)?;
            0
        }
        "CoTaskMemFree" => {
            if a[0] != 0 {
                m.heap.free(a[0]);
            }
            0
        }
        "CoGetMalloc" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
            0x8000_4001 // E_NOTIMPL
        }
        "DoDragDrop" => 0x0004_0101, // DRAGDROP_S_CANCEL
        "CoRegisterClassObject" => {
            if a[0] == 0 || a[1] == 0 || a[4] == 0 {
                return Ok(Action::Return(0x8007_0057));
            }
            let clsid = format_guid(m, a[0])?;
            m.win.sync_seq += 1;
            let tok = m.win.sync_seq;
            m.win.class_objects.insert(tok, (clsid, a[1]));
            m.memory.write_u32(a[4], tok)?;
            0
        }
        "CoRevokeClassObject" => {
            if m.win.class_objects.remove(&a[0]).is_some() {
                0
            } else {
                0x8007_0057
            }
        }
        "CoDisconnectObject" => 0,
        "StgCreateDocfile" | "OleSaveToStream" | "OleLoadFromStream" => {
            if n == "StgCreateDocfile" && a[3] != 0 {
                m.memory.write_u32(a[3], 0)?;
            } else if n == "OleLoadFromStream" && a[2] != 0 {
                m.memory.write_u32(a[2], 0)?;
            }
            0x8000_4001 // E_NOTIMPL
        }
        "StgOpenStorage" => {
            if a[5] != 0 {
                m.memory.write_u32(a[5], 0)?;
            }
            0x8003_0002 // STG_E_FILENOTFOUND
        }
        "StringFromCLSID" => 0x8000_4001,
        "CLSIDFromString" => {
            if a[0] == 0 || a[1] == 0 {
                return Ok(Action::Return(0x8007_0057)); // E_INVALIDARG
            }
            let s = m.memory.string(a[0], true)?;
            match parse_guid(&s) {
                Some(bytes) => {
                    m.memory.write(a[1], &bytes)?;
                    0
                }
                None => 0x8004_01f3, // CO_E_CLASSSTRING
            }
        }
        "StringFromGUID2" => {
            if a[0] == 0 || a[1] == 0 || a[2] < 39 {
                return Ok(Action::Return(0));
            }
            let s = format_guid(m, a[0])?;
            for (i, u) in s.encode_utf16().chain(std::iter::once(0)).enumerate() {
                m.memory.write_u16(a[1] + i as u32 * 2, u)?;
            }
            39
        }
        "CoCreateInstance" => {
            if a[4] != 0 {
                m.memory.write_u32(a[4], 0)?;
            }
            if a[0] == 0 || a[3] == 0 || a[4] == 0 {
                return Ok(Action::Return(0x8007_0057));
            }
            let clsid = format_guid(m, a[0])?;
            let reg_path = format!(
                "80000000\\clsid\\{}\\inprocserver32",
                clsid.to_ascii_lowercase()
            );
            let dll_path = m
                .win
                .registry
                .get(&reg_path)
                .and_then(|k| k.get(""))
                .map(|(_, bytes)| {
                    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                    String::from_utf8_lossy(&bytes[..end])
                        .trim()
                        .trim_matches('"')
                        .to_string()
                })
                .filter(|s| !s.is_empty());
            let Some(dll_path) = dll_path else {
                if m.trace {
                    m.output.push(Output::Trace(format!(
                        "CoCreateInstance {clsid} -> REGDB_E_CLASSNOTREG"
                    )));
                }
                return Ok(Action::Return(0x8004_0154));
            };
            let Some(base) = crate::loader::load_dll_recursive(m, &dll_path)? else {
                if m.trace {
                    m.output.push(Output::Trace(format!(
                        "CoCreateInstance {clsid} missing InprocServer32 {dll_path}"
                    )));
                }
                return Ok(Action::Return(0x8004_0154));
            };
            let Some(dll_get_cf) = crate::loader::resolve_proc(m, base, "DllGetClassObject", 0)?
            else {
                return Ok(Action::Return(0x8004_0111));
            };
            let scratch = m.heap.alloc(&mut m.memory, 20, true)?;
            if scratch == 0 {
                return Ok(Action::Return(0x8007_000e)); // E_OUTOFMEMORY
            }
            m.memory.write(scratch + 4, &IID_ICLASSFACTORY)?;
            let mut pending_dll = std::mem::take(&mut m.win.loader.pending_init);
            if m.trace {
                m.output.push(Output::Trace(format!(
                    "CoCreateInstance {clsid} -> {dll_path} (base={base:#x})"
                )));
            }
            if !pending_dll.is_empty() {
                let first = pending_dll.remove(0);
                let entry = m.win.loader.by_base(first).map_or(0, |md| md.entry);
                if entry != 0 {
                    m.win.com_stack.push(ComActivation {
                        stage: 0,
                        scratch,
                        rclsid: a[0],
                        unk_outer: a[1],
                        riid: a[3],
                        ppv: a[4],
                        cf: 0,
                        hr: 0,
                        dll_get_cf,
                        pending_dll,
                    });
                    return Ok(Action::Invoke {
                        addr: entry,
                        args: vec![first, 1, 0],
                        abi: Abi::Stdcall,
                        finish: com_step,
                    });
                }
            }
            m.win.com_stack.push(ComActivation {
                stage: 1,
                scratch,
                rclsid: a[0],
                unk_outer: a[1],
                riid: a[3],
                ppv: a[4],
                cf: 0,
                hr: 0,
                dll_get_cf,
                pending_dll,
            });
            return Ok(Action::Invoke {
                addr: dll_get_cf,
                args: vec![a[0], scratch + 4, scratch],
                abi: Abi::Stdcall,
                finish: com_step,
            });
        }
        _ => return Err(format!("unimplemented API ole32.dll!{n}")),
    };
    Ok(Action::Return(val))
}
