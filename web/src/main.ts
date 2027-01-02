import './style.css';
import { allowedOrigin, getInternet } from './internet';
import {
  createIcons,
  BookOpen,
  FolderOpen,
  HardDrive,
  ArrowUp,
  FileCode,
  ChevronDown,
  Play,
  Pause,
  StepForward,
  RotateCcw,
  Monitor,
  Maximize,
  Mouse,
  MousePointer2,
  Terminal,
  Trash2,
  Cpu,
  Repeat2,
  MemoryStick,
  X,
} from 'lucide';
import init, { Emulator } from './pkg/stratum32_wasm';
import {
  standby,
  gpuHost,
  present,
  connectInput,
  unlockMouse,
  focusWindow,
  currentResolution,
  applyResolution,
  setResolution,
} from './display';
import {
  directory,
  dropped,
  mountFolder,
  persist,
  root,
  rootExes,
  Mixer,
  scans,
  type MountedFolder,
} from './game';
import { FileExplorer, folderItems, type ExplorerItem } from './explorer';

createIcons({
  icons: {
    BookOpen,
    FolderOpen,
    HardDrive,
    ArrowUp,
    FileCode,
    ChevronDown,
    Play,
    Pause,
    StepForward,
    RotateCcw,
    Monitor,
    Maximize,
    Mouse,
    MousePointer2,
    Terminal,
    Trash2,
    Cpu,
    Repeat2,
    MemoryStick,
    X,
  },
});
const resSelect = document.getElementById('resolution') as HTMLSelectElement;
resSelect.value = currentResolution();
standby();

const el = (id: string) => document.getElementById(id)!;
const button = (id: string) => el(id) as HTMLButtonElement;
const trace = el('trace') as HTMLInputElement;
const ram = el('memory-mib') as HTMLSelectElement;
const ramKey = 'stratum32:memory-mib';
try {
  const saved = localStorage.getItem(ramKey);
  if (saved && Array.from(ram.options).some(option => option.value === saved)) ram.value = saved;
} catch {
  // Storage may be unavailable.
}
ram.onchange = updateRam;
const jit = el('jit') as HTMLInputElement;
const jitKey = 'stratum32:jit';
const query = new URLSearchParams(location.search);
function initialJit(): boolean {
  if (query.has('jit')) return query.get('jit') === '1';
  try {
    return localStorage.getItem(jitKey) === '1';
  } catch {
    return false;
  }
}
jit.checked = initialJit();
const picker = el('picker') as HTMLInputElement;
const folderPicker = el('folder-picker') as HTMLInputElement;
const mixer = new Mixer();
let mountedFolder: MountedFolder | undefined;
let programKey: string | undefined;
let lastPerf = 0,
  lastSteps = 0,
  lastFrames = 0,
  observedFrames = 0,
  softwareUpdates = 0,
  lastUpdate = 0,
  lastAudio = 0;
