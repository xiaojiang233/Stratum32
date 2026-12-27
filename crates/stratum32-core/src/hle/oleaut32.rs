//! Minimal Windows 2000 oleaut32.dll BSTR and VARIANT services (named and ordinal).
use crate::{Machine, Result};

const VT_EMPTY: u16 = 0;
const VT_BSTR: u16 = 8;

pub(crate) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "SysAllocString" | "#2" | "SysFreeString" | "#6" | "SysStringLen" | "#149"
        | "SysStringByteLen" | "VariantInit" | "#8" | "VariantClear" | "#9" | "CreateErrorInfo"
        | "#202" => 1,
        "SysAllocStringLen"
        | "#4"
        | "SysAllocStringByteLen"
        | "#150"
        | "VariantCopy"
        | "#10"
        | "RevokeActiveObject"
        | "#34"
        | "LoadTypeLib"
        | "#161"
        | "GetErrorInfo"
        | "#200"
        | "SetErrorInfo"
        | "#201" => 2,
        "VariantChangeType" | "#12" | "RegisterActiveObject" | "#33" => 4,
        _ => return None,
    })
}

fn alloc_bstr_bytes(m: &mut Machine, raw: &[u8]) -> Result<u32> {
    let byte_len = raw.len() as u32;
    // BSTR layout: [u32 byte_len][bytes...][u16 0x0000]
    let base = m.heap.alloc(&mut m.memory, 4 + byte_len + 2, true)?;
    if base == 0 {
        return Ok(0);
    }
    m.memory.write_u32(base, byte_len)?;
    if !raw.is_empty() {
        m.memory.write(base + 4, raw)?;
    }
    m.memory.write_u16(base + 4 + byte_len, 0)?;
    Ok(base + 4)
}

fn free_bstr(m: &mut Machine, bstr: u32) {
    if bstr >= 4 {
        m.heap.free(bstr - 4);
    }
}

pub(crate) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    match n {
        "SysAllocString" | "#2" => {
            if a[0] == 0 {
                return Ok(0);
            }
            let s = m.memory.string(a[0], true)?;
            let raw: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            alloc_bstr_bytes(m, &raw)
        }
        "SysAllocStringLen" | "#4" => {
            let nbytes = (a[1] as usize) * 2;
            let raw = if a[0] == 0 {
                vec![0u8; nbytes]
            } else {
                m.memory.bytes(a[0], nbytes)?.to_vec()
            };
            alloc_bstr_bytes(m, &raw)
        }
        "SysAllocStringByteLen" | "#150" => {
            let nbytes = a[1] as usize;
            let raw = if a[0] == 0 {
                vec![0u8; nbytes]
            } else {
                m.memory.bytes(a[0], nbytes)?.to_vec()
            };
            alloc_bstr_bytes(m, &raw)
        }
        "SysFreeString" | "#6" => {
            free_bstr(m, a[0]);
            Ok(0)
        }
        "SysStringLen" | "#149" => {
            if a[0] < 4 {
                Ok(0)
            } else {
                Ok(m.memory.read_u32(a[0] - 4)? / 2)
            }
        }
        "SysStringByteLen" => {
            if a[0] < 4 {
                Ok(0)
            } else {
                m.memory.read_u32(a[0] - 4)
            }
        }
        "VariantInit" | "#8" => {
            if a[0] != 0 {
                m.memory.write_u16(a[0], VT_EMPTY)?;
            }
            Ok(0)
        }
        "VariantClear" | "#9" => {
            if a[0] == 0 {
                return Ok(0x8007_0057); // E_INVALIDARG
            }
            let vt = m.memory.read_u16(a[0])?;
            if vt == VT_BSTR {
                let bstr = m.memory.read_u32(a[0] + 8)?;
                free_bstr(m, bstr);
            }
            m.memory.bytes_mut(a[0], 16)?.fill(0);
            Ok(0)
        }
        "VariantCopy" | "#10" => {
            let (dst, src) = (a[0], a[1]);
            if dst == 0 || src == 0 {
                return Ok(0x8007_0057);
            }
            if dst == src {
                return Ok(0);
            }
            let old_vt = m.memory.read_u16(dst)?;
            if old_vt == VT_BSTR {
                free_bstr(m, m.memory.read_u32(dst + 8)?);
            }
            let data = m.memory.bytes(src, 16)?.to_vec();
            m.memory.write(dst, &data)?;
            let vt = u16::from_le_bytes([data[0], data[1]]);
            if vt == VT_BSTR {
                let old = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
                if old >= 4 {
                    let blen = m.memory.read_u32(old - 4)? as usize;
                    let raw = m.memory.bytes(old, blen)?.to_vec();
                    let copy = alloc_bstr_bytes(m, &raw)?;
                    m.memory.write_u32(dst + 8, copy)?;
                }
            }
            Ok(0)
        }
        "VariantChangeType" | "#12" => {
            let (dst, src, vt_want) = (a[0], a[1], a[3] as u16);
            if dst == 0 || src == 0 {
                return Ok(0x8007_0057);
            }
            let vt_src = m.memory.read_u16(src)?;
            if vt_src == vt_want {
                return invoke(m, "VariantCopy", &[dst, src]);
            }
            Ok(0x8002_0005) // DISP_E_TYPEMISMATCH
        }
        "RegisterActiveObject" | "#33" | "RevokeActiveObject" | "#34" => Ok(0x8000_4001), // E_NOTIMPL
        "LoadTypeLib" | "#161" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
            Ok(0x8002_9c4a) // TYPE_E_CANTLOADLIBRARY
        }
        "GetErrorInfo" | "#200" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
            Ok(1) // S_FALSE
        }
        "SetErrorInfo" | "#201" => Ok(0), // S_OK
        "CreateErrorInfo" | "#202" => {
            if a[0] != 0 {
                m.memory.write_u32(a[0], 0)?;
            }
            Ok(0x8000_4001) // E_NOTIMPL
        }
        _ => Err(format!("unimplemented API oleaut32.dll!{n}")),
    }
}
