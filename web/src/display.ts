import type { Emulator } from './pkg/stratum32_wasm';
import { drawStandby } from './standby';
import { DirectX } from './directx';

const canvas = document.querySelector('canvas')!;
const stage = document.querySelector<HTMLElement>('#display-stage')!;
const context = canvas.getContext('2d')!;
const label = document.querySelector('#display-title')!;
const tag = document.querySelector('#display-tag')!;
const size = document.querySelector('#display-size')!;
const close = document.querySelector<HTMLButtonElement>('#window-close')!;
let active = false;
let dx: DirectX | undefined;

const PRESETS = {
  auto: [640, 320],
  '640x480': [640, 480],
  '800x600': [800, 600],
  '1024x768': [1024, 768],
  '1280x720': [1280, 720],
  '1280x960': [1280, 960],
  '1280x1024': [1280, 1024],
  '1366x768': [1366, 768],
  '1600x900': [1600, 900],
  '1920x1080': [1920, 1080],
} as const;
export type ResolutionKey = keyof typeof PRESETS;
const select = document.querySelector<HTMLSelectElement>('#resolution')!;
for (const [key, [w, h]] of Object.entries(PRESETS)) {
  select.add(new Option(key === 'auto' ? 'Auto' : `${w}×${h}`, key));
}
const STORAGE_KEY = 'stratum32:resolution';

function loadResolution(): ResolutionKey {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved && Object.hasOwn(PRESETS, saved)) return saved as ResolutionKey;
  } catch {
    /* Storage may be unavailable. */
  }
  return 'auto';
}

let resolution: ResolutionKey = loadResolution();

function syncStage() {
  const [w, h] = PRESETS[resolution];
  stage.dataset.fixed = String(resolution !== 'auto');
  if (resolution !== 'auto') stage.style.setProperty('--stage-ratio', `${w} / ${h}`);
  else stage.style.removeProperty('--stage-ratio');
}

export function currentResolution(): ResolutionKey {
  return resolution;
}

export function applyResolution(vm: Emulator, key = resolution) {
  if (key === 'auto') vm.set_auto_resolution();
  else {
    const [w, h] = PRESETS[key];
    vm.set_resolution(w, h);
  }
}

export function setResolution(next: string, vm?: Emulator): ResolutionKey {
  const key: ResolutionKey = Object.hasOwn(PRESETS, next) ? (next as ResolutionKey) : 'auto';
  if (vm) applyResolution(vm, key);
  resolution = key;
  try {
    localStorage.setItem(STORAGE_KEY, key);
  } catch {
    /* Ignore quota/privacy errors. */
  }
  syncStage();
  if (!active) standby();
  return key;
}

export function standby() {
  dx?.destroy();
  dx = undefined;
  active = false;
  const [width, height] = PRESETS[resolution];
  syncStage();
  canvas.width = width;
  canvas.height = height;
  canvas.style.removeProperty('--native-width');
  canvas.tabIndex = -1;
  canvas.setAttribute('aria-label', 'Windows 2000 standby desktop');
  label.textContent = 'Display';
  tag.textContent = 'Standby';
  size.textContent = `${width} × ${height}`;
  close.hidden = true;
  drawStandby(canvas);
}

function presentGpu(source: HTMLCanvasElement, title: string) {
  if (canvas.width !== source.width || canvas.height !== source.height) {
    canvas.width = source.width;
    canvas.height = source.height;
  }
  context.imageSmoothingEnabled = false;
  context.drawImage(source, 0, 0);
  active = true;
  canvas.tabIndex = 0;
  canvas.style.setProperty('--native-width', source.width + 'px');
  canvas.setAttribute('aria-label', 'WebGL2');
  label.textContent = title;
  size.textContent = source.width + ' × ' + source.height;
  tag.textContent = 'WebGL2';
  close.hidden = false;
}

// The emulator is mutably borrowed during this callback. Consume the views
// synchronously without any nested call into the running WASM instance.
export const gpuHost = {
  readPixels(commands: Uint32Array, id: number, rect: Uint32Array) {
    dx ??= new DirectX();
    dx.submit(commands, source => presentGpu(source, label.textContent || 'WebGL2'));
    return dx.readPixels(id, rect);
  },
};

export function present(vm: Emulator, memory: WebAssembly.Memory) {
  const gpuView = vm.take_gpu_view();
  if (gpuView.length) {
    const title = vm.window_title || 'Direct3D';
    const stream = new Uint32Array(memory.buffer, gpuView[0], gpuView[1]);
    dx ??= new DirectX();
    dx.submit(stream, source => presentGpu(source, title));
  }
  if (dx && !vm.modal() && vm.exit_code === undefined) return false;
  const title = vm.window_title;
  if (title === undefined) {
    if (active) standby();
    return false;
  }
  const frame = vm.take_frame();
  if (!frame.length) return false;
  const [ptr, w, h, x, y, dw, dh] = frame;
  if (label.textContent !== (title || 'Win32 window')) {
    label.textContent = title || 'Win32 window';
    canvas.setAttribute('aria-label', label.textContent);
  }
  if (!active || canvas.width !== w || canvas.height !== h) {
    canvas.width = w;
    canvas.height = h;
    canvas.tabIndex = 0;
    canvas.style.setProperty('--native-width', w + 'px');
    tag.textContent = 'Win32';
    size.textContent = w + ' × ' + h;
    active = true;
    close.hidden = false;
  }
  // Recreate the view after every WASM call. Memory growth can detach an old buffer.
  const rgba = new Uint8ClampedArray(memory.buffer, ptr, w * h * 4);
  context.putImageData(new ImageData(rgba, w, h), 0, 0, x, y, dw, dh);
  return true;
}

