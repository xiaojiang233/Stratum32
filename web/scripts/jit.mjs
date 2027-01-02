// Execute the real browser bindings under Node/V8. Patch an in-memory copy of
// the repository's tiny PE so the loader, page table and thunk path stay live.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Emulator, initSync } from '../src/pkg/stratum32_wasm.js';

const read = path => readFileSync(new URL(path, import.meta.url));
const core = initSync({ module: read('../src/pkg/stratum32_wasm_bg.wasm') });
const hello = read('../public/hello.exe');
const entry = 0x401000;

function machine(code, backend, writable = false, protect = false) {
  const pe = Buffer.from(hello);
  assert.ok(code.length <= 512);
  pe.set(code, 0x400);
  if (protect) {
    pe.writeUInt32LE(0x2100, 0x654); // replace GetStdHandle in the import name table
    pe.write('VirtualProtect\0', 0x702, 'ascii');
  }
  if (writable) {
    const headers = pe.readUInt32LE(0x3c);
    const text = headers + 24 + pe.readUInt16LE(headers + 20);
    pe[text + 39] |= 0x80;
  }
  const vm = new Emulator(pe, 'C:\\jit.exe', '', false);
  vm.set_cpu_backend(backend);
  return vm;
}

function state(vm) {
  return { regs: [...vm.registers()], steps: vm.steps, exit: vm.exit_code };
}

function compare(code, budgets, { writable = false, failures = 0, memory = false, links = false, minAccesses = 0, minX87 = 0, minRetired = 0, maxStaged = Infinity, cooldown = false } = {}) {
  const ref = machine(code, 'interpreter', writable);
  const jit = machine(code, 'jit', writable);
  try {
    for (const n of budgets) {
      if (n === 'step') {
        ref.step();
        jit.step();
      } else {
        const before = jit.steps;
        ref.run_slice(n);
        jit.run_slice(n);
        assert.ok(jit.steps - before <= n);
      }
      assert.deepEqual(state(jit), state(ref), 'budget ' + n + ' code ' + Buffer.from(code).toString('hex'));
    }
    const [compiled, retired, errors, accesses, edges, , , staged, cooldowns, fp] = jit.jit_stats();
    assert.equal(errors, failures);
    assert.ok(staged <= maxStaged, 'excess JIT staging: ' + staged);
    if (cooldown) assert.ok(cooldowns > 0, 'expected repeated short exits to cool down');
    assert.ok(retired >= minRetired, 'JIT retired only ' + retired + ' of ' + jit.steps);
    if (!failures) assert.ok(compiled && retired, 'did not execute generated Wasm');
    if (memory) assert.ok(accesses > 0, 'no compiled memory operations');
    if (minX87) assert.ok(fp >= minX87, "insufficient compiled x87 instructions");
    assert.ok(accesses >= minAccesses, 'only ' + accesses + ' compiled accesses, expected >= ' + minAccesses);
    if (links) assert.ok(edges > 0, 'no direct transfers between distinct Wasm blocks');
    return state(jit);
  } finally {
    ref.free();
    jit.free();
  }
}

const loop = (body, branch = 0xeb) => [...body, branch, 254 - body.length];
const le32 = n => [n & 255, (n >>> 8) & 255, (n >>> 16) & 255, n >>> 24];
const count64 = [0xb9, 64, 0, 0, 0];
const counted = [...count64, 0x40, 0x49, 0x75, 0xfc]; // inc eax / dec ecx / jne -4
const exit = [0x50, 0xff, 0x15, 0x60, 0x20, 0x40, 0]; // ExitProcess(eax)

// INC + store in A, load + XOR in B. The skipped INT3 prevents treating
// A and B as consecutive instructions. Each lap has six instructions.
const linked = loop([0x40, 0x89, 0x44, 0x24, 0xfc, 0xeb, 1, 0xcc, 0x8b, 0x5c, 0x24, 0xfc, 0x31, 0xda]);
// Rotate over 256 DWORDs via [esp + ecx*4 - 2048] instead of one fixed slot.
const indexed = loop([0x40, 0x41, 0x81, 0xe1, ...le32(255), 0x89, 0x84, 0x8c, ...le32(-2048),
  0x03, 0x94, 0x8c, ...le32(-2048)]);

// The default is the original 64 KiB working set, visited sequentially
// or one DWORD per page. Also exercise many more than 32 dirty slots.
const scan = (increment, bytes = 65536) => loop([0x40, 0x81, 0xc1, ...le32(increment),
  0x81, 0xe1, ...le32(bytes / 4 - 1),
  0x89, 0x84, 0x8c, ...le32(-bytes), 0x03, 0x94, 0x8c, ...le32(-bytes)]);

// Write this page, read the preceding one. Different addresses require
// independent permission and range checks, even for consecutive operations.
const splitStride = loop([0x40, 0x81, 0xc1, ...le32(4096), 0x81, 0xe1, ...le32(63 * 4096),
  0x89, 0x84, 0x0c, ...le32(-262144), 0x03, 0x94, 0x0c, ...le32(-262144 - 4096)]);

function memoryAndLinks() {
  const cuts = [4096, 0, 1, 'step', 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 4095];
  compare(linked, cuts, { memory: true, links: true });
  compare(indexed, cuts, { memory: true });
  compare(scan(1), [131072, ...cuts], { memory: true });
  compare(scan(1024), [4096, 16384, 65536, ...cuts], { minAccesses: 25000 });
  compare(splitStride, [65536, ...cuts], { minAccesses: 20000 });
  compare(scan(1024, 512 * 1024), [8192, 16384, 65536, ...cuts], { minAccesses: 25000 });
  // Conditional backedge eventually falls through to an IAT thunk.
  const counting = loop([0x40, 0xeb, 1, 0xcc, 0x49], 0x75);
  assert.equal(compare([0xb9, ...le32(512), ...counting, ...exit],
    [1024, 1024, 1, 2, 20], { links: true }).exit, 512);

  // Compare 0x7ffffffd..0x80000000 against 0x7ffffffe. This covers both
  // outcomes of all 16 conditions, including signed overflow on subtraction.
  for (let cc = 0; cc < 16; ++cc) {
    const fork = [0x42, 0x89, 0xd0, 0x83, 0xe0, 3, 5, ...le32(0x7ffffffd), 0x3d, ...le32(0x7ffffffe),
      0x70 + cc, 3, 0x43, 0xeb, 0xeb, 0x41, 0xeb, 0xe8];
    const { regs } = compare(fork, cuts, { links: true });
    assert.ok(regs[1] && regs[3], 'one-sided Jcc test ' + cc);
  }

  // PUSH/POP and ordinary memory ops must see the same stack bytes.
  compare(loop([0x40, 0x50, 0x8b, 0x1c, 0x24, 0xff, 4, 0x24, 0x5a]), cuts, { memory: true });
  // Aliasing byte, word, unaligned DWORD, MOVZX/MOVSX and destination
  // register also used as the address. Check both values and preserved bits.
  const widths = loop([0x8d, 0x7c, 0x24, 0xe1, 0xb8, ...le32(0x11223344), 0x89, 7,
    0x66, 0xc7, 0x47, 1, 0xfe, 0x80, 0xc6, 0x47, 3, 0x7f, 0x0f, 0xbf, 0x5f, 1,
    0x0f, 0xb6, 0x4f, 1, 0x0f, 0xbe, 0x57, 2, 0x0f, 0xb7, 0x77, 1,
    0x8a, 0x47, 3, 0x66, 0x8b, 0x47, 2, 0x8b, 0x3f]);
  const values = compare(widths, [13 * 128, 10, 3], { memory: true }).regs;
  assert.deepEqual(values.slice(0, 4), [0x11227f80, 254, 0xffffff80, 0xffff80fe]);
  assert.deepEqual(values.slice(6, 8), [0x80fe, 0x7f80fe44]);
  assert.equal(compare(loop([0x64, 0xa1, 0x30, 0, 0, 0]), cuts, { memory: true }).regs[0], 0x11000);

  // Exercise RMW flags, preserved CF on INC/DEC, sign-extended immediates,
  // CMP/TEST without writes and reads after stores through a second address.
  for (const op of [[0xff, 7], [0xff, 0x0f], [1, 7], [0x83, 0x2f, 0xff],
                    [0x83, 0x3f, 0xff], [0x85, 7], [0x31, 7], [0x03, 7]]) {
    compare(loop([0x8d, 0x7c, 0x24, 0xe0, 0xb8, ...le32(0x80000001),
      0xc7, 7, ...le32(0x7fffffff), 0x39, 7, ...op, 0x8b, 0x5c, 0x24, 0xe0]), cuts, { memory: true });
  }
  // The streaming store and fence fall back to SSE execution. A compiled
  // load must see the new value even across single-step budget boundaries.
  const loads = loop([0x8b, 0x1f, 0x03, 0xd3, 0x49], 0x75); // mov ebx,[edi] / add edx,ebx / dec ecx / jnz
  const streaming = loop([
    0x40, 0x66, 0x0f, 0x6e, 0xc0, // inc eax / movd xmm0,eax
    0x0f, 0x2b, 0x07, 0x0f, 0xae, 0xf8, // movntps [edi],xmm0 / sfence
    ...count64, ...loads,
  ]);
  const streamed = compare([0xbf, ...le32(0x3f00e00), ...streaming],
    [1 + 5 + 64 * 4 + 1, 2, 'step', 1, 1 + 64 * 4], { memory: true }).regs;
  assert.equal(streamed[3], streamed[0]);
  // Force an unaligned read and write across two valid pages, then keep
  // running in the following page. EDI changes inside a single long slice.
  const walk = loop([0x40, 0x89, 7, 0x8b, 0x1f, 0x83, 0xc7, 3]);
  compare([0xbf, ...le32(0x3f00e00), ...walk], [2501, 17], { memory: true });

  // Read the first and last pages through Interpreter.step after all stores.
  const first = 0x3f10000;
  const inner = loop([0x40, 0x89, 7, 0x8b, 0x17, 1, 0xd3, 0x49], 0x75);
  const outer = loop([0xb9, ...le32(128), ...inner, 0x81, 0xc7, ...le32(4096), 0x4e], 0x75);
  const walkPages = [0xbf, ...le32(first), 0xbe, ...le32(7), ...outer,
    0x8b, 0x15, ...le32(first), 0x8b, 0x35, ...le32(first + 6 * 4096)];
  const pages = compare(walkPages, [2 + 7 * (4 + 128 * 6), 'step', 'step'], { memory: true });
  assert.equal(pages.regs[2], 128);
  assert.equal(pages.regs[6], 896);

  // Change the destination of a hot byte store to the INC opcode in its
  // linked successor. That very iteration must observe DEC instead.
  const patch = loop([0xc6, 7, 0x48, 0xeb, 1, 0xcc, 0x40, 0x49], 0x75);
  const changed = compare([0xbf, ...le32(0x3f01000), 0xb9, ...le32(256), ...patch,
    0xbf, ...le32(entry + 16), 0xeb, 256 - patch.length - 7], [1282, 5],
    { writable: true, memory: true, links: true });
  assert.equal(changed.regs[0], 255);

  // The failing instruction is itself hot, after a committed store and INC.
  // Comparing to single steps catches stale EIP, flags or lost step counts.
  const rmw = loop([0x40, 0x89, 0x44, 0x24, 0xe0, 1, 7, 0x49], 0x75);
  const data = 0x3f01000;
  const hot = [0xbf, ...le32(data), 0xb9, ...le32(256), ...rmw];
  const back = entry + 10;
  for (const [target, reason] of [
    [0x401000, /access violation.*required 0x2/], // RX
    [0x3effffe, /access violation.*required 0x1/], // guard
    [0x3ffffff, /out of bounds/],
    [0xffffffff, /out of bounds/],
    [data, /access violation.*required 0x2/], // VirtualProtect(data, PAGE_READONLY)
  ]) {
    const protect = target === data;
    const tail = protect
      ? [0x6a, 0, 0x54, 0x6a, 2, 0x68, ...le32(4096), 0x68, ...le32(data),
          0x68, ...le32(back), 0xff, 0x25, 0x64, 0x20, 0x40, 0]
      : [0xbf, ...le32(target), 0xeb, 256 - rmw.length - 7];
    const code = [...hot, ...tail];
    const ref = machine(code, 'interpreter', false, protect);
    const jit = machine(code, 'jit', false, protect);
    try {
      for (let i = 0; i < 1282 + (protect ? 8 : 2) + 2; ++i) ref.step();
      assert.throws(() => ref.step(), reason);
      assert.throws(() => jit.run_slice(2000), reason);
      assert.deepEqual(state(jit), state(ref));
      assert.equal(jit.registers()[8], back + 5);
      assert.ok(jit.jit_stats()[3] > 0);
      assert.equal(jit.jit_stats()[2], 0);
    } finally {
      ref.free();
      jit.free();
    }
  }
}

