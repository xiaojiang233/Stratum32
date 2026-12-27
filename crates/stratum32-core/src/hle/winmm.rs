use crate::{Machine, Output, Result};
use std::collections::BTreeMap;

const MMIO_READ: u32 = 0;
const MMIO_ALLOCBUF: u32 = 0x10000;
const MMIO_FINDCHUNK: u32 = 0x10;
const MMIO_FINDRIFF: u32 = 0x20;
const MMIO_FINDLIST: u32 = 0x40;
const MMIO_BUF_SIZE: u32 = 131_072;

const MMIOERR_FILENOTFOUND: u32 = 257;
const MMIOERR_CHUNKNOTFOUND: u32 = 264;
const MMIOERR_CANNOTOPEN: u32 = 265;
const MMSYSERR_INVALHANDLE: u32 = 5;

pub(crate) struct MmioFile {
    path: String,
    pos: usize,
    buf: u32,
    buf_size: u32,
    buf_start: usize,
    buf_len: usize,
}

#[derive(Default)]
pub(crate) struct WinMm {
    next: u32,
    files: BTreeMap<u32, MmioFile>,
}

pub fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "midiOutGetNumDevs" | "joyGetNumDevs" | "waveOutGetNumDevs" | "timeGetTime" => 0,
        "timeBeginPeriod" | "timeEndPeriod" | "timeKillEvent" | "midiOutClose" | "midiOutReset"
        | "waveOutClose" | "waveOutReset" | "waveOutPause" | "waveOutRestart" => 1,
        "timeGetDevCaps" | "joyGetPos" | "joyGetPosEx" | "mmioClose" | "midiOutShortMsg"
        | "midiOutSetVolume" | "midiOutGetVolume" | "waveOutSetVolume" | "sndPlaySoundA"
        | "sndPlaySoundW" => 2,
        "joyGetDevCapsA"
        | "midiOutGetDevCapsA"
        | "midiOutLongMsg"
        | "midiOutPrepareHeader"
        | "midiOutUnprepareHeader"
        | "mmioOpenA"
        | "mmioRead"
        | "mmioSeek"
        | "mmioAscend"
        | "mmioGetInfo"
        | "mmioSetInfo"
        | "mmioAdvance"
        | "PlaySoundA"
        | "PlaySoundW"
        | "waveOutGetDevCapsA"
        | "waveOutGetPosition"
        | "waveOutWrite"
        | "waveOutPrepareHeader"
        | "waveOutUnprepareHeader" => 3,
        "mmioDescend" | "mciSendCommandA" | "mciSendStringA" => 4,
        "midiOutOpen" | "timeSetEvent" => 5,
        "waveOutOpen" => 6,
        _ => return None,
    })
}

fn sync_from_info(m: &Machine, f: &mut MmioFile, p: u32) -> Result<()> {
    if p == 0 || f.buf == 0 {
        return Ok(());
    }
    let next = m.memory.read_u32(p + 0x1c)?;
    let buf_offset = m.memory.read_u32(p + 0x28)? as usize;
    if next >= f.buf && next <= f.buf + f.buf_size {
        let len = m.vfs.files.get(&f.path).map_or(0, Vec::len);
        f.pos = (buf_offset + (next - f.buf) as usize).min(len);
    }
    Ok(())
}

fn write_info(m: &mut Machine, handle: u32, f: &MmioFile, p: u32) -> Result<()> {
    if p == 0 {
        return Ok(());
    }
    m.memory.bytes_mut(p, 0x48)?;
    let rel = f.pos.saturating_sub(f.buf_start).min(f.buf_len) as u32;
    m.memory.write_u32(p + 0x0c, 0)?;
    m.memory.write_u32(p + 0x14, f.buf_size)?;
    m.memory.write_u32(p + 0x18, f.buf)?;
    m.memory
        .write_u32(p + 0x1c, if f.buf != 0 { f.buf + rel } else { 0 })?;
    m.memory.write_u32(
        p + 0x20,
        if f.buf != 0 {
            f.buf + f.buf_len as u32
        } else {
            0
        },
    )?;
    m.memory
        .write_u32(p + 0x24, if f.buf != 0 { f.buf + f.buf_size } else { 0 })?;
    m.memory.write_u32(p + 0x28, f.buf_start as u32)?;
    m.memory
        .write_u32(p + 0x2c, (f.buf_start + f.buf_len) as u32)?;
    m.memory.write_u32(p + 0x44, handle)?;
    Ok(())
}

fn refill(m: &mut Machine, f: &mut MmioFile) -> Result<()> {
    if f.buf == 0 {
        return Ok(());
    }
    let data = m.vfs.files.get(&f.path).ok_or("missing MMIO VFS file")?;
    let end = (f.pos + f.buf_size as usize).min(data.len());
    let slice = &data[f.pos..end];
    let n = slice.len();
    if n != 0 {
        m.memory.write(f.buf, slice)?;
    }
    f.buf_start = f.pos;
    f.buf_len = n;
    Ok(())
}

fn fourcc(m: &Machine, p: u32) -> Result<[u8; 4]> {
    Ok(m.memory.bytes(p, 4)?.try_into().unwrap())
}

