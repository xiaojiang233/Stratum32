//! Multi-module PE32 DLL loader supporting VFS lookup, export tables,
//! export forwarders, recursive import binding, and DllMain initialization.
use crate::{
    bridge::{Abi, Action, Call, InvokeOutcome, Symbol},
    hle,
    memory::PAGE,
    pe::{self, ExportHit, ExportTable},
    vfs::normalize,
    Machine, Result,
};
use std::collections::BTreeSet;

pub(crate) struct LoadedModule {
    pub name: String,
    pub path: String,
    pub base: u32,
    pub entry: u32,
    pub rsrc: (u32, u32),
    pub refs: u32,
    pub no_thread_calls: bool,
    pub exports: ExportTable,
}

#[derive(Default)]
pub(crate) struct Loader {
    pub modules: Vec<LoadedModule>,
    pub loading: BTreeSet<String>,
    pub pending_init: Vec<u32>, // base VAs needing DllMain(DLL_PROCESS_ATTACH)
    pub ret_stack: Vec<u32>,
}

impl Loader {
    pub fn by_name(&self, name: &str) -> Option<&LoadedModule> {
        let key = module_key(name);
        self.modules.iter().find(|m| m.name == key)
    }
    pub fn by_base(&self, base: u32) -> Option<&LoadedModule> {
        self.modules.iter().find(|m| m.base == base)
    }
    pub fn by_base_mut(&mut self, base: u32) -> Option<&mut LoadedModule> {
        self.modules.iter_mut().find(|m| m.base == base)
    }
}

pub(crate) fn module_key(raw: &str) -> String {
    let mut name = raw
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if !name.is_empty() && !name.contains('.') {
        name.push_str(".dll");
    }
    name
}

fn candidate_paths(m: &Machine, raw: &str) -> Vec<String> {
    // Explicit relative paths must retain the directory, even on a lazy mount.
    if raw.contains(['\\', '/']) || raw.as_bytes().get(1) == Some(&b':') {
        let mut p = m.vfs.resolve(raw);
        if !p.rsplit('/').next().unwrap_or("").contains('.') {
            p.push_str(".dll");
        }
        return vec![p];
    }
    let name = module_key(raw);
    let mut out = Vec::new();
    if let Some((dir, _)) = m.path.rsplit_once(['\\', '/']) {
        out.push(normalize(&format!("{dir}/{name}")));
    }
    out.push(normalize(&format!("{}/{name}", m.vfs.cwd)));
    out.push(normalize(&format!("C:/windows/system32/{name}")));
    out.push(normalize(&format!("C:/{name}")));
    // Launchers commonly add their binary directory to the process PATH
    // before loading a DLL whose import descriptors use bare file names.
    if let Some(path) = m.win.env.get("PATH") {
        for dir in path
            .split(';')
            .map(|d| d.trim().trim_matches('"'))
            .filter(|d| !d.is_empty())
        {
            out.push(m.vfs.resolve(&format!("{dir}/{name}")));
        }
    }
    out.dedup();
    out
}

fn first_dll_path(m: &Machine, raw: &str) -> Option<String> {
    candidate_paths(m, raw)
        .into_iter()
        .find(|p| m.vfs.exists(p))
}

pub(crate) fn find_dll_path(m: &mut Machine, raw: &str) -> Option<String> {
    first_dll_path(m, raw).filter(|p| m.vfs.files.contains_key(p) || m.vfs.has_pending(p))
}

