import { MidiOut } from './midi';
// Only files chosen by the user can be requested. No host path is constructed from guest data.
import type { Emulator } from './pkg/stratum32_wasm';
export type Folder = Map<string, File>;
export type MountedFolder = {
  name: string;
  files: Folder;
  labels: Map<string, string>;
};
export const root = 'c:/';
const saveExt = /\.(cfg|ini|sav|save|dat)$/i;
const maxSaveBytes = 256 * 1024;
const storagePrefix = (folder: MountedFolder) => 'stratum32.v1.' + folder.name.toLowerCase() + ':';

export function isSavePath(path: string, size: number) {
  return size > 0 && size <= maxSaveBytes && saveExt.test(path);
}

export function rootExes(folder: MountedFolder) {
  return [...folder.files.keys()].filter(
    (k) => k.endsWith('.exe') && !k.slice(root.length).includes('/'),
  );
}

export function directory(entries: Array<[string, File]>): MountedFolder {
  if (!entries.length) throw Error('Selected folder is empty.');
  const firstSlash = entries[0][0].indexOf('/');
  let prefix = '';
  let name = 'C:\\';
  if (firstSlash > 0) {
    const candidate = entries[0][0].slice(0, firstSlash + 1);
    if (entries.every(([p]) => p.startsWith(candidate))) {
      prefix = candidate;
      name = candidate.slice(0, -1);
    }
  }
  const files: Folder = new Map();
  const labels = new Map<string, string>();
  for (const [raw, file] of entries) {
    const rel = prefix ? raw.slice(prefix.length) : raw;
    const parts = rel.split('/');
    if (parts.some((s) => !s || s === '.' || s === '..')) continue;
    const key = root + rel.toLowerCase();
    files.set(key, file);
    labels.set(key, rel);
  }
  if (!files.size) throw Error('Selected folder contains no readable files.');
  return { name, files, labels };
}

export async function dropped(items: FileSystemEntry[]) {
  const files: Array<[string, File]> = [];
  async function walk(e: FileSystemEntry) {
    if (e.isFile) {
      const f = await new Promise<File>((ok, no) => (e as FileSystemFileEntry).file(ok, no));
      files.push([e.fullPath.slice(1), f]);
    } else if (e.isDirectory) {
      const reader = (e as FileSystemDirectoryEntry).createReader();
      while (true) {
        const entries = await new Promise<FileSystemEntry[]>((ok, no) => reader.readEntries(ok, no));
        if (!entries.length) break;
        for (const child of entries) await walk(child);
      }
    }
  }
  for (const item of items) await walk(item);
  return directory(files);
}

export function mountFolder(vm: Emulator, folder: MountedFolder) {
  vm.enable_range_reads();
  for (const [path,file] of folder.files) {
    const display = folder.labels.get(path);
    vm.defer_file(display ? root + display : path, file.size);
  }
  const prefix = storagePrefix(folder);
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i);
    if (!key?.startsWith(prefix)) continue;
    const path = key.slice(prefix.length);
    const data = localStorage.getItem(key);
    if (data !== null)
      vm.mount(
        path,
        Uint8Array.from(atob(data), (x) => x.charCodeAt(0)),
      );
  }
}
export function persist(vm: Emulator, folder: MountedFolder) {
  const prefix = storagePrefix(folder);
  for (let path = vm.changed(); path !== undefined; path = vm.changed()) {
    const bytes = vm.file(path);
    if (!bytes || !isSavePath(path, bytes.length)) continue;
    let str = '';
    for (let i = 0; i < bytes.length; i += 8192)
      str += String.fromCharCode(...bytes.subarray(i, i + 8192));
    localStorage.setItem(prefix + path, btoa(str));
  }
}
export const scans: Record<number, number> = {
  27: 1,
  13: 28,
  16: 42,
  17: 29,
  32: 57,
  37: 203,
  38: 200,
  39: 205,
  40: 208,
  90: 44,
  88: 45,
  67: 46,
  81: 16,
  83: 31,
  80: 25,
};

