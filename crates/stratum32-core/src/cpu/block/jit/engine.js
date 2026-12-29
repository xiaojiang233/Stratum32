// Generated modules share only a register scratchpad. They cannot address
// Rust linear memory or guest pages. Execution is synchronous and import-free
// apart from this memory, so there is no re-entry while registers are live.
let scratch;
export function compileBlock(bytes) {
  scratch ??= new WebAssembly.Memory({ initial: 1, maximum: 1 });
  const module = new WebAssembly.Module(bytes);
  return new WebAssembly.Instance(module, { env: { scratch } }).exports.run;
}

export function runBlock(run, registers, budget) {
  const state = new Uint32Array(scratch.buffer, 0, registers.length);
  state.set(registers);
  const count = run(budget);
  registers.set(state);
  return count;
}
