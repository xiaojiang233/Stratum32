// Unmodified Win32 executables. Every sample gets a fresh VM and cold guest
// code cache. Time guest execution (including JIT compilation and emulated
// API calls), excluding PE loading, VFS mounting and result verification.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { Emulator, initSync } from '../src/pkg/stratum32_wasm.js';

const read = path => readFileSync(new URL(path, import.meta.url));
initSync({ module: read('../src/pkg/stratum32_wasm_bg.wasm') });

const slice = 16384;
const rounds = 5;
const [exe, source] = process.argv.slice(2);
assert.ok(process.argv.length === 2 || (process.argv.length === 4 && exe && source), 'usage: npm run bench:pe -- [FASM.EXE SOURCE]');
console.log(process.version, 'V8', process.versions.v8, process.arch, 'slice', slice);

function measure({ name, pe, args = '', files = [], run, verify }) {
  const times = { interpreter: [], block: [], jit: [] };
  let expected, stats;
  // Discard one round for engine warmup. Rotate the first backend to reduce bias.
  for (let i = 0; i <= rounds; ++i) {
    const order = Object.keys(times);
    const first = i % order.length;
    for (const backend of [...order.slice(first), ...order.slice(0, first)]) {
      const vm = new Emulator(pe, 'C:\\' + name, args, false);
      try {
        vm.set_cpu_backend(backend);
        vm.set_trace(false);
        for (const [path, bytes] of files) vm.mount(path, bytes);
        const start = performance.now();
        run(vm);
        const ms = performance.now() - start;
        const output = vm.drain_output().map(event => {
          try { return [event.kind, Buffer.from(event.data)]; } finally { event.free(); }
        });
        assert.equal(vm.exit_code, 0, name + ' did not exit successfully: ' + output.map(x => x[1]).join(''));
        const actual = { steps: vm.steps, regs: [...vm.registers()], output, result: verify?.(vm) };
        expected ??= actual;
        assert.deepEqual(actual, expected, name + ': guest output or final state differs');
        if (backend === 'jit') {
          stats = [...vm.jit_stats()];
          assert.equal(stats[2], 0, 'JIT host failures');
          if (actual.result) assert.ok(stats[0] && stats[1], 'no JIT execution during self-assembly');
        }
        if (i) times[backend].push(ms);
      } finally {
        vm.free();
      }
    }
  }
  console.log(name, expected.steps, 'steps, exit 0, matching outputs and registers, JIT stats', stats);
  if (expected.result) {
    console.log('Identical generated PE:', expected.result.length, 'bytes');
    console.log('Guest stdout (virtual time):', expected.output.filter(x => x[0] === 'stdout').map(x => x[1]).join('').trim());
  }
  for (const [backend, samples] of Object.entries(times)) {
    const median = [...samples].sort((a, b) => a - b)[rounds >> 1];
    console.log(backend, median.toFixed(2), 'ms median, samples', samples.map(t => t.toFixed(2)).join(', '));
  }
}

measure({
  name: 'controls.exe',
  pe: read('../public/controls.exe'),
  run(vm) {
    vm.run_slice(slice);
    assert.equal(vm.window_title, 'Controls Showcase');
    assert.ok(vm.waiting);
    // Reset button, in the same desktop coordinates as smoke.mjs.
    const point = (306 << 16) | 200;
    for (let n = 0; n < 512; n++) {
      assert.ok(vm.post_input(0x201, 1, point));
      assert.ok(vm.post_input(0x202, 0, point));
      vm.run_slice(slice);
      assert.ok(vm.waiting);
    }
    assert.ok(vm.post_input(0x10, 0, 0)); // WM_CLOSE
    vm.run_slice(slice);
  },
});

// Optional full self-assembly. Supply the matching upstream PE and sources.
// Never execute the supplied or generated PE on the host.
if (exe) {
  const pe = readFileSync(exe);
  const files = [];
  for (const subdir of ['', 'WIN32']) {
    const dir = join(source, subdir);
    for (const file of readdirSync(dir, { withFileTypes: true })) {
      if (file.isFile() && /^(FASM\.ASM|.+\.INC)$/i.test(file.name)) {
        const guest = ['C:', 'SOURCE', subdir, file.name].filter(Boolean).join('\\');
        files.push([guest, readFileSync(join(dir, file.name))]);
      }
    }
  }
  function withoutBuildTime(bytes) {
    // Only when checking against the host build. The two guest builds
    // are compared byte for byte, including these fields.
    const copy = Buffer.from(bytes);
    const nt = copy.readUInt32LE(0x3c);
    assert.equal(copy.readUInt32LE(nt), 0x4550);
    copy.writeUInt32LE(0, nt + 8);       // COFF TimeDateStamp
    copy.writeUInt32LE(0, nt + 24 + 64); // OptionalHeader.CheckSum
    return copy;
  }
  measure({
    name: 'FASM.EXE', pe, files,
    args: '-m 16384 C:\\SOURCE\\WIN32\\FASM.ASM C:\\out.exe',
    run(vm) {
      while (vm.exit_code === undefined) {
        const before = vm.steps;
        vm.run_slice(slice);
        assert.ok(vm.steps > before && vm.steps <= 500_000_000, 'stalled or exceeded step limit');
      }
    },
    verify(vm) {
      const result = vm.file('C:\\out.exe');
      assert.ok(result?.length, 'no assembled output');
      assert.deepEqual(withoutBuildTime(result), withoutBuildTime(pe), 'self-build differs from supplied FASM.EXE');
      return result;
    },
  });
}