const workletCode = `
class StratumStream extends AudioWorkletProcessor {
  constructor() {
    super();
    this.cap = Math.max(192000, Math.floor(sampleRate * 6));
    this.l = new Float32Array(this.cap);
    this.r = new Float32Array(this.cap);
    this.rd = 0;
    this.wr = 0;
    this.avail = 0;
    this.rate = sampleRate;
    this.frac = 0;
    this.port.onmessage = (e) => {
      const m = e.data;
      if (m.op === 'reset') {
        this.rd = this.wr = this.avail = this.frac = 0;
        if (m.rate) this.rate = m.rate;
        return;
      }
      const l = m.l, r = m.r;
      const n = l.length;
      if (n >= this.cap) {
        this.rd = this.wr = this.avail = 0;
      } else if (this.avail + n > this.cap) {
        const drop = this.avail + n - this.cap;
        this.rd = (this.rd + drop) % this.cap;
        this.avail -= drop;
      }
      for (let i = 0; i < n; i++) {
        this.l[this.wr] = l[i];
        this.r[this.wr] = r[i];
        this.wr = (this.wr + 1) % this.cap;
      }
      this.avail += n;
    };
  }
  process(_inputs, outputs) {
    const out = outputs[0];
    const ol = out[0], or = out[1] || ol;
    const step = this.rate / sampleRate;
    for (let i = 0; i < ol.length; i++) {
      if (this.avail < 2) {
        ol[i] = 0;
        if (or !== ol) or[i] = 0;
        continue;
      }
      const i0 = this.rd;
      const i1 = (this.rd + 1) % this.cap;
      const f = this.frac;
      ol[i] = this.l[i0] + (this.l[i1] - this.l[i0]) * f;
      if (or !== ol) or[i] = this.r[i0] + (this.r[i1] - this.r[i0]) * f;
      this.frac += step;
      while (this.frac >= 1 && this.avail > 0) {
        this.frac -= 1;
        this.rd = (this.rd + 1) % this.cap;
        this.avail--;
      }
    }
    return true;
  }
}
registerProcessor('stratum-stream', StratumStream);
`;

type Stream = {
  rate: number;
  channels: number;
  bits: number;
  gain: GainNode;
  pan: StereoPannerNode;
  node?: AudioWorkletNode;
  pending: Array<{ op: 'reset' | 'pcm'; rate?: number; l?: Float32Array; r?: Float32Array }>;
  closed: boolean;
};

function decodePcm(bytes: Uint8Array, channels: number, bits: number) {
  const block = (channels * bits) / 8;
  const frames = Math.floor(bytes.length / block);
  const view = new DataView(bytes.buffer, bytes.byteOffset, frames * block);
  const l = new Float32Array(frames);
  const r = new Float32Array(frames);
  for (let j = 0; j < frames; j++) {
    const k = j * block;
    const s0 = bits === 8 ? (view.getUint8(k) - 128) / 128 : view.getInt16(k, true) / 32768;
    const s1 =
      channels === 2
        ? bits === 8
          ? (view.getUint8(k + bits / 8) - 128) / 128
          : view.getInt16(k + bits / 8, true) / 32768
        : s0;
    l[j] = s0;
    r[j] = s1;
  }
  return { l, r };
}

