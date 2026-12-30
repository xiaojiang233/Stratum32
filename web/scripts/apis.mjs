// Build small, deterministic PE32 programs in memory. Exercise the web UI,
// guest IAT, stdcall COM thunks and actual browser APIs without a cross SDK.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { chromium } from 'playwright-core';
import { preview } from 'vite';

const bytes = n => [n & 255, n >>> 8 & 255, n >>> 16 & 255, n >>> 24];
const data = 0x403000;
const mem = p => [0xff, 0x35, ...bytes(p)]; // push [p]
const store = p => [0xa3, ...bytes(p)]; // mov [p], eax
function program(imports, assemble) {
  const pe = readFileSync(new URL('../public/hello.exe', import.meta.url));
  pe.fill(0, 0x400);
  const opt = pe.readUInt32LE(0x3c) + 24;
  const section = opt + pe.readUInt16LE(opt - 4);
  pe.fill(0, opt + 96, section);
  const modules = Object.entries(imports);
  pe.writeUInt32LE(0x2000, opt + 104);
  pe.writeUInt32LE((modules.length + 1) * 20, opt + 108);
  for (const i of [0, 1, 2]) pe.writeUInt32LE(512, section + 40 * i + 8);
  pe.writeUInt32LE(0xc0000040, section + 80 + 36); // reuse .reloc as writable data
  const iat = new Map();
  let pos = 20 * (modules.length + 1);
  const put = (i, v) => pe.writeUInt32LE(v, 0x600 + i);
  function name(s, skip = 0) {
    const addr = 0x2000 + pos;
    pe.write(s, 0x600 + pos + skip, 'ascii');
    pos = (pos + s.length + skip + 2) & ~1;
    return addr;
  }
  modules.forEach(([dll, names], i) => {
    put(i * 20 + 12, name(dll + '.dll'));
    const start = pos;
    put(i * 20, 0x2000 + start);
    put(i * 20 + 16, 0x2000 + start);
    pos += 4 * (names.length + 1);
    names.forEach((fn, j) => {
      iat.set(fn, 0x402000 + start + 4 * j);
      put(start + 4 * j, name(fn, 2));
    });
  });
  assert(pos <= 512);
  const code = [];
  const emit = (...b) => code.push(...b);
  const args = list => list.reverse().forEach(x => Array.isArray(x) ? emit(...x) : emit(0x68, ...bytes(x)));
  const call = (fn, ...a) => {
    assert(iat.has(fn), fn);
    args(a);
    emit(0xff, 0x15, ...bytes(iat.get(fn)));
  };
  const method = (object, slot, ...a) => {
    args(a);
    emit(0xa1, ...bytes(object), 0x50, 0x8b, 0x00, 0xff, 0x90, ...bytes(slot * 4));
  };
  assemble({ emit, call, method, buf: pe.subarray(0x800) });
  assert(code.length <= 512);
  pe.set(code, 0x400);
  return pe;
}

function triangle(ex = false) {
  const create = ex ? 'Direct3DCreate9Ex' : 'Direct3DCreate9';
  return program({ kernel32: ['Sleep', 'ExitProcess'], d3d9: [create] },
    ({ emit, call, method, buf }) => {
      const root = data + 64, dev = data + 68;
      for (const [offset, value] of [[0, 320], [4, 240], [24, 1], [32, 1]]) buf.writeUInt32LE(value, offset);
      [[20,20], [280,20], [20,210]].forEach(([x,y], i) => {
        const v = 80 + i * 20;
        buf.writeFloatLE(x, v);
        buf.writeFloatLE(y, v + 4);
        buf.writeFloatLE(1, v + 12);
        buf.writeUInt32LE(0xffff0000, v + 16);
      });
      if (ex) {
        buf.writeUInt32LE(4, 16);
        call(create, 32, root);
        method(root, 20, 0, 1, 0, 32, data, 0, dev);
      } else {
        call(create, 32);
        emit(...store(root));
        method(root, 16, 0, 1, 0, 32, data, dev);
      }
      method(dev, 43, 0, 0, 1, 0xff002244, 0, 0);
      method(dev, 41);
      method(dev, 89, 0x44);
      method(dev, 83, 4, 1, data + 80, 20);
      method(dev, 42);
      if (ex) method(dev, 121, 0, 0, 0, 0, 0);
      else method(dev, 17, 0, 0, 0, 0);
      call('Sleep', 1000);
      call('ExitProcess', 0);
    });
}