let nextPresent = 0;
let loading = false;
const internet = el('internet-origin') as HTMLInputElement;
const fullAccess = el('internet-full') as HTMLInputElement;
const launchArgs = el('launch-args') as HTMLInputElement;
const autoRunFolder = el('auto-run') as HTMLInputElement;
let origin = '';
let full = false;
let transfer: AbortController | undefined;
function configureInternet() {
  transfer?.abort();
  origin = '';
  full = fullAccess.checked;
  el('net-badge').hidden = !full;
  internet.disabled = full;
  if (full) {
    internet.value = '';
    el('net-policy').textContent = 'Full HTTP(S) access for this program. Uncheck to disconnect.';
    vm?.set_internet_access(true, true);
    return;
  }
  try {
    origin = allowedOrigin(internet.value);
    el('net-policy').textContent = origin
      ? 'Allowed for this program. URLs can expose mounted data. Clear to revoke.'
      : 'Offline.';
  } catch {
    el('net-policy').textContent = 'Offline. Enter a public HTTPS origin without a path.';
  }
  vm?.set_internet_enabled(!!origin);
}
function revokeNetwork() {
  fullAccess.checked = false;
  internet.value = '';
  configureInternet();
}
fullAccess.onchange = configureInternet;
internet.oninput = () => {
  // Revoke immediately when edited, grant only on change/Enter.
  transfer?.abort();
  origin = '';
  vm?.set_internet_enabled(false);
  el('net-policy').textContent = 'Offline. Press Enter to allow one trusted HTTPS site.';
};
internet.onchange = configureInternet;
internet.onkeydown = e => {
  e.stopPropagation();
  if (e.key === 'Enter') internet.blur();
};
const help = el('help') as HTMLDialogElement;
const log = el('log');
const regs = ['EAX', 'ECX', 'EDX', 'EBX', 'ESP', 'EBP', 'ESI', 'EDI', 'EIP', 'EFLAGS', 'FS'];
const flags = { CF: 0, PF: 2, AF: 4, ZF: 6, SF: 7, IF: 9, DF: 10, OF: 11 };
const fmt = new Intl.NumberFormat('en');
const displayOrder = [0, 3, 1, 2, 6, 7, 5, 4, 8, 9, 10];
const decoders = new Map<string, TextDecoder>();
type Resource = { name: string; bytes: Uint8Array };
let program: Resource | undefined;
let resources = new Map<string, Resource>();
let vm: Emulator | undefined;
let memory: WebAssembly.Memory;
let idleSince = 0;
let hex = true;
let previous: Uint32Array | undefined;
let running = false,
  finished = false,
  busy = true,
  ready = false;
let timer = 0,
  wakeAt = 0;

for (const idx of displayOrder) {
  const row = document.createElement('div');
  const name = regs[idx];
  row.innerHTML = '<dt>' + name + '</dt><dd id="reg-' + name + '">—</dd>';
  el(idx < 8 ? 'general' : 'special').append(row);
}
for (const name of Object.keys(flags)) {
  const cell = document.createElement('span');
  cell.textContent = name;
  cell.id = 'flag-' + name;
  el('flags').append(cell);
}

function updateRegisters() {
  if (!vm) return;
  const values = vm.registers();
  values.forEach((val, i) => {
    const cell = el('reg-' + regs[i]);
    cell.classList.toggle('changed', !!previous && val !== previous[i]);
    if (previous && val === previous[i]) return;
    cell.innerHTML = hex
      ? '<small>0x</small>' + val.toString(16).toUpperCase().padStart(8, '0')
      : String(val);
  });
  previous = values;
  for (const [name, bit] of Object.entries(flags)) {
    const cell = el('flag-' + name);
    const on = Boolean(values[9] & (1 << bit));
    cell.classList.toggle('on', on);
    cell.title = name + ' = ' + Number(on);
  }
  const steps = el('steps');
  steps.textContent = fmt.format(vm.steps) + (vm.steps === 1 ? ' step' : ' steps');
  const retired = vm.foreground_jit_retired;
  steps.dataset.jitRetired = String(retired);
  steps.title = jit.checked ? fmt.format(retired) + ' foreground steps in JIT since enabling' : '';
}

function updateRam() {
  if (!vm) return;
  const active = vm.memory_size / 1048576;
  const selected = ram.value ? Number(ram.value) : mountedFolder ? 512 : 64;
  const pending = selected !== active;
  el('memory').textContent = active + ' MiB';
  el('memory-state').textContent = pending ? 'Reset to apply' : active + ' MiB active';
  ram.classList.toggle('pending', pending);
  button('reset').classList.toggle('pending', pending);
  // Persist only after a successful allocation. A failed reset must not
  // prevent the user from opening the page again with a working size.
  if (!pending) {
    try {
      if (ram.value) localStorage.setItem(ramKey, ram.value);
      else localStorage.removeItem(ramKey);
    } catch {
      // Keep the current selection even if the browser disallows storage.
    }
  }
}