pub(crate) fn request_deferred_dll(m: &mut Machine, raw: &str) -> bool {
    if !m.vfs.has_deferred() {
        return false;
    }
    // The browser can supply one file per yield. Walk the import graph before
    // mapping anything so retries cannot leave data imports pointing at thunks
    // or invoke a DLL initializer twice.
    let mut pending = vec![raw.to_owned()];
    let mut seen = BTreeSet::new();
    while let Some(name) = pending.pop() {
        let key = module_key(&name);
        if hle::is_builtin_dll(&key) || m.win.loader.by_name(&key).is_some() || !seen.insert(key) {
            continue;
        }
        let Some(path) = first_dll_path(m, &name) else {
            continue;
        };
        if m.vfs.request_if_deferred(&path) {
            return true;
        }
        if let Some(bytes) = m.vfs.files.get(&path) {
            // The mapping pass remains responsible for reporting malformed images.
            if let Ok(deps) = pe::dependencies(bytes) {
                pending.extend(deps.into_iter().rev());
            }
        }
    }
    false
}

pub(crate) fn resolve_proc(
    m: &mut Machine,
    module_base: u32,
    proc_name: &str,
    depth: u32,
) -> Result<Option<u32>> {
    if depth > 16 {
        return Err("export forwarder cycle".into());
    }
    let hit = {
        let Some(mod_info) = m.win.loader.by_base(module_base) else {
            return Ok(None);
        };
        mod_info.exports.lookup(module_base, proc_name)
    };
    let Some(hit) = hit else {
        return Ok(None);
    };
    match hit {
        ExportHit::Addr(va) => Ok(Some(va)),
        ExportHit::Forward(dll, sym) => {
            if hle::is_builtin_dll(&module_key(&dll)) {
                if hle::signature(&Symbol {
                    dll: dll.clone(),
                    name: sym.clone(),
                })
                .is_none()
                {
                    return Err(format!("unimplemented forwarded API {dll}!{sym}"));
                }
                return m.imports.bind(&dll, &sym).map(Some);
            }
            let target_base = match m.win.loader.by_name(&dll) {
                Some(md) => md.base,
                None => match load_dll_recursive(m, &dll)? {
                    Some(b) => b,
                    None => return Err(format!("missing forwarded DLL {dll} for {sym}")),
                },
            };
            resolve_proc(m, target_base, &sym, depth + 1)
        }
    }
}

pub(crate) fn load_dll_recursive(m: &mut Machine, raw: &str) -> Result<Option<u32>> {
    let key = module_key(raw);
    if key.is_empty() {
        return Ok(None);
    }
    if let Some(existing) = m.win.loader.by_name(&key).map(|md| md.base) {
        return Ok(Some(existing));
    }
    if m.win.loader.loading.contains(&key) {
        return Ok(None);
    }
    let Some(path) = find_dll_path(m, raw) else {
        return Ok(None);
    };
    m.vfs.materialize(&path)?;
    let bytes = m
        .vfs
        .files
        .get(&path)
        .ok_or_else(|| format!("missing DLL {path}"))?
        .clone();
    let size = pe::image_size(&bytes)?;
    let base = m
        .virtual_mem
        .virtual_alloc(&mut m.memory, 0, size, 0x3000, 4)?;
    if base == 0 {
        return Err(format!("out of memory loading DLL {key}"));
    }
    let limit = base + size;
    // Keep the cycle guard active through recursive IAT binding as well.
    m.win.loader.loading.insert(key.clone());
    let result = bind_library(m, &bytes, &key, path, base, limit);
    m.win.loader.loading.remove(&key);
    if result.is_err() {
        let _ = m.virtual_mem.virtual_free(&mut m.memory, base, 0, 0x8000);
    }
    result
}