function sparsePages() {
  const base = 0x3f10000;
  // Increment one DWORD per page. Accumulate the previous round's stores
  // across many short calls, then read all 64 pages outside generated code.
  const stride = loop([0x81, 0xc1, ...le32(4096), 0x81, 0xe1, ...le32(63 * 4096),
    0xff, 0x81, ...le32(base), 0x03, 0x91, ...le32(base)]);
  const laps = 512;
  const vm = machine(stride, 'jit');
  const ref = machine(stride, 'interpreter');
  try {
    for (let batch = 0; batch < 32; batch++) {
      for (const m of [vm, ref]) m.run_slice(5 * 64 * laps / 32);
      assert.deepEqual(state(vm), state(ref));
    }
    assert.equal(vm.registers()[2], 64 * laps * (laps + 1) / 2);
    assert.ok(vm.jit_stats()[3] > 60000);
    assert.equal(vm.jit_stats()[2], 0);
    for (let page = 0; page < 64; page++) {
      // A single-stepped lap must see the committed contents of every slot.
      const before = vm.registers()[2];
      for (let n = 0; n < 5; n++) vm.step();
      assert.equal(vm.registers()[2] - before, laps + 1);
    }
  } finally {
    vm.free();
    ref.free();
  }

  // Two full sweeps force eviction of dense pages in the bounded scratch.
  compare(scan(1, 256 * 1024), [6 * 65536, 6 * 65536, 'step'], { minAccesses: 250000 });

  // Full-page promotion after a DWORD straddles two 64-byte lines.
  // Keep the first dirty line and the neighboring DWORD disjoint.
  const cross = loop([0xff, 7, 0xff, 0x47, 63, 0x03, 7, 0x03, 0x5f, 63]);
  const promoted = compare([0xbf, ...le32(base), ...cross], [2049, 2, 3, 4096], { minAccesses: 4000 });
  assert.equal(promoted.regs[0], promoted.regs[3]);

  // Two independent working sets, like a matrix and its stack temporaries.
  // The first pair may cross a tile boundary or genuinely need a full page.
  // In neither case should the second pair get promoted to an entire page.
  for (const [offsets, bound] of [
    [[0x400, 0x4cc0, 0x3c0, 0x4d00], 1024],
    [[0x3c0, 0x4cc0, 0x380, 0x4d00, 0x400], 1024],
    [[0x400, 0x4cc0, 0x900, 0x4d00], 4096 + 512],
    [[0, 0x4fc0, 64, 0x4f80], 1024],
  ]) {
    const addresses = offsets.map(n => base + n);
    const body = addresses.flatMap(p => [0xff, 5, ...le32(p), 0x03, 5, ...le32(p)]);
    const code = loop(body);
    const jit = machine(code, 'jit'), ref = machine(code, 'interpreter');
    try {
      for (let k = 0; k < 48; k++) {
        for (const m of [jit, ref]) m.run_slice((2 * addresses.length + 1) * 64);
        assert.deepEqual(state(jit), state(ref));
      }
      const [, retired, errors, , , calls, , bytes] = jit.jit_stats();
      assert.equal(errors, 0);
      assert.ok(retired > jit.steps * 0.95 && calls >= 48);
      assert.ok(bytes <= calls * bound, 'excess tile staging: ' + bytes + ' for ' + calls + ' calls');
    } finally {
      jit.free();
      ref.free();
    }
  }

  // These RW pages share the same low eight page-number bits. A tag
  // collision must never alias the two counters, even during cooldown.
  const a = base + 0x700, b = 0x10700;
  const flip = loop([0x46, 0xff, 7, 0x81, 0xf7, ...le32(a ^ b), 0x49], 0x75);
  const alias = compare([0xbf, ...le32(a), 0xc7, 7, ...le32(1), 0xc7, 5, ...le32(b), ...le32(21),
    0xb9, ...le32(8192), ...flip, 0xa1, ...le32(a), 0x8b, 0x1d, ...le32(b)],
    [4 + 5 * 8192, 'step', 'step']);
  assert.equal(alias.regs[0], 4097);
  assert.equal(alias.regs[3], 4117);

  // A cached REP can complete two iterations before an out-of-bounds
  // destination. Check the fault against individual reference steps.
  const rep = [0xbf, ...le32(0x4000000 - 8), 0xb9, ...le32(4), 0x40, 0xf3, 0xab];
  const j = machine(rep, 'jit'), r = machine(rep, 'interpreter');
  try {
    for (let i = 0; i < 5; i++) r.step();
    assert.throws(() => r.step(), /out of bounds/);
    assert.throws(() => j.run_slice(16), /out of bounds/);
    assert.deepEqual(state(j), state(r));
  } finally {
    j.free();
    r.free();
  }
}

function narrowMemory() {
  // Check the sign/carry/overflow bits at each width, and preservation of
  // upper register bits. The final JMP leaves flags available to compare.
  for (const operand of [[0x00, 7], [0x28, 7], [0x02, 7], [0x3a, 7], [0xfe, 7], [0xfe, 15],
    [0x66, 1, 7], [0x66, 0x83, 0x2f, 0xff], [0x66, 3, 7], [0x66, 0x85, 7],
    [0x66, 0xff, 7], [0x66, 0xff, 15]]) {
    for (const value of [0x7fff7f7f, 0xffff7fff, 0xffffffff, 0x80008000]) {
      const code = loop([0x8d, 0x7c, 0x24, 0xe0, 0xb8, ...le32(0xabcd0001),
        0xc7, 7, ...le32(value), ...operand, 0x8b, 0x1f, 0x0f, 0xbe, 0xd3, 0x0f, 0xb7, 0xcb]);
      compare(code, [8 * 96, 4, 4], { minAccesses: 128 });
    }
  }
  // Non-REP LODS / STOS, both DF values, multiple lines per page.
  for (const [width, pair] of [[1, [0xac, 0xaa]], [2, [0x66, 0xad, 0x66, 0xab]], [4, [0xad, 0xab]]]) {
    for (const backward of [false, true]) {
      const src = 0x3f10000, dst = src + 8192, off = backward ? 4096 - width : 0;
      const copy = [0xbf, ...le32(src), 0xb8, ...le32(0x89abcdef), 0xb9, ...le32(1024), 0xf3, 0xab,
        0xbe, ...le32(src + off), 0xbf, ...le32(dst + off), 0xb9, ...le32(4096 / width),
        backward ? 0xfd : 0xfc, ...loop([...pair, 0x49], 0x75), 0x8b, 0x1d, ...le32(dst + 4092)];
      const copied = compare(copy, [1031, 511, 4 * 4096 / width - 511, 'step'], { minAccesses: 1800 });
      assert.equal(copied.regs[3], 0x89abcdef);
    }
  }
}