export class Mixer {
  private midi = new MidiOut();
  pushMidi(d: Uint32Array) {
    if (this.ctx && d.length) this.midi.push(this.ctx, d);
  }
  private ctx?: AudioContext;
  private workletReady?: Promise<void>;
  private sources = new Map<number, { src: AudioBufferSourceNode; gain: GainNode; pan: StereoPannerNode }>();
  private streams = new Map<number, Stream>();
  get active() {
    return !!this.ctx && this.ctx.state === 'running';
  }
  unlock() {
    if (!this.ctx) {
      this.ctx = new AudioContext();
      if (this.ctx.audioWorklet) {
        const url = URL.createObjectURL(new Blob([workletCode], { type: 'application/javascript' }));
        this.workletReady = this.ctx.audioWorklet
          .addModule(url)
          .finally(() => URL.revokeObjectURL(url));
      }
    }
    void this.ctx.resume();
  }
  private stopId(id: number) {
    const s = this.sources.get(id);
    if (s) {
      try {
        s.src.stop();
      } catch {
        /* already stopped */
      }
      this.sources.delete(id);
    }
    const st = this.streams.get(id);
    if (st) {
      st.closed = true;
      st.node?.port.postMessage({ op: 'reset' });
      st.node?.disconnect();
      st.gain.disconnect();
      st.pan.disconnect();
      this.streams.delete(id);
    }
  }
  reset() {
    this.midi.reset();
    for (const id of [...this.sources.keys(), ...this.streams.keys()]) this.stopId(id);
  }
  suspend() {
    void this.ctx?.suspend();
  }
  private enqueue(st: Stream, l: Float32Array, r: Float32Array) {
    if (!l.length || st.closed) return;
    if (st.node) st.node.port.postMessage({ op: 'pcm', l, r }, [l.buffer, r.buffer]);
    else st.pending.push({ op: 'pcm', l, r });
  }
  push(d: Uint32Array) {
    const ctx = this.ctx;
    if (!ctx || !d.length) return;
    let i = 0;
    while (i < d.length) {
      const op = d[i++],
        id = d[i++];
      if (op === 0) {
        this.stopId(id);
        continue;
      }
      if (op === 3) {
        const db = d[i++] | 0;
        const val = Math.min(1, 10 ** (db / 2000));
        const st = this.streams.get(id);
        if (st) st.gain.gain.value = val;
        const s = this.sources.get(id);
        if (s) s.gain.gain.value = val;
        continue;
      }
      if (op === 4) {
        const pan = Math.max(-1, Math.min(1, (d[i++] | 0) / 10000));
        const st = this.streams.get(id);
        if (st) st.pan.pan.value = pan;
        const s = this.sources.get(id);
        if (s) s.pan.pan.value = pan;
        continue;
      }
      if (op === 2) {
        i++; // ring offset (sequential streaming order)
        const size = d[i++];
        const bytes = new Uint8Array(d.buffer, d.byteOffset + i * 4, size);
        i += Math.ceil(size / 4);
        const st = this.streams.get(id);
        if (!st) continue;
        const { l, r } = decodePcm(bytes, st.channels, st.bits);
        this.enqueue(st, l, r);
        continue;
      }
      if (op !== 1) break;
      this.stopId(id);
      const rate = d[i++],
        channels = d[i++],
        bits = d[i++],
        db = d[i++] | 0,
        pan = d[i++] | 0,
        mode = d[i++],
        pos = d[i++],
        size = d[i++];
      const bytes = new Uint8Array(d.buffer, d.byteOffset + i * 4, size);
      i += Math.ceil(size / 4);
      const block = (channels * bits) / 8;
      if (size < block) continue;
      const g = ctx.createGain();
      g.gain.value = Math.min(1, 10 ** (db / 2000));
      const p = ctx.createStereoPanner();
      p.pan.value = Math.max(-1, Math.min(1, pan / 10000));
      g.connect(p).connect(ctx.destination);
      if (mode & 2 && this.workletReady) {
        const st: Stream = {
          rate,
          channels,
          bits,
          gain: g,
          pan: p,
          pending: [{ op: 'reset', rate }],
          closed: false,
        };
        this.streams.set(id, st);
        const start = Math.floor(pos / block) * block;
        if (start > 0 && start < size) {
          const a = decodePcm(bytes.subarray(start), channels, bits);
          this.enqueue(st, a.l, a.r);
          const b = decodePcm(bytes.subarray(0, start), channels, bits);
          this.enqueue(st, b.l, b.r);
        } else {
          const { l, r } = decodePcm(bytes, channels, bits);
          this.enqueue(st, l, r);
        }
        this.workletReady.then(() => {
          if (st.closed || this.streams.get(id) !== st) return;
          const node = new AudioWorkletNode(ctx, 'stratum-stream', {
            numberOfInputs: 0,
            numberOfOutputs: 1,
            outputChannelCount: [2],
          });
          node.connect(g);
          st.node = node;
          for (const msg of st.pending) {
            if (msg.op === 'reset') node.port.postMessage(msg);
            else node.port.postMessage(msg, [msg.l!.buffer, msg.r!.buffer]);
          }
          st.pending.length = 0;
        });
        continue;
      }
      const { l, r } = decodePcm(bytes, channels, bits);
      const b = ctx.createBuffer(channels, l.length, rate);
      b.copyToChannel(l, 0);
      if (channels === 2) b.copyToChannel(r, 1);
      const src = ctx.createBufferSource();
      src.buffer = b;
      src.loop = !!(mode & 1);
      src.connect(g);
      src.onended = () => {
        if (this.sources.get(id)?.src === src) this.sources.delete(id);
      };
      this.sources.set(id, { src, gain: g, pan: p });
      src.start(0, pos / block / rate);
    }
  }
}
