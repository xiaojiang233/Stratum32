// Small general-purpose WinMM output synth. The guest supplies all messages.
// No Web MIDI permissions, hardware port, sample bank, or network requests.
type Voice = {
  channel: number;
  pressure: number;
  velocity: number;
  released: boolean;
  oscillator: OscillatorNode;
  gain: GainNode;
  pan: StereoPannerNode;
};
const channel = () => ({ program: 0, volume: 100, expression: 127, pan: 64, bend: 8192, sustain: false });

export class MidiOut {
  private channels = Array.from({ length: 16 }, channel);
  private voices = new Map<number, Voice>();
  private volume = 0xffffffff;

  reset() {
    for (const id of this.voices.keys()) this.stop(id, true);
    this.channels = Array.from({ length: 16 }, channel);
  }

  private stop(id: number, immediate = false) {
    const v = this.voices.get(id);
    if (!v) return;
    this.voices.delete(id);
    const t = v.oscillator.context.currentTime;
    if (immediate) {
      v.gain.disconnect();
      v.oscillator.stop();
    } else {
      v.gain.gain.cancelScheduledValues(t);
      v.gain.gain.setTargetAtTime(0, t, 0.009);
      v.oscillator.stop(t + 0.06);
    }
  }

  private update(v: Voice) {
    const c = this.channels[v.channel];
    const t = v.oscillator.context.currentTime;
    const left = (this.volume & 65535) / 65535;
    const right = (this.volume >>> 16) / 65535;
    const pan = (c.pan - 64) / (c.pan < 64 ? 64 : 63);
    const l = left * Math.cos((pan + 1) * Math.PI / 4);
    const r = right * Math.sin((pan + 1) * Math.PI / 4);
    v.pan.pan.setTargetAtTime(Math.atan2(r, l) * 4 / Math.PI - 1, t, 0.004);
    const level = 0.09 * Math.hypot(l, r) * (v.pressure / 127) * (v.velocity / 127) * (c.volume / 127) * (c.expression / 127);
    v.gain.gain.setTargetAtTime(level, t, 0.004);
    v.oscillator.detune.setTargetAtTime((c.bend - 8192) * (200 / 8192), t, 0.004);
  }

  private message(ctx: AudioContext, event: number) {
    const ch = event & 15, kind = event & 0xf0;
    const a = (event >>> 8) & 127, b = (event >>> 16) & 127;
    const c = this.channels[ch];
    const id = ch * 128 + a;
    if (kind === 0x80 || (kind === 0x90 && !b)) {
      const voice = this.voices.get(id);
      if (voice && c.sustain) voice.released = true;
      else this.stop(id);
    } else if (kind === 0x90) {
      this.stop(id, true);
      if (this.voices.size >= 32) this.stop(this.voices.keys().next().value!, true);
      const oscillator = ctx.createOscillator();
      const gain = ctx.createGain();
      const pan = ctx.createStereoPanner();
      oscillator.type = (['sine', 'triangle', 'sawtooth', 'square'] as const)[c.program >>> 5];
      oscillator.frequency.value = 440 * 2 ** ((a - 69) / 12);
      gain.gain.value = 0;
      oscillator.connect(gain).connect(pan).connect(ctx.destination);
      oscillator.onended = () => {
        oscillator.disconnect();
        gain.disconnect();
        pan.disconnect();
      };
      const voice = { channel: ch, pressure: 127, velocity: b, released: false, oscillator, gain, pan };
      this.voices.set(id, voice);
      this.update(voice);
      oscillator.start();
    } else if (kind === 0xa0 || kind === 0xd0) {
      for (const [i, v] of this.voices) {
        if (v.channel !== ch || (kind === 0xa0 && i !== id)) continue;
        v.pressure = kind === 0xa0 ? b : a;
        this.update(v);
      }
    } else if (kind === 0xc0) c.program = a;
    else if (kind === 0xe0) {
      c.bend = a | (b << 7);
      for (const v of this.voices.values()) if (v.channel === ch) this.update(v);
    } else if (kind === 0xb0) {
      switch (a) {
        case 7: c.volume = b; break;
        case 10: c.pan = b; break;
        case 11: c.expression = b; break;
        case 64: c.sustain = b >= 64; break;
        case 120: case 123: break;
        case 121: Object.assign(c, channel(), { program: c.program, volume: c.volume }); break;
        default: return;
      }
      for (const [i, v] of this.voices) {
        if (v.channel !== ch) continue;
        if (a === 123) v.released = true;
        if (a === 120 || (v.released && !c.sustain)) this.stop(i, a === 120);
        else this.update(v);
      }
    }
  }

  push(ctx: AudioContext, events: Uint32Array) {
    for (let i = 0; i + 1 < events.length; i += 2) {
      const op = events[i], value = events[i + 1];
      if (op === 0) this.reset();
      else if (op === 1) this.message(ctx, value);
      else if (op === 2) {
        this.volume = value;
        for (const v of this.voices.values()) this.update(v);
      }
    }
  }
}
