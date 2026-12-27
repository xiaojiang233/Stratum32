// Opt-in regression against a local, windowed or fullscreen TH06 1.02h installation.
// Use a fresh browser profile. Files and captures never enter Vite's public directory.
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';
import { preview } from 'vite';
import { mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { relative, resolve } from 'node:path';

assert(process.env.GAME_DIR, 'Set GAME_DIR to a local folder containing th06.exe');
const repoRoot = resolve('..');
const reportBase = process.env.STRATUM_REPORT_DIR
  ? resolve(process.env.STRATUM_REPORT_DIR)
  : resolve(tmpdir(), 'stratum32-reports');
const relToRepo = relative(repoRoot, reportBase);
assert(
  relToRepo.startsWith('..') || /^[A-Za-z]:/.test(relToRepo),
  `STRATUM_REPORT_DIR must be outside the repository (got ${reportBase})`,
);
const output = resolve(reportBase, 'game-test');
await mkdir(output, { recursive: true });
const server = await preview({preview:{host:'127.0.0.1',port:0}});
let browser;
try {
  browser=await chromium.launch({channel:process.env.BROWSER_CHANNEL||'chrome',headless:true,
    args:['--enable-unsafe-swiftshader','--autoplay-policy=no-user-gesture-required']});
  const page=await browser.newPage({viewport:{width:1440,height:920}});
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.addInitScript(() => {
    window.pcm = 0;
    window.bgm = 0;
    window.bgmFrames = 0;
    const start = AudioBufferSourceNode.prototype.start;
    AudioBufferSourceNode.prototype.start = function (...args) {
      if (this.buffer?.getChannelData(0).some((v) => Math.abs(v) > 0.001)) window.pcm++;
      return start.apply(this, args);
    };
    const post = MessagePort.prototype.postMessage;
    MessagePort.prototype.postMessage = function (msg, ...rest) {
      if (msg?.op === 'pcm' && msg.l?.some((v) => Math.abs(v) > 0.001)) {
        window.bgm++;
        window.bgmFrames += msg.l.length;
      }
      return post.call(this, msg, ...rest);
    };
  });
  page.setDefaultTimeout(180000);
  const t0 = Date.now();
  const text = (selector) => page.locator(selector).textContent();
  const info = () =>
    page.evaluate(() => ({
      frame: Number(document.querySelector('#perf').dataset.frames),
      steps: document.querySelector('#steps').textContent,
      perf: document.querySelector('#perf').textContent,
      pcm: window.pcm,
      bgm: window.bgm,
      bgmSec: Number((window.bgmFrames / 44100).toFixed(2)),
      status: document.querySelector('#status').textContent,
      saves: Object.keys(localStorage).filter((k) => k.startsWith('stratum32.')),
    }));
  const wait=async frame=>{
    await page.waitForFunction(f=>{
      const status=document.querySelector('#status').textContent;
      return status==='Fault'||status.startsWith('Exited')||status==='Read failed'||
        +document.querySelector('#perf').dataset.frames>=f;
    },frame);
    const state=await info();
    if(state.status!=='Running' && !state.status.startsWith('Reading') && state.status!=='Sleeping')
      throw Error(state.status+' '+(await text('#log')).slice(-500));
    assert.deepEqual(errors,[]);
  };
  const snap=async name=>{
    const data=await page.locator('canvas').evaluate(c=>c.toDataURL());
    await writeFile(resolve(output,name+'.png'),Buffer.from(data.split(',')[1],'base64'));
    console.log(name,Math.round((Date.now()-t0)/1000)+'s',JSON.stringify(await info()));
  };
  async function press(key,frames=6){
    await page.keyboard.down(key);
    await wait((await info()).frame+frames);
    await page.keyboard.up(key);
  }
  await page.goto(server.resolvedUrls.local[0]+'?demo=hello');
  await page.waitForFunction(()=>document.querySelector('#status').textContent==='Ready');
  await page.setInputFiles('#folder-picker',resolve(process.env.GAME_DIR));
  await page.waitForTimeout(500);
  if (await page.locator('#explorer[open]').count()) {
    await page.locator('#explorer').getByText('th06.exe', { exact: false }).first().dblclick();
  }
  await wait(180);
  assert.equal(await text('#display-tag'),'WebGL2');
  assert.equal(await page.isChecked('#trace'),false);
  await page.locator('canvas').focus();
  for(const [n,name] of [[180,'title'],[245,'start'],[375,'difficulty'],[445,'character'],[515,'weapon']]){
    await wait(n);await snap(name);await press('z');
  }
  await wait(655);await snap('stage1');
  assert.match(await text('#log'),/th06_st\.dat/i);
  assert.match(await text('#log'),/bgm\/th06_01\.wav/i);
  assert.match(await text('#log'),/bgm\/th06_02\.wav/i);
  await page.keyboard.down('z');
  await press('ArrowRight',16);
  await page.keyboard.down('Shift');
  await press('ArrowLeft',30);
  await page.keyboard.up('Shift');
  await wait(855);await snap('fire');
  await wait(985);await snap('score');
  await page.keyboard.up('z');
  await wait(1210);await snap('bullets');
  await press('x');await wait(1260);await snap('bomb');
  await wait(1390);await press('Escape');await wait(1450);await snap('pause');
  assert((await info()).pcm > 4, 'Expected audible PCM events');
  assert((await info()).bgm >= 4, 'Expected streaming BGM chunks');
  await page.click('#window-close');
  await page.waitForFunction(()=>/^(Fault|Exited)/.test(document.querySelector('#status').textContent));
  console.log('close',JSON.stringify(await info()));
  assert.equal(await text('#status'),'Exited (0)',(await text('#log')).slice(-500));
  assert.deepEqual(errors,[]);
}finally{
  await browser?.close();
  await server.close();
}