fn bind_library(
    m: &mut Machine,
    bytes: &[u8],
    key: &str,
    path: String,
    base: u32,
    limit: u32,
) -> Result<Option<u32>> {
    let mut deferred_imports = Vec::<(String, String, u32)>::new();
    let img = pe::load_with_resolver(bytes, &mut m.memory, limit, Some(base), &mut |d, p| {
        let dl = d.to_ascii_lowercase();
        if hle::signature(&Symbol {
            dll: dl.clone(),
            name: p.to_owned(),
        })
        .is_some()
        {
            m.imports.bind(&dl, p)
        } else {
            // Remember non-HLE imports to bind against guest DLLs after releasing borrow.
            let thunk = m.imports.bind(&dl, p)?;
            deferred_imports.push((dl, p.to_owned(), thunk));
            Ok(thunk)
        }
    })?;

    // Resolve non-HLE imports against already-loaded or VFS guest DLLs and patch IAT slots.
    if !deferred_imports.is_empty() {
        let mut patches = Vec::new();
        for (dll, sym, placeholder) in deferred_imports {
            let target_base = if let Some(md) = m.win.loader.by_name(&dll) {
                Some(md.base)
            } else {
                load_dll_recursive(m, &dll)?
            };
            if let Some(tb) = target_base {
                if let Some(va) = resolve_proc(m, tb, &sym, 0)? {
                    patches.push((placeholder, va));
                }
            }
        }
        if !patches.is_empty() {
            // Patch the IAT slots inside the loaded DLL image.
            patch_iat(&mut m.memory, base, img.end, &patches)?;
        }
    }
    patch_crt_data(m, base, img.end)?;

    let entry = img.entry;
    let rsrc = img.rsrc;
    m.win.loader.modules.push(LoadedModule {
        name: key.to_owned(),
        path,
        base,
        entry,
        rsrc,
        refs: 1,
        no_thread_calls: false,
        exports: img.exports,
    });
    if entry != 0 {
        m.win.loader.pending_init.push(base);
    }
    Ok(Some(base))
}

pub(crate) fn patch_crt_data(m: &mut Machine, base: u32, end: u32) -> Result<()> {
    let pe = m.memory.read_u32(base + 0x3c)?;
    let opt = base + pe + 24;
    let dirs = m.memory.read_u32(opt + 92)?;
    if dirs <= 1 {
        return Ok(());
    }
    let imp_rva = m.memory.read_u32(opt + 96 + 8)?;
    let imp_len = m.memory.read_u32(opt + 96 + 12)?;
    if imp_rva == 0 || imp_len == 0 {
        return Ok(());
    }
    let data_page = m.heap.alloc(&mut m.memory, 64, true)?;
    if data_page == 0 {
        return Ok(());
    }
    m.memory.write_u32(data_page, crate::runtime::CMD_A)?; // _acmdln -> char*
    m.memory.write_u32(data_page + 4, crate::runtime::CMD_W)?; // _wcmdln -> wchar_t*
    m.memory.write_u32(data_page + 8, 0)?; // _adjust_fdiv
    m.memory.write_u32(data_page + 12, 0)?; // _commode
    m.memory.write_u32(data_page + 16, 0)?; // _fmode
    let names = [
        ("_acmdln", data_page),
        ("_wcmdln", data_page + 4),
        ("_adjust_fdiv", data_page + 8),
        ("_commode", data_page + 12),
        ("_fmode", data_page + 16),
    ];
    let thunks: Vec<(u32, u32)> = names
        .iter()
        .filter_map(|&(nm, addr)| {
            let t = m.imports.find("msvcrt.dll", nm)?;
            Some((t, addr))
        })
        .collect();
    if thunks.is_empty() {
        m.heap.free(data_page);
        return Ok(());
    }
    patch_iat(&mut m.memory, base, end, &thunks)
}

// An IAT may occupy read-only data. Only grant write access for the
// loader write, preserving the original protection on both sides of a
// possible page boundary. The caller already read the complete slot.
fn write_iat_slot(mem: &mut crate::memory::Memory, slot: u32, value: u32) -> Result<()> {
    let bytes = value.to_le_bytes();
    let mut written = 0;
    while written < bytes.len() {
        let addr = slot + written as u32;
        let page = addr & !(PAGE - 1);
        let flags = mem.page_flags(addr).ok_or("invalid import page")?;
        let count = (bytes.len() - written).min((page + PAGE - addr) as usize);
        mem.protect(page, PAGE, flags | crate::memory::WRITE)?;
        let result = mem.write(addr, &bytes[written..written + count]);
        mem.protect(page, PAGE, flags)?;
        result?;
        written += count;
    }
    Ok(())
}