function distinctGuards() {
  // Don't reuse a previous store's checked offset across different SIB
  // scales or segments. The two untouched locations contain zero.
  const base = 0x3f10000;
  const code = [0xbf, ...le32(base), 0xb9, ...le32(4),
    ...loop([0x40, 0x89, 4, 0x0f, 0x8b, 0x1c, 0x4f, 0x89, 7, 0x64, 0x8b, 0x17])];
  const snapshot = compare(code, [4096], { minAccesses: 2048 });
  assert.deepEqual(snapshot.regs.slice(2, 4), [0, 0]);

  // A valid byte store on the last byte must not authorize a DWORD read.
  // STOSD must fault before advancing EDI. Run a hot loop at a new address.
  for (const [body, beforeFault] of [
    [[0xc6, 7, 0x77, 0x8b, 7], 1],
    [[0xab, 0x83, 0xef, 4], 0],
  ]) {
    const inner = loop([...body, 0x49], 0x75);
    const program = [0xbf, ...le32(base), 0xb9, ...le32(256), ...inner,
      0xbf, ...le32(0x3ffffff), 0xeb, 256 - inner.length - 7];
    const ref = machine(program, 'interpreter'), jit = machine(program, 'jit');
    try {
      for (let i = 0; i < 2 + 256 * 4 + 2 + beforeFault; i++) ref.step();
      assert.throws(() => ref.step(), /out of bounds/);
      assert.throws(() => jit.run_slice(4096), /out of bounds/);
      assert.deepEqual(state(jit), state(ref));
      assert.equal(jit.registers()[7], 0x3ffffff);
      assert.ok(jit.jit_stats()[3] > 200);
      assert.equal(jit.jit_stats()[2], 0);
    } finally {
      ref.free();
      jit.free();
    }
  }
}

// The last iteration writes two bytes past the end of guest memory.
// The preceding store must commit and neither in-range byte may be
// modified by the failed store. One bulk slice spans the fault and SEH.
function linkedFault() {
  const end = 0x4000000;
  const body = loop([0x40, 0x89, 0x44, 0x24, 0x80, 0xeb, 1, 0xcc, 0x89, 7, 0x83, 0xc7, 4]);
  const code = [0xbc, ...le32(end - 8192), // Keep registration clear of the stores.
    0x68, ...le32(entry + 128), 0x6a, 0xff, 0x64, 0x89, 0x25, ...le32(0),
    0x66, 0xc7, 5, ...le32(end - 2), 0x22, 0x11, 0xbf, ...le32(end - 2 - 128 * 4), ...body];
  while (code.length < 128) code.push(0x90);
  code.push(0x8b, 0x44, 0x24, 0x0c, 0xc7, 0x80, ...le32(184), ...le32(entry + 160),
    0x31, 0xc0, 0xc3); // CONTEXT.Eip = landing
  while (code.length < 160) code.push(0x90);
  code.push(0x0f, 0xb7, 0x1d, ...le32(end - 2), 0x8b, 0x74, 0x24, 0x80, 0xeb, 0xfe);
  const ref = machine(code, 'interpreter');
  const jit = machine(code, 'jit');
  try {
    const beforeFault = 6 + 128 * 6 + 3;
    ref.run_slice(beforeFault);
    ref.run_slice(2);
    // Fault handling inside one slice must charge the same prefix as
    // ending the first slice immediately before the fault.
    for (const name of ['interpreter', 'block', 'jit']) {
      const unsplit = machine(code, name);
      try {
        unsplit.run_slice(beforeFault + 2);
        assert.deepEqual(state(unsplit), state(ref), name + ' SEH accounting');
      } finally {
        unsplit.free();
      }
    }
    ref.run_slice(5);
    jit.run_slice(beforeFault + 7);
    assert.deepEqual(state(jit), state(ref));
    assert.equal(jit.registers()[3], 0x1122);
    assert.equal(jit.registers()[6], 129);
    assert.equal(jit.registers()[8], entry + 171);
    const [, , failures, accesses, edges] = jit.jit_stats();
    assert.equal(failures, 0);
    assert.ok(accesses && edges);
  } finally {
    ref.free();
    jit.free();
  }
}

// Materialize both ST values and the status word in guest GPRs. The
// ordinary register snapshot alone would not detect a stale x87 stack.
function floatingPoint() {
  const data = 0x3f10000;
  const prefix = [0xbf, ...le32(data), 0xc7, 7, ...le32(0x3fc00000), // 1.5f
    0xc7, 0x47, 4, ...le32(0x40000000), 0xc7, 0x47, 8, ...le32(-3),
    0xc7, 0x47, 12, ...le32(-1)];
  const cuts = [4096, 0, 1, 3, 2, 'step', 11, 8, 7, 5, 32, 4096];
  for (const op of [0x47, 0x4f, 0x67, 0x77]) { // + * - /
    compare([...prefix, ...loop([
      0xd9, 7, 0xd8, op, 4, 0xdd, 0x5f, 16, // FLD, arithmetic, FSTP m64
      0xdd, 0x47, 16, 0xd9, 0x57, 24, 0xd9, 0x5f, 28, // FLD m64, FST, FSTP
      0x8b, 0x5f, 16, 0x8b, 0x57, 20, 0x8b, 0x77, 24, 0x8b, 0x6f, 28, 0xdf, 0xe0,
    ])], cuts, { minX87: 2000 });
  }
  // Signed integers, FLD ST(i), FST ST(i), arithmetic with and without
  // pop. Save the value of ST(0) and observe TOP at nonzero depth.
  for (const op of [0xc1, 0xc9, 0xe9, 0xf9]) {
    compare([...prefix, ...loop([
      0xdb, 0x47, 8, 0xdf, 0x6f, 8, 0xd9, 0xc1, 0xdd, 0xd1, 0xdd, 0xd8,
      0xd8, 0xc1, 0xde, op, 0xdf, 0xe0, 0xd9, 0x5f, 16, 0x8b, 0x57, 16,
    ])], cuts, { minX87: 2000 });
  }
  for (const [bits, expected] of [[0x3f800000, 0x4000], [0x40000000, 0x100],
      [0, 0], [0x7fc00000, 0x4500]]) {
    const r = compare([0xbf, ...le32(data), 0xc7, 7, ...le32(bits), ...loop([
      0xd9, 0xee, 0xdd, 0xd8, 0xd9, 0xe8, 0xd8, 0x17, 0xdf, 0xe0, 0x89, 0xc3,
      0xd8, 0x1f, 0xdf, 0xe0,
    ])], [2 + 9 * 512], { minX87: 2000 });
    assert.equal(r.regs[0] & 0x7fff, expected);
    assert.equal(r.regs[3] & 0x7fff, expected | 0x3800);
  }

  // FCOMPP and FUCOMPP set the status word and pop both entries, even
  // for unordered inputs. Test the condition through AH immediately.
  for (const operation of [[0xda, 0xe9], [0xde, 0xd9]]) {
    for (const [bits, condition] of [[0x7fc00000, 0x4500], [0x3f800000, 0x4000], [0, 0x100]]) {
      const r = compare([0xbf, ...le32(data), 0xc7, 7, ...le32(bits),
        ...loop([0xd9, 0xe8, 0xd9, 7, ...operation, 0xdf, 0xe0, 0xf6, 0xc4, 4, 0x0f, 0x95, 0xc3])],
        [2 + 7 * 1024, 1, 1, 1, 4], { minX87: 3500 });
      assert.equal(r.regs[0] & 0x7fff, condition);
      assert.equal(r.regs[3] & 0xff, +(condition === 0x4500));
    }
  }

  // Each lap rotates TOP. FFREE must clear the tag without popping.
  compare([...prefix, ...loop([
    0xd9, 0xe8, 0xd9, 7, 0xd9, 0xc9, 0xdd, 0xc1, // FLD1, FLD, FXCH, FFREE ST(1)
    0xd9, 0xe0, 0xd9, 0x57, 24, 0xd9, 0xe1, 0xd9, 0xfa, // FCHS, FST, FABS, FSQRT
    0xdc, 0x5f, 8, 0xdf, 0xe0, 0x8b, 0x57, 24, // FCOMP m64, FNSTSW AX
  ])], cuts, { minX87: 3000 });

  // Re-enter a compiled loop with its stack precondition violated or a
  // previously valid 64-bit store redirected across the end of memory.
  for (const [body, change, extra, reason] of [
    [[0xd9, 0xe8, 0xdd, 0xd8], Array(8).fill([0xd9, 0xe8]).flat(), 0, /x87 stack overflow/],
    [[0xdd, 0xd8, 0xd9, 0xe8], [0xdd, 0xd8], 0, /empty x87/],
    [[0xd9, 0xe8, 0xdd, 0x1f], [0xbf, ...le32(0x3fffffc)], 1, /out of bounds/],
  ]) {
    const init = body[0] === 0xdd ? [0xd9, 0xe8] : [];
    const inner = loop([...body, 0x49], 0x75);
    const code = [0xbf, ...le32(data), ...init, ...count64, ...inner,
      ...change, 0xeb, 256 - inner.length - change.length - 2];
    const ref = machine(code, 'interpreter'), jit = machine(code, 'jit');
    try {
      const prefixSteps = 2 + Number(init.length > 0) + 4 * 64 + (change.length === 16 ? 8 : 1) + 1 + extra;
      for (let i = 0; i < prefixSteps; ++i) ref.step();
      assert.throws(() => ref.step(), reason);
      assert.throws(() => jit.run_slice(4096), reason);
      assert.deepEqual(state(jit), state(ref));
      assert.ok(jit.jit_stats()[9] > 0);
      assert.equal(jit.jit_stats()[2], 0);
    } finally {
      ref.free();
      jit.free();
    }
  }
}

