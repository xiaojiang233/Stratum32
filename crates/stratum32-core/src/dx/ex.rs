//! Single-adapter D3D9Ex. Inherited slots have the same ABI as base D3D9.
//! Route the extended slots explicitly so their extra arguments never reach
//! the base methods as output pointers.
use super::*;
use d3d::{display_format, words};

fn mode(m: &mut Machine, p: u32, rotation: u32, v: crate::display::Mode) -> Result<u32> {
    if p == 0 || m.memory.read_u32(p)? != 24 {
        return Ok(INVALID);
    }
    words(m, p, &[24, v.w, v.h, 60, display_format(v.bpp), 1])?;
    if rotation != 0 {
        m.memory.write_u32(rotation, 1)?;
    }
    Ok(0)
}

fn presentation(m: &Machine, p: u32, full: u32) -> Result<bool> {
    if p == 0 {
        return Ok(false);
    }
    m.memory.bytes(p, 56)?;
    if m.memory.read_u32(p + 32)? != 0 {
        return Ok(full == 0);
    }
    if full == 0 || m.memory.read_u32(full)? != 24 {
        return Ok(false);
    }
    m.memory.bytes(full, 24)?;
    Ok(m.memory.read_u32(full + 4)? == m.memory.read_u32(p)?
        && m.memory.read_u32(full + 8)? == m.memory.read_u32(p + 4)?
        && matches!(m.memory.read_u32(full + 12)?, 0 | 60)
        && m.memory.read_u32(full + 16)? == m.memory.read_u32(p + 8)?
        && m.memory.read_u32(full + 20)? <= 1)
}

pub(super) fn invoke(m: &mut Machine, kind: Interface, n: &str, a: &[u32]) -> Result<u32> {
    let base = if kind == D3d9Ex { D3d9 } else { Device9 };
    match n {
        "GetAdapterModeCountEx" | "EnumAdapterModesEx" => {
            let count = n == "GetAdapterModeCountEx";
            let filter = a[2];
            if a[1] != 0
                || filter == 0
                || m.memory.read_u32(filter)? != 12
                || m.memory.read_u32(filter + 8)? > 1
            {
                return Ok(if count { 0 } else { INVALID });
            }
            let format = m.memory.read_u32(filter + 4)?;
            let v = {
                let mut modes = m
                    .display
                    .modes()
                    .filter(|v| display_format(v.bpp) == format);
                if count {
                    return Ok(modes.count() as u32);
                }
                modes.nth(a[3] as usize)
            };
            if let Some(v) = v {
                mode(m, a[4], 0, v)
            } else {
                Ok(INVALID)
            }
        }
        "GetAdapterDisplayModeEx" | "GetDisplayModeEx" => {
            if a[1] != 0 {
                return Ok(INVALID);
            }
            mode(m, a[2], a[3], m.display.current)
        }
        "GetAdapterLUID" => {
            if a[1] != 0 || a[2] == 0 {
                return Ok(INVALID);
            }
            words(m, a[2], &[1, 0])?;
            Ok(0)
        }
        "CreateDeviceEx" => {
            if a[7] == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[7], 0)?;
            if !presentation(m, a[5], a[6])? {
                return Ok(INVALID);
            }
            d3d9::invoke(
                m,
                base,
                "CreateDevice",
                &[a[0], a[1], a[2], a[3], a[4], a[5], a[7]],
            )
        }
        "ResetEx" => {
            if !presentation(m, a[1], a[2])? {
                return Ok(INVALID);
            }
            d3d9::invoke(m, base, "Reset", &a[..2])
        }
        "PresentEx" if a[5] & !1 == 0 => d3d9::invoke(m, base, "Present", &a[..5]),
        "CheckDeviceState" => Ok(0),
        "CreateRenderTargetEx"
        | "CreateDepthStencilSurfaceEx"
        | "CreateOffscreenPlainSurfaceEx"
            if a.last() == Some(&0) =>
        {
            d3d9::invoke(m, base, n.trim_end_matches("Ex"), &a[..a.len() - 1])
        }
        _ => d3d9::invoke(m, base, n, a),
    }
}
