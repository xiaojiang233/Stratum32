import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { chromium } from 'playwright-core';
import { preview } from 'vite';

const server = await preview({ preview: { host: '127.0.0.1', port: 0 } });
let browser;
try {
  browser = await chromium.launch({ channel: process.env.BROWSER_CHANNEL || 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (msg) => {
    if (msg.type() === 'error') console.error(msg.text());
  });
  page.setDefaultTimeout(7000);
  const text = (sel) => page.locator(sel).textContent();
  const status = (value) =>
    page
      .waitForFunction((s) => document.querySelector('#status').textContent === s, value)
      .catch(async (e) => {
        throw Error(e.message + '\n' + (await text('#log')).slice(-1200) + '\n' + errors.join('\n'));
      });
  async function capture(name) {
    if (process.env.SCREEN_DIR)
      await page.screenshot({ path: process.env.SCREEN_DIR + '/' + name + '.png', fullPage: true });
  }
  const jit = process.env.STRATUM32_JIT === '1';
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello' + (jit ? '&jit=1' : ''));
  await status('Ready');
  const toggle = page.getByRole('switch', { name: 'JIT', exact: true });
  const ram = page.getByRole('combobox', { name: 'RAM', exact: true });
  assert.equal(await ram.inputValue(), '');
  assert.equal(await text('#memory-state'), '64 MiB active');
  assert.equal(await toggle.isChecked(), jit);
  await page.evaluate(() => document.fonts.ready);
  await capture('ready');
  assert.equal(await text('#reg-EIP'), '0x00401000');
  await page.click('#step');
  await status('Paused');
  assert.equal(await text('#reg-EIP'), '0x00401001');
  await ram.selectOption('128');
  assert.equal(await text('#memory'), '64 MiB');
  assert.equal(await text('#memory-state'), 'Reset to apply');
  assert.equal(await page.evaluate(() => localStorage.getItem('stratum32:memory-mib')), null);
  await toggle.click();
  assert.equal(await text('#reg-EIP'), '0x00401001');
  assert.equal(await text('#steps'), '1 step');
  await toggle.click();
  await page.click('#run');
  await status('Exited (0)');
  assert.equal(await text('#log .stdout span'), 'Hello from Stratum32!');
  assert.equal(await page.locator('.api').count(), 3);
  assert.match(await text('#log'), /kernel32.dll!ExitProcess\(0x00000000\)/);
  assert.equal(await text('#reg-EIP'), '0x00401038');
  assert.equal(await text('#steps'), '25 steps');
  await capture('exited');
  await page.click('#reset');
  await status('Ready');
  assert.equal(await text('#steps'), '0 steps');
  assert.equal(await text('#memory'), '128 MiB');
  assert.equal(await text('#memory-state'), '128 MiB active');
  await page.reload();
  await status('Ready');
  assert.equal(await ram.inputValue(), '128');
  assert.equal(await text('#memory'), '128 MiB');
  await ram.selectOption('');
  await page.click('#reset');
  await status('Ready');
  assert.equal(await text('#memory'), '64 MiB');
  assert.equal(await page.evaluate(() => localStorage.getItem('stratum32:memory-mib')), null);
  await page.uncheck('#trace');
  const exe = await readFile('public/hello.exe');
  await page.evaluate(
    (bytes) => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array(bytes)], 'dropped.exe'));
      dt.items.add(new File(['abc'], 'DATA.txt'));
      window.dispatchEvent(new DragEvent('drop', { dataTransfer: dt }));
    },
    [...exe],
  );
  await page.locator('#filename').filter({ hasText: 'dropped.exe' }).waitFor();
  assert.match(await text('#filelist'), /DATA.txt/);
  await page.click('#run');
  await status('Exited (0)');
  assert.equal(await text('#log .stdout span'), 'Hello from Stratum32!');
  assert.equal(await page.locator('.api').count(), 0);

  await page.setInputFiles('#picker', [
    {
      name: 'readfile.exe',
      mimeType: 'application/octet-stream',
      buffer: await readFile('../fixtures/readfile.exe'),
    },
    { name: 'Data.txt', mimeType: 'text/plain', buffer: Buffer.from('VFS passed') },
  ]);
  await status('Ready');
  await page.click('#run');
  await status('Exited (0)');
  assert.equal(await text('#log .stdout span'), 'VFS passed');

  async function load(name, code) {
    const data = Buffer.from(exe);
    data.set(code, 0x400);
    await page.setInputFiles('#picker', { name, mimeType: 'application/octet-stream', buffer: data });
    await status('Ready');
    await page.click('#run');
  }
  // Observe real, synchronous compilation of hot loops after the main WASM
  // module has loaded. Keep the browser's original constructor and result.
  await page.evaluate(() => {
    window.jitCompiles = 0;
    WebAssembly.Module = new Proxy(WebAssembly.Module, {
      construct(target, args) {
        const module = Reflect.construct(target, args);
        if (target.imports(module).some(i => i.name === 'scratch')) window.jitCompiles++;
        return module;
      },
    });
  });
  await toggle.uncheck();
  await load('loop.exe', [0xeb, 0xfe]);
  await page.waitForFunction(() => document.querySelector('#steps').textContent !== '0 steps');
  assert.equal(await page.evaluate(() => window.jitCompiles), 0);
  await toggle.check();
  await page.waitForFunction(() => window.jitCompiles > 0);
  await status('Running');
  await page.click('#pause');
  await status('Paused');
  const count = await text('#steps');
  await toggle.uncheck();
  await page.evaluate(
    () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
  );
  assert.equal(await text('#steps'), count);
  await toggle.check();
  await page.click('#reset');
  await status('Ready');
  assert.ok(await toggle.isChecked());
  const compiled = await page.evaluate(() => window.jitCompiles);
  await page.click('#run');
  await page.waitForFunction(n => window.jitCompiles > n, compiled);
  await page.click('#pause');
  await toggle.setChecked(jit);
  await load('unsupported.exe', [0x0f, 0x0b]);
  await status('Fault');
  assert.match(await text('#log'), /EIP=0x00401000 \[0F, 0B\]/);
  await page.setInputFiles('#picker', {
    name: 'invalid.exe',
    mimeType: 'application/octet-stream',
    buffer: Buffer.from('xx'),
  });
  await page.getByText(/missing MZ/).waitFor();
  await page.click('#current');
  await page.click('#sample');
  await status('Ready');
  for (const width of [768, 320, 390]) {
    await page.setViewportSize({ width, height: 844 });
    assert.ok(await toggle.isVisible());
    assert.ok(await ram.isVisible());
    assert.ok(await page.evaluate(() => document.body.scrollWidth <= innerWidth));
  }
  await page.click('#run');
  await status('Exited (0)');
  assert.ok(await page.evaluate(() => document.body.scrollWidth <= innerWidth));
  await capture('mobile');

  await toggle.check();
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello');
  await status('Ready');
  assert.ok(await toggle.isChecked());
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello&jit=0');
  await status('Ready');
  assert.equal(await toggle.isChecked(), false);
  await toggle.check();
  assert.equal(new URL(page.url()).searchParams.get('jit'), '1');
  await toggle.uncheck();
  assert.equal(new URL(page.url()).searchParams.get('jit'), '0');
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(server.resolvedUrls.local[0] + (jit ? '?jit=1' : ''));
  await status('Waiting for input');
  assert.equal(await toggle.isChecked(), jit);
  await page.evaluate(() => document.fonts.ready);
  assert.equal(await text('#display-title'), 'Controls Showcase');
  const canvas = page.locator('canvas');
  const waitPixel = async (rgb, x, y) => {
    await page
      .waitForFunction(
        ({ rgb, x, y }) => {
          const data = document.querySelector('canvas').getContext('2d').getImageData(x, y, 1, 1).data;
          return rgb.every((n, i) => data[i] === n);
        },
        { rgb, x, y },
      )
      .catch(async (e) => {
        throw Error(
          `Pixel ${x},${y} expected ${rgb}\n` + (await text('#log')).slice(-470) + '\n' + e.message,
        );
      });
    await status('Waiting for input');
  };
  const active = [10, 36, 106],
    shadow = [128, 128, 128],
    white = [255, 255, 255],
    black = [0, 0, 0];
  // Switch modes while blocked in GetMessage. The existing controls retain
  // their native pixel positions and the new desktop has an opaque far corner.
  const dimensions = () => canvas.evaluate((c) => [c.width, c.height]);
  for (const [w, h] of [[800, 600], [1280, 720], [1920, 1080]]) {
    await page.selectOption('#resolution', w + 'x' + h);
    assert.deepEqual(await dimensions(), [w, h]);
    await waitPixel(active, 24, 24);
    await waitPixel([58, 110, 165, 255], w - 1, h - 1);
  }
  await page.selectOption('#resolution', 'auto');
  assert.deepEqual(await dimensions(), [592, 382]);
  await waitPixel(active, 24, 24);
  const box = await canvas.boundingBox();
  assert.deepEqual([box.width, box.height], [592, 382]);
  // Headless Chromium must actually acquire Pointer Lock. Movement is relative
  // to the last guest position, even while clientX/clientY stay fixed.
  await page.mouse.move(box.x + 243, box.y + 146);
  await page.click('#mouse-lock');
  await page.waitForFunction(() => document.pointerLockElement === document.querySelector('canvas'));
  const cursor = page.locator('#locked-cursor');
  await cursor.waitFor({ state: 'visible' });
  // Chromium can recenter the pointer after lock acquisition, leaving the
  // guest cursor clamped at an edge. Start inside the canvas and measure
  // both positions in one task so a native mousemove cannot interleave.
  const delta = await canvas.evaluate(c => {
    const pointer = document.querySelector('#locked-cursor');
    const move = (movementX, movementY) => {
      c.dispatchEvent(new MouseEvent('mousemove', { movementX, movementY, bubbles: true }));
      return pointer.getBoundingClientRect();
    };
    const area = c.getBoundingClientRect(), initial = pointer.getBoundingClientRect();
    const start = move(Math.round(area.x + area.width / 2 - initial.x),
      Math.round(area.y + area.height / 2 - initial.y));
    const moved = move(26, -14);
    return [moved.x - start.x, moved.y - start.y];
  });
  assert.deepEqual(delta, [26, -14]);
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.pointerLockElement);
  await cursor.waitFor({ state: 'hidden' });
  assert.equal(await page.getAttribute('#mouse-lock', 'aria-pressed'), 'false');
  const tick = () =>
    page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const click = async (x, y) => {
    await page.mouse.click(box.x + x, box.y + y);
    await tick();
    await status('Waiting for input');
  };
  const move = (x, y) => page.mouse.move(box.x + x, box.y + y);
  async function shot(name) {
    if (process.env.SCREEN_DIR)
      await canvas.screenshot({ path: process.env.SCREEN_DIR + '/' + name + '.png' });
  }
  const mask = (x, y, w, h) =>
    canvas.evaluate(
      (c, [x, y, w, h]) => {
        const data = c.getContext('2d').getImageData(x, y, w, h).data;
        const points = [];
        for (let i = 0; i < w * h; ++i)
          if (data[i * 4] === 0 && data[i * 4 + 1] === 0 && data[i * 4 + 2] === 0) points.push(i);
        return points;
      },
      [x, y, w, h],
    );
  const face = [212, 208, 200],
    dark = [64, 64, 64];
  await waitPixel(active, 24, 24);
  await waitPixel([166, 202, 240], 567, 24);
  await waitPixel(shadow, 24, 61);
  await waitPixel(white, 24, 62);
  await waitPixel(face, 24, 63);
  await waitPixel(black, 36, 293);
  await waitPixel(white, 163, 293);
  await waitPixel([223, 221, 213], 164, 294);
  await waitPixel(dark, 247, 317);
  await waitPixel(shadow, 246, 316);
  await waitPixel(shadow, 125, 97);
  await waitPixel(dark, 126, 98);
  await waitPixel(white, 127, 99);
  await capture('showcase');
  await shot('window');
  const normal = await mask(175, 299, 60, 14);
  assert.ok(normal.length > 30);
  await move(200, 306);
  await page.mouse.down();
  await waitPixel(dark, 163, 293);
  await waitPixel(shadow, 164, 294);
  assert.deepEqual(
    await mask(175, 299, 60, 14),
    normal.map((i) => i + 61),
    'Reset label must shift by exactly (+1,+1)',
  );
  await shot('pressed');
  await page.mouse.up();
  await waitPixel(white, 163, 293);
  const before = await text('#log');
  await click(303, 304);
  assert.equal(await text('#log'), before, 'disabled button should send no notification');
  await waitPixel(black, 128, 169);
  await click(131, 170);
  await waitPixel(white, 128, 169);
  await page.keyboard.press('Space');
  await waitPixel(black, 128, 169);
  await click(42, 51);
  await waitPixel(active, 25, 46);
  await shot('menu');
  await page.keyboard.press('Escape');
  await waitPixel(face, 25, 46);
  await click(156, 106);
  await page.keyboard.press('Control+a');
  await waitPixel(active, 129, 101);
  await shot('selection');
  await page.keyboard.type('Test');
  await tick();
  await waitPixel(white, 129, 101);
  await page.keyboard.press('Tab');
  await page.keyboard.press('Control+a');
  await waitPixel(active, 129, 131);
  await page.keyboard.type('abc');
  await page.keyboard.press('Tab');
  await tick();
  const masked = await mask(128, 130, 60, 16);
  await click(141, 138);
  await page.keyboard.press('Control+a');
  await page.keyboard.type('XYZ');
  await page.keyboard.press('Tab');
  await tick();
  assert.ok(masked.length > 0);
  assert.deepEqual(await mask(128, 130, 60, 16), masked, 'password glyphs must not expose text');
  await waitPixel(white, 278, 238);
  await move(286, 246);
  await page.mouse.down();
  await move(380, 246);
  await page.mouse.up();
  await tick();
  await waitPixel(face, 279, 238);
  await click(531, 265);
  await click(342, 104);
  await page.keyboard.press('ArrowUp');
  await waitPixel(black, 342, 176);
  await waitPixel(white, 342, 104);
  await page.keyboard.press('ArrowDown');
  await waitPixel(black, 342, 104);
  for (const [i, icon] of ['info', 'warning', 'error', 'question'].entries()) {
    await click(342, 104 + 24 * i);
    await waitPixel(black, 342, 104 + 24 * i);
    if (i > 0) await waitPixel(white, 342, 104 + 24 * (i - 1));
    await click(90, 305);
    await waitPixel(shadow, 24, 24);
    await waitPixel([192, 192, 192], 567, 24);
    await shot(icon === 'question' ? 'dialog' : icon);
    const n = await text('#steps');
    await tick();
    assert.equal(await text('#steps'), n);
    if (i === 3) {
      await page.keyboard.press('ArrowRight');
      await page.keyboard.press('Enter');
    } else if (i === 0) await click(296, 228);
    else await page.keyboard.press('Escape');
    await waitPixel(active, 24, 24);
  }
  assert.match(await text('#log'), /!MessageBoxW\([^)]*\) -> 0x00000007/);
  await click(110, 52);
  await click(141, 73);
  await waitPixel(shadow, 24, 24);
  await page.keyboard.press('Enter');
  await waitPixel(active, 24, 24);
  assert.match(await text('#log'), /!MessageBoxA\([^)]*\) -> 0x00000001/);
  // Move the real non-client area, then put it back. The button glyph
  // remains on integer coordinates throughout the drag and capture.
  await move(173, 34);
  await page.mouse.down();
  await move(183, 44);
  await waitPixel(active, 34, 34);
  await move(173, 34);
  await page.mouse.up();
  await waitPixel(active, 24, 24);
  await move(540, 33);
  await waitPixel([223, 221, 213], 534, 28);
  await page.mouse.down();
  await waitPixel(dark, 532, 26);
  await page.mouse.up();
  await waitPixel(active, 4, 4);
  await click(560, 13);
  await waitPixel(active, 24, 24);
  await click(524, 33);
  await waitPixel(active, 6, 357);
  await click(65, 365);
  await waitPixel(active, 24, 24);
  await page.mouse.click(box.x + 558, box.y + 33);
  await status('Exited (0)');
  assert.match(await text('#log'), /!PostQuitMessage\(/);
  console.log(
    'Controls Showcase · Classic edges, 1px press, focus, menu, text, password, check, radio, scroll, A/W dialogs, minimize, maximize, restore and exit passed.',
  );
  assert.deepEqual(errors, []);
  console.log('Chrome · hello.exe · 25 steps · ExitProcess(0) · EIP=00401038');
  console.log(
    'Step, reset, drag/drop, VFS, Sleep, live JIT switch, preferences, trace switch, pause, invalid PE, UD2 and mobile layout passed.',
  );
} finally {
  await browser?.close();
  await server.close();
}