pub fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    Ok(match n {
        "mmioOpenA" => {
            let info = a[1];
            let flags = a[2];
            if info != 0 {
                m.memory.write_u32(info + 0x0c, 0)?;
            }
            if a[0] == 0 || flags & 3 != MMIO_READ {
                if info != 0 {
                    m.memory.write_u32(info + 0x0c, MMIOERR_CANNOTOPEN)?;
                }
                return Ok(0);
            }
            let name = crate::win::ansi(m, a[0])?;
            let path = m.vfs.resolve(&name);
            m.vfs.materialize(&path)?;
            if m.trace {
                m.output.push(Output::Trace(format!("MMIO open {path}")));
            }
            if !m.vfs.files.contains_key(&path) {
                if info != 0 {
                    m.memory.write_u32(info + 0x0c, MMIOERR_FILENOTFOUND)?;
                }
                return Ok(0);
            }
            let (buf, buf_size) = if flags & MMIO_ALLOCBUF != 0 {
                let p = m.heap.alloc(&mut m.memory, MMIO_BUF_SIZE, false)?;
                if p == 0 {
                    if info != 0 {
                        m.memory.write_u32(info + 0x0c, MMIOERR_CANNOTOPEN)?;
                    }
                    return Ok(0);
                }
                (p, MMIO_BUF_SIZE)
            } else {
                (0, 0)
            };
            m.win.mmio.next += 1;
            let handle = 0x5400_0000 | m.win.mmio.next;
            let file = MmioFile {
                path,
                pos: 0,
                buf,
                buf_size,
                buf_start: 0,
                buf_len: 0,
            };
            if info != 0 {
                write_info(m, handle, &file, info)?;
            }
            m.win.mmio.files.insert(handle, file);
            handle
        }
        "mmioClose" => {
            if let Some(f) = m.win.mmio.files.remove(&a[0]) {
                if f.buf != 0 {
                    m.heap.free(f.buf);
                }
                0
            } else {
                MMSYSERR_INVALHANDLE
            }
        }
        "mmioRead" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(u32::MAX);
            };
            let len = a[2] as usize;
            let data = m.vfs.files.get(&f.path).ok_or("missing MMIO VFS file")?;
            let avail = data.len().saturating_sub(f.pos);
            let n = len.min(avail);
            if n != 0 {
                let slice = data[f.pos..f.pos + n].to_vec();
                m.memory.write(a[1], &slice)?;
            }
            f.pos += n;
            f.buf_start = f.pos;
            f.buf_len = 0;
            m.win.mmio.files.insert(a[0], f);
            n as u32
        }
        "mmioSeek" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(u32::MAX);
            };
            let file_len = m.vfs.files.get(&f.path).map_or(0, Vec::len) as i64;
            let base = match a[2] {
                0 => 0i64,
                1 => f.pos as i64,
                2 => file_len,
                _ => {
                    m.win.mmio.files.insert(a[0], f);
                    return Ok(u32::MAX);
                }
            };
            let target = base + a[1] as i32 as i64;
            if target < 0 || target > file_len {
                m.win.mmio.files.insert(a[0], f);
                return Ok(u32::MAX);
            }
            f.pos = target as usize;
            f.buf_start = f.pos;
            f.buf_len = 0;
            let out = f.pos as u32;
            m.win.mmio.files.insert(a[0], f);
            out
        }
        "mmioDescend" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(MMSYSERR_INVALHANDLE);
            };
            let ck = a[1];
            let parent = a[2];
            let flags = a[3];
            let file_len = m.vfs.files.get(&f.path).map_or(0, Vec::len);
            let limit = if parent != 0 {
                let off = m.memory.read_u32(parent + 12)? as usize;
                let sz = m.memory.read_u32(parent + 4)? as usize;
                off.saturating_add(sz).min(file_len)
            } else {
                file_len
            };
            let want_id = if flags & MMIO_FINDRIFF != 0 {
                Some(*b"RIFF")
            } else if flags & MMIO_FINDLIST != 0 {
                Some(*b"LIST")
            } else if flags & MMIO_FINDCHUNK != 0 {
                Some(fourcc(m, ck)?)
            } else {
                None
            };
            let want_fcc = if flags & (MMIO_FINDRIFF | MMIO_FINDLIST) != 0 {
                Some(fourcc(m, ck + 8)?)
            } else {
                None
            };
            let mut pos = f.pos;
            let mut found = None;
            while pos + 8 <= limit {
                let data = &m.vfs.files[&f.path];
                let ckid: [u8; 4] = data[pos..pos + 4].try_into().unwrap();
                let cksize = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap());
                let is_container = ckid == *b"RIFF" || ckid == *b"LIST";
                let fcc = if is_container && pos + 12 <= limit {
                    Some(<[u8; 4]>::try_from(&data[pos + 8..pos + 12]).unwrap())
                } else {
                    None
                };
                let id_ok = want_id.is_none_or(|w| w == ckid);
                let fcc_ok = want_fcc.is_none_or(|w| fcc == Some(w));
                if id_ok && fcc_ok {
                    found = Some((pos, ckid, cksize, fcc, is_container));
                    break;
                }
                if want_id.is_none() {
                    break;
                }
                let step = 8usize + cksize as usize + (cksize as usize & 1);
                if step == 8 && cksize == 0 && ckid == [0; 4] {
                    break;
                }
                let Some(next) = pos.checked_add(step) else {
                    break;
                };
                pos = next;
            }
            let Some((hdr, ckid, cksize, fcc, is_container)) = found else {
                m.win.mmio.files.insert(a[0], f);
                return Ok(MMIOERR_CHUNKNOTFOUND);
            };
            let data_off = hdr + 8;
            f.pos = if is_container { data_off + 4 } else { data_off }.min(file_len);
            f.buf_start = f.pos;
            f.buf_len = 0;
            m.memory.write(ck, &ckid)?;
            m.memory.write_u32(ck + 4, cksize)?;
            if let Some(fcc) = fcc {
                m.memory.write(ck + 8, &fcc)?;
            } else {
                m.memory.write_u32(ck + 8, 0)?;
            }
            m.memory.write_u32(ck + 12, data_off as u32)?;
            m.memory.write_u32(ck + 16, 0)?;
            m.win.mmio.files.insert(a[0], f);
            0
        }
        "mmioAscend" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(MMSYSERR_INVALHANDLE);
            };
            let ck = a[1];
            let sz = m.memory.read_u32(ck + 4)? as usize;
            let off = m.memory.read_u32(ck + 12)? as usize;
            let file_len = m.vfs.files.get(&f.path).map_or(0, Vec::len);
            f.pos = off.saturating_add(sz).saturating_add(sz & 1).min(file_len);
            f.buf_start = f.pos;
            f.buf_len = 0;
            m.win.mmio.files.insert(a[0], f);
            0
        }
        "mmioGetInfo" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(MMSYSERR_INVALHANDLE);
            };
            if f.buf != 0 && (f.pos < f.buf_start || f.pos >= f.buf_start + f.buf_len) {
                refill(m, &mut f)?;
            }
            write_info(m, a[0], &f, a[1])?;
            m.win.mmio.files.insert(a[0], f);
            0
        }
        "mmioSetInfo" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(MMSYSERR_INVALHANDLE);
            };
            sync_from_info(m, &mut f, a[1])?;
            m.win.mmio.files.insert(a[0], f);
            0
        }
        "mmioAdvance" => {
            let Some(mut f) = m.win.mmio.files.remove(&a[0]) else {
                return Ok(MMSYSERR_INVALHANDLE);
            };
            sync_from_info(m, &mut f, a[1])?;
            refill(m, &mut f)?;
            write_info(m, a[0], &f, a[1])?;
            m.win.mmio.files.insert(a[0], f);
            0
        }
        "PlaySoundA" | "PlaySoundW" | "sndPlaySoundA" | "sndPlaySoundW" => 1,
        "waveOutOpen" | "waveOutGetDevCapsA" => 6,
        "waveOutClose"
        | "waveOutReset"
        | "waveOutPause"
        | "waveOutRestart"
        | "waveOutGetPosition"
        | "waveOutWrite"
        | "waveOutPrepareHeader"
        | "waveOutUnprepareHeader" => 0,
        "midiOutOpen" | "midiOutGetDevCapsA" => 6,
        "midiOutClose"
        | "midiOutShortMsg"
        | "midiOutLongMsg"
        | "midiOutReset"
        | "midiOutPrepareHeader"
        | "midiOutUnprepareHeader"
        | "midiOutSetVolume"
        | "waveOutSetVolume"
        | "timeKillEvent" => 0,
        "timeSetEvent" => {
            m.win.sync_seq = m.win.sync_seq.wrapping_add(1);
            m.win.sync_seq.max(1)
        }
        "midiOutGetVolume" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0xffff_ffff)?;
            }
            0
        }
        "mciSendCommandA" | "mciSendStringA" => 263, // MCIERR_DEVICE_NOT_INSTALLED
        "midiOutGetNumDevs" | "joyGetNumDevs" | "waveOutGetNumDevs" => 0,
        "joyGetPos" => 165, // JOYERR_UNPLUGGED
        "timeGetTime" => {
            // Tight legacy frame limiters spin on a millisecond clock. Charge
            // one virtual tick per repeat instead of burning a million guest cycles.
            if m.steps - m.win.last_time_poll < 128 {
                m.clock_us += 1000;
            }
            m.win.last_time_poll = m.steps;
            (m.clock_us / 1000) as u32
        }
        "timeBeginPeriod" | "timeEndPeriod" => {
            if (1..=1000).contains(&a[0]) {
                0
            } else {
                97
            }
        }
        "timeGetDevCaps" => {
            if a[1] < 8 {
                return Ok(97);
            }
            m.memory.write_u32(a[0], 1)?;
            m.memory.write_u32(a[0] + 4, 1000)?;
            0
        }
        "joyGetPosEx" | "joyGetDevCapsA" => 6, // MMSYSERR_NODRIVER
        _ => return Err(format!("unimplemented winmm.dll!{n}")),
    })
}
