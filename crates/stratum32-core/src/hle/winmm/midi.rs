//! One virtual WinMM output port. Only a host that consumes the event queue
//! advertises the device. No MIDI input or hardware device access.
use crate::{
    bridge::{Abi, Action, InvokeOutcome},
    Machine, Result,
};

const BAD_DEVICE: u32 = 2;
const ALLOCATED: u32 = 4;
const BAD_HANDLE: u32 = 5;
const NO_DRIVER: u32 = 6;
const NOT_SUPPORTED: u32 = 8;
const INVALID_FLAGS: u32 = 10;
const INVALID_PARAM: u32 = 11;
const UNPREPARED: u32 = 64;
const STILL_PLAYING: u32 = 65;
const NOT_READY: u32 = 67;
const MOM_OPEN: u32 = 0x3c7;
const MOM_CLOSE: u32 = 0x3c8;
const MOM_DONE: u32 = 0x3c9;
const DONE: u32 = 1;
const PREPARED: u32 = 2;
const INQUEUE: u32 = 4;

#[derive(Clone, Copy, Default)]
struct Callback {
    target: u32,
    instance: u32,
    kind: u32,
}

#[derive(Default)]
pub(super) struct Midi {
    enabled: bool,
    seq: u32,
    handle: Option<u32>,
    callback: Callback,
    volume: u32,
    // Pairs of DWORDs: 0 reset, 1 packed short message, 2 stereo volume.
    events: Vec<u32>,
}

impl Machine {
    pub fn enable_midi(&mut self) {
        let port = &mut self.win.mmio.midi;
        if !port.enabled {
            port.enabled = true;
            port.volume = u32::MAX;
        }
    }
    pub fn take_midi(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.win.mmio.midi.events)
    }
}

fn notify(m: &mut Machine, handle: u32, msg: u32, param: u32) -> Result<Action> {
    let cb = m.win.mmio.midi.callback;
    match cb.kind {
        0x10000 => m
            .gui
            .post([cb.target, msg, handle, param], (m.clock_us / 1000) as u32),
        0x30000 => {
            return Ok(Action::Invoke {
                addr: cb.target,
                args: vec![handle, msg, cb.instance, param, 0],
                abi: Abi::Stdcall,
                finish: |_, _, _| Ok(InvokeOutcome::Done(0)),
            })
        }
        _ => {}
    }
    Ok(Action::Return(0))
}

fn text(s: &str, wide: bool) -> Vec<u8> {
    if wide {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        s.as_bytes().to_vec()
    }
}