fn patch_iat(
    mem: &mut crate::memory::Memory,
    base: u32,
    end: u32,
    patches: &[(u32, u32)],
) -> Result<()> {
    let pe = mem.read_u32(base + 0x3c)? as usize;
    let opt = base + pe as u32 + 24;
    let dirs = mem.read_u32(opt + 92)?;
    if dirs <= 1 {
        return Ok(());
    }
    let imp_rva = mem.read_u32(opt + 96 + 8)?;
    let imp_len = mem.read_u32(opt + 96 + 12)?;
    if imp_rva == 0 || imp_len == 0 {
        return Ok(());
    }
    let mut pos = base.checked_add(imp_rva).ok_or("invalid import RVA")?;
    let imp_end = pos
        .checked_add(imp_len)
        .filter(|&v| v <= end)
        .ok_or("invalid import size")?;
    while imp_end - pos >= 20 {
        let lookup = mem.read_u32(pos)?;
        let name = mem.read_u32(pos + 12)?;
        let iat = mem.read_u32(pos + 16)?;
        if lookup == 0 && name == 0 && iat == 0 {
            break;
        }
        let mut slot = base.checked_add(iat).ok_or("invalid IAT RVA")?;
        while end.saturating_sub(slot) >= 4 {
            let cur = mem.read_u32(slot)?;
            if cur == 0 {
                break;
            }
            if let Some(&(_, real_va)) = patches.iter().find(|&&(ph, _)| ph == cur) {
                write_iat_slot(mem, slot, real_va)?;
            }
            slot += 4;
        }
        pos += 20;
    }
    Ok(())
}

fn finish_dll_init(m: &mut Machine, _call: &Call, result: u32) -> Result<InvokeOutcome> {
    if result == 0 {
        m.win.loader.pending_init.clear();
        m.win.loader.ret_stack.pop();
        return crate::win::fail(m, 1114, 0).map(InvokeOutcome::Done);
    }
    if !m.win.loader.pending_init.is_empty() {
        let next = m.win.loader.pending_init.remove(0);
        let entry = m.win.loader.by_base(next).map_or(0, |md| md.entry);
        if entry != 0 {
            return Ok(InvokeOutcome::Next {
                addr: entry,
                args: vec![next, 1, 0],
                abi: Abi::Stdcall,
            });
        }
    }
    Ok(InvokeOutcome::Done(
        m.win.loader.ret_stack.pop().unwrap_or(0),
    ))
}

pub(crate) fn load_library(m: &mut Machine, raw: &str) -> Result<Action> {
    let key = module_key(raw);
    if hle::is_builtin_dll(&key) {
        let handle = m.imports.ensure_module(&key)?;
        m.memory.expose_builtin(handle);
        return Ok(Action::Return(handle));
    }
    if let Some(md) = m.win.loader.modules.iter_mut().find(|md| md.name == key) {
        md.refs += 1;
        return Ok(Action::Return(md.base));
    }
    if request_deferred_dll(m, raw) {
        return Ok(Action::Wait);
    }
    let Some(base) = load_dll_recursive(m, raw)? else {
        return crate::win::fail(m, 126, 0).map(Action::Return);
    };
    if m.win.loader.pending_init.is_empty() {
        return Ok(Action::Return(base));
    }
    let first = m.win.loader.pending_init.remove(0);
    let entry = m.win.loader.by_base(first).map_or(0, |md| md.entry);
    if entry == 0 {
        return Ok(Action::Return(base));
    }
    m.win.loader.ret_stack.push(base);
    Ok(Action::Invoke {
        addr: entry,
        args: vec![first, 1, 0],
        abi: Abi::Stdcall,
        finish: finish_dll_init,
    })
}
