// Local Chinese RA2 1.0 fixture. Run the launcher, then measure Game.exe
// progress in identical slices, with scripted menu input and no wall clock pacing.
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { resolve, sep } from 'node:path';
import { chromium } from 'playwright-core';

assert(process.env.GAME_DIR, 'Set GAME_DIR to the folder containing Ra2.exe and Game.exe');
const rounds = Number(process.env.ROUNDS ?? 2);
assert(Number.isSafeInteger(rounds) && rounds > 0);
const pkg = fileURLToPath(new URL('../src/pkg/', import.meta.url));

async function measure(kind) {
  const browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL || 'chrome' });
  try {
    const page = await browser.newPage({ serviceWorkers: 'block' });
    // No server, live network, game assets or user paths exposed to a remote origin.
    await page.route('**/*', route => {
      const url = new URL(route.request().url());
      if (url.origin !== 'http://localhost') return route.abort();
      if (url.pathname === '/') {
        return route.fulfill({ contentType: 'text/html', body: '<input type="file" webkitdirectory>' });
      }
      const path = resolve(pkg, '.' + url.pathname);
      if (!path.startsWith(resolve(pkg) + sep) || !/\.(js|wasm)$/.test(path)) return route.abort();
      return route.fulfill({ path, contentType: path.endsWith('.wasm') ? 'application/wasm' : 'text/javascript' });
    });
    await page.goto('http://localhost/');
    await page.setInputFiles('input', resolve(process.env.GAME_DIR));
    const result = await page.evaluate(async kind => {
      const { Emulator, default: init } = await import('/stratum32_wasm.js');
      const { memory } = await init();
      const files = [...document.querySelector('input').files];
      const key = f => 'c:/' + f.webkitRelativePath.split('/').slice(1).join('/');
      const dir = new Map(files.map(f => [key(f).toLowerCase(), f]));
      async function read(name) {
        const file = dir.get(name.toLowerCase());
        if (!file) throw Error('Missing ' + name);
        return new Uint8Array(await file.arrayBuffer());
      }
      const vm = new Emulator(await read('c:/ra2.exe'), 'C:\\Ra2.exe', '', true, 512);
      try {
        for (const f of files) vm.defer_file(key(f), f.size);
        vm.set_cpu_backend(kind);
        vm.set_trace(false);
        vm.set_resolution(1920, 1080);
        for (const name of dir.keys()) {
          if (/^c:\/[^/]+\.dll$/.test(name)) vm.mount(name, await read(name));
        }
        // Drive the same menu controls as test:ra2, clocked by slices/polls
        // instead of real time. Wait for each expected menu before clicking.
        const clicks = [[831, 305], [831, 390], [382, 197], [333, 245], [831, 346]];
        let phase = 0, ticks = 0, next = 0, lastFrame, menu, late;
        const checkpoints = [], input = [];
        function count(x, y, w, h, match) {
          if (!lastFrame || lastFrame[1] !== 1024 || lastFrame[2] !== 768) return 0;
          const pixels = new Uint8Array(memory.buffer, lastFrame[0], 1024 * 768 * 4);
          let n = 0;
          for (let row = y; row < y + h; row++) {
            for (let col = x; col < x + w; col++) {
              const j = (row * 1024 + col) * 4;
              if (match(pixels[j], pixels[j + 1], pixels[j + 2])) n++;
            }
          }
          return n;
        }
        const label = y => count(780, y - 10, 100, 20, (r, g, b) => r > 180 && g > 150 && b < 100) > 80;
        function drive(steps) {
          const frame = vm.take_frame();
          if (frame.length) lastFrame = frame;
          if (!lastFrame || lastFrame[1] !== 1024 || lastFrame[2] !== 768) return;
          if (phase === 0 && !label(431)) return;
          if (phase === 3 && (!label(390) || label(431))) return;
          if (phase === 6 && (label(305) || !label(346))) return;
          if (ticks++ < next) return;
          const [x, y] = clicks[Math.floor(phase / 3)], action = phase % 3;
          input.push(steps);
          vm.post_input(0x200 + action, action === 1 ? 1 : 0, x + (y << 16));
          phase++;
          next = ticks + [80, 28, 550][action];
        }
        function sample() {
          return { steps: vm.steps, retired: vm.foreground_jit_retired, runMs: performance.now() - start - io };
        }
        const start = performance.now();
        let io = 0;
        for (let i = 1; i <= 2_100_000; i++) {
          vm.run_slice(16_384);
          const path = vm.requested();
          if (path) {
            const t = performance.now();
            vm.mount(path, await read(path));
            io += performance.now() - t;
            continue;
          }
          if (vm.exit_code !== undefined || vm.modal() || vm.waiting) {
            throw Error('Guest stopped at ' + vm.steps + ' steps, exit ' + vm.exit_code);
          }
          if (vm.sleep_ms !== undefined) vm.advance_time(vm.sleep_ms);
          else if (vm.polling) vm.advance_time(1);
          if (!vm.is_multiprocess) continue;
          if (i % 32 === 0) {
            vm.take_audio();
            vm.take_midi();
            for (const e of vm.drain_output()) e.free();
          }
          const steps = vm.steps;
          if (phase < clicks.length * 3 && steps >= 4_788_000_000 && (i % 8 === 0 || vm.polling)) drive(steps);
          if (steps < (checkpoints.length + 1) * 200_000_000) continue;
          checkpoints.push({ steps, regs: [...vm.registers()] });
          if (checkpoints.length === 24) menu = sample();
          if (checkpoints.length === 44 || checkpoints.length === 46) {
            const at = sample();
            const frame = vm.take_frame();
            if (frame.length) lastFrame = frame;
            const color = (r, g, b) => Math.max(r, b) > 110 && Math.abs(r - b) > 46;
            if (phase !== clicks.length * 3 || count(870, 60, 134, 160, color) <= 2000 ||
                count(14, 743, 430, 23, color) <= 200) throw Error('No battlefield at step ' + steps);
            if (!late) {
              late = at;
              continue;
            }
            const elapsed = at.runMs + io;
            const battle = { steps: steps - late.steps, retired: at.retired - late.retired, runMs: at.runMs - late.runMs };
            const retired = vm.foreground_jit_retired;
            const [compiled, , failures, , links, , misses, staged] = vm.jit_stats();
            return { files: files.length, steps, retired, coverage: retired / steps,
              elapsed, io, runMs: at.runMs, menu, battle, compiled, failures, links, misses, staged, checkpoints, input };
          }
        }
        throw Error('Incomplete run at ' + vm.steps + ' steps');
      } finally {
        vm.free();
      }
    }, kind);
    const { checkpoints, input, ...summary } = result;
    console.log(browser.version(), kind, JSON.stringify(summary));
    assert.equal(result.failures, 0, 'Wasm compile or execution failure');
    return result;
  } finally {
    await browser.close();
  }
}

let reference;
for (let i = 0; i < rounds; i++) {
  const pair = {};
  for (const kind of i % 2 ? ['jit', 'block'] : ['block', 'jit']) {
    pair[kind] = await measure(kind);
    const { checkpoints, input } = pair[kind];
    reference ??= { checkpoints, input };
    assert.deepEqual({ checkpoints, input }, reference, 'different steps, registers or input timing in ' + kind);
  }
  assert.equal(pair.block.retired, 0);
  assert.ok(pair.jit.coverage > 0.70 && pair.jit.coverage <= 1, 'Game.exe JIT coverage target missed');
  console.log('round', i + 1, '46 checkpoints matched, speedup excluding lazy mounts',
    (pair.block.runMs / pair.jit.runMs).toFixed(3) + 'x');
}