pub(crate) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<Action> {
    let port = &mut m.win.mmio.midi;
    let wide = n.ends_with('W');
    if n == "midiOutGetNumDevs" {
        return Ok(Action::Return(port.enabled as u32));
    }
    let id = a[0];
    let device = matches!(id, 0 | u32::MAX);
    let handle = port.handle == Some(id);
    let ret = |v| Ok(Action::Return(v));
    match n {
        "midiOutGetErrorTextA" | "midiOutGetErrorTextW" => {
            let msg = match id {
                0 => "No error",
                BAD_DEVICE => "Invalid MIDI device",
                ALLOCATED => "MIDI device in use",
                BAD_HANDLE => "Invalid MIDI handle",
                NO_DRIVER => "No MIDI driver",
                NOT_SUPPORTED => "Unsupported MIDI operation",
                INVALID_FLAGS => "Invalid flags",
                INVALID_PARAM => "Invalid parameter",
                UNPREPARED => "MIDI header not prepared",
                STILL_PLAYING => "MIDI buffer in use",
                NOT_READY => "MIDI device not ready",
                _ => return ret(9),
            };
            if a[1] == 0 || a[2] == 0 {
                return ret(INVALID_PARAM);
            }
            let unit = if wide { 2 } else { 1 };
            let mut data = text(msg, wide);
            data.truncate((a[2] - 1).min(256) as usize * unit);
            data.resize(data.len() + unit, 0);
            m.memory.write(a[1], &data)?;
        }
        "midiOutGetDevCapsA" | "midiOutGetDevCapsW" => {
            if !port.enabled {
                return ret(NO_DRIVER);
            }
            if !handle && !device {
                return ret(BAD_DEVICE);
            }
            if a[1] == 0 || a[2] == 0 {
                return ret(INVALID_PARAM);
            }
            let mut caps = vec![0u8; if wide { 84 } else { 52 }];
            caps[4..8].copy_from_slice(&0x100u32.to_le_bytes());
            let name = text("Stratum32 MIDI", wide);
            caps[8..8 + name.len()].copy_from_slice(&name);
            let end = caps.len() - 12;
            // MOD_SWSYNTH, voices, notes, 16 channels, stereo volume.
            for (i, v) in [7u16, 32, 32, 0xffff, 3, 0].into_iter().enumerate() {
                caps[end + i * 2..end + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
            }
            m.memory
                .write(a[1], &caps[..caps.len().min(a[2] as usize)])?;
        }
        "midiOutOpen" => {
            if id == 0 {
                return ret(INVALID_PARAM);
            }
            m.memory.write_u32(id, 0)?;
            if !port.enabled {
                return ret(NO_DRIVER);
            }
            if !matches!(a[1], 0 | u32::MAX) {
                return ret(BAD_DEVICE);
            }
            if port.handle.is_some() {
                return ret(ALLOCATED);
            }
            if !matches!(a[4], 0 | 0x10000 | 0x30000) {
                return ret(INVALID_FLAGS);
            }
            if a[4] != 0 && a[2] == 0 {
                return ret(INVALID_PARAM);
            }
            port.seq = port.seq.wrapping_add(1);
            let h = 0x5600_0000 | (port.seq & 0xff_ffff);
            m.memory.write_u32(id, h)?;
            port.handle = Some(h);
            port.callback = Callback {
                target: a[2],
                instance: a[3],
                kind: a[4],
            };
            port.events.clear();
            port.events.extend([0, 0, 2, port.volume]);
            return notify(m, h, MOM_OPEN, 0);
        }
        "midiOutGetVolume" | "midiOutSetVolume" => {
            if !port.enabled {
                return ret(NO_DRIVER);
            }
            if !handle && !device {
                return ret(BAD_HANDLE);
            }
            if n == "midiOutGetVolume" {
                if a[1] == 0 {
                    return ret(INVALID_PARAM);
                }
                m.memory.write_u32(a[1], port.volume)?;
            } else {
                if port.events.len() >= 8192 {
                    return ret(NOT_READY);
                }
                port.volume = a[1];
                port.events.extend([2, a[1]]);
            }
        }
        _ if !handle => return ret(BAD_HANDLE),
        "midiOutGetID" => {
            if a[1] == 0 {
                return ret(INVALID_PARAM);
            }
            m.memory.write_u32(a[1], 0)?;
        }
        "midiOutClose" | "midiOutReset" => {
            port.events.clear();
            port.events.extend([0, 0]);
            if n == "midiOutClose" {
                port.handle = None;
                return notify(m, id, MOM_CLOSE, 0);
            }
        }
        "midiOutShortMsg" => {
            let packed = a[1] & 0x00ff_ffff;
            let status = packed as u8;
            if !(0x80..0xf0).contains(&status) {
                return ret(NOT_SUPPORTED);
            }
            if packed & 0x8000 != 0 || (status & 0xe0 != 0xc0 && packed & 0x800000 != 0) {
                return ret(INVALID_PARAM);
            }
            if port.events.len() >= 8192 {
                return ret(NOT_READY);
            }
            port.events.extend([1, packed]);
        }
        "midiOutPrepareHeader" | "midiOutUnprepareHeader" | "midiOutLongMsg" => {
            let p = a[1];
            if p == 0 || a[2] < 28 {
                return ret(INVALID_PARAM);
            }
            m.memory.bytes(p, 28)?;
            let flags = m.memory.read_u32(p + 16)?;
            if flags & INQUEUE != 0 {
                return ret(STILL_PLAYING);
            }
            if n == "midiOutUnprepareHeader" {
                m.memory.write_u32(p + 16, flags & !PREPARED)?;
                return ret(0);
            }
            let ptr = m.memory.read_u32(p)?;
            let size = m.memory.read_u32(p + 4)?;
            if ptr == 0 || size == 0 || size > 65536 {
                return ret(INVALID_PARAM);
            }
            let data = m.memory.bytes(ptr, size as usize)?;
            if n == "midiOutPrepareHeader" {
                m.memory.write_u32(p + 16, flags | PREPARED)?;
                return ret(0);
            }
            if flags & PREPARED == 0 {
                return ret(UNPREPARED);
            }
            // Universal non-realtime General MIDI system on/off. Unsupported
            // vendor SysEx is rejected instead of reporting fake completion.
            if !matches!(data, [0xf0, 0x7e, _, 9, 1..=3, 0xf7]) {
                return ret(NOT_SUPPORTED);
            }
            m.memory.write_u32(p + 16, flags | DONE)?;
            port.events.clear();
            port.events.extend([0, 0]);
            return notify(m, id, MOM_DONE, p);
        }
        _ => return ret(NOT_SUPPORTED),
    }
    ret(0)
}
