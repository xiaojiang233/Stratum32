// Execute the real browser bindings under Node/V8. Patch an in-memory copy of
// the repository's tiny PE so the loader, page table and thunk path stay live.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { Emulator, initSync } from '../src/pkg/stratum32_wasm.js';

const read = path => readFileSync(new URL(path, import.meta.url));
initSync({ module: read('../src/pkg/stratum32_wasm_bg.wasm') });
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

function compare(code, budgets, { writable = false, failures = 0 } = {}) {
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
    const [compiled, retired, errors] = jit.jit_stats();
    assert.equal(errors, failures);
    if (!failures) assert.ok(compiled && retired, 'did not execute generated Wasm');
    return state(jit);
  } finally {
    ref.free();
    jit.free();
  }
}

const loop = body => [...body, 0xeb, 254 - body.length];
const count64 = [0xb9, 64, 0, 0, 0];
const counted = [...count64, 0x40, 0x49, 0x75, 0xfc]; // inc eax / dec ecx / jne -4
const exit = [0x50, 0xff, 0x15, 0x60, 0x20, 0x40, 0]; // ExitProcess(eax)

function differential() {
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
  console.log('JIT differential checks passed on ' + process.version);
}

function bench() {
  console.log(process.version, 'V8', process.versions.v8, process.arch);
  const iterations = 7, budget = 1_000_000;
  for (const [workload, code] of [
    ['register', loop([0x01, 0xc3, 0x83, 0xc0, 3, 0x31, 0xda, 0x49])],
    ['stack', loop([0x40, 0x50, 0x5b, 0x31, 0xda])],
    ['memory', loop([0x40, 0x89, 0x44, 0x24, 0xfc, 0x8b, 0x5c, 0x24, 0xfc, 0x31, 0xda])],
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
        const [compiled, retired, failures] = vm.jit_stats();
        if (backend === 'jit') assert.ok(compiled && retired && !failures);
        const median = times.sort((a, b) => a - b)[iterations >> 1];
        console.log(workload, backend, median.toFixed(2), 'ms / 1M instructions,',
          (budget / median / 1000).toFixed(2), 'MIPS, JIT retired', retired);
      } finally {
        vm.free();
      }
    }
  }
}

if (process.argv.includes('--bench')) bench();
else differential();