// VS 2.0 adds a clip-space offset to FVF positions. PS 2.0 writes a
// guest constant through a swizzle, independently of the red vertex color.
function shaders() {
  return program({kernel32: ['Sleep','ExitProcess'], d3d9: ['Direct3DCreate9']},
    ({emit,call,method,buf}) => {
      const root=data+64, dev=data+68, vs=data+72, ps=data+76;
      const words=(off,values)=>values.forEach((v,i)=>buf.writeUInt32LE(v,off+4*i));
      words(0,[320,240,0,1,0,0,1,0,1]);
      [[-1,-1], [0,-1], [-1,1]].forEach(([x,y],i)=>{
        buf.writeFloatLE(x,80+16*i);
        buf.writeFloatLE(y,84+16*i);
        buf.writeUInt32LE(0xffff0000,92+16*i);
      });
      words(144,[0xfffe0200, 0x0200001f,0x80000000,0x900f0000,
        0x03000002,0xc00f0000,0x90e40000,0xa0e40000,0xffff]);
      words(192,[0xffff0200, 0x02000001,0x800f0800,0xa0e10000,0xffff]);
      words(224,[0x3f800000,0,0,0]);
      words(240,[0x3f800000,0,0,0x3f800000]);
      call('Direct3DCreate9',32);
      emit(...store(root));
      method(root,16,0,1,0,32,data,dev);
      method(dev,91,data+144,vs);
      method(dev,106,data+192,ps);
      method(dev,92,mem(vs));
      method(dev,107,mem(ps));
      method(dev,94,0,data+224,1);
      method(dev,109,0,data+240,1);
      method(dev,43,0,0,1,0xff000000,0,0);
      method(dev,41);
      method(dev,89,0x42);
      method(dev,83,4,1,data+80,16);
      method(dev,42);
      method(dev,17,0,0,0,0);
      call('Sleep',1200);
      call('ExitProcess',0);
    });
}

function midiOutput() {
  return program({
    kernel32: ['Sleep', 'ExitProcess'],
    winmm: ['midiOutOpen', 'midiOutShortMsg', 'midiOutClose'],
  }, ({call}) => {
    call('midiOutOpen', data, -1, 0, 0, 0);
    call('midiOutShortMsg', mem(data), 0x604590); // isolated A4 test tone
    call('Sleep', 650);
    call('midiOutShortMsg', mem(data), 0x004580);
    call('Sleep', 450);
    call('midiOutClose', mem(data));
    call('ExitProcess', 0);
  });
}

const liveURL = 'https://registry.npmjs.org/is-number/latest';
function downloader(url = liveURL) {
  return program({
    kernel32: ['GetStdHandle','WriteFile','GetLastError','ExitProcess'],
    wininet: ['InternetOpenA','InternetOpenUrlA','InternetReadFile','InternetCloseHandle'],
  }, ({ call, emit, buf }) => {
    const session = data + 80, response = data + 84, out = data + 88;
    const count = data + 92, written = data + 96, chunk = data + 128;
    assert(Buffer.byteLength(url) < 80);
    buf.write(url, 'ascii');
    call('GetStdHandle', -11);
    emit(...store(out));
    call('InternetOpenA', 0, 1, 0, 0, 0);
    emit(...store(session));
    call('InternetOpenUrlA', mem(session), data, 0, 0, 0, 0);
    emit(0x85,0xc0,0x75,13); // if successful skip the error exit
    call('GetLastError');
    call('ExitProcess',[0x50]);
    emit(...store(response));
    // Read 257-byte chunks until EOF. Echo guest bytes over the emulated
    // standard handle so the test can compare them with the HTTP response.
    call('InternetReadFile',mem(response),chunk,257,count);
    emit(0x83,0x3d,...bytes(count),0,0x74,35);
    call('WriteFile',mem(out),chunk,mem(count),written,0);
    emit(0xeb, -71);
    call('InternetCloseHandle',mem(response));
    call('InternetCloseHandle',mem(session));
    call('ExitProcess',0);
  });
}

