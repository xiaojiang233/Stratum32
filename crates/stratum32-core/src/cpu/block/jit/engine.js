// Only this scratchpad is visible to generated code. No Rust linear memory,
// reentrant imports, or guest virtual addresses as host pointers.
let scratch;
export function compileBlock(bytes, scratchPages) {
  scratch ??= new WebAssembly.Memory({ initial: scratchPages, maximum: scratchPages });
  const module = new WebAssembly.Module(bytes);
  return new WebAssembly.Instance(module, { env: { scratch } }).exports.run;
}

export function runBlock(run, header, pages, budget) {
  const state = new Uint32Array(scratch.buffer, 0, header.length);
  const data = new Uint8Array(scratch.buffer, header.byteLength, pages.length);
  state.set(header);
  data.set(pages);
  const count = run(budget);
  header.set(state);
  if (state[11]) pages.set(data); // any dirty span, see pages.rs
  return count;
}