// Repeatedly scan a table larger than the private scratch memory. Keep
// the branch cold during the first pass so its other side is decoded late.
const move = [0xd9, 0xe8, 0xd8, 7, 0xd9, 0x1f, 0xd9, 0xe8, 0xd8, 0x47, 8, 0xd9, 0x5f, 8];
const mixed = [0xff, 0x47, 16, 0xf6, 0x47, 16, 1, 0x75, move.length, ...move, 3, 0x17];
function records(stride, body = [0xff, 7, 3, 0x17]) {
  const base = 0x3f10000, end = base + 0x80000;
  return loop([0xbf, ...le32(stride < 0 ? end + stride : base),
    ...loop([...body, 0x81, 0xc7, ...le32(stride), 0x81, 0xff,
      ...le32(stride < 0 ? base : end)], stride < 0 ? 0x73 : 0x72)]);
}

// XCHG ends each compiled scan. The next scan refills the same pages.
const burst = (pages, stride) => loop([0x92, 0xbf, ...le32(0x3f10000),
  ...loop([0xff, 7, 3, 0x17, 0x81, 0xc7, ...le32(stride),
    0x81, 0xff, ...le32(0x3f10000 + pages * 4096)], 0x72)]);
const shortScan = burst(12, 1024);

function scanRegression() {
  compare(burst(4, 256), Array(16).fill(16384), { memory: true, minRetired: 240000 });
  compare(shortScan, Array(16).fill(16384), {
    memory: true, cooldown: true, maxStaged: 4 * 1024 * 1024,
  });
  for (const [stride, body] of [[64], [256], [-256], [1476], [256, mixed]]) {
    const code = records(stride, body);
    const jit = machine(code, 'jit'), ref = machine(code, 'interpreter');
    try {
      for (let i = 0; i < 16; i++) {
        ref.run_slice(16384);
        jit.run_slice(16384);
        assert.deepEqual(state(jit), state(ref));
      }
      const [, retired, errors, , , calls, , bytes, , fp] = jit.jit_stats();
      assert.equal(errors, 0);
      assert.ok(calls > 0 && bytes < 128 * 1024 * 1024, 'excess staging for stride ' + stride);
      if (Math.abs(stride) <= 256) assert.ok(retired > 0.75 * jit.steps, 'low coverage for stride ' + stride);
      if (stride === 1476) assert.ok(bytes < 20 * 1024 * 1024, 'sparse scan failed to cool down');
      if (body) assert.ok(fp > 5000, 'missing late-decoded x87 branch');
    } finally {
      ref.free();
      jit.free();
    }
  }

  // Two dense pages predict the next ones. An out-of-bounds write must still
  // fault on the first invalid access, keeping all earlier increments.
  const base = 0x3ffd000;
  const code = [0xbf, ...le32(base), ...loop([0xff, 7, 0x83, 0xc7, 64])];
  const jit = machine(code, 'jit'), ref = machine(code, 'interpreter');
  try {
    for (let i = 0; i < 1 + 3 * 64 * 3; i++) ref.step();
    assert.throws(() => ref.step(), /out of bounds/);
    assert.throws(() => jit.run_slice(4096), /out of bounds/);
    assert.deepEqual(state(jit), state(ref));
    assert.ok(jit.jit_stats()[3] > 100);
  } finally {
    ref.free();
    jit.free();
  }
}

function counterBranches() {
  // Keep upper EAX and CF live through XLAT. Split the slice before and
  // after each conditional branch, including ECX=0 wrapping to 0xffffffff.
  for (const [opcode, zero] of [[0xe0, false], [0xe1, true], [0xe2, true]]) {
    const code = [0x8d, 0x5c, 0x24, 0xc0, 0xc6, 0x03, 0x00, 0xb8, ...le32(0x88776600),
      0xb9, ...le32(500), 0xf9, 0xd7,
      0x39, zero ? 0xc0 : 0xcb, 0xf9, opcode, 0xfa, 0xe3, 1, 0xcc, 0xf8, 0xeb, 0xfd];
    const result = compare(code, [0, 2, 202, 1, 'step', 3, 1700, 1, 107, 5], {minAccesses: 250});
    assert.equal(result.regs[0], 0x88776600);
    assert.equal(result.regs[1], 0);
    assert.equal(result.regs[9] & 1, 0);
  }
  compare([0x31, 0xc9, 0xe2, 0xfe], [1, 1, 509, 1, 13]);
  compare([0x31, 0xc9, 0xe3, 0xfe], [2, 103, 1, 255]);
  // Walk EBX down through a mapped stack page until XLAT faults. The
  // failing lookup must leave EAX and the last completed LOOP intact.
  const code = [0x8d, 0x9c, 0x24, ...le32(-512), 0x31, 0xc0, 0xb9, ...le32(100000),
    0x81, 0xeb, ...le32(1024), 0xd7, 0xe2, 0xf7];
  const ref = machine(code, 'interpreter'), jit = machine(code, 'jit');
  try {
    assert.throws(() => { for (let n=0; n<300000; ++n) ref.step(); }, /access violation/);
    assert.throws(() => jit.run_slice(300000), /access violation/);
    assert.deepEqual(state(jit), state(ref));
    assert.equal(jit.registers()[8], entry + code.length - 3);
    assert.ok(jit.jit_stats()[3] > 0);
  } finally {
    ref.free();
    jit.free();
  }
}

// The slow path must account for a complete prefix even during a profiling
// pause, then discover a new, profitable region without overlapping caches.
function phaseChange() {
  const cold = [0xb9, ...le32(180000), 0x92, 0xe2, 0xfd]; // XCHG / LOOP
  const hot = [0xb9, ...le32(3000000), 0x40, 0xe2, 0xfd];
  const code = [...cold, ...hot];
  const ref = machine(code, 'block'), jit = machine(code, 'jit');
  try {
    for (const n of [262144, 9, 100000, 2200000, 1500000]) {
      ref.run_slice(n);
      jit.run_slice(n);
      assert.deepEqual(state(jit), state(ref));
    }
    assert.ok(jit.jit_stats()[1] > 1000000, 'JIT did not resume profiling');
  } finally {
    ref.free();
    jit.free();
  }
}

// FLD1 / FCOMP [edi] / FNSTSW AX / TEST AH,41h / SETNZ BL.
const statusTest = [0xbf, ...le32(0x3f10000), 0xc7, 7, ...le32(0x3f800000),
  ...loop([0xd9, 0xe8, 0xd8, 0x1f, 0xdf, 0xe0, 0xf6, 0xc4, 0x41, 0x0f, 0x95, 0xc3])];

function profileX87() {
  const data = 0x3f10000;
  const init = [0xbf, ...le32(data), 0xc7, 7, ...le32(0x40a00000), // 5.0f
    0xc7, 0x47, 4, ...le32(0), 0xc7, 0x47, 8, ...le32(0x40040000)]; // 2.5
  // Read both halves of the result back through ordinary guest loads.
  const save = [0xdd, 0x5f, 16, 0x8b, 0x5f, 16, 0x8b, 0x57, 20, 0xdf, 0xe0];
  for (const [ops, count, expected] of [
    // FSUBRP ST(1),ST(0), FSUBR m32, FMUL m64 => (5 - (5 - 1)) * 2.5
    [[0xd9, 0xe8, 0xd9, 7, 0xde, 0xe1, 0xd8, 0x2f, 0xdc, 0x4f, 4], 5, 2.5],
    // Non-adjacent destination and exact signed zero after 1 - 1.
    [[0xd9, 0xe8, 0xd9, 0xee, 0xd9, 0xe8, 0xde, 0xe2, 0xdd, 0xd8], 5, 0],
    [[0xd9, 7, 0xd9, 0xe8, 0xd8, 0xe9, 0xdd, 0xd9], 4, 4], // FSUBR ST(0),ST(1)
    [[0xd9, 0xe8, 0xdc, 0x47, 4], 2, 3.5],
    [[0xd9, 0xe8, 0xdc, 0x67, 4], 2, -1.5],
    [[0xd9, 0xe8, 0xdc, 0x6f, 4], 2, 1.5],
    [[0xd9, 0xe8, 0xdc, 0x77, 4], 2, 0.4],
  ]) {
    const lap = count + 5;
    const r = compare([...init, ...loop([...ops, ...save])],
      [4 + lap * 512, 1, 'step', lap - 2], { minX87: 1500 });
    const bits = Buffer.alloc(8);
    bits.writeDoubleLE(expected);
    assert.equal(r.regs[3], bits.readUInt32LE(0));
    assert.equal(r.regs[2], bits.readUInt32LE(4));
    assert.equal(r.regs[0] & 0x3800, 0);
  }

  // Register FCOM keeps both operands, FCOMP drops ST(0) after comparing.
  for (const [bits, cc] of [[0x3f800000, 0x4000], [0x40000000, 0x100], [0, 0], [0x7fc00000, 0x4500]]) {
    const r = compare([0xbf, ...le32(data), 0xc7, 7, ...le32(bits), ...loop([
      0xd9, 7, 0xd9, 0xe8, 0xd8, 0xd1, 0xdf, 0xe0, 0x89, 0xc3,
      0xd8, 0xd9, 0xdf, 0xe0, 0xdd, 0xd8,
    ])], [2 + 9 * 512], { minX87: 2500 });
    assert.equal(r.regs[3] & 0x7fff, cc | 0x3000);
    assert.equal(r.regs[0] & 0x7fff, cc | 0x3800);
  }

  // Re-enter the warmed loop with only four readable bytes for a double,
  // or with ST(1) missing. Both faults must be reported before the pop.
  for (const [setup, ops, change, lap, reason] of [
    [[0xbf, ...le32(data)], [0xdc, 0x0f, 0xdd, 0xd8], [0xbf, ...le32(0x3fffffc)], 5, /out of bounds/],
    [[0xd9, 0xe8], [0xd8, 0xd9], [0xdd, 0xd8], 4, /empty x87/],
  ]) {
    const inner = loop([0xd9, 0xe8, ...ops, 0x49], 0x75);
    const code = [...setup, ...count64, ...inner, ...change, 0xeb, 256 - inner.length - change.length - 2];
    const ref = machine(code, 'interpreter'), jit = machine(code, 'jit');
    try {
      for (let n = 0; n < 2 + 64 * lap + 3; ++n) ref.step();
      assert.throws(() => ref.step(), reason);
      assert.throws(() => jit.run_slice(2048), reason);
      assert.deepEqual(state(jit), state(ref));
      assert.ok(jit.jit_stats()[9] > 0);
      assert.equal(jit.jit_stats()[2], 0);
    } finally {
      ref.free();
      jit.free();
    }
  }
}