const server = await preview({ preview: { host: '127.0.0.1', port: 0 } });
let browser;
try {
  browser = await chromium.launch({
    channel: process.env.BROWSER_CHANNEL || 'chrome', headless: true,
    args: ['--enable-unsafe-swiftshader'],
    proxy: process.env.STRATUM_TEST_PROXY
      ? { server: process.env.STRATUM_TEST_PROXY, bypass: '127.0.0.1,localhost' } : undefined,
  });
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  // Give the guest time to report its own 15s HTTP timeout and LastError.
  page.setDefaultTimeout(25000);
  const wait = async status => {
    await page.waitForFunction(label => {
      const actual = document.querySelector('#status').textContent;
      return actual === label || actual === 'Fault' || actual.startsWith('Exited');
    }, status)
      .catch(async e => { throw Error(e.message + '\n' + await page.textContent('#log')); });
    assert.equal(await page.textContent('#status'), status, await page.textContent('#log'));
  };
  async function load(name, buffer) {
    await page.setInputFiles('#picker', { name, mimeType: 'application/octet-stream', buffer });
    await page.waitForFunction(n => document.querySelector('#filename').textContent === n, name);
    await wait('Ready');
  }
  await page.goto(server.resolvedUrls.local[0] + '?demo=hello&jit=1');
  await wait('Ready');
  await load('triangle.exe', triangle());
  await page.click('#run');
  await wait('Sleeping');
  assert.equal(await page.textContent('#display-tag'), 'WebGL2');
  assert.deepEqual(await page.locator('canvas').evaluate(c => {
    const pixel = (x, y) => [...c.getContext('2d').getImageData(x, y, 1, 1).data];
    return [c.width, c.height, pixel(50, 50), pixel(300, 200)];
  }), [320, 240, [255,0,0,255], [0,34,68,255]]);
  await wait('Exited (0)');
  console.log('D3D9 PE32 triangle and background pixels passed in WebGL2.');
  await load('msaa.exe', triangle(true));
  await page.click('#run');
  await wait('Sleeping');
  const edges = await page.locator('canvas').evaluate(c => {
    const {data} = c.getContext('2d').getImageData(0,0,c.width,c.height);
    let mixed = 0;
    for (let i = 0; i < data.length; i += 4) if (data[i] > 0 && data[i] < 255) mixed++;
    return mixed;
  });
  assert.ok(edges > 100 && edges < 2000, 'unexpected MSAA edge count ' + edges);
  await wait('Exited (0)');
  console.log('D3D9Ex 4x MSAA triangle resolved with', edges, 'partially covered pixels.');
  await load('shader.exe', shaders());
  await page.click('#run');
  await wait('Sleeping');
  assert.deepEqual(await page.locator('canvas').evaluate(c => {
    const pixel = x => [...c.getContext('2d').getImageData(x, 180, 1, 1).data];
    return [pixel(40),pixel(200)];
  }), [[0,0,0,255],[0,255,0,255]]);
  await wait('Exited (0)');
  console.log('Guest VS 2.0 position and PS 2.0 color passed in WebGL2.');
  // Observe the actual samples sent to the Web Audio destination.
  await page.evaluate(() => {
    const connect = AudioNode.prototype.connect;
    AudioNode.prototype.connect = function (target, ...args) {
      if (this instanceof StereoPannerNode && target instanceof AudioDestinationNode) {
        const analyser = this.context.createAnalyser();
        connect.call(this, analyser);
        window.level = () => {
          const samples = new Float32Array(analyser.fftSize);
          analyser.getFloatTimeDomainData(samples);
          return Math.max(...samples.map(Math.abs));
        };
      }
      return connect.call(this, target, ...args);
    };
  });
  await load('midi.exe', midiOutput());
  await page.click('#run');
  await page.waitForFunction(() => window.level?.() > 0.001);
  await page.waitForFunction(() => window.level() < 0.00001 &&
    document.querySelector('#status').textContent === 'Sleeping');
  await wait('Exited (0)');
  console.log('WinMM isolated MIDI note produced nonzero Web Audio samples, then silence.');
  const requests = [];
  page.on('request', req => { if (req.url() === liveURL) requests.push(req); });
  async function allow(site) {
    await page.click('#current');
    await page.fill('#internet-origin',site);
    await page.press('#internet-origin','Enter');
    await page.keyboard.press('Escape');
  }
  await load('offline.exe', downloader());
  await page.click('#run');
  await wait('Exited (12029)');
  await load('denied.exe', downloader());
  await allow('https://example.org');
  await page.click('#run');
  await wait('Exited (5)');
  assert.equal(requests.length, 0);
  console.log('WinINet offline and origin denial passed without requests.');
  // Playwright serves the failure fixtures locally. The optional live GET
  // below uses a different origin and no interception.
  const fixture = 'https://wininet.example.org';
  const seen = [];
  await page.route(fixture + '/**', async route => {
    const path = new URL(route.request().url()).pathname;
    seen.push(path);
    const headers = { 'Access-Control-Allow-Origin': '*' };
    if (path === '/redirect')
      return route.fulfill({ status: 302, headers: { ...headers, Location: fixture + '/unexpected' } });
    if (path === '/large')
      return route.fulfill({ headers, body: Buffer.alloc(8 * 1024 * 1024 + 1) });
    return route.abort();
  });
  for (const [path, error] of [['redirect',12029], ['large',8]]) {
    await load(path + '.exe', downloader(fixture + '/' + path));
    await allow(fixture);
    await page.click('#run');
    await wait('Exited (' + error + ')');
  }
  assert.deepEqual(seen, ['/redirect','/large']);
  await page.unroute(fixture + '/**');
  console.log('WinINet rejected a redirect and an oversized response in local fixtures.');
  if (process.argv.includes('--live')) {
    await load('internet.exe', downloader());
    assert.equal(await page.inputValue('#internet-origin'), '');
    await allow(new URL(liveURL).origin);
    await page.click('#run');
    await wait('Exited (0)');
    assert.equal(requests.length, 1);
    const received = await requests[0].response();
    assert.ok(received, requests[0].failure()?.errorText);
    assert.equal(received.status(), 200);
    const expected = await received.text();
    assert.equal(JSON.parse(expected).name, 'is-number');
    const headers = await requests[0].allHeaders();
    for (const key of ['referer','authorization','cookie']) assert.equal(headers[key], undefined);
    const output = (await page.locator('#log .stdout span').allTextContents()).join('');
    assert.equal(output, expected);
    await page.click('#reset');
    await wait('Ready');
    assert.equal(await page.inputValue('#internet-origin'), '');
    console.log('Live WinINet GET', received.status(), Buffer.byteLength(expected), 'matching bytes via PE32.');
  }
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  server.httpServer.close();
}
