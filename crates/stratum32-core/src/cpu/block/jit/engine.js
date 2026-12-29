// Only this scratchpad is visible to generated code. No Rust linear memory,
// reentrant imports, or guest virtual addresses as host pointers.
let scratch, state, data;
export function compileBlock(bytes, scratchPages) {
  scratch ??= new WebAssembly.Memory({ initial: scratchPages, maximum: scratchPages });
  const module = new WebAssembly.Module(bytes);
  return new WebAssembly.Instance(module, { env: { scratch } }).exports.run;
}

export function runBlock(run, header, pages, budget) {
  // The private memory has fixed size. Reuse views, never contents.
  state ??= new Uint32Array(scratch.buffer, 0, header.length);
  if (data?.length !== pages.length)
    data = new Uint8Array(scratch.buffer, header.byteLength, pages.length);
  state.set(header);
  data.set(pages);
  const count = run(budget) >>> 0;
  header.set(state);
  // A contiguous RW slice may alias the guest. Commit only after a normal
  // return with a valid nonzero count, never on a trap or a first-op miss.
  if (count && count <= budget && state[11]) pages.set(data);
  return count;
}
