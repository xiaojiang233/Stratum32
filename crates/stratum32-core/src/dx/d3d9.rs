//! D3D9 fixed-function adapter. The renderer and command stream are shared
//! with D3D8, but the guest always sees the corresponding D3D9 COM objects.
use super::*;
use d3d::{display_format, words};

const UNAVAILABLE: u32 = 0x8876_086a;

fn color(fmt: u32) -> bool {
    matches!(
        fmt,
        20..=26 | 28 | 30 | 50 | resources::DXT1 | resources::DXT3 | resources::DXT5
    )
}

fn valid(m: &Machine, h: u32, kind: Interface) -> bool {
    m.dx.objects.get(&h).is_some_and(|o| o.kind == kind)
}

pub(super) fn give_ref(m: &mut Machine, h: u32, p: u32) -> Result<u32> {
    if p == 0 {
        return Ok(INVALID);
    }
    m.memory.write_u32(p, h)?;
    if h != 0 {
        m.retain(h)?;
    }
    Ok(0)
}

// The device owns one reference while a resource is bound. Retain before
// release so rebinding the last live reference cannot free it.
pub(super) fn bind(m: &mut Machine, old: u32, new: u32) -> Result<()> {
    if old != new {
        if new != 0 {
            m.retain(new)?;
        }
        if old != 0 {
            m.release(old)?;
        }
    }
    Ok(())
}

