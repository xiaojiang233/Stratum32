// Opt-in CPU + Win32/D3D command benchmark of the official TH06 0.13 trial.
// Everything stays local. Supply the unpacked trial and trusted WASM builds.
// No WebGL submission, requestAnimationFrame, audio playback or FPS cap.
import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright-core';

const dir = process.env.GAME_DIR;
assert.ok(dir, 'Set GAME_DIR to the unpacked TH06 0.13 trial directory');
const names = readdirSync(dir);
const files = ['東方紅魔郷.exe', '紅魔郷CM.DAT', '紅魔郷IN.DAT', '紅魔郷ST.DAT', '紅魔郷TL.DAT']
  .map(name => {
    const actual = names.find(f => f.toLowerCase() === name.toLowerCase());
    assert.ok(actual, 'Missing trial file ' + name);
    return join(dir, actual);
  });
// The historical comparison build uses a fixed 128 MiB address space.
const memoryMiB = Number(process.env.MEMORY_MIB || 128);
const rounds = Number(process.env.ROUNDS || 3);
assert.ok(Number.isInteger(rounds) && rounds > 0);
const current = resolve('src/pkg');
const builds = [['block', current], ['jit', current]];
if (process.env.BASELINE_PKG) builds.push(['old-jit', resolve(process.env.BASELINE_PKG)]);
const browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL || 'chrome', headless: true });
const samples = new Map(builds.map(([name]) => [name, []]));
let reference;

async function measure(label, pkg) {
  const page = await browser.newPage();
  try {
    // Serve just the generated bindings inside Playwright. The PE and DAT
    // files are selected via the file input, never copied to a web root.
    const origin = 'http://localhost';
    await page.route('**/*', route => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) return route.abort();
      if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: '<input type=file multiple>' });
      if (!/^\/(?:stratum32_wasm(?:_bg\.wasm|\.js)|snippets\/[\w/-]+\.js)$/.test(url.pathname))
        return route.abort();
      return route.fulfill({ path: join(pkg, url.pathname),
        contentType: url.pathname.endsWith('.wasm') ? 'application/wasm' : 'text/javascript' });
    });
    await page.goto(origin);
    await page.setInputFiles('input', files);
    return await page.evaluate(async ([backend, mib]) => {
      const { Emulator, default: init } = await import('/stratum32_wasm.js');
      const { memory } = await init();
      const selected = [...document.querySelector('input').files];
      const [exe, ...resources] = await Promise.all(selected.map(async f =>
        ({ path: 'c:/' + f.name.toLowerCase(), data: new Uint8Array(await f.arrayBuffer()) })));
      const vm = new Emulator(exe.data, 'C:\\東方紅魔郷.exe', '', true, mib);
      try {
        if (vm.memory_size !== mib * 1048576) throw Error('Build does not support requested memory');
        vm.set_cpu_backend(backend);
        vm.set_trace(false);
        for (const f of resources) vm.defer(f.path);
        let loadedStage = false, previous = -1, words = 0;
        const checkpoints = [];
        let begin, before;
        const start = performance.now();
        for (let slice = 0; slice < 250000; slice++) {
          const frame = vm.frame_count();
          if (frame !== previous) {
            if (frame !== previous + 1) throw Error('Skipped frame ' + frame);
            previous = frame;
            const [ptr, len] = vm.take_gpu_view();
            words += len || 0;
            if ([180, 515, 655, 855, 985, 1210].includes(frame)) {
              // Sample the actual command stream before the next WASM call.
              let hash = 0;
              if (len) for (const v of new Uint32Array(memory.buffer, ptr, len))
                hash = (Math.imul(hash, 31) + v) >>> 0;
              checkpoints.push({ frame, steps: vm.steps, regs: [...vm.registers()], words, hash });
            }
            if (frame === 655) {
              if (!loadedStage || !words) throw Error('Stage 1 or GPU commands missing');
              before = [...vm.jit_stats()];
              begin = performance.now();
            }
            if (frame === 1210) {
              const end = performance.now();
              const stats = [...vm.jit_stats()];
              if (stats[2]) throw Error('JIT host failure');
              return { checkpoints, loadMs: begin - start, stageMs: end - begin,
                stageStats: stats.map((x, i) => x - before[i]) };
            }
            // Six-frame confirmations through the menus, hold fire in stage 1.
            const down = [180, 245, 375, 445, 515, 655].includes(frame);
            if (down || [186, 251, 381, 451, 521].includes(frame)) {
              vm.key(90, 44, down);
              vm.post_input(down ? 0x100 : 0x101, 90, down ? 0x2c0001 : 0xc02c0001);
            }
            vm.take_frame();
            vm.advance_audio(16);
            vm.take_audio();
          }
          vm.run_slice(16384);
          const path = vm.requested();
          if (path) {
            const f = resources.find(f => f.path === path);
            if (!f) throw Error('Unexpected request ' + path);
            vm.mount(path, f.data);
            if (path.endsWith('st.dat')) loadedStage = true;
            continue; // Retry the pending VFS thunk with the file now mounted.
          }
          if (vm.exit_code !== undefined || vm.modal() || vm.waiting)
            throw Error('Unexpected stop at frame ' + frame + ', EIP=' + vm.registers()[8].toString(16));
          if (vm.sleep_ms !== undefined) vm.advance_time(vm.sleep_ms);
          else if (vm.polling) vm.advance_time(1);
        }
        throw Error('Stage playback exceeded the slice limit');
      } finally {
        vm.free();
      }
    }, [label === 'block' ? 'block' : 'jit', memoryMiB]);
  } finally {
    await page.close();
  }
}

try {
  console.log('Chromium', browser.version(), memoryMiB, 'MiB, slice 16384, frames 655..1210, rounds', rounds);
  for (let i = 0; i < rounds; ++i) {
    for (let j = 0; j < builds.length; ++j) {
      const [label, pkg] = builds[(i + j) % builds.length];
      const { checkpoints, stageMs, loadMs, stageStats } = await measure(label, pkg);
      if (!reference) console.log('Reference', JSON.stringify(checkpoints.map(({ frame, steps, words, hash }) => [frame, steps, words, hash])));
      reference ??= checkpoints;
      assert.deepEqual(checkpoints, reference, label + ' diverged from BlockInterpreter');
      if (label !== 'block') assert.ok(stageStats[1] > 0, 'No compiled execution in stage 1');
      samples.get(label).push(stageMs);
      console.log(label, 'to 655', loadMs.toFixed(1), 'ms, stage', stageMs.toFixed(1), 'ms, stats', JSON.stringify(stageStats));
    }
  }
  for (const [label, values] of samples) {
    const sorted = values.toSorted((a, b) => a - b);
    const median = (sorted[Math.floor(rounds / 2)] + sorted[Math.floor((rounds - 1) / 2)]) / 2;
    console.log(label, 'stage median', median.toFixed(1), 'ms,', (median / 555).toFixed(2), 'ms/frame');
  }
} finally {
  await browser.close();
}
