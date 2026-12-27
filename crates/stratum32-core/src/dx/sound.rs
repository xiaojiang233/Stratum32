use super::*;
#[derive(Default)]
pub(super) struct Audio {
    buffers: BTreeMap<u32, Sample>,
    pub(super) notify_owner: BTreeMap<u32, u32>,
    events: Vec<u32>,
    cooperative: u32,
    audio_us: u64,
    use_audio_clock: bool,
}
#[derive(Clone)]
struct Sample {
    ptr: u32,
    len: u32,
    rate: u32,
    channels: u32,
    bits: u32,
    flags: u32,
    locked: bool,
    lock_regions: [(u32, u32); 2],
    playing: bool,
    looped: bool,
    streaming: bool,
    start: u64,
    pos: u32,
    last_notify_pos: u32,
    last_raw: u64,
    notifies: Vec<(u32, u32)>,
    volume: u32,
    pan: u32,
}
impl Sample {
    fn format(&mut self, m: &Machine, p: u32) -> Result<()> {
        m.memory.bytes(p, 16)?;
        self.channels = m.memory.read_u16(p + 2)? as u32;
        self.rate = m.memory.read_u32(p + 4)?;
        self.bits = m.memory.read_u16(p + 14)? as u32;
        if m.memory.read_u16(p)? != 1
            || !matches!(self.bits, 8 | 16)
            || !matches!(self.channels, 1 | 2)
            || !(1000..=192000).contains(&self.rate)
        {
            return Err("expected mono/stereo 8/16-bit PCM".into());
        }
        Ok(())
    }
    fn cursor(&mut self, t: u64) -> u32 {
        if !self.playing {
            return self.pos;
        }
        let block = self.channels * self.bits / 8;
        let elapsed = t.saturating_sub(self.start);
        let pos = self.pos as u64 + (elapsed * self.rate as u64 / 1_000_000) * block as u64;
        if !self.looped && pos >= self.len as u64 {
            self.playing = false;
            self.pos = 0;
            return 0;
        }
        (pos % self.len as u64) as u32
    }
}
fn crossed(old_pos: u32, new_pos: u32, offset: u32) -> bool {
    if offset == u32::MAX {
        return false;
    }
    if new_pos >= old_pos {
        offset > old_pos && offset <= new_pos
    } else {
        offset > old_pos || offset <= new_pos
    }
}
fn audio_clock(m: &Machine) -> u64 {
    if m.dx.audio.use_audio_clock {
        m.dx.audio.audio_us
    } else {
        m.clock_us
    }
}
fn push_words(dst: &mut Vec<u32>, bytes: &[u8]) {
    for chunk in bytes.chunks(4) {
        let mut b = [0; 4];
        b[..chunk.len()].copy_from_slice(chunk);
        dst.push(u32::from_le_bytes(b));
    }
}
impl Machine {
    pub fn take_audio(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.dx.audio.events)
    }
    pub fn advance_audio(&mut self, ms: u32) {
        self.dx.audio.use_audio_clock = true;
        self.dx.audio.audio_us = self.dx.audio.audio_us.saturating_add(ms as u64 * 1000);
        let _ = self.poll_audio();
    }
    pub(crate) fn poll_audio(&mut self) -> Result<()> {
        if self.dx.audio.notify_owner.is_empty()
            && !self
                .dx
                .audio
                .buffers
                .values()
                .any(|s| !s.notifies.is_empty())
        {
            return Ok(());
        }
        let t = audio_clock(self);
        let mut fire = Vec::new();
        for s in self.dx.audio.buffers.values_mut() {
            if s.notifies.is_empty() || !s.playing {
                continue;
            }
            let block = s.channels * s.bits / 8;
            let elapsed = t.saturating_sub(s.start);
            let old_pos = s.last_notify_pos;
            let raw = s.pos as u64 + (elapsed * s.rate as u64 / 1_000_000) * block as u64;
            let new_pos = s.cursor(t);
            let stop_hit = !s.playing;
            let full_lap = raw.saturating_sub(s.last_raw) >= s.len as u64 && s.looped;
            if new_pos != old_pos || stop_hit || full_lap {
                for &(offset, ev) in &s.notifies {
                    let hit = (stop_hit && offset == u32::MAX)
                        || (full_lap && offset != u32::MAX)
                        || crossed(old_pos, new_pos, offset);
                    if hit {
                        fire.push(ev);
                    }
                }
                s.last_notify_pos = new_pos;
                s.last_raw = raw;
            }
        }
        for ev in fire {
            self.signal_event(ev);
        }
        Ok(())
    }
    pub(super) fn drop_buffer(&mut self, h: u32) -> Result<()> {
        if let Some(owner) = self.dx.audio.notify_owner.remove(&h) {
            self.release(owner)?;
            return Ok(());
        }
        if let Some(s) = self.dx.audio.buffers.remove(&h) {
            self.heap.free(s.ptr);
            if s.playing && self.dx.render.enabled {
                self.dx.audio.events.extend([0, h]);
            }
        }
        Ok(())
    }
}
pub(super) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let h = a[0];
    match n {
        "SetNotificationPositions" => {
            let owner = *m
                .dx
                .audio
                .notify_owner
                .get(&h)
                .ok_or("invalid IDirectSoundNotify")?;
            let count = a[1];
            if count > 64 {
                return Ok(0x80070057);
            }
            let mut list = Vec::with_capacity(count as usize);
            for i in 0..count {
                let off = m.memory.read_u32(a[2] + i * 8)?;
                let ev = m.memory.read_u32(a[2] + i * 8 + 4)?;
                list.push((off, ev));
            }
            let s =
                m.dx.audio
                    .buffers
                    .get_mut(&owner)
                    .ok_or("invalid notify buffer")?;
            s.streaming = !list.is_empty();
            s.notifies = list;
            return Ok(0);
        }
        "SetCooperativeLevel" => {
            m.dx.audio.cooperative = a[2];
            return Ok(0);
        }
        "Compact" | "SetSpeakerConfig" | "Initialize" => return Ok(0),
        "GetSpeakerConfig" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 2)?; // DSSPEAKER_STEREO
            }
            return Ok(0);
        }
        "VerifyCertification" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?; // DS_UNCERTIFIED
            }
            return Ok(0);
        }
        "GetCaps" if m.dx.audio.buffers.contains_key(&h) => {
            let s = &m.dx.audio.buffers[&h];
            if a[1] != 0 {
                let sz = m.memory.read_u32(a[1])?.clamp(4, 20) as usize;
                m.memory.bytes_mut(a[1], sz)?.fill(0);
                m.memory.write_u32(a[1], sz as u32)?;
                if sz >= 8 {
                    m.memory.write_u32(a[1] + 4, s.flags)?;
                }
                if sz >= 12 {
                    m.memory.write_u32(a[1] + 8, s.len)?;
                }
            }
            return Ok(0);
        }
        "GetCaps" => {
            // DSCAPS (96 bytes): report stereo/mono 8/16-bit software mixing capabilities.
            if a[1] != 0 {
                let sz = m.memory.read_u32(a[1])?.clamp(4, 96) as usize;
                m.memory.bytes_mut(a[1], sz)?.fill(0);
                m.memory.write_u32(a[1], sz as u32)?;
                let fields: &[(usize, u32)] = &[
                    (4, 0x0f1f),  // PRIMARY*/SECONDARY* mono/stereo 8/16 + CONTINUOUSRATE
                    (8, 100),     // dwMinSecondarySampleRate
                    (12, 100000), // dwMaxSecondarySampleRate
                    (16, 1),      // dwPrimaryBuffers
                    (20, 16),     // dwMaxHwMixingAllBuffers
                    (24, 16),     // dwMaxHwMixingStaticBuffers
                    (28, 16),     // dwMaxHwMixingStreamingBuffers
                ];
                for &(off, val) in fields {
                    if sz >= off + 4 {
                        m.memory.write_u32(a[1] + off as u32, val)?;
                    }
                }
            }
            return Ok(0);
        }
        "GetFormat" => {
            let s = m.dx.audio.buffers.get(&h).ok_or("invalid buffer")?;
            let block_align = (s.channels * s.bits / 8) as u16;
            let avg = s.rate * block_align as u32;
            let mut wfx = [0u8; 18];
            wfx[0..2].copy_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
            wfx[2..4].copy_from_slice(&(s.channels as u16).to_le_bytes());
            wfx[4..8].copy_from_slice(&s.rate.to_le_bytes());
            wfx[8..12].copy_from_slice(&avg.to_le_bytes());
            wfx[12..14].copy_from_slice(&block_align.to_le_bytes());
            wfx[14..16].copy_from_slice(&(s.bits as u16).to_le_bytes());
            if a[3] != 0 {
                m.memory.write_u32(a[3], 18)?;
            }
            if a[1] != 0 {
                let nbytes = (a[2] as usize).min(18);
                m.memory.write(a[1], &wfx[..nbytes])?;
            }
            return Ok(0);
        }
        "SetFX" | "AcquireResources" | "GetObjectInPath" => return Ok(0x8000_4001),
        "CreateSoundBuffer" | "DuplicateSoundBuffer" => {
            let mut s = if n == "CreateSoundBuffer" {
                let p = a[1];
                m.memory.bytes(p, 20)?;
                let flags = m.memory.read_u32(p + 4)?;
                let len = if flags & 1 != 0 {
                    65536
                } else {
                    m.memory.read_u32(p + 8)?
                };
                if len == 0 || len > 32 << 20 {
                    return Ok(0x80070057);
                }
                let mut s = Sample {
                    ptr: 0,
                    len,
                    flags,
                    rate: 44100,
                    channels: 2,
                    bits: 16,
                    locked: false,
                    lock_regions: [(0, 0); 2],
                    playing: false,
                    looped: false,
                    streaming: false,
                    start: 0,
                    pos: 0,
                    last_notify_pos: 0,
                    last_raw: 0,
                    notifies: Vec::new(),
                    volume: 0,
                    pan: 0,
                };
                let fmt = m.memory.read_u32(p + 16)?;
                if fmt != 0 {
                    s.format(m, fmt)?
                }
                s
            } else {
                let mut dup =
                    m.dx.audio
                        .buffers
                        .get(&a[1])
                        .ok_or("invalid sound buffer")?
                        .clone();
                dup.notifies.clear();
                dup.streaming = false;
                dup
            };
            let data = m.allocate(s.len)?;
            if s.ptr != 0 {
                let bytes = m.memory.bytes(s.ptr, s.len as usize)?.to_vec();
                m.memory.write(data, &bytes)?;
            }
            s.ptr = data;
            s.playing = false;
            s.locked = false;
            s.pos = 0;
            s.last_notify_pos = 0;
            s.last_raw = 0;
            let obj = m.give(Buffer, a[2])?;
            m.dx.audio.buffers.insert(obj, s);
            return Ok(0);
        }
        "SetFormat" => {
            let mut s = m.dx.audio.buffers.get(&h).ok_or("invalid buffer")?.clone();
            s.format(m, a[1])?;
            m.dx.audio.buffers.insert(h, s);
            return Ok(0);
        }
        _ => {}
    }
    let t = audio_clock(m);
    let enabled = m.dx.render.enabled;
    let s =
        m.dx.audio
            .buffers
            .get_mut(&h)
            .ok_or_else(|| format!("unimplemented IDirectSound8::{n}"))?;
    let mut fire_stop = Vec::new();
    match n {
        "Lock" => {
            if s.locked || a[1] >= s.len {
                return Ok(0x80070057);
            }
            let count = if a[7] & 2 != 0 { s.len } else { a[2] };
            if count > s.len {
                return Ok(0x80070057);
            }
            let first = (s.len - a[1]).min(count);
            let rest = count - first;
            m.memory.write_u32(a[3], s.ptr + a[1])?;
            m.memory.write_u32(a[4], first)?;
            if a[5] != 0 {
                m.memory
                    .write_u32(a[5], if rest == 0 { 0 } else { s.ptr })?;
            }
            if a[6] != 0 {
                m.memory.write_u32(a[6], rest)?;
            }
            s.lock_regions = [(a[1], first), (0, rest)];
            s.locked = true;
        }
        "Unlock" => {
            if !s.locked {
                return Ok(0x80070057);
            }
            s.locked = false;
            if enabled && s.streaming && s.playing && s.flags & 1 == 0 {
                let regions = [
                    (s.lock_regions[0].0, a[2].min(s.lock_regions[0].1)),
                    (s.lock_regions[1].0, a[4].min(s.lock_regions[1].1)),
                ];
                let ptr = s.ptr;
                let events = &mut m.dx.audio.events;
                for (off, len) in regions {
                    if len == 0 {
                        continue;
                    }
                    let slice = m.memory.bytes(ptr + off, len as usize)?;
                    events.extend([2, h, off, len]);
                    push_words(events, slice);
                }
            }
        }
        "Play" => {
            if s.playing {
                s.pos = s.cursor(t);
            }
            s.playing = true;
            s.looped = a[3] & 1 != 0;
            s.start = t;
            s.last_notify_pos = s.pos;
            s.last_raw = s.pos as u64;
            if enabled && s.flags & 1 == 0 {
                let mode = (s.looped as u32) | if s.streaming { 2 } else { 0 };
                let events = &mut m.dx.audio.events;
                events.extend([
                    1, h, s.rate, s.channels, s.bits, s.volume, s.pan, mode, s.pos, s.len,
                ]);
                push_words(events, m.memory.bytes(s.ptr, s.len as usize)?);
            }
        }
        "GetStatus" => {
            s.cursor(t);
            m.memory.write_u32(
                a[1],
                if s.playing {
                    1 + 4 * s.looped as u32
                } else {
                    0
                },
            )?;
        }
        "Stop" => {
            s.pos = s.cursor(t);
            s.playing = false;
            s.last_notify_pos = s.pos;
            s.last_raw = s.pos as u64;
            for &(offset, ev) in &s.notifies {
                if offset == u32::MAX {
                    fire_stop.push(ev);
                }
            }
            if enabled {
                m.dx.audio.events.extend([0, h]);
            }
        }
        "SetVolume" => {
            s.volume = a[1];
            if enabled && s.playing {
                m.dx.audio.events.extend([3, h, s.volume]);
            }
        }
        "SetPan" => {
            s.pan = a[1];
            if enabled && s.playing {
                m.dx.audio.events.extend([4, h, s.pan]);
            }
        }
        "SetFrequency" => {
            if a[1] != 0 {
                s.rate = a[1]
            }
        }
        "SetCurrentPosition" => {
            s.pos = a[1] % s.len;
            s.last_notify_pos = s.pos;
            s.last_raw = s.pos as u64;
            s.start = t;
        }
        "GetCurrentPosition" => {
            let p = s.cursor(t);
            if a[1] != 0 {
                m.memory.write_u32(a[1], p)?;
            }
            if a[2] != 0 {
                m.memory.write_u32(a[2], (p + 1024) % s.len)?;
            }
        }
        "GetVolume" => m.memory.write_u32(a[1], s.volume)?,
        "GetPan" => m.memory.write_u32(a[1], s.pan)?,
        "GetFrequency" => m.memory.write_u32(a[1], s.rate)?,
        "Restore" => {} // guest memory is never lost
        _ => return Err(format!("unimplemented IDirectSoundBuffer8::{n}")),
    }
    for ev in fire_stop {
        m.signal_event(ev);
    }
    Ok(0)
}
