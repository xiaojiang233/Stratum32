// Full web UI comparison. Use only a clean local TH06 0.13 trial folder
// and trusted production builds. No screenshots or assets are exported.
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { chromium } from 'playwright-core';
import { preview } from 'vite';

assert(process.env.GAME_DIR, 'Set GAME_DIR to a local TH06 0.13 trial directory');
const rounds = Number(process.env.ROUNDS || 1);
assert(Number.isInteger(rounds) && rounds > 0);
const builds = [['block', 'dist', 0], ['jit', 'dist', 1]];
if (process.env.BASELINE_DIST) builds.push(['old-jit', process.env.BASELINE_DIST, 1]);
const browser = await chromium.launch({
  channel: process.env.BROWSER_CHANNEL || 'chrome', headless: true, args: ['--enable-unsafe-swiftshader'],
});

async function measure(label, dir, jit) {
  const server = await preview({ build: { outDir: resolve(dir) }, preview: { host: '127.0.0.1', port: 0 } });
  const page = await browser.newPage({ viewport: {width: 1440, height: 920} });
  const errors = [];
  try {
    page.on('pageerror', e => errors.push(e.message));
    page.setDefaultTimeout(180000);
    await page.goto(server.resolvedUrls.local[0] + '?demo=hello&jit=' + jit);
    await page.waitForFunction(() => document.querySelector('#status').textContent === 'Ready');
    assert.equal(await page.isChecked('#jit'), !!jit);
    await page.setInputFiles('#folder-picker', resolve(process.env.GAME_DIR));
    await page.waitForTimeout(500);
    if (await page.locator('#explorer[open]').count())
      await page.locator('#explorer').getByText('東方紅魔郷.exe', {exact: false}).first().dblclick();
    const wait = async target => {
      const state = await page.waitForFunction(n => {
        const frames = +document.querySelector('#perf').dataset.frames;
        const status = document.querySelector('#status').textContent;
        if (/Fault|Exited|Read failed/.test(status)) throw Error(status);
        return frames >= n && {frames, time: performance.now()};
      }, target);
      return state.jsonValue();
    };
    await wait(180);
    assert.equal(await page.textContent('#display-tag'), 'WebGL2');
    await page.locator('canvas').focus();
    for (const n of [180,245,375,445,515]) {
      const { frames } = await wait(n);
      await page.keyboard.down('z');
      await wait(frames + 6);
      await page.keyboard.up('z');
    }
    const start = await wait(655);
    assert.match(await page.textContent('#log'), /紅魔郷st\.dat/i);
    await page.keyboard.down('z');
    const end = await wait(1210);
    assert.deepEqual(errors, []);
    const ms = end.time - start.time;
    console.log(label, start.frames, end.frames, ms.toFixed(1), 'ms', ((end.frames - start.frames) * 1000 / ms).toFixed(2), 'FPS');
  } finally {
    await page.close();
    server.httpServer.close();
  }
}
try {
  console.log('Chromium', browser.version(), 'WebGL2 with browser frame scheduling');
  for (let i = 0; i < rounds; ++i) {
    for (const build of i % 2 ? [...builds].reverse() : builds) await measure(...build);
  }
} finally {
  await browser.close();
}
