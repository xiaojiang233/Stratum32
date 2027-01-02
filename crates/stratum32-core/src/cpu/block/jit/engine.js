// Only this scratchpad is visible to generated code. No Rust linear memory,
// reentrant imports, or guest virtual addresses as host pointers.
let scratch, state, data;
let pagerSlots;

// Only the fixed pager module is given the host memory. A feature failure
// leaves compileBlock using the JS implementation until the next page load.
export function installPager(bytes, source, scratchPages) {
  scratch ??= new WebAssembly.Memory({ initial: scratchPages, maximum: scratchPages });
  const module = new WebAssembly.Module(bytes);
  const { exports } = new WebAssembly.Instance(module, { env: { scratch, source } });
  if (!exports.refill || !exports.begin || !exports.end) return;
  pagerSlots ??= new Uint32Array(scratch.buffer, scratch.buffer.byteLength - 32 * 4, 32);
  return { source, pager: exports };
}

export function compileBlock(bytes, scratchPages, bridge) {
  scratch ??= new WebAssembly.Memory({ initial: scratchPages, maximum: scratchPages });
  const module = new WebAssembly.Module(bytes);
  // Each wasm-bindgen instance owns its own Rust memory. Keep the helper
  // paired with the same run function even when the JS module is shared.
  const env = { scratch, refill: bridge?.pager.refill ?? refill };
  const { run } = new WebAssembly.Instance(module, { env }).exports;
  return { run, bridge };
}

export function runBlock({ run }, header, pages, budget) {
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
export function runCopy({ run }, source, destination, count) {
  copyBytes ??= new Uint8Array(scratch.buffer);
  copyBytes.set(source);
  const bytes = run(count) >>> 0;
  if (bytes !== source.length || bytes !== destination.length)
    throw Error('Invalid JIT copy length');
  destination.set(copyBytes.subarray(65536, 65536 + bytes));
}

// A region with many short-lived translations can fill scratch on first
// use. Only this synchronous host code sees read-only guest and PTE views.
let guest, flags, pool, used, table, staged, dense;
const slots = new Uint16Array(32);
function refill(address, width, write) {
  if (!guest) return 0;
  const page = address >>> 12;
  const index = table + (page & 255) * 4;
  if ((address & 4095) + width > 4096 || page >= flags.length) return 0;
  const pte = flags[page];
  const rw = (pte & 7) === 3; // READ | WRITE, never EXEC
  if (!(pte & 1) || (write && !rw)) return 0;
  const base = page * 4096;
  if (state[index + 1]) {
    // Expand a tile without losing preceding writes. Never replace a tag.
    const start = state[index];
    if ((start >>> 12) !== page) return 0;
    const end = start + (state[index + 1] & ~3);
    const offset = state[index + 2] - (start - base);
    if (start > base) pool.set(guest.subarray(base, start), offset);
    if (end < base + 4096) pool.set(guest.subarray(end, base + 4096), offset + end - base);
    staged += 4096 - (end - start);
    state[index] = base;
    state[index + 1] = 4096 | (rw ? 3 : 1);
    state[index + 2] = offset;
    dense = page;
  } else {
    if ((used + 1) * 4096 > pool.length) return 0;
    const size = Math.abs(page - dense) === 1 || (address & 511) + width > 512 ? 4096 : 512;
    if (size === 4096) dense = page;
    const start = address & -size;
    const offset = used * 4096 + (start - base);
    pool.set(guest.subarray(start, start + size), offset);
    state[index] = start;
    state[index + 1] = size | (rw ? 3 : 1);
    state[index + 2] = offset;
    staged += size;
    slots[used++] = index;
  }
  return 1;
}

export function runDemand({ run, bridge }, header, output, bytes, permissions, budget) {
  const pager = bridge?.pager;
  state ??= new Uint32Array(scratch.buffer, 0, header.length);
  pool ??= new Uint8Array(scratch.buffer, header.byteLength);
  state.set(header);
  table = header.length - 256 * 4;
  used = staged = 0;
  dense = -2;
  if (pager) {
    // Use fresh views on each call, including after memory.grow or a
    // process switch. The page count bounds both the data and the PTEs.
    if (bytes.buffer !== bridge.source.buffer || permissions.buffer !== bytes.buffer ||
        bytes.length !== permissions.length * 4096) throw Error('Invalid JIT guest views');
    pager.begin(bytes.byteOffset, permissions.byteOffset, permissions.length);
  } else {
    guest = bytes;
    flags = permissions;
  }
  let count;
  try {
    count = run(budget) >>> 0;
  } finally {
    if (pager) used = pager.end();
    guest = flags = undefined;
  }
  if (!pager) state[table - 1] = staged;
  header.set(state.subarray(0, table));
  if (count && count <= budget && state[11]) {
    // Pack dirty ranges only after a normal return from generated code.
    let written = 0, cursor = 0;
    const indices = pager ? pagerSlots : slots;
    for (let k = 0; k < used; ++k) {
      const slot = indices[k];
      if (!(state[slot + 3] & 1)) continue;
      const size = state[slot + 1] & ~3, offset = state[slot + 2];
      header[table + 2 * written] = state[slot];
      header[table + 2 * written + 1] = size;
      output.set(pool.subarray(offset, offset + size), cursor);
      cursor += size;
      written++;
    }
    header[11] = written;
  }
  return count;
}