const vk: Record<string, number> = {
  Backspace: 8,
  Tab: 9,
  Enter: 13,
  NumpadEnter: 13,
  ShiftLeft: 16,
  ShiftRight: 16,
  ControlLeft: 17,
  ControlRight: 17,
  AltLeft: 18,
  AltRight: 18,
  Pause: 19,
  CapsLock: 20,
  Escape: 27,
  Space: 32,
  PageUp: 33,
  PageDown: 34,
  End: 35,
  Home: 36,
  ArrowLeft: 37,
  ArrowUp: 38,
  ArrowRight: 39,
  ArrowDown: 40,
  Insert: 45,
  Delete: 46,
  NumpadMultiply: 106,
  NumpadAdd: 107,
  NumpadSubtract: 109,
  NumpadDecimal: 110,
  NumpadDivide: 111,
  Semicolon: 186,
  Equal: 187,
  Comma: 188,
  Minus: 189,
  Period: 190,
  Slash: 191,
  Backquote: 192,
  BracketLeft: 219,
  Backslash: 220,
  BracketRight: 221,
  Quote: 222,
};
function keycode(code: string) {
  if (/^Key[A-Z]$/.test(code)) return code.charCodeAt(3);
  if (/^Digit\d$/.test(code)) return code.charCodeAt(5);
  if (/^Numpad\d$/.test(code)) return 96 + Number(code.slice(-1));
  if (/^F([1-9]|1\d|2[0-4])$/.test(code)) return 111 + Number(code.slice(1));
  return vk[code];
}

type Send = (msg: number, wp: number, lp: number) => void;

export function focusWindow() {
  if (active) canvas.focus({ preventScroll: true });
}

export function connectInput(send: Send, activate: (active: boolean) => void) {
  close.onclick = () => send(0x10, 0, 0);
  const held = new Set<number>();
  function key(e: KeyboardEvent) {
    if (!active || ['F5', 'F6', 'F10'].includes(e.code)) return;
    const code = keycode(e.code);
    if (!code) return;
    if ((!e.ctrlKey && !e.altKey && !e.metaKey) || (e.ctrlKey && code === 65)) e.preventDefault();
    const up = e.type === 'keyup';
    if (up) held.delete(code);
    else held.add(code);
    send(up ? 0x101 : 0x100, code, up ? 0xc0000001 : e.repeat ? 0x40000001 : 1);
    if (!up && !e.ctrlKey && !e.altKey && !e.metaKey && [...e.key].length === 1) {
      send(0x102, e.key.codePointAt(0)!, 1);
    }
  }
  canvas.addEventListener('keydown', key);
  canvas.addEventListener('keyup', key);
  canvas.addEventListener('focus', () => {
    if (active) activate(true);
  });
  canvas.addEventListener('blur', () => {
    if (active) activate(false);
    if (active) for (const code of held) send(0x101, code, 0xc0000001);
    held.clear();
  });
  function pointer(e: PointerEvent) {
    if (
      !active ||
      !e.isPrimary ||
      (e.type !== 'pointermove' && e.button !== 0 && e.type !== 'pointercancel')
    )
      return;
    // object-fit: contain can add letterboxing in fullscreen.
    const r = canvas.getBoundingClientRect();
    const scale = Math.min(r.width / canvas.width, r.height / canvas.height);
    const x = Math.floor((e.clientX - r.left - r.width / 2) / scale + canvas.width / 2);
    const y = Math.floor((e.clientY - r.top - r.height / 2) / scale + canvas.height / 2);
    if (
      !canvas.hasPointerCapture(e.pointerId) &&
      (x < 0 || y < 0 || x >= canvas.width || y >= canvas.height)
    )
      return;
    if (e.type === 'pointerdown') {
      focusWindow();
      canvas.setPointerCapture(e.pointerId);
    }
    const id = e.type === 'pointermove' ? 0x200 : e.type === 'pointerdown' ? 0x201 : 0x202;
    const state = (e.buttons & 3) | (e.shiftKey ? 4 : 0) | (e.ctrlKey ? 8 : 0);
    send(id, state, ((x & 65535) | ((y & 65535) << 16)) >>> 0);
  }
  canvas.addEventListener('pointerdown', pointer);
  canvas.addEventListener('pointerup', pointer);
  canvas.addEventListener('pointermove', pointer);
  canvas.addEventListener('pointercancel', pointer);
  canvas.addEventListener('pointerleave', (e) => {
    if (active && !canvas.hasPointerCapture(e.pointerId)) send(0x200, 0, 0xffffffff);
  });
}
