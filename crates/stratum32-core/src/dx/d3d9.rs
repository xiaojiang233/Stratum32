//! D3D9 fixed-function adapter. The renderer and command stream are shared
//! with D3D8, but the guest always sees the corresponding D3D9 COM objects.
use super::*;
use d3d::{display_format, words};

const UNAVAILABLE: u32 = 0x8876_086a;

fn sampler(unit: u32) -> Option<u32> {
    match unit {
        0..=15 => Some(unit),
        257..=260 => Some(unit - 257 + 16),
        _ => None,
    }
}

pub(super) fn color(fmt: u32) -> bool {
    matches!(
        fmt,
        20..=26 | 28 | 30 | 50 | resources::DXT1 | resources::DXT3 | resources::DXT5
    )
}

// Signed normal maps use RGBA8_SNORM in WebGL2. They are sampleable,
// but cannot be used as render targets or for sRGB conversions.
pub(super) fn signed_normal(m: &Machine, fmt: u32, usage: u32) -> bool {
    m.dx.render.enabled && matches!(fmt, 60 | 63) && usage & 0xd0403 == 0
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
        (Device9, "CreateQuery") => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 0)?;
            }
            if a[1] != 8 || !r.can_sync() {
                return Ok(UNAVAILABLE);
            }
            if a[2] != 0 {
                m.give(Query9, a[2])?;
                m.retain(h)?;
            }
        }
        (Query9, "GetType") => return Ok(8), // D3DQUERYTYPE_EVENT
        (Query9, "GetDevice") => return give_ref(m, r.device, a[1]),
        (Query9, "GetDataSize") => return Ok(4),
        (Query9, "Issue") => {
            // An EVENT is end-only. Synchronously drain through the existing
            // WebGL readback barrier so GetData can report actual completion.
            if a[1] != 1 {
                return Ok(INVALID);
            }
            if m.dx.render.read_pixels(0, [0, 0, 1, 1]).is_none() {
                return Ok(0x88760868); // D3DERR_DEVICELOST
            }
        }
        (Query9, "GetData") => {
            if a[3] & !1 != 0 || (a[2] != 0 && (a[2] != 4 || a[1] == 0)) {
                return Ok(INVALID);
            }
            if a[2] != 0 {
                m.memory.write_u32(a[1], 1)?;
            }
        }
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
                    1 => color(a[6]) || a[6] == 80,
                    3 => color(a[6]) || signed_normal(m, a[6], a[4]),
                    4 | 5 => {
                        a[4] & 0x403 == 0 && color(a[6]) && (a[5] == 5 || a[6] < 100)
                            || signed_normal(m, a[6], a[4])
                    }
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
            // D3DCAPS9 follows the common D3D8 prefix. Advertise shader
            // profiles only for a host that actually consumes GPU commands.
            if m.dx.render.enabled {
                m.memory.write_u32(p + 60, 0x1e805)?; // 2D, cube, volume + mipmaps
                words(m, p + 68, &[0x03030300, 0x03030300, 7, 7])?;
                m.memory.write_u32(p + 96, 256)?;
                words(m, p + 188, &[16, 4096])?;
                words(m, p + 196, &[0xfffe0300, 256, 0xffff0300, 8f32.to_bits()])?;
                m.memory.write_u32(p + 236, 0x3ff)?; // DeclTypes through FLOAT16_4
                m.memory.write_u32(p + 240, 4)?;
                words(
                    m,
                    p + 248,
                    &[
                        1, 24, 32, 4, // VS20Caps
                        0x1b, 24, 32, 4,
                        512, // PS20Caps: derivatives, predication, arbitrary swizzle
                        0x03030300, 65535, 65535, 512, 512,
                    ],
                )?;
            } else {
                m.memory.write_u32(p + 240, 1)?;
            }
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
                "CreateTexture" => color(a[5]) && a[4] & 0x400 == 0 || signed_normal(m, a[5], a[4]),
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
        (Device9, "CreateCubeTexture" | "CreateVolumeTexture")
        | (CubeTexture9, "GetCubeMapSurface")
        | (VolumeTexture9, "GetVolumeLevel")
        | (VolumeTexture9 | Volume9, "LockBox" | "UnlockBox")
        | (Surface9 | Volume9, "GetContainer") => return resources::invoke(m, kind, n, a),
        (Device9, "CreateVertexDeclaration" | "SetVertexDeclaration" | "GetVertexDeclaration") => {
            return declaration::invoke(m, n, a)
        }
        (Device9, "SetFVF") => {
            if !matches!(a[1] & 14, 2 | 4) || (a[1] >> 8) & 15 > 8 {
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
                3 => 15,
                5 => 16,
                6 => 17,
                7 => 18,
                _ => return Ok(UNAVAILABLE),
            };
            let Some(unit) = sampler(a[1]) else {
                return Ok(INVALID);
            };
            let method = if n == "SetSamplerState" {
                "SetTextureStageState"
            } else {
                "GetTextureStageState"
            };
            return d3d::invoke(m, kind, method, &[h, unit, key, a[3]]);
        }
        (Device9, "SetStreamSource") => {
            if a[1] >= 16
                || (a[2] != 0
                    && (!valid(m, a[2], Vertices9)
                        || a[3] > m.resource(a[2])?.size
                        || !(1..=4096).contains(&a[4])))
            {
                return Ok(INVALID);
            }
            let unit = a[1] as usize;
            bind(m, r.streams[unit].id, a[2])?;
            m.dx.render.streams[unit] = if a[2] == 0 {
                d3d::Stream::default()
            } else {
                d3d::Stream {
                    id: a[2],
                    offset: a[3],
                    stride: a[4],
                }
            };
        }
        (Device9, "GetStreamSource") => {
            if a[1] >= 16 || a[2..].contains(&0) {
                return Ok(INVALID);
            }
            let stream = r.streams[a[1] as usize];
            m.memory.write_u32(a[3], stream.offset)?;
            m.memory.write_u32(a[4], stream.stride)?;
            return give_ref(m, stream.id, a[2]);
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
            let Some(unit) = sampler(a[1]) else {
                return Ok(INVALID);
            };
            let old = r.textures[unit as usize];
            if n == "GetTexture" {
                return give_ref(m, old, a[2]);
            }
            if a[2] != 0
                && !m
                    .dx
                    .objects
                    .get(&a[2])
                    .is_some_and(|o| matches!(o.kind, Texture9 | CubeTexture9 | VolumeTexture9))
            {
                return Ok(INVALID);
            }
            bind(m, old, a[2])?;
            m.dx.render.textures[unit as usize] = a[2];
        }
        (Device9, "GetRenderTarget") => {
            if a[1] >= 4 || a[2] == 0 {
                return Ok(INVALID);
            }
            if a[1] == 0 {
                return d3d::invoke(m, kind, n, &[h, a[2]]);
            }
            let target = r.extra_targets[a[1] as usize - 1];
            if target == 0 {
                m.memory.write_u32(a[2], 0)?;
                return Ok(0x88760866); // D3DERR_NOTFOUND
            }
            return give_ref(m, target, a[2]);
        }
        (Device9, "SetRenderTarget") => {
            let (slot, rt) = (a[1] as usize, a[2]);
            if slot >= 4 || (slot == 0 && rt == 0) || (rt != 0 && !valid(m, rt, Surface9)) {
                return Ok(INVALID);
            }
            let mut targets = [
                r.render_target,
                r.extra_targets[0],
                r.extra_targets[1],
                r.extra_targets[2],
            ];
            let old = targets[slot];
            targets[slot] = rt;
            let mut dimensions = (r.width, r.height);
            let mut ids = [0; 4];
            for (i, &id) in targets.iter().enumerate() {
                if id == 0 || id == r.back {
                    if i != 0 && id != 0 {
                        return Ok(INVALID);
                    }
                    continue;
                }
                let v = m.resource(id)?;
                if v.usage & 1 == 0 || v.level != 0 || !matches!(v.fmt, 21..=26) {
                    return Ok(INVALID);
                }
                ids[i] = if v.owner != 0 { v.owner } else { id };
                if i == 0 {
                    dimensions = (v.w, v.h)
                }
                if dimensions != (v.w, v.h) || ids[..i].contains(&ids[i]) {
                    return Ok(INVALID);
                }
            }
            if ids[0] == 0 && r.samples != 0 && ids[1..].iter().any(|&id| id != 0) {
                return Ok(UNAVAILABLE);
            }
            // Upload dirty data before drawing. A lazy upload after rendering
            // would overwrite the framebuffer contents on the first sample.
            if ids[slot] != 0 {
                m.upload(ids[slot])?;
            }
            bind(m, old, rt)?;
            let r = &mut m.dx.render;
            if slot == 0 {
                r.render_target = rt;
                r.viewport = [0, 0, dimensions.0, dimensions.1, 0, 1f32.to_bits()];
            } else {
                r.extra_targets[slot - 1] = rt;
            }
            if r.enabled {
                r.batch = None;
                r.commands.extend([19, dimensions.0, dimensions.1]);
                r.commands.extend(ids);
            }
        }
        (Device9, "GetRenderTargetData") => {
            if !valid(m, a[1], Surface9) || !valid(m, a[2], Surface9) {
                return Ok(INVALID);
            }
            return resources::read_target(m, a[1], a[2]);
        }
        (Device9, "SetDepthStencilSurface") => {
            if a[1] != 0 && (!valid(m, a[1], Surface9) || m.resource(a[1])?.usage & 2 == 0) {
                return Ok(INVALID);
            }
            bind(m, r.depth_stencil, a[1])?;
            m.dx.render.depth_stencil = a[1];
        }
        (Device9, "DrawIndexedPrimitive" | "DrawPrimitive") => {
            if r.streams[0].id == 0 {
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