function controls() {
  const locked = busy || !vm;
  button('run').disabled = locked || running || finished;
  button('step').disabled = locked || running || finished || loading;
  button('pause').disabled = !running;
  button('reset').disabled = button('apply-args').disabled = locked;
  button('open').disabled = button('current').disabled = busy || !ready;
  button('folder').disabled = button('explorer-btn').disabled = busy || !ready;
}

function status(label: string, error = false) {
  el('status').textContent = label;
  el('status').className = 'indicator ' + (error ? 'bad' : 'good');
  controls();
}

function message(kind: string, text: string) {
  const row = document.createElement('div');
  row.className = kind;
  const tag = document.createElement('b');
  tag.textContent = kind;
  const body = document.createElement('span');
  body.textContent = text.replace(/\r?\n$/, '');
  row.append(tag, body);
  log.append(row);
  while (log.childElementCount > 1000) log.firstElementChild?.remove();
  if (!scrollPending) {
    scrollPending = true;
    queueMicrotask(() => {
      scrollPending = false;
      log.scrollTop = log.scrollHeight;
    });
  }
}

let scrollPending = false;

function drain() {
  if (!vm) return;
  const opening = el('window-close').hidden;
  const updated = present(vm, memory);
  mixer.pushMidi(vm.take_midi());
  if (mountedFolder) {
    // DirectDraw can write to the front buffer without Flip. Count actual
    // software redraws for the display only, never throttle each Blt/Unlock.
    if (updated) softwareUpdates++;
    const frames = vm.frame_count();
    el('perf').dataset.frames = String(frames);
    mixer.push(vm.take_audio());
    try {
      persist(vm, mountedFolder);
    } catch (e) {
      message('stderr', 'Save failed · ' + String(e));
    }
    const now = performance.now(),
      elapsed = now - lastPerf;
    if (updated || frames !== observedFrames) lastUpdate = now;
    observedFrames = frames;
    if (elapsed >= 1000) {
      const presented = frames > lastFrames ? frames - lastFrames : 0;
      const progress = presented || softwareUpdates
        ? (((presented || softwareUpdates) * 1000) / elapsed).toFixed(1) + (presented ? ' FPS' : ' redraws/s')
        : Math.floor((now - lastUpdate) / 1000) + 's since redraw';
      el('perf').textContent =
        (Math.max(0, vm.steps - lastSteps) / elapsed / 1000).toFixed(1) + ' MIPS · ' + progress;
      lastPerf = now;
      lastSteps = vm.steps;
      lastFrames = frames;
      softwareUpdates = 0;
    }
  }
  if (opening && running) focusWindow();
  for (const event of vm.drain_output()) {
    try {
      const kind = event.kind;
      if (!decoders.has(kind)) decoders.set(kind, new TextDecoder());
      const text = decoders.get(kind)!.decode(event.data, { stream: kind !== 'api' });
      if (text) message(kind, text);
    } finally {
      event.free();
    }
  }
  updateRegisters();
}

function pause() {
  unlockMouse();
  running = false;
  mixer.suspend();
  cancelAnimationFrame(timer);
  timer = 0;
  idleSince = 0;
  lastAudio = 0;
  if (vm && !finished) status('Paused');
}

// A blocked GetMessage needs no frames until input arrives or a timer is active.
function schedule() {
  if (!running || timer || loading) return;
  timer = requestAnimationFrame((now) => {
    timer = 0;
    if ((mountedFolder || vm?.is_multiprocess) && now + 0.5 < nextPresent) {
      schedule();
      return;
    }
    advance(false);
  });
}
// Charge idle time before handling a new focus event or keystroke, so a
// freshly placed caret always starts its first 500 ms interval visible.
function advanceIdleClock() {
  if (!vm || !idleSince) return;
  const ms = Math.max(0, Math.floor(performance.now() - idleSince));
  if (ms) vm.advance_time(ms);
  idleSince += ms;
}