pub(super) fn invoke(m: &mut Machine, kind: Interface, n: &str, a: &[u32]) -> Result<u32> {
    let h = a[0];
    let r = &m.dx.render;
    match (kind, n) {
        (D3d9, "GetAdapterModeCount") => {
            return Ok(if a[1] == 0 {
                m.display
                    .modes()
                    .filter(|v| display_format(v.bpp) == a[2])
                    .count() as u32
            } else {
                0
            })
        }
        (D3d9, "EnumAdapterModes") => {
            if a[1] != 0 || a[4] == 0 {
                return Ok(INVALID);
            }
            let Some(v) = m
                .display
                .modes()
                .filter(|v| display_format(v.bpp) == a[2])
                .nth(a[3] as usize)
            else {
                return Ok(INVALID);
            };
            words(m, a[4], &[v.w, v.h, 60, a[2]])?;
        }
        (D3d9, "GetAdapterIdentifier") => {
            if a[1] != 0 || a[3] == 0 {
                return Ok(INVALID);
            }
            let p = a[3];
            m.memory.bytes_mut(p, 1100)?.fill(0);
            m.memory.write(p, b"stratum32")?;
            m.memory.write(p + 512, b"Stratum32 WebGL2")?;
            m.memory.write(p + 1024, br"\\.\DISPLAY1")?;
        }
        (D3d9, "GetAdapterMonitor") => return Ok(u32::from(a[1] == 0)),
        (
            D3d9,
            "CheckDeviceType"
            | "CheckDeviceFormat"
            | "CheckDeviceMultiSampleType"
            | "CheckDepthStencilMatch"
            | "CheckDeviceFormatConversion",
        ) => {
            if a[1] != 0 || a[2] != 1 {
                return Ok(UNAVAILABLE);
            }
            let supported = match n {
                "CheckDeviceType" => {
                    matches!(a[3], 22 | 23) && (matches!(a[4], 21..=26) || a[4] == 0 && a[5] != 0)
                }
                "CheckDeviceFormat" => match a[5] {
                    1 | 3 => color(a[6]) || (a[6] == 80 && a[5] == 1),
                    6 => a[6] == 100,
                    7 => matches!(a[6], 101 | 102),
                    _ => false,
                },
                "CheckDeviceMultiSampleType" => {
                    matches!(a[5], 0 | 4) && matches!(a[3], 21..=26 | 80)
                }
                "CheckDepthStencilMatch" => matches!(a[4], 21..=26) && a[5] == 80,
                _ => a[3] == a[4] && color(a[3]),
            };
            if !supported {
                return Ok(UNAVAILABLE);
            }
            if n == "CheckDeviceMultiSampleType" && a[6] != 0 {
                m.memory.write_u32(a[6], 1)?;
            }
        }
        (_, "GetDeviceCaps") => {
            let p = *a.last().unwrap();
            if p == 0 || (kind == D3d9 && (a[1] != 0 || a[2] != 1)) {
                return Ok(INVALID);
            }
            m.memory.bytes_mut(p, 304)?.fill(0);
            d3d::invoke(m, kind, n, a)?;
            m.memory.write_u32(p + 240, 1)?; // NumSimultaneousRTs
        }
        (D3d9, "CreateDevice") if a[2] != 1 => return Ok(UNAVAILABLE),
        (Device9, "GetCreationParameters") => {
            let c = r.creation;
            words(m, a[1], &c)?;
        }
        (Device9, "GetNumberOfSwapChains") => return Ok(1),
        (Device9, "GetDisplayMode") if a[1] != 0 => return Ok(INVALID),
        (Device9, "GetBackBuffer") if a[1] != 0 || a[2] != 0 || a[3] != 0 || a[4] == 0 => {
            return Ok(INVALID)
        }
        (Device9, "EvictManagedResources") => {
            return d3d::invoke(m, kind, "ResourceManagerDiscardBytes", a)
        }
        (
            Device9,
            "CreateTexture"
            | "CreateRenderTarget"
            | "CreateOffscreenPlainSurface"
            | "CreateDepthStencilSurface"
            | "CreateIndexBuffer"
            | "CreateVertexBuffer",
        ) => {
            let (shared, args) = a.split_last().unwrap();
            let out = *args.last().unwrap();
            if out == 0 {
                return Ok(INVALID);
            }
            m.memory.write_u32(out, 0)?;
            if *shared != 0 {
                return Ok(UNAVAILABLE);
            }
            let supported = match n {
                "CreateIndexBuffer" => a[1] != 0 && matches!(a[3], 101 | 102),
                "CreateVertexBuffer" => a[1] != 0,
                "CreateTexture" => color(a[5]) && a[4] & 0x400 == 0,
                "CreateOffscreenPlainSurface" => color(a[3]),
                "CreateDepthStencilSurface" => a[3] == 80 && a[4] == 0 && a[5] == 0,
                _ => matches!(a[3], 21..=26) && a[4] == 0 && a[5] == 0,
            };
            if !supported {
                return Ok(UNAVAILABLE);
            }
            if !matches!(n, "CreateIndexBuffer" | "CreateVertexBuffer")
                && (!(1..=4096).contains(&a[1]) || !(1..=4096).contains(&a[2]))
            {
                return Ok(INVALID);
            }
            return d3d::invoke(m, kind, n, args);
        }
        (Device9, "CreateVertexDeclaration" | "SetVertexDeclaration" | "GetVertexDeclaration") => {
            return declaration::invoke(m, n, a)
        }
        (Device9, "SetFVF") => {
            if !matches!(a[1] & 14, 2 | 4) || (a[1] >> 8) & 15 > 2 {
                return Ok(INVALID);
            }
            bind(m, r.declaration, 0)?;
            m.dx.render.declaration = 0;
            return d3d::invoke(m, kind, "SetVertexShader", a);
        }
        (Device9, "GetFVF") => return d3d::invoke(m, kind, "GetVertexShader", a),
        (Device9, method) if method.contains("Shader") => {
            return shader::invoke(m, kind, method, a)
        }
        (Device9, "SetSamplerState" | "GetSamplerState") => {
            let key = match a[2] {
                1 => 13,
                2 => 14,
                5 => 16,
                6 => 17,
                7 => 18,
                _ => return Ok(UNAVAILABLE),
            };
            if a[1] > 1 {
                return Ok(INVALID);
            }
            let method = if n == "SetSamplerState" {
                "SetTextureStageState"
            } else {
                "GetTextureStageState"
            };
            return d3d::invoke(m, kind, method, &[h, a[1], key, a[3]]);
        }
        (Device9, "SetStreamSource") => {
            if a[1] != 0
                || (a[2] != 0
                    && (!valid(m, a[2], Vertices9)
                        || a[3] > m.resource(a[2])?.size
                        || !(1..=4096).contains(&a[4])))
            {
                return Ok(INVALID);
            }
            bind(m, r.stream.0, a[2])?;
            m.dx.render.stream_offset = a[3];
            m.dx.render.stream = (a[2], a[4]);
        }
        (Device9, "GetStreamSource") => {
            if a[1] != 0 || a[2..].contains(&0) {
                return Ok(INVALID);
            }
            m.memory.write_u32(a[3], r.stream_offset)?;
            m.memory.write_u32(a[4], r.stream.1)?;
            return give_ref(m, r.stream.0, a[2]);
        }
        (Device9, "SetIndices") => {
            if a[1] != 0 && !valid(m, a[1], Indices9) {
                return Ok(INVALID);
            }
            bind(m, r.indices.0, a[1])?;
            m.dx.render.indices = (a[1], 0);
        }
        (Device9, "GetIndices") => return give_ref(m, r.indices.0, a[1]),
        (Device9, "SetTexture" | "GetTexture") => {
            let Some(&old) = r.textures.get(a[1] as usize) else {
                return Ok(INVALID);
            };
            if n == "GetTexture" {
                return give_ref(m, old, a[2]);
            }
            if a[2] != 0 && !valid(m, a[2], Texture9) {
                return Ok(INVALID);
            }
            bind(m, old, a[2])?;
            m.dx.render.textures[a[1] as usize] = a[2];
        }
        (Device9, "GetRenderTarget") => {
            if a[1] != 0 || a[2] == 0 {
                return Ok(INVALID);
            }
            return d3d::invoke(m, kind, n, &[h, a[2]]);
        }
        (Device9, "SetRenderTarget") => {
            if a[1] != 0
                || !valid(m, a[2], Surface9)
                || m.resource(a[2])?.usage & 1 == 0
                || m.resource(a[2])?.level != 0
            {
                return Ok(INVALID);
            }
            bind(m, r.render_target, a[2])?;
            return d3d::invoke(m, kind, n, &[h, a[2], 0]);
        }
        (Device9, "SetDepthStencilSurface") => {
            if a[1] != 0 && (!valid(m, a[1], Surface9) || m.resource(a[1])?.usage & 2 == 0) {
                return Ok(INVALID);
            }
            bind(m, r.depth_stencil, a[1])?;
            m.dx.render.depth_stencil = a[1];
        }
        (Device9, "DrawIndexedPrimitive" | "DrawPrimitive") => {
            if r.stream.0 == 0 {
                return Ok(INVALID);
            }
            if n == "DrawIndexedPrimitive" {
                if r.indices.0 == 0 {
                    return Ok(INVALID);
                }
                m.dx.render.indices.1 = a[2]; // signed BaseVertexIndex
                return d3d::invoke(m, kind, n, &[h, a[1], a[3], a[4], a[5], a[6]]);
            }
            return d3d::invoke(m, kind, n, a);
        }
        (Device9, "DrawPrimitiveUP" | "DrawIndexedPrimitiveUP") => {
            if n == "DrawIndexedPrimitiveUP" && !matches!(a[6], 101 | 102) {
                return Ok(INVALID);
            }
            let code = d3d::invoke(m, kind, n, a)?;
            if code == 0 {
                invoke(m, kind, "SetStreamSource", &[h, 0, 0, 0, 0])?;
                if n == "DrawIndexedPrimitiveUP" {
                    invoke(m, kind, "SetIndices", &[h, 0])?;
                }
            }
            return Ok(code);
        }
        (Device9, "Clear") if a[1] != 0 => return Ok(UNAVAILABLE),
        (D3d9, "GetAdapterCount" | "GetAdapterDisplayMode" | "CreateDevice")
        | (
            Device9,
            "Clear"
            | "Present"
            | "Reset"
            | "GetDisplayMode"
            | "GetDirect3D"
            | "GetBackBuffer"
            | "BeginScene"
            | "EndScene"
            | "GetViewport"
            | "SetViewport"
            | "GetTransform"
            | "SetTransform"
            | "SetRenderState"
            | "GetRenderState"
            | "GetTextureStageState"
            | "SetTextureStageState"
            | "TestCooperativeLevel"
            | "GetAvailableTextureMem"
            | "GetDepthStencilSurface"
            | "UpdateTexture",
        )
        | (
            _,
            "GetDevice" | "GetDesc" | "GetType" | "Lock" | "Unlock" | "GetLevelCount"
            | "GetLevelDesc" | "GetSurfaceLevel" | "LockRect" | "UnlockRect",
        ) => return d3d::invoke(m, kind, n, a),
        // Value-returning methods must never expose an HRESULT as a count.
        (
            _,
            "GetLOD"
            | "SetLOD"
            | "GetPriority"
            | "SetPriority"
            | "GetAutoGenFilterType"
            | "ShowCursor"
            | "GetSoftwareVertexProcessing"
            | "GetNPatchMode",
        ) => return Ok(0),
        _ => return Ok(UNAVAILABLE),
    }
    Ok(0)
}
