// Opt-in, local-only regression for the traditional Chinese RA2 1.0 UI
// at 1024 x 768. Start a fresh browser profile. Never serve the game files.
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { chromium } from 'playwright-core';
import { preview } from 'vite';

assert(process.env.GAME_DIR, 'Set GAME_DIR to the extracted folder containing Ra2.exe and Game.exe');
const campaign = process.argv.find(arg => arg === '--allies' || arg === '--soviets');
const jit = process.env.STRATUM32_JIT === '1';
const server = await preview({ preview: { host: '127.0.0.1', port: 0 } });
let browser;
try {
  browser = await chromium.launch({
    channel: process.env.BROWSER_CHANNEL || 'chrome',
    args: ['--enable-unsafe-swiftshader', '--autoplay-policy=no-user-gesture-required'],
  });
  const page = await browser.newPage({ viewport: { width: 1440, height: 920 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello&jit=' + Number(jit));
  await page.waitForFunction(() => document.querySelector('#status').textContent === 'Ready');
  assert.equal(await page.isChecked('#jit'), jit);
  // Force a desktop that differs from the game's 1024x768 exclusive mode.
  const desktop = process.env.STRATUM32_RESOLUTION || '1920x1080';
  await page.selectOption('#resolution', desktop);
  await page.setInputFiles('#folder-picker', resolve(process.env.GAME_DIR));
  const row = page.locator('.exp-row').filter({ has: page.getByText(/^ra2\.exe$/i) });
  const start = performance.now();
  await row.locator('.run-pill').click();
  const canvas = page.locator('canvas');

  // Look for labels in the menu column, then the colored radar and bottom
  // command bar. The loading screen can redraw and the Flip count stays zero.
  async function waitFor(scene) {
    const deadline = performance.now() + 240000;
    let streak = 0;
    while (performance.now() < deadline) {
      await page.waitForTimeout(350);
      assert.deepEqual(errors, []);
      const info = await canvas.evaluate(c => {
        const status = document.querySelector('#status').textContent;
        const counter = document.querySelector('#steps');
        const steps = Number(counter.textContent.replace(/\D/g, ''));
        const retired = Number(counter.dataset.jitRetired);
        if (c.width !== 1024 || c.height !== 768) return { status, steps };
        const ctx = c.getContext('2d');
        function count(x, y, w, h, matches) {
          const pixels = ctx.getImageData(x, y, w, h).data;
          let n = 0;
          for (let i = 0; i < pixels.length; i += 4)
            if (matches(pixels[i], pixels[i+1], pixels[i+2])) n++;
          return n;
        }
        // The 800x600 splash should be centered at (112,84). A stale
        // 1920x1080 client rect makes the guest draw it at (560,240),
        // wrapping the right edge into the left margin of the next row.
        const painted = (x,y) => count(x, y, 32, 32, (r,g,b) => Math.max(r,g,b)>55);
        const splash = painted(122,100)>750 && painted(500,100)>500
          && painted(870,120)>300 && painted(16,385)<20 && painted(938,400)<20;
        const label = y => count(780, y-10, 100, 20, (r,g,b) => r>180 && g>150 && b<100) > 80;
        const color = (r,g,b) => Math.max(r,b)>110 && Math.abs(r-b)>46;
        const main = label(305) && label(390) && label(431);
        const single = label(305) && label(390) && !label(431);
        const saves = label(305) && !label(346) && !label(390) && label(640)
          && count(227, 221, 400, 5, (r,g,b) => r>95 && g<40 && b<40) > 250;
        const maps = label(305) && label(346) && !label(390) && label(640)
          && count(440, 270, 170, 255, (r,g,b) => r>180 && g>150 && b<100) > 600;
        const secondMap = maps && count(450, 291, 166, 13, (r,g,b) => r>180 && g<40 && b<40) > 900;
        const skirmish = !label(305) && label(346) && label(390)
          && count(245, 214, 110, 84, (r,g,b) => r>180 && g>150 && b<100) > 80;
        const campaigns = label(640) && !label(305)
          && count(270, 107, 310, 130, (r,g,b) => b>190 && g>115 && r<180) > 500
          && count(329, 385, 200, 140, (r,g,b) => r>185 && g<75 && b<80) > 900;
        // Include the frame. The Soviet radar switches to a mostly black map.
        const battle = count(864, 0, 158, 225, color) > 2000
          && count(14, 743, 430, 23, color) > 200
          // The sidebar appears before the first reveal of the terrain.
          && count(32, 30, 780, 660, (r,g,b) => Math.max(r,g,b) > 55) > 10000;
        return { status, steps, retired, splash, main, single, saves, skirmish, maps, secondMap, campaigns, battle };
      });
      if (/Fault|Exited|Read failed|Stopped/.test(info.status)) {
        throw Error(info.status + ' ' + (await page.locator('#log').innerText()).slice(-500));
      }
      streak = info[scene] ? streak + 1 : 0;
      if (streak >= 2) {
        const coverage = jit ? [info.retired, 'JIT steps', (100 * info.retired / info.steps).toFixed(2) + '%'] : [];
        console.log(jit ? 'jit' : 'block', scene, Math.round(performance.now()-start), 'ms', info.steps, 'steps', ...coverage);
        return info;
      }
    }
    throw Error('Timed out waiting for ' + scene + ' ' + (await page.locator('#log').innerText()).slice(-500));
  }
  async function click(x, y) {
    const b = await canvas.boundingBox();
    const scale = Math.min(b.width/1024, b.height/768);
    await page.mouse.move(b.x+b.width/2+(x-512)*scale, b.y+b.height/2+(y-384)*scale);
    await page.waitForTimeout(300);
    await page.mouse.down();
    await page.waitForTimeout(150);
    await page.mouse.up();
  }
  await waitFor('splash');
  await waitFor('main');
  if (!process.argv.includes('--menu-only')) {
    await page.waitForTimeout(1000);
    await click(831, 305);
    await waitFor('single');
    await page.waitForTimeout(1000);
    if (campaign) {
      await click(831, 305);
      await waitFor('campaigns');
      await page.waitForTimeout(800);
      // Static frames on top of the emblems must pass clicks to the dialog.
      await click(425, campaign === '--allies' ? 175 : 460);
    } else {
      // Both dialogs query LB_GETITEMHEIGHT through a subclass before adding rows.
      await click(831, 346);
      await waitFor('saves');
      await page.waitForTimeout(1000);
      await click(831, 640);
      await waitFor('single');
      await page.waitForTimeout(1000);
      await click(831, 390);
      await waitFor('skirmish');
      await page.waitForTimeout(1000);
      await click(831, 390);
      await waitFor('maps');
      await page.waitForTimeout(1000);
      await click(493, 298);
      await waitFor('secondMap');
      await page.waitForTimeout(1000);
      await click(831, 640); // cancel so the battle still uses the default map
      await waitFor('skirmish');
      await page.waitForTimeout(1000);
      await click(382, 197);
      await page.waitForTimeout(1000);
      await click(333, 245);
      await page.waitForTimeout(1000);
      await click(831, 346);
    }
    const first = await waitFor('battle');
    await page.waitForTimeout(2500);
    const last = await waitFor('battle');
    assert.ok(last.steps > first.steps, 'Guest stopped progressing on the battlefield');
    if (jit) {
      assert.ok(last.retired > first.retired, 'No generated code ran on the battlefield');
      console.log('battle interval JIT coverage',
        (100 * (last.retired - first.retired) / (last.steps - first.steps)).toFixed(2) + '%');
    }
  }
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  server.httpServer.close();
}