connectInput(
  (id, wp, lp) => {
    try {
      if (mountedFolder && running && (id === 0x100 || id === 0x201)) mixer.unlock();
      advanceIdleClock();
      if (vm && !finished && (id === 0x100 || id === 0x101) && scans[wp])
        vm.key(wp, scans[wp], id === 0x100);
      if (vm && !finished && vm.post_input(id, wp, lp)) schedule();
    } catch (error) {
      pause();
      finished = true;
      message('stderr', String(error));
      status('Fault', true);
    }
  },
  (active) => {
    if (vm && !finished) {
      vm.set_window_active(active);
      schedule();
    }
  },
  (dx, dy) => { if (vm && !finished) vm.mouse_motion(dx, dy); },
);

async function fetchGuest(target: Emulator, url: string) {
  const request = new AbortController();
  transfer = request;
  loading = true;
  const method = target.internet_method() ?? 'GET';
  status('WinINet ' + method);
  try {
    const reply = await getInternet(url, origin, full, request, method,
      target.internet_headers() ?? '', target.internet_upload());
    if (vm !== target || transfer !== request) return;
    if (!target.complete_internet(reply.status, reply.type, reply.body, reply.error)) return;
    message(reply.error ? 'stderr' : 'info', reply.error
      ? 'WinINet ' + method + ' failed · ' + reply.error
      : 'WinINet ' + method + ' · HTTP ' + reply.status + ' · ' + reply.body.length + ' bytes');
    if (!running) status('Paused');
  } catch (e) {
    if (vm === target) {
      target.complete_internet(0, '', new Uint8Array(), 12030);
      message('stderr', String(e));
    }
  } finally {
    if (transfer === request) {
      transfer = undefined;
      loading = false;
      controls();
      schedule();
    }
  }
}

function advance(single: boolean) {
  if (!vm || loading) return;
  if (!single && performance.now() < wakeAt) {
    schedule();
    return;
  }
  try {
    advanceIdleClock();
    idleSince = 0;
    const isGame = !!mountedFolder || vm.is_multiprocess;
    if (isGame && !single) {
      const now = performance.now();
      if (mixer.active) {
        const dt = lastAudio ? Math.min(100, Math.max(0, Math.floor(now - lastAudio))) : 0;
        if (dt > 0) {
          vm.advance_audio(dt);
          lastAudio += dt;
        } else if (!lastAudio) {
          lastAudio = now;
        }
      } else {
        lastAudio = now;
      }
    }
    if (single) vm.step();
    else {
      // Bound both x86 work and time between yields when a slice contains heavy GDI calls.
      const deadline = performance.now() + (isGame ? 13 : 10);
      const frame = vm.frame_count();
      for (let block = 0; block < (isGame ? 128 : 64); block++) {
        vm.run_slice(isGame ? 16384 : 8192);
        if (isGame && vm.frame_count() !== frame) {
          const now = performance.now();
          nextPresent = Math.max(now - 14, nextPresent) + 1000 / 60;
          break;
        }
        if (isGame && vm.polling) vm.advance_time(1);
        if (
          vm.waiting ||
          (!isGame && vm.polling) ||
          vm.sleep_ms !== undefined ||
          vm.exit_code !== undefined ||
          vm.requested() ||
          vm.internet_request() ||
          performance.now() >= deadline
        )
          break;
      }
    }
    drain();
    const url = vm.internet_request();
    if (url !== undefined) {
      void fetchGuest(vm, url);
      return;
    }
    const path = vm.requested();
    if (path && mountedFolder) {
      const target = vm;
      const file = mountedFolder.files.get(path);
      if (!file) throw Error('Missing folder entry ' + path);
      loading = true;
      status('Reading ' + file.name);
      const range = target.requested_range();
      const source = range ? file.slice(range[0], range[0] + range[1]) : file;
      source
        .arrayBuffer()
        .then((bytes) => {
          if (vm === target) {
            if (range) target.supply_range(path, range[0], new Uint8Array(bytes));
            else target.mount(path, new Uint8Array(bytes));
            message('info', 'Read ' + path + (range ? ' @ ' + range[0] : '') + ' · ' + bytes.byteLength + ' bytes');
          }
        })
        .catch((e) => {
          if (vm === target) {
            pause();
            message('stderr', String(e));
            status('Read failed', true);
          }
        })
        .finally(() => {
          loading = false;
          schedule();
        });
      return;
    }
    const code = vm.exit_code;
    if (code !== undefined) {
      running = false;
      finished = true;
      unlockMouse();
      mixer.reset();
      lastAudio = 0;
      message('exit', 'Process exited with code ' + code);
      status('Exited (' + code + ')', code !== 0);
    } else {
      wakeAt = performance.now() + (vm.sleep_ms ?? 0);
      status(
        single
          ? 'Paused'
          : vm.sleep_ms !== undefined
            ? 'Sleeping'
            : vm.waiting
              ? 'Waiting for input'
              : 'Running',
      );
      if (!single) {
        if (vm.waiting || (!mountedFolder && !vm.is_multiprocess && vm.polling))
        idleSince = performance.now();
        if (!vm.waiting || vm.has_timers) schedule();
      }
    }
  } catch (error) {
    running = false;
    finished = true;
    unlockMouse();
    try {
      drain();
    } catch {
      /* Preserve the first failure. */
    }
    message('stderr', String(error));
    status('Fault', true);
  }
}