function highByteFlags() {
  const value = compare(statusTest, [2 + 6 * 1024], { minX87: 2500, minRetired: 5700 });
  assert.equal(value.regs[0] & 0x7fff, 0x4000);
  assert.equal(value.regs[3] & 0xff, 1);
  // Encode AH, CH, DH and BH. Check aliases, byte overflow and flags at
  // full-block boundaries and when a budget ends between the ALU and JMP.
  for (let r = 0; r < 4; ++r) {
    for (const [opcode, group] of [[0x80, 0], [0x80, 1], [0x80, 4], [0x80, 5],
      [0x80, 6], [0x80, 7], [0xf6, 0]]) {
      const seed = 0x12347fab;
      const result = compare([0xb8 + r, ...le32(seed),
        ...loop([opcode, 0xc4 + r + 8 * group, 0x81])],
        [1025, 2, 1, 1, 3, 'step', 17], { minRetired: 900 });
      assert.equal(result.regs[r] & ~0xff00, seed & ~0xff00);
    }
  }
}

function registerFlags() {
  // NEG has subtraction flags, including CF for nonzero input and OF
  // for the signed minimum. Preserve the high bits of AX/AL writes.
  for (const neg of [[0xf6, 0xd8], [0x66, 0xf7, 0xd8], [0xf7, 0xd8]]) {
    for (const value of [0, 0x12340080, 0x12348000, 0x80000000, 0xffffffff]) {
      compare([0xb8, ...le32(value), ...loop([...neg, 0x0f, 0x92, 0xc3, 0x0f, 0x90, 0xc1])],
        [2049, 1, 3, 12, 'step', 9], { minRetired: 1500 });
    }
  }
  // Whole-block budget cuts, AF across AND, CF across INC and a partial
  // register move between an overwritten ADD and the last CMP.
  const body = [0x83, 0xc0, 15, 0x88, 0xc3, 0x83, 0xf8, 32, 0x41,
    0x0f, 0x92, 0xc2, 0x83, 0xe1, 15];
  compare(loop(body), [4096, 1, 3, 9, 7, 1, 'step', 4], { minRetired: 3000 });
  // 0x0f + 1 sets AF. AND must preserve it even if it is the final ALU op.
  compare(loop([0xb0, 15, 0x04, 1, 0x83, 0xe1, 15]), [4096, 4, 3, 1], { minRetired: 3900 });
  // NEG sets CF and DEC must preserve it through the branch into ADC.
  const carry = [0xb8, ...le32(1), 0xb9, ...le32(512), ...loop([0xf7, 0xd8, 0x49], 0x75),
    0x83, 0xd2, 0];
  compare(carry, [1538, 1], { minRetired: 1300 });
  // Early exit on an unmapped load must expose the flags from NEG,
  // even though a flag-overwriting ADD follows it on the success path.
  const code = [0xbb, ...le32(0x3ffff00), ...loop([0x43, 0xf7, 0xdb, 0xf7, 0xdb,
    0x8a, 0x03, 0x83, 0xc1, 1])];
  const ref = machine(code, 'interpreter'), jit = machine(code, 'jit');
  try {
    assert.throws(() => { for (let n = 0; n < 2000; n++) ref.step(); }, /out of bounds/);
    assert.throws(() => jit.run_slice(2000), /out of bounds/);
    assert.deepEqual(state(jit), state(ref));
    assert.ok(jit.jit_stats()[1] > 500);
  } finally {
    ref.free();
    jit.free();
  }
}

function integerRegions() {
  // Check the result and flags immediately after each count, including CL
  // aliasing the destination, counts wider than a byte and masked zero.
  for (const kind of [4, 5, 7]) {
    for (const width of [8, 16, 32]) {
      const prefix = width === 16 ? [0x66] : [];
      const code = loop([0xb8, ...le32(0x80008083), 0x41, 0x39, 0xc8,
        ...prefix, width === 8 ? 0xd2 : 0xd3, 0xc0 + kind * 8]);
      compare([0x31, 0xc9, ...code], [501, ...Array(35).fill(5)]);
    }
  }
  const cuts = [1024, 0, 1, 'step', 7, 514, 13, 5, 101];
  compare(loop([0xb9, ...le32(0x80000005), 0xd3, 0xf9]), cuts);
  compare(loop([0x8d, 0x7c, 0x24, 0xe0, 0xc7, 7, ...le32(0x80000001),
    0xc1, 0x27, 1, 0x8b, 7, 0xc1, 0xe8, 31, 0xc1, 0xf8, 32]), cuts, {memory:true});
  for (let cc = 0; cc < 16; cc++) {
    compare(loop([0x40, 0x39, 0xd8, 0x0f, 0x90 + cc, 0xc2, 0x0f, 0x40 + cc, 0xd8]), cuts);
  }
  for (const op of [[0x0f, 0xaf, 0xc3], [0x6b, 0xc3, 0xfe], [0x0f, 0xaf, 0x07]]) {
    compare(loop([0x8d, 0x7c, 0x24, 0xe0, 0xbb, ...le32(0x80000000), 0x89, 0x1f,
      0xb8, ...le32(-1), ...op, 0x0f, 0x90, 0xc2]), cuts, { memory: true });
  }
  // DIV reads the original operands, even with EAX as the divisor.
  for (const op of [[0xf7, 0xf0], [0xf7, 0x37]]) {
    compare(loop([0x8d, 0x7c, 0x24, 0xe0, 0xb8, ...le32(0x80000005),
      0xba, ...le32(7), 0x89, 7, ...op]), cuts, {memory:true});
  }
}

function callRegions() {
  const cuts = [5000, 0, 1, 'step', 7, 9, 2, 3, 1, 13, 19, 20, 4, 7, 29, 16];
  // Two direct calls to one body, both return sites inside the same region.
  const shared = [...loop([0xe8, ...le32(7), 0xe8, ...le32(2)]), 0x40, 0xc3];
  compare(shared, cuts, {links:true, minRetired:4200});
  // Change the target after warmup. CALL [esp] reads before pushing its return
  // address. RET 4 pops the extra argument and returns to the same loop.
  for (const call of [[0xff, 0x14, 0x24], [0xff, 0xd3]]) {
    const code = [0x31, 0xd2, 0xbb, ...le32(entry + 64), 0xbe, ...le32(entry + 80),
      ...loop([0x42, 0x81, 0xfa, ...le32(384), 0x0f, 0x44, 0xde, 0x53, ...call])];
    while (code.length < 64) code.push(0xcc);
    code.push(0x40, 0xc2, 4, 0);
    while (code.length < 80) code.push(0xcc);
    code.push(0x48, 0xc2, 4, 0);
    compare(code, [2900, ...cuts], {links:true, minRetired:2300});
  }
  // A forwarded indirect jump and a nested loop with its own back edge.
  const nested = [0xbb, ...le32(entry + 9), ...loop([0xff, 0xe3, 0xcc, 0xcc,
      0xb9, ...le32(5), 0x40, 0x49, 0x75, 0xfc])];
  compare(nested, cuts, {links:true, minRetired:3900});
  // A three-way virtual call. All three callees must survive warmup.
  const dispatch = [0x31, 0xd2];
  for (const offset of [64, 66, 68, 64]) dispatch.push(0x68, ...le32(entry + offset));
  dispatch.push(...loop([0x42, 0x83, 0xe2, 3, 0xff, 0x14, 0x94]));
  while (dispatch.length < 64) dispatch.push(0xcc);
  dispatch.push(0x40, 0xc3, 0x43, 0xc3, 0x41, 0xc3);
  compare(dispatch, cuts, { links: true, minRetired: 4200 });
  // XCHG keeps the outer loop in the interpreter. The callee has no
  // back edge of its own. Both bodies compile, but a 121-instruction
  // dispatch is below the short-run threshold and must cool down.
  const acyclic = n => [...loop([0x92, 0xe8, ...le32(2)]), ...Array(n).fill(0x40), 0xc3];
  compare(acyclic(120), [16000, 1, 64, 57], { links: true, minRetired: 960, cooldown: true });
  compare(acyclic(192), [16000, 1, 64, 57], { links: true, minRetired: 9500 });
  // Mutually exclusive short return paths must not inflate the hot prefix.
  const fork = [...loop([0x92, 0xe8, ...le32(2)]), 0x43, 0xf6, 0xc3, 1, 0x74, 61,
    ...Array(60).fill(0x40), 0xc3, ...Array(60).fill(0x48), 0xc3];
  const ref = machine(fork, 'interpreter'), jit = machine(fork, 'jit');
  try {
    for (const vm of [ref, jit]) vm.run_slice(16384);
    assert.deepEqual(state(jit), state(ref));
    assert.equal(jit.jit_stats()[0], 0);
  } finally {
    ref.free();
    jit.free();
  }
  // Direct subroutine uses a frame pointer, PUSH [esp], LEAVE and RET.
  compare([...loop([0xe8, ...le32(2)]), 0x55, 0x89, 0xe5, 0xff, 0x34, 0x24, 0x58, 0xc9, 0xc3],
    cuts, {links:true, memory:true, minRetired:4200});
}

