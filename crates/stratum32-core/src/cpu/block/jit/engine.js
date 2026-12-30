// Only this scratchpad is visible to generated code. No Rust linear memory,
// reentrant imports, or guest virtual addresses as host pointers.
let scratch, state, data;
export function compileBlock(bytes, scratchPages) {
  scratch ??= new WebAssembly.Memory({ initial: scratchPages, maximum: scratchPages });
  const module = new WebAssembly.Module(bytes);
  return new WebAssembly.Instance(module, { env: { scratch, refill } }).exports.run;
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

// A separate ABI for large, disjoint REP MOVS. Both views were checked by
// Memory. Only commit once the generated memory.copy has completed in full.
let copyBytes;
export function runCopy(run, source, destination, count) {
  copyBytes ??= new Uint8Array(scratch.buffer);
  copyBytes.set(source);
  const bytes = run(count) >>> 0;
  if (bytes !== source.length || bytes !== destination.length)
    throw Error('Invalid JIT copy length');
  destination.set(copyBytes.subarray(65536, 65536 + bytes));
}

// A region with many short-lived translations can fill scratch on first
// use. Only this synchronous host code sees read-only guest and PTE views.
let guest, flags, pool, used, table;
const slots = new Uint16Array(32);
function refill(address, width, write) {
  if (!guest) return 0;
  const page = address >>> 12;
  const index = table + (page & 255) * 4;
  if (state[index + 1] || (address & 4095) + width > 4096 ||
      page >= flags.length || (used + 1) * 4096 > pool.length) return 0;
  const pte = flags[page];
  const rw = (pte & 7) === 3; // READ | WRITE, never EXEC
  if (!(pte & 1) || (write && !rw)) return 0;
  const start = page * 4096;
  const offset = used * 4096;
  pool.set(guest.subarray(start, start + 4096), offset);
  state[index] = start;
  state[index + 1] = 4096 | (rw ? 3 : 1);
  state[index + 2] = offset;
  slots[used++] = index;
  return 1;
}

export function runDemand(run, header, output, bytes, permissions, budget) {
  state ??= new Uint32Array(scratch.buffer, 0, header.length);
  pool ??= new Uint8Array(scratch.buffer, header.byteLength);
  state.set(header);
  table = header.length - 256 * 4;
  used = 0;
  guest = bytes;
  flags = permissions;
  try {
    const count = run(budget) >>> 0;
    state[table - 1] = used * 4096;
    header.set(state.subarray(0, table));
    if (count && count <= budget && state[11]) {
      // Return a compact write list. Rust validates and commits each
      // page via Memory, without scanning all 256 possible tags.
      for (let k = 0; k < used; ++k) {
        const slot = slots[k];
        if (state[slot + 3] & 1) {
          header[table + k] = state[slot] | 1;
          output.set(pool.subarray(k * 4096, (k + 1) * 4096), k * 4096);
        }
      }
    }
    return count;
  } finally {
    guest = flags = undefined;
  }
}
