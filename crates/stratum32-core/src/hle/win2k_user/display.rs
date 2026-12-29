//! Display subset of the 32-bit DEVMODEA / DEVMODEW layout.
use crate::{display::Mode, Machine, Result};

const DM_BITSPERPEL: u32 = 0x40000;
const DM_PELSWIDTH: u32 = 0x80000;
const DM_PELSHEIGHT: u32 = 0x100000;
const DM_DISPLAYFLAGS: u32 = 0x200000;
const DM_DISPLAYFREQUENCY: u32 = 0x400000;

const CDS_UPDATEREGISTRY: u32 = 1;
const CDS_TEST: u32 = 2;
const CDS_FULLSCREEN: u32 = 4;
const CDS_RESET: u32 = 0x4000_0000;
const CDS_NORESET: u32 = 0x1000_0000;
const BADMODE: u32 = (-2i32) as u32;
const BADFLAGS: u32 = (-4i32) as u32;
const BADPARAM: u32 = (-5i32) as u32;

const DISPLAY: &str = r"\\.\DISPLAY1";

fn valid_device(m: &Machine, p: u32, wide: bool) -> bool {
    p == 0
        || m.memory
            .string(p, wide)
            .is_ok_and(|s| s.eq_ignore_ascii_case(DISPLAY))
}

fn layout(m: &Machine, p: u32, wide: bool) -> Option<(usize, usize, usize)> {
    // dmDeviceName and dmFormName are each 32 characters.
    let name = if wide { 64 } else { 32 };
    let bits = name * 2 + 40;
    let header = m.memory.bytes(p, name + 6).ok()?;
    let size = u16::from_le_bytes([header[name + 4], header[name + 5]]) as usize;
    (size >= bits + 20).then_some((name, bits, size.min(bits + 52)))
}

pub(super) fn enumerate(m: &mut Machine, wide: bool, a: &[u32]) -> u32 {
    let (device, i, p) = (a[0], a[1], a[2]);
    if !valid_device(m, device, wide) {
        return 0;
    }
    let mode = match i {
        0xffff_ffff => m.display.current,
        0xffff_fffe => m.display.saved,
        _ => {
            let Some(mode) = m.display.modes().nth(i as usize) else {
                return 0;
            };
            mode
        }
    };
    let Some((name, bits, size)) = layout(m, p, wide) else {
        return 0;
    };
    let Ok(dest) = m.memory.bytes_mut(p, size) else {
        return 0;
    };
    dest.fill(0);
    for (ch, slot) in DISPLAY
        .bytes()
        .zip(dest.chunks_mut(if wide { 2 } else { 1 }))
    {
        slot[0] = ch;
    }
    dest[name..name + 2].copy_from_slice(&0x0401u16.to_le_bytes());
    dest[name + 4..name + 6].copy_from_slice(&(size as u16).to_le_bytes());
    let fields =
        DM_BITSPERPEL | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFLAGS | DM_DISPLAYFREQUENCY;
    dest[name + 8..name + 12].copy_from_slice(&fields.to_le_bytes());
    for (slot, val) in dest[bits..]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([mode.bpp, mode.w, mode.h, 0, 60])
    {
        slot.copy_from_slice(&val.to_le_bytes());
    }
    1
}

pub(super) fn change(m: &mut Machine, wide: bool, a: &[u32]) -> Result<u32> {
    let (p, flags) = if a.len() == 5 {
        if !valid_device(m, a[0], wide) || a[2] != 0 || a[4] != 0 {
            return Ok(BADPARAM);
        }
        (a[1], a[3])
    } else {
        (a[0], a[1])
    };
    if flags & !(CDS_UPDATEREGISTRY | CDS_TEST | CDS_FULLSCREEN | CDS_RESET | CDS_NORESET) != 0
        || flags & CDS_NORESET != 0 && flags & CDS_UPDATEREGISTRY == 0
    {
        return Ok(BADFLAGS);
    }
    let mode = if p == 0 {
        m.display.saved
    } else {
        let Some((name, bits, size)) = layout(m, p, wide) else {
            return Ok(BADPARAM);
        };
        let Ok(src) = m.memory.bytes(p, size) else {
            return Ok(BADPARAM);
        };
        let read = |off: usize| u32::from_le_bytes(src[off..off + 4].try_into().unwrap());
        let mask = read(name + 8);
        let field = |flag, offset: usize, current| {
            if mask & flag != 0 {
                read(bits + offset)
            } else {
                current
            }
        };
        let old = m.display.current;
        let mode = Mode {
            w: field(DM_PELSWIDTH, 4, old.w),
            h: field(DM_PELSHEIGHT, 8, old.h),
            bpp: field(DM_BITSPERPEL, 0, old.bpp),
        };
        if !m.display.modes().any(|candidate| candidate == mode)
            || !matches!(field(DM_DISPLAYFREQUENCY, 16, 0), 0 | 1 | 60)
            || field(DM_DISPLAYFLAGS, 12, 0) != 0
        {
            return Ok(BADMODE);
        }
        mode
    };
    if flags & CDS_TEST == 0 {
        if flags & CDS_NORESET == 0 {
            if m.change_mode(mode).is_err() {
                return Ok(u32::MAX); // DISP_CHANGE_FAILED
            }
            m.display.fixed = true;
        }
        if flags & CDS_UPDATEREGISTRY != 0 {
            // The emulator's in-memory setting lives for the process lifetime.
            m.display.saved = mode;
        }
    }
    Ok(0)
}
