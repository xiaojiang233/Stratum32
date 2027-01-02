// GAME_DIR points at the folder containing hl2.exe. For older Steam installs,
// GCF_DIR holds the game's eight archives. Keep game data outside web/public.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright-core';
import { build, preview } from 'vite';

assert(process.env.GAME_DIR, 'Set GAME_DIR to a local Half-Life 2 game folder');
const game = resolve(process.env.GAME_DIR);
const archives = ['base source engine 2','half-life 2 content','half-life 2 game dialog',
  'source engine','source materials','source models','source sounds','sourceinit'];
const outDir = await mkdtemp(join(tmpdir(), 'stratum32-hl2-'));
let browser, server;
try {
  // Add a test-only accessor to a temporary build. The public site never
  // exposes the emulator or its WASM memory to page scripts.
  await build({ logLevel: 'error', build: { outDir, minify: false }, plugins: [{
    name: 'benchmark-cpu',
    transform(source, id) {
      if (id.replaceAll('\\','/').endsWith('/src/main.ts'))
        return source + '\nwindow.benchmarkVM = () => vm; window.folderReady = () => !!mountedFolder && !busy;';
    },
  }] });
  server = await preview({ build: { outDir }, preview: { host: '127.0.0.1', port: 0 } });
  browser = await chromium.launch({
    ...(process.env.CHROME_BIN ? { executablePath: process.env.CHROME_BIN } :
      { channel: process.env.BROWSER_CHANNEL || 'chrome' }),
    args: ['--enable-unsafe-swiftshader','--autoplay-policy=no-user-gesture-required'],
  });
  const page = await browser.newPage({ viewport: { width: 1660, height: 1080 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', msg => {
    if (msg.text().startsWith('Sampling ')) console.log(msg.text());
  });
  page.setDefaultTimeout(1800000);
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello&jit=0');
  await page.waitForFunction(() => document.querySelector('#status').textContent === 'Ready');
  await page.selectOption('#memory-mib', '1024');
  // A single root EXE normally starts before the GCFs are mounted.
  await page.locator('#auto-run').evaluate(input => input.checked = false);
  await page.setInputFiles('#folder-picker', game);
  await page.waitForFunction(() => window.folderReady());
  if (await page.isVisible('#explorer-close')) await page.click('#explorer-close');
  if (process.env.GCF_DIR) {
    const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.click('#open')]);
    await chooser.setFiles(archives.map(name => join(process.env.GCF_DIR, name + '.gcf')));
    await page.waitForFunction(() => document.querySelector('#log').textContent.includes('sourceinit.gcf'));
  }
  await page.locator('#auto-run').evaluate(input => input.checked = true);
  await page.click('#explorer-btn');
  await page.locator('.exp-row').filter({has:page.getByText(/^hl2\.exe$/i)}).locator('.run-pill').click();
  console.log('HL2 launched, waiting for 105 guest frames');
  await page.exposeFunction('progress', (steps, frames) => console.log('Loading', steps, 'steps,', frames, 'frames'));
  await page.evaluate(() => {
    const ticker = setInterval(() => {
      const vm = window.benchmarkVM();
      if (vm.frame_count() >= 105) clearInterval(ticker);
      else window.progress(vm.steps, vm.frame_count());
    }, 30000);
  });
  await page.waitForFunction(() => {
    const status = document.querySelector('#status').textContent;
    if (/Fault|failed|Exited/i.test(status)) throw Error(status + ' ' + document.querySelector('#log').textContent.slice(-300));
    return +document.querySelector('#perf').dataset.frames >= 105;
  });
  assert.equal(await page.textContent('#display-tag'), 'WebGL2');
  assert.equal(await page.textContent('#memory'), '1024 MiB');
  const size = await page.textContent('#display-size');
  assert.equal(size, '1024 × 768');
  const gpu = await page.evaluate(() => {
    const gl = document.querySelector('canvas').getContext('webgl2');
    const debug = gl?.getExtension('WEBGL_debug_renderer_info');
    return debug ? gl.getParameter(debug.UNMASKED_RENDERER_WEBGL) : 'unreported';
  });
  console.log('Chromium', browser.version(), size, gpu);
  // Measure complete guest Present intervals. Keep rendering and audio active
  // and time run_slice (including HLE) separately from browser presentation.
  // These are foreground emulator steps, including thunks and REP iterations.
  const samples = await page.evaluate(async () => {
    const vm = window.benchmarkVM(), run = vm.run_slice.bind(vm);
    let cpu = 0;
    vm.run_slice = n => {
      const start = performance.now();
      const result = run(n);
      cpu += performance.now() - start;
      return result;
    };
    const perf = document.querySelector('#perf');
    function wait(n) {
      return new Promise((resolve, reject) => {
        const goal = vm.frame_count() + n;
        const timer = setTimeout(() => { observer.disconnect(); reject(Error('No frame progress')); }, 360000);
        const observer = new MutationObserver(() => {
          if (+perf.dataset.frames < goal) return;
          observer.disconnect();
          clearTimeout(timer);
          resolve();
        });
        observer.observe(perf, { attributes: true, attributeFilter: ['data-frames'] });
      });
    }
    const results = [];
    for (const [backend, warmup, frames] of [
      ['block',10,16], ['jit',12,32], ['interpreter',3,10], ['block',10,16],
      ['jit',12,32], ['block',10,16],
    ]) {
      console.log('Sampling ' + backend);
      vm.set_cpu_backend(backend);
      await wait(warmup);
      const first = vm.frame_count(), steps = vm.steps, retired = vm.foreground_jit_retired;
      const stats = vm.jit_stats(), start = performance.now();
      cpu = 0;
      await wait(frames);
      const elapsed = performance.now() - start, instructions = vm.steps - steps;
      const count = vm.frame_count() - first;
      const delta = vm.jit_stats().map((value, i) => value - stats[i]);
      const generated = vm.foreground_jit_retired - retired;
      results.push({backend, first, frames: count, elapsed, cpu, instructions,
        fps: count * 1000 / elapsed, mips: instructions / cpu / 1000,
        generated, coverage: generated / instructions, warmupFailures: stats[2],
        compiled: delta[0], failures: delta[2], calls: delta[5], misses: delta[6],
        staged: delta[7], cooldowns: delta[8]});
    }
    return results;
  });
  assert.deepEqual(errors, []);
  for (const s of samples) {
    console.log(JSON.stringify(s));
    assert.ok(s.instructions > 0 && s.cpu > 0 && s.failures === 0 && s.warmupFailures === 0);
    if (s.backend === 'jit') assert.ok(s.coverage > 0);
  }
  // Weight rates by the time spent in each interval.
  const summary = [...new Set(samples.map(s => s.backend))].map(backend => {
    const group = samples.filter(s => s.backend === backend);
    const sum = key => group.reduce((acc, s) => acc + s[key], 0);
    const frames = sum('frames');
    return {
      backend, frames,
      fps: (frames * 1000 / sum('elapsed')).toFixed(3),
      mips: (sum('instructions') / sum('cpu') / 1000).toFixed(2),
      vmMsPerFrame: (sum('cpu') / frames).toFixed(1),
      stepsPerFrame: Math.round(sum('instructions') / frames),
      jitPercent: (sum('generated') * 100 / sum('instructions')).toFixed(2),
      stagedMBPerFrame: (sum('staged') / frames / 1e6).toFixed(2),
    };
  });
  console.table(summary);
} finally {
  await browser?.close();
  if (server) await new Promise(resolve => server.httpServer.close(resolve));
  await rm(outDir, { recursive: true, force: true });
}