function renderFiles(exe?: Resource) {
  el('filelist').replaceChildren();
  if (mountedFolder) {
    let shown = 0;
    for (const label of mountedFolder.labels.values()) {
      if (shown++ >= 24) {
        const more = document.createElement('li');
        more.textContent = `... ${mountedFolder.files.size - 24} more (use Files explorer)`;
        el('filelist').append(more);
        break;
      }
      const li = document.createElement('li');
      li.textContent = label;
      el('filelist').append(li);
    }
    return;
  }
  for (const item of [...(exe ? [exe] : []), ...resources.values()]) {
    const li = document.createElement('li');
    li.textContent = item.name;
    el('filelist').append(li);
  }
}

function currentExplorerItems(): { items: ExplorerItem[]; label: string } {
  if (mountedFolder) {
    return { items: folderItems(mountedFolder), label: mountedFolder.name };
  }
  const items: ExplorerItem[] = [];
  const all = [...(program ? [program] : []), ...resources.values()];
  for (const res of all) {
    items.push({
      key: res.name.toLowerCase(),
      label: res.name,
      size: res.bytes.length,
      mime: res.name.toLowerCase().endsWith('.txt') ? 'text/plain' : 'application/octet-stream',
      readBytes: async (maxBytes) =>
        maxBytes !== undefined ? res.bytes.subarray(0, maxBytes) : res.bytes,
    });
  }
  return { items, label: 'C:\\' };
}

function siblingDlls(folder: MountedFolder, relKey: string) {
  const slash = relKey.lastIndexOf('/');
  const dir = slash >= 0 ? root + relKey.slice(0, slash + 1) : root;
  const out: Array<[string, File]> = [];
  for (const [k, file] of folder.files) {
    if (!k.startsWith(dir) || !k.endsWith('.dll')) continue;
    if (k.slice(dir.length).includes('/')) continue;
    out.push([k, file]);
  }
  return out;
}

const explorer = new FileExplorer((item) => {
  void runFromExplorer(item);
});

async function runFromExplorer(item: ExplorerItem) {
  let success = false;
  await changeFiles(async () => {
    const bytes = await item.readBytes();
    const slash = item.label.lastIndexOf('/');
    const baseName = slash >= 0 ? item.label.slice(slash + 1) : item.label;
    if (mountedFolder && mountedFolder.files.has(root + item.key)) {
      const dlls = siblingDlls(mountedFolder, item.key);
      const preload = new Map<string, Resource>();
      for (const [key, f] of dlls) {
        preload.set(key, { name: key, bytes: new Uint8Array(await f.arrayBuffer()) });
      }
      load({ name: baseName, bytes }, preload, mountedFolder, item.key);
    } else {
      load({ name: baseName, bytes }, new Map(resources));
    }
    success = true;
  });
  if (success) {
    explorer.close();
    if (autoRunFolder.checked) button('run').click();
  }
}