function regionFaults() {
  function fault(code, expected) {
    const ref = machine(code, 'interpreter');
    const jit = machine(code, 'jit');
    try {
      let error;
      assert.throws(() => { for (let n = 0; n < 5000; n++) ref.step(); },
        e => { error = String(e); return expected.test(error); });
      assert.throws(() => jit.run_slice(5000), e => String(e) === error);
      assert.deepEqual(state(jit), state(ref));
      assert.equal(jit.jit_stats()[2], 0);
      assert.ok(jit.jit_stats()[1] > 500, 'expected a hot region before the fault');
    } finally {
      ref.free();
      jit.free();
    }
  }
  for (const high of [0, 1]) {
    fault([0xbb, ...le32(193), ...loop([0x4b, 0xba, ...le32(high), 0xb8, ...le32(12345), 0xf7, 0xf3])],
      high ? /#DE quotient overflow/ : /#DE divide by zero/);
  }
  // First fail the read of CALL [edi], then the push after a valid read.
  // Neither may change ESP or retire the call.
  for (const dest of [0xfe, 0xe6]) {
    const code = [0x31, 0xd2, 0x31, 0xf6, 0x68, ...le32(entry + 64), 0x89, 0xe7,
      ...loop([0x42, 0x81, 0xfa, ...le32(192), 0x0f, 0x44, dest, 0xff, 0x17])];
    while (code.length < 64) code.push(0xcc);
    fault([...code, 0x40, 0xc3], /access violation|out of bounds/);
  }
  // An untaken CMOVNE still reads memory. Switch the pointer to NULL
  // on exactly the iteration in which the condition is false.
  fault([0x31, 0xd2, 0x31, 0xf6, 0x89, 0xe7,
    ...loop([0x42, 0x81, 0xfa, ...le32(192), 0x0f, 0x44, 0xfe, 0x0f, 0x45, 0x07])],
    /access violation/);

  // Visit 48 pages and then redirect a hot write to an RX page. A
  // refill must never grant write permission to executable data.
  fault([0xbd, ...le32(entry), 0xbf, ...le32(0x3fc0000), 0xb9, ...le32(768),
    ...loop([0xff, 7, 0x81, 0xc7, ...le32(256), 0x49, 0x0f, 0x44, 0xfd])],
    /access violation/);

  // The callee may edit its own return address. After warming the
  // predicted continuation, redirect RET to an uncompiled exit.
  const redirect = [0x31, 0xd2, ...loop([0xe8, ...le32(64 - 7)])];
  while (redirect.length < 64) redirect.push(0xcc);
  redirect.push(0x42, 0x81, 0xfa, ...le32(192), 0x8b, 4, 0x24, 0xbb, ...le32(entry + 96),
    0x0f, 0x44, 0xc3, 0x89, 4, 0x24, 0xc3);
  while (redirect.length < 96) redirect.push(0xcc);
  assert.equal(compare([...redirect, 0xb8, ...le32(42), ...exit], [1680, 100],
    { links: true, minRetired: 1200 }).exit, 42);

  // Rewrite a linked callee after warmup. Its INC must become DEC on
  // the very next call, even if the root's bytes did not change.
  const rewrite = [0x31, 0xd2, 0xe8, ...le32(64 - 7), 0x42, 0x81, 0xfa, ...le32(256),
    0x75, 0xf2, 0xc6, 5, ...le32(entry + 64), 0x48, 0xeb, 0xe9];
  while (rewrite.length < 64) rewrite.push(0xcc);
  compare([...rewrite, 0x40, 0xc3], [1528, 8, 1, 1, 2, 1, 2048],
    { writable: true, links: true, minRetired: 2000 });
}

function demandPaging() {
  // Throw after a store to a page that wasn't staged at entry. Dropping
  // that scratch transaction must not double-increment a record.
  const original = WebAssembly.Instance;
  let loaded = 0, trapped = false, afterTrap;
  try {
    WebAssembly.Instance = function (module, { env }) {
      const { refill } = env;
      const { run } = new original(module, { env: { ...env, refill(...args) {
        const ok = refill(...args);
        loaded += ok;
        return ok;
      } } }).exports;
      return { exports: { run(budget) {
        const before = loaded;
        const n = run(budget);
        if (!trapped && loaded > before && n && new Uint32Array(env.scratch.buffer)[11]) {
          trapped = true;
          afterTrap = refill;
          throw Error('trap after demand refill');
        }
        return n;
      } } };
    };
    compare(records(256), [16384, 65536, 65536], { failures: 1 });
    assert.ok(trapped && loaded > 0);
    assert.equal(afterTrap(0x3f80000, 4, 0), 0, 'refill remained active after a trap');
  } finally {
    WebAssembly.Instance = original;
  }
}

// A tile upgrade must preserve writes from the same transaction.
function demandExpansion() {
  const original = WebAssembly.Instance;
  let promotions = 0;
  try {
    WebAssembly.Instance = function (module, { env }) {
      const pages = new Set();
      const { run } = new original(module, { env: { ...env, refill(addr, width, write) {
        const ok = env.refill(addr, width, write);
        if (ok && pages.has(addr >>> 12)) promotions++;
        if (ok) pages.add(addr >>> 12);
        return ok;
      } } }).exports;
      return { exports: { run(n) { pages.clear(); return run(n); } } };
    };
    const body = [
      0xff, 0x87, ...le32(1024), // inc dword [edi+1024]
      0x03, 0x17,                // add edx,[edi]
      0x03, 0x97, ...le32(1024), // add edx,[edi+1024]
    ];
    compare(records(256, body), [16384, 17, 1, 32768, 13, 65536], { minAccesses: 10000 });
    assert.ok(promotions > 0, 'no partial translation promoted in a demand call');
    const unaligned = [0xff, 0x87, ...le32(510), 0x03, 0x97, ...le32(510)];
    compare(records(256, unaligned), [32768, 1, 2, 65536], { minAccesses: 10000 });
  } finally {
    WebAssembly.Instance = original;
  }
}

function repeatedMoves() {
  const src = 0x3fc0000, dst = 0x3fa0000;
  for (const [width, op] of [[1, [0xf3, 0xa4]], [2, [0xf3, 0x66, 0xa5]], [4, [0xf3, 0xa5]]]) {
    const mark = 0x12345678;
    const program = [0xbe, ...le32(src), 0xbf, ...le32(dst), 0xb9, ...le32(20000),
      0xc7, 6, ...le32(mark), 0xc7, 0x86, ...le32(20000 * width - 4), ...le32(~mark),
      ...op, 0xa1, ...le32(dst), 0x8b, 0x5f, 0xfc];
    const result = compare(program, [5, 1, 127, 128, 129, 19614, 1, 2],
      { minRetired: 19000, minAccesses: 19000 });
    assert.equal(result.regs[0], mark);
    assert.equal(result.regs[3], ~mark >>> 0);
    assert.equal(result.regs[1], 0);
  }
  // An overlap with the destination above the source must propagate
  // the first byte. A bulk memory.copy would incorrectly preserve zeros.
  const overlap = machine([0xbe, ...le32(src), 0xbf, ...le32(src + 1), 0xb9, ...le32(256),
    0xc6, 6, 0x5a, 0xf3, 0xa4, 0x0f, 0xb6, 0x47, 0xff], 'jit');
  try {
    overlap.run_slice(4 + 256 + 1);
    assert.equal(overlap.registers()[0], 0x5a);
    assert.equal(overlap.jit_stats()[1], 0, 'overlapping REP must stay in the reference path');
  } finally {
    overlap.free();
  }
  // The second chunk extends past guest RAM. Commit the valid elements
  // only, then raise on precisely the first inaccessible dword.
  for (const [from, to] of [[src, 0x3fffc00], [0x3fffc00, dst]]) {
    const code = [0xbe, ...le32(from), 0xbf, ...le32(to), 0xb9, ...le32(512), 0xf3, 0xa5];
    const ref = machine(code, 'interpreter'), jit = machine(code, 'jit');
    try {
      ref.run_slice(3 + 256);
      jit.run_slice(3 + 128);
      assert.equal(jit.jit_stats()[1], 128);
      assert.throws(() => ref.step(), /out of bounds/);
      assert.throws(() => jit.run_slice(512), /out of bounds/);
      assert.deepEqual(state(jit), state(ref));
      assert.equal(jit.registers()[1], 256);
    } finally {
      ref.free();
      jit.free();
    }
  }
}

// Capture the fixed helper on its first installation. The guest modules
// must never import the host memory, even on multi-memory engines.
function pagerGuards() {
  const original = WebAssembly.Instance;
  const fallback = process.argv.includes('--js-refill');
  const supported = WebAssembly.validate(Uint8Array.of(0,97,115,109,1,0,0,0,5,5,2,0,1,0,1));
  let module, region;
  try {
    WebAssembly.Instance = function (compiled, imports) {
      if (imports.env.source) {
        module = compiled;
        if (fallback) throw Error('multi-memory disabled');
      } else {
        region = compiled;
      }
      return new original(compiled, imports);
    };
    compare(loop([0x40]), [1024], { minRetired: 512 });
  } finally {
    WebAssembly.Instance = original;
  }
  assert.deepEqual(WebAssembly.Module.imports(region).filter(i => i.kind === 'memory').map(i => i.name), ['scratch']);
  if (!supported) return;
  assert.ok(module, 'the WASM pager did not compile');
  if (fallback) return;

  // Replay boundaries in independent memories with no emulator data.
  const scratch = new WebAssembly.Memory({ initial: 2, maximum: 2 });
  const source = new WebAssembly.Memory({ initial: 1 });
  const { begin, end, refill } = new original(module, { env: { scratch, source } }).exports;
  const data = new Uint8Array(source.buffer);
  data.set([3, 1, 7, 0], 0);
  const base = 4096;
  data.fill(0x5a, base, base + 4096);
  const snapshot = data.slice();
  assert.equal(refill(0, 4, 0), 0);
  begin(base, 0, 4);
  for (const [addr, width, write] of [
    [4093, 4, 0], [4095, 2, 1], [0xffffffff, 1, 0], [16384, 1, 0],
    [0, 0, 0], [0, -1, 1], [0, 9, 0], [4096, 4, 1], [8192, 4, 1], [12288, 4, 0],
  ]) assert.equal(refill(addr, width, write), 0);
  assert.equal(refill(4092, 4, 1), 1);
  assert.equal(refill(4096, 4, 0), 1);
  assert.equal(refill(8192, 4, 0), 1);
  assert.equal(end(), 3);
  assert.equal(refill(0, 4, 0), 0);
  // Expanding page 0 must not turn a sparse read from page 2 into a
  // full-page copy. The next adjacent page still benefits from prediction.
  const words = new Uint32Array(scratch.buffer);
  words.fill(0);
  begin(base, 0, 4);
  assert.equal(refill(0, 4, 0), 1);
  assert.equal(refill(512, 4, 0), 1);
  assert.equal(refill(8192, 4, 0), 1);
  assert.equal(refill(4096, 4, 0), 1);
  assert.equal(end(), 3);
  assert.equal(words[35], 4096 + 512 + 4096);
  assert.deepEqual(data, snapshot, 'refill wrote to host memory');
}

// Separate wasm-bindgen instances share the imported JS module. A second
// installation must not replace the pager of an existing compiled block.
async function independentPagers() {
  const second = await import('../src/pkg/stratum32_wasm.js?second');
  second.initSync({ module: read('../src/pkg/stratum32_wasm_bg.wasm') });
  const code = records(256);
  const pe = Buffer.from(hello);
  pe.set(code, 0x400);
  const a = machine(code, 'jit');
  const b = new second.Emulator(pe, 'C:\\second.exe', '', false);
  b.set_cpu_backend('jit');
  try {
    for (let i = 0; i < 4; ++i) {
      if (i === 2) core.memory.grow(1);
      for (const vm of [a, b]) {
        vm.run_slice(16384);
        assert.equal(vm.jit_stats()[2], 0);
        assert.ok(vm.jit_stats()[1] > vm.steps * 0.9);
      }
      assert.deepEqual(state(a), state(b));
    }
  } finally {
    a.free();
    b.free();
  }
}

function largeWorkingSet(blocks = 8192) {
  // Build distinct jump targets before entering a linked memory loop.
  // Keep code generation outside the hot loop and make it RX via the IAT.
  const base = 0x3f10000;
  const program = [0xbf, ...le32(base), 0xb8, ...le32(0xeb), 0xb9, ...le32(blocks),
    0x66, 0xf3, 0xab, 0xc6, 7, 0xc3, // REP STOSW (JMP +0), RET
    0x6a, 0, 0x54, 0x6a, 0x20, 0x68, ...le32(2 * blocks + 4096), 0x68, ...le32(base),
    0xff, 0x15, 0x64, 0x20, 0x40, 0, 0xb8, ...le32(base), 0xff, 0xd0,
    // Split a checked bulk copy across slices, then consume the last word.
    0xbe, ...le32(base), 0xbf, ...le32(0x3fa0000), 0xb9, ...le32(512),
    0xf3, 0xa5, 0x8b, 0x47, 0xfc,
    ...linked];
  const ref = machine(program, 'interpreter', false, true);
  const jit = machine(program, 'jit', false, true);
  try {
    for (const budget of [2 * blocks + 128, 3, 1, 49024, 65536, 7, 16384]) {
      ref.run_slice(budget);
      jit.run_slice(budget);
      assert.deepEqual(state(jit), state(ref));
    }
    const [, retired, failures, , links, calls, misses, staged] = jit.jit_stats();
    assert.equal(misses, 0);
    assert.equal(staged, calls * 512);
    assert.equal(failures, 0);
    assert.ok(retired > 80000 && links > 10000 && calls < 20, [retired, links, calls]);
  } finally {
    ref.free();
    jit.free();
  }
}

async function differential() {
  largeWorkingSet();
  largeWorkingSet(98304 + 8192); // Flush the table mid-chain and reuse block IDs.
  await independentPagers();
  // Leave a hot counted loop for scalar and packed instructions. Surface the
  // XMM result in EAX so a matching instruction count alone cannot pass.
  const packed = [
    ...counted, 0xb8, ...le32(0x89abcdef), 0x0f, 0xc8, // BSWAP
    0x66, 0x0f, 0x6e, 0xc0, // MOVD xmm0,eax
    0xf3, 0x0f, 0xe6, 0xc0, 0x66, 0x0f, 0xe6, 0xc0, // CVTDQ2PD, CVTTPD2DQ
    0x66, 0x0f, 0x73, 0xf0, 32, 0x66, 0x0f, 0x73, 0xd0, 44, // PSLLQ, PSRLQ
    0x66, 0x0f, 0xc5, 0xc0, 0, // PEXTRW
  ];
  assert.equal(compare(packed, [1, 190, 3, 2, 2, 2, 1]).regs[0], 0xfcda);
  demandPaging();
  demandExpansion();
  repeatedMoves();
  regionFaults();
  highByteFlags();
  profileX87();
  registerFlags();
  integerRegions();
  callRegions();
  phaseChange();
  counterBranches();
  scanRegression();
  floatingPoint();
  memoryAndLinks();
  sparsePages();
  narrowMemory();
  distinctGuards();
  linkedFault();
  const budgets = [0, 1, 2, 511, 1, 'step', 3, 97, 1023, 5];
  const cases = [
    [0x40], [0x48], [0xf7, 0xd0], [0x01, 0xd8], [0x29, 0xd8], [0x39, 0xd8],
    [0x85, 0xd8], [0x21, 0xd8], [0x09, 0xd8], [0x31, 0xd8], [0x83, 0xc0, 0x80],
    [0x89, 0xd8], [0x90], [0x31, 0xc0, 0x74, 0xfc], // taken JE
  ];
  for (const body of cases) {
    // Signed overflow, carry, AF, parity, preserved CF and non-arithmetic flags.
    compare(loop([0xb8, 0xff, 0xff, 0xff, 0x7f, 0xbb, 1, 0, 0, 0, 0x83, 0xeb, 2, ...body]), budgets);
  }
  // Seeded register programs, including aliases and sign-extended imm8 operands.
  let seed = 12345;
  const rand = n => ((seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0) >>> 8) % n;
  for (let k = 0; k < 16; ++k) {
    const ops = [];
    for (let j = 0; j < 12; ++j) {
      const r = rand(8);
      if (rand(2)) ops.push([1, 9, 33, 41, 49, 57, 133, 137][rand(8)], 192 + 8 * rand(8) + r);
      else ops.push(0x83, 192 + 8 * [0, 1, 4, 5, 6, 7][rand(6)] + r, rand(256));
    }
    compare(loop(ops), [1024, ...budgets]);
  }

  assert.equal(compare([...counted, ...exit], [128, 128]).exit, 64);
  // A guest write changes INC into DEC in an already-compiled loop.
  const modified = compare([...counted, 0xc6, 5, 5, 0x10, 0x40, 0, 0x48, ...count64, 0xeb, 0xee],
    [193, 1, 2, 192], { writable: true });
  assert.equal(modified.regs[0], 0);
  // Checked stack read/write, FS:[30h], KUSER and a REP split across slices.
  const mixed = compare([...counted, 0x50, 0x5b, 0x64, 0xa1, 0x30, 0, 0, 0,
    0x8b, 0x15, 0x6c, 2, 0xfe, 0x7f, 0x8d, 0x7c, 0x24, 0xc0,
    0xb9, 8, 0, 0, 0, 0xf3, 0xab, 0x8b, 0x77, 0xfc], [193, 6, 3, 5, 1]);
  assert.equal(mixed.regs[6], 0x11000);
  assert.equal(mixed.regs[2], 5);

  // Successful instructions preceding a fault count exactly once. Use precise
  // single steps for the reference so a bulk Err cannot hide its step count.
  for (const [fault, reason] of [
    [[0xf7, 0xf1], /#DE/], // div ecx
    [[0xa1, 0, 0, 0, 0], /access violation/],
    [[0xa3, 0, 0x10, 0x40, 0], /access violation/], // RX
    [[0xa1, 0xff, 0xff, 0xff, 3], /out of bounds/],
    [[0xa3, 0xff, 0xff, 0x3e, 3], /access violation/], // guard / stack boundary
    [[0x0f, 0x0b], /unimplemented/],
  ]) {
    const code = [...counted, 0x43, ...fault];
    const ref = machine(code, 'interpreter');
    const jit = machine(code, 'jit');
    try {
      for (let n = 0; n < 194; ++n) ref.step();
      assert.throws(() => ref.step(), reason);
      assert.throws(() => jit.run_slice(300), reason);
      assert.deepEqual(state(jit), state(ref));
      assert.equal(jit.registers()[8], entry + counted.length + 1);
      assert.ok(jit.jit_stats()[1] > 0);
    } finally {
      ref.free();
      jit.free();
    }
  }

  // Check both values retained below ESP after nested balanced pushes.
  const stack = [...count64, 0x40, 0x50, 0x6a, 0xff, 0x5b, 0x5a, 0x49, 0x75, 0xf7,
    0x8b, 0x74, 0x24, 0xfc, 0x8b, 0x7c, 0x24, 0xf8];
  const nested = compare(stack, [300, 4, 1, 144, 2]);
  assert.equal(nested.regs[6], 64);
  assert.equal(nested.regs[7], 0xffffffff);
  // Re-enter a hot stack loop with ESP at the guard boundary. The INC
  // before the failed push retires, and the push itself leaves ESP intact.
  const guard = machine([...stack.slice(0, 14), 0xbc, 0, 0, 0xf0, 3, 0xeb, 0xf0], 'jit');
  try {
    guard.run_slice(449);
    assert.ok(guard.jit_stats()[1] > 0);
    assert.throws(() => guard.run_slice(20), /access violation/);
    assert.equal(guard.steps, 452);
    assert.equal(guard.registers()[0], 65);
    assert.equal(guard.registers()[4], 0x3f00000);
    assert.equal(guard.registers()[8], entry + 6);
  } finally {
    guard.free();
  }

  // VirtualProtect uses the normal IAT bridge. Return to a hot EIP whose
  // page just lost EXEC, without changing a single byte of its code.
  const nx = machine([...counted, 0x6a, 0, 0x54, 0x6a, 4, 0x68, 0, 0x10, 0, 0,
    0x68, 0, 0x10, 0x40, 0, 0x68, 5, 0x10, 0x40, 0, 0xff, 0x25, 0x64, 0x20, 0x40, 0],
    'jit', false, true);
  try {
    assert.throws(() => nx.run_slice(500), /access violation.*required 0x4/);
    assert.equal(nx.registers()[8], entry + 5);
    assert.equal(nx.steps, 201);
    assert.ok(nx.jit_stats()[1] > 0);
  } finally {
    nx.free();
  }

  // Install a guest SEH handler, skip DIV ECX in CONTEXT.Eip, resume.
  const seh = [0x68, 0x80, 0x10, 0x40, 0, 0x6a, 0xff, 0x64, 0x89, 0x25, 0, 0, 0, 0,
    ...counted, 0xf7, 0xf1, 0x43, 0xeb, 0xfe];
  while (seh.length < 128) seh.push(0x90);
  seh.push(0x8b, 0x44, 0x24, 0x0c, 0x83, 0x80, 0xb8, 0, 0, 0, 2, 0x31, 0xc0, 0xc3);
  const resumed = compare(seh, [196, 6]);
  assert.equal(resumed.regs[0], 64);
  assert.equal(resumed.regs[3], 1);
  assert.equal(resumed.regs[8], entry + 26);
  assert.deepEqual(compare(seh, [196, 1, 6]), resumed);
  // MOV EAX,imm32 with its immediate on a non-executable continuation page.
  const split = machine([...counted, 0xc6, 5, 0xff, 0x1f, 0x40, 0, 0xb8,
    0xe9, 0xea, 0x0f, 0, 0], 'jit', true);
  try {
    assert.throws(() => split.run_slice(220), /EIP=0x00401fff: access violation at 0x00402000.*required 0x4/);
    assert.equal(split.steps, 195);
    assert.equal(split.registers()[8], 0x401fff);
  } finally {
    split.free();
  }

  // A restrictive CSP or an engine trap must leave CPU state replayable.
  for (const key of ['Module', 'Instance']) {
    const original = WebAssembly[key];
    try {
      WebAssembly[key] = key === 'Module' ? function () { throw Error('blocked'); } :
        function () { return { exports: { run() { throw Error('host trap'); } } }; };
      compare(loop([0x40]), [500], { failures: 1 });
    } finally {
      WebAssembly[key] = original;
    }
  }
  // Trap after generated code has written its private page copy. A retry
  // must not increment the guest DWORD twice.
  const original = WebAssembly.Instance;
  let trapped = false;
  try {
    WebAssembly.Instance = function (...args) {
      const { run } = new original(...args).exports;
      return { exports: { run(budget) {
        const n = run(budget);
        if (!trapped && n && new Uint32Array(args[1].env.scratch.buffer)[11]) {
          trapped = true;
          throw Error('trap after staged store');
        }
        return n;
      } } };
    };
    const update = loop([0xff, 0x44, 0x24, 0xe0, 0x8b, 0x44, 0x24, 0xe0]);
    assert.equal(compare(update, [3 * 512], { failures: 1 }).regs[0], 512);
    assert.ok(trapped);

    // Touch both halves of one RW page to exercise contiguous writeback.
    // A bogus instruction count must discard the private copy as well.
    let rejected = false;
    WebAssembly.Instance = function (...args) {
      const { run } = new original(...args).exports;
      return { exports: { run(budget) {
        const n = run(budget);
        if (!rejected && n > 256) {
          rejected = true;
          return budget + 1;
        }
        return n;
      } } };
    };
    const dense = [0xbf, ...le32(0x3f10000), ...loop([0xff, 7, 0xff, 0x87, ...le32(2048), 0x8b, 7])];
    assert.equal(compare(dense, [1 + 4 * 512], { failures: 1 }).regs[0], 512);
    assert.ok(rejected);
  } finally {
    WebAssembly.Instance = original;
  }
  console.log('JIT differential checks passed on ' + process.version);
}

function bench() {
  console.log(process.version, 'V8', process.versions.v8, process.arch);
  const iterations = 7, budget = 1_000_000;
  for (const [workload, code] of [
    ['register', loop([0x01, 0xc3, 0x83, 0xc0, 3, 0x31, 0xda, 0x49])],
    ['flags', loop([0x01, 0xc3, 0x83, 0xc0, 3, 0x81, 0xfb, ...le32(900000)])],
    ['stack', loop([0x40, 0x50, 0x5b, 0x31, 0xda])],
    ['memory', loop([0x40, 0x89, 0x44, 0x24, 0xfc, 0x8b, 0x5c, 0x24, 0xfc, 0x31, 0xda])],
    ['indexed', indexed],
    ['linked', linked],
    ['stream', scan(1)],
    ['page-stride', scan(1024)],
    ['stride-512k', scan(1024, 512 * 1024)],
    ['stride-split', splitStride],
    ['records-256', records(256)],
    ['records-1476', records(1476)],
    ['short-scan', shortScan],
    ['records-x87', records(256, mixed)],
    ['x87-status', statusTest],
  ]) {
    let expected;
    for (const backend of ['interpreter', 'block', 'jit']) {
      const vm = machine(code, backend);
      try {
        vm.run_slice(100_000);
        const times = [];
        for (let i = 0; i < iterations; ++i) {
          const start = performance.now();
          vm.run_slice(budget);
          times.push(performance.now() - start);
        }
        assert.equal(vm.steps, 100_000 + iterations * budget);
        expected ??= state(vm);
        assert.deepEqual(state(vm), expected);
        const [compiled, retired, failures, accesses, edges] = vm.jit_stats();
        if (backend === 'jit') {
          assert.ok(compiled && retired && !failures);
          if (['memory', 'indexed', 'linked', 'stream'].includes(workload)) assert.ok(accesses > 0);
          if (workload.includes('stride')) {
            // Two memory operations per six instructions. Prevent a return
            // to almost entirely interpreted execution, without timing gates.
            assert.ok(accesses > 0.30 * vm.steps && retired > 0.95 * vm.steps);
          }
          if (workload === 'linked') assert.ok(edges > 0);
        }
        const median = times.sort((a, b) => a - b)[iterations >> 1];
        console.log(workload, backend, median.toFixed(2), 'ms / 1M instructions,',
          (budget / median / 1000).toFixed(2), 'MIPS, JIT retired', retired, 'memory', accesses, 'links', edges);
      } finally {
        vm.free();
      }
    }
  }
}

// Select the refill implementation before compiling any benchmark workload.
pagerGuards();
if (process.argv.includes('--bench')) bench();
else await differential();
