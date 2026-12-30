// Reuse hello.exe's section layout to build deterministic PE32 fixtures.
// The generated program is only intended for the Stratum32 guest.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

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

export { bytes, data, mem, store, program };