function openExplorer(resetDir = false) {
  const { items, label } = currentExplorerItems();
  explorer.open(items, label, resetDir);
}

function load(file: Resource, mounts: Map<string, Resource>, folder?: MountedFolder, relKey?: string, args = '') {
  const guestRel = relKey ? relKey.replace(/\//g, '\\') : file.name;
  const mib = ram.value;
  const next = new Emulator(file.bytes, 'C:\\' + guestRel, args, !!folder, mib ? Number(mib) : undefined);
  try {
    next.set_gpu_host(gpuHost);
    if (folder) {
      mountFolder(next, folder);
      trace.checked = false;
    }
    if (jit.checked) next.set_cpu_backend('jit');
    next.set_trace(trace.checked);
    applyResolution(next);
    for (const resource of mounts.values()) next.mount(resource.name, resource.bytes);
  } catch (e) {
    next.free();
    throw e;
  }
  if (transfer) {
    transfer.abort();
    transfer = undefined;
    loading = false;
  }
  vm?.free();
  mountedFolder = folder;
  programKey = relKey;
  mixer.reset();
  nextPresent = 0;
  delete el('perf').dataset.frames;
  el('perf').textContent = '';
  lastPerf = lastUpdate = performance.now();
  lastSteps = lastFrames = observedFrames = lastAudio = softwareUpdates = 0;
  resSelect.value = currentResolution();
  standby();
  idleSince = 0;
  vm = next;
  launchArgs.value = args;
  revokeNetwork();
  program = file;
  resources = mounts;
  wakeAt = 0;
  finished = false;
  previous = undefined;
  decoders.clear();
  log.replaceChildren();
  el('filename').textContent = file.name;
  el('size').textContent = (file.bytes.length / 1024).toFixed(1) + ' KB';
  updateRam();
  renderFiles(file);
  const entry = '0x' + vm.registers()[8].toString(16).toUpperCase().padStart(8, '0');
  message('info', 'Loaded ' + file.name + ' · PE32 · ' + entry);
  if (mountedFolder)
    message('info', 'Mounted C:\\ (' + mountedFolder.name + ') · ' + mountedFolder.files.size + ' files');
  if (resources.size) message('info', 'Preloaded ' + resources.size + ' resource file(s) on C:\\');
  message('info', 'Ready to run. Press F5 or click Run.');
  updateRegisters();
  status('Ready');
  if (explorer.isOpen) {
    const { items, label } = currentExplorerItems();
    explorer.update(items, label);
  }
}

async function changeFiles(action: () => Promise<void>) {
  if (busy) return;
  if (running) pause();
  busy = true;
  controls();
  try {
    await action();
  } catch (error) {
    message('stderr', 'Load failed · ' + String(error));
    if (!vm) status('Load failed', true);
  } finally {
    busy = false;
    controls();
  }
}

function sample(name = 'hello.exe') {
  return changeFiles(async () => {
    const response = await fetch(import.meta.env.BASE_URL + name);
    if (!response.ok) throw Error(name + ' · HTTP ' + response.status);
    load({ name, bytes: new Uint8Array(await response.arrayBuffer()) }, new Map());
  });
}

function openFiles(files: File[]) {
  if (!files.length || !ready) return;
  return changeFiles(async () => {
    const programs = files.filter((f) => f.name.toLowerCase().endsWith('.exe'));
    if (programs.length > 1) throw Error('Select a single PE32 executable.');
    // Additional archives selected after opening a folder must survive a
    // launch from Explorer and Reset. Keep the File handles, not their contents.
    if (!programs.length && mountedFolder) {
      revokeNetwork();
      for (const file of files) {
        const key = root + file.name.toLowerCase();
        if (vm && programKey) {
          if (mountedFolder.files.has(key)) vm.mount(key, new Uint8Array(await file.arrayBuffer()));
          else vm.defer_file(root + file.name, file.size);
        }
        mountedFolder.files.set(key, file);
        mountedFolder.labels.set(key, file.name);
        message('info', 'Mounted C:\\' + file.name);
      }
      renderFiles(program);
      if (explorer.isOpen) explorer.update(folderItems(mountedFolder), mountedFolder.name);
      return;
    }
    const data = async (f: File) => ({ name: f.name, bytes: new Uint8Array(await f.arrayBuffer()) });
    const exe = programs.length ? await data(programs[0]) : program;
    if (!exe) throw Error('Include a PE32 executable.');
    const mounts = programs.length ? new Map<string, Resource>() : new Map(resources);
    for (const file of files)
      if (file !== programs[0]) mounts.set(file.name.toLowerCase(), await data(file));
    if (!programs.length && vm) {
      revokeNetwork();
      for (const file of files) {
        const resource = mounts.get(file.name.toLowerCase())!;
        vm.mount(resource.name, resource.bytes);
        message('info', 'Mounted C:\\' + resource.name);
      }
      resources = mounts;
      renderFiles(exe);
    } else load(exe, mounts);
  });
}

button('run').onclick = () => {
  if (typeof AudioContext !== 'undefined') mixer.unlock();
  if (mountedFolder) {
    lastAudio = performance.now();
  }
  running = true;
  status('Running');
  focusWindow();
  schedule();
};
button('pause').onclick = pause;
button('step').onclick = () => advance(true);
button('reset').onclick = () =>
  changeFiles(async () => load(program!, resources, mountedFolder, programKey, launchArgs.value));
button('apply-args').onclick = () => {
  el('files').hidePopover();
  button('reset').click();
};
launchArgs.onkeydown = e => {
  e.stopPropagation();
  if (e.key === 'Enter') button('apply-args').click();
};
button('clear').onclick = () => log.replaceChildren();
trace.onchange = () => vm?.set_trace(trace.checked);
jit.onchange = () => {
  try {
    vm?.set_cpu_backend(jit.checked ? 'jit' : 'block');
  } catch (error) {
    jit.checked = !jit.checked;
    message('stderr', 'CPU backend switch failed · ' + String(error));
    return;
  }
  const value = jit.checked ? '1' : '0';
  try {
    localStorage.setItem(jitKey, value);
  } catch {
    // Keep the current selection even if the browser disallows storage.
  }
  if (query.has('jit')) {
    const url = new URL(location.href);
    url.searchParams.set('jit', value);
    history.replaceState(history.state, '', url);
  }
};
resSelect.onchange = () => {
  try {
    resSelect.value = setResolution(resSelect.value, vm);
    if (vm) {
      present(vm, memory);
      schedule(); // Wake an idle GetMessage to dispatch WM_DISPLAYCHANGE.
    }
  } catch (error) {
    resSelect.value = currentResolution();
    message('stderr', String(error));
  }
};
button('base').onclick = () => {
  hex = !hex;
  el('base').firstChild!.textContent = hex ? 'HEX ' : 'DEC ';
  previous = undefined;
  updateRegisters();
};
button('guide').onclick = () => help.showModal();
button('close').onclick = () => help.close();
button('expand').onclick = async () => {
  if (document.fullscreenElement) await document.exitFullscreen();
  else await document.querySelector('.display')!.requestFullscreen();
};
button('sample').onclick = () => {
  el('files').hidePopover();
  sample();
};
button('showcase').onclick = () => {
  el('files').hidePopover();
  sample('controls.exe');
};
el('files').addEventListener('beforetoggle', () => {
  const pos = el('current').getBoundingClientRect();
  el('files').style.setProperty('--space', window.innerHeight - pos.bottom - 16 + 'px');
  el('files').style.top = pos.bottom + 8 + 'px';
  el('files').style.left = Math.max(8, Math.min(pos.left, window.innerWidth - 345)) + 'px';
});
button('explorer-btn').onclick = () => openExplorer(false);
button('explorer-pop').onclick = () => {
  el('files').hidePopover();
  openExplorer(false);
};
button('open').onclick = () => picker.click();
async function launchFolder(getFolder: () => Promise<MountedFolder>) {
  let autoRun = false;
  let showExplorer = false;
  await changeFiles(async () => {
    const folder = await getFolder();
    const exes = rootExes(folder);
    const targetKey = exes.length === 1 ? exes[0] : undefined;
    if (targetKey) {
      const exe = folder.files.get(targetKey)!;
      const relKey = targetKey.slice(root.length);
      const baseName = folder.labels.get(targetKey) ?? relKey;
      const dlls = siblingDlls(folder, relKey);
      const preload = new Map<string, Resource>();
      for (const [key, f] of dlls) {
        preload.set(key, { name: key, bytes: new Uint8Array(await f.arrayBuffer()) });
      }
      load({ name: baseName, bytes: new Uint8Array(await exe.arrayBuffer()) }, preload, folder, relKey);
      autoRun = autoRunFolder.checked;
    } else {
      revokeNetwork();
      mountedFolder = folder;
      programKey = undefined;
      renderFiles(program);
      message(
        'info',
        'Mounted C:\\ (' + folder.name + ') · ' + folder.files.size + ' files (read-only explorer)',
      );
      showExplorer = true;
    }
  });
  if (autoRun) button('run').click();
  else if (showExplorer) openExplorer(true);
}
button('folder').onclick = () => folderPicker.click();
folderPicker.onchange = () => {
  mixer.unlock();
  const files = Array.from(folderPicker.files ?? []);
  folderPicker.value = '';
  if (files.length) launchFolder(async () => directory(files.map((f) => [f.webkitRelativePath, f])));
};
picker.onchange = () => {
  openFiles(Array.from(picker.files ?? []));
  picker.value = '';
};
window.addEventListener('dragover', (e) => {
  e.preventDefault();
  if (e.dataTransfer?.types.includes('Files')) el('drop').hidden = false;
});
window.addEventListener('dragleave', (e) => {
  if (!e.relatedTarget) el('drop').hidden = true;
});
window.addEventListener('drop', (e) => {
  e.preventDefault();
  el('drop').hidden = true;
  const entries = Array.from(e.dataTransfer?.items ?? [])
    .map((i) => i.webkitGetAsEntry?.())
    .filter((i): i is FileSystemEntry => !!i);
  if (entries.some((e) => e.isDirectory)) {
    mixer.unlock();
    launchFolder(() => dropped(entries));
    return;
  }
  openFiles(Array.from(e.dataTransfer?.files ?? []));
});
window.addEventListener('keydown', (e) => {
  if (help.open || e.altKey || e.ctrlKey || e.metaKey) return;
  const action = (
    { F5: e.shiftKey ? 'reset' : 'run', F6: 'pause', F10: 'step' } as Record<string, string>
  )[e.key];
  if (action) {
    e.preventDefault();
    button(action).click();
  }
});

controls();
init()
  .then(async (wasm) => {
    memory = wasm.memory;
    ready = true;
    busy = false;
    el('engine').classList.add('good');
    el('engine').textContent = 'WASM ready';
    const demo = query.get('demo');
    const name = demo === 'hello' ? 'hello.exe' : 'controls.exe';
    await sample(name);
    if (name !== 'hello.exe' && program?.name === name) button('run').click();
  })
  .catch((error) => {
    el('engine').classList.add('bad');
    el('engine').textContent = 'WASM unavailable';
    message('stderr', String(error));
    status('Initialization failed', true);
  });
