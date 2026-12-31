//! Win32 process services used by the MS runtime.
use crate::{vfs::Handle, Machine, Result};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
#[derive(Clone, Default)]
pub(crate) struct MutexState {
    pub owner: Option<u32>,
    pub depth: u32,
    pub abandoned: bool,
}

#[derive(Clone)]
pub(crate) struct SemaphoreState {
    pub count: i32,
    pub max: i32,
}

#[derive(Default)]
pub(crate) struct Clipboard {
    pub open_hwnd: Option<u32>,
    pub owner: u32,
    pub seq: u32,
    pub formats: std::collections::BTreeMap<u32, Vec<u8>>,
}

#[derive(Clone)]
pub(crate) struct ImageList {
    pub cx: i32,
    pub cy: i32,
    pub bk: u32,
    pub count: usize,
}

pub(crate) struct Ipc {
    pub events: BTreeMap<String, (bool, bool)>,
    pub shared_maps: BTreeMap<String, Vec<u8>>,
    pub anon_maps: BTreeMap<u32, Vec<u8>>,
    pub thread_msgs: VecDeque<(u32, [u32; 4])>,
    pub exited_pids: BTreeMap<u32, u32>,
    pub next_pid: u32,
    pub next_map_id: u32,
}

impl Default for Ipc {
    fn default() -> Self {
        Self {
            events: BTreeMap::new(),
            shared_maps: BTreeMap::new(),
            anon_maps: BTreeMap::new(),
            thread_msgs: VecDeque::new(),
            exited_pids: BTreeMap::new(),
            next_pid: 1,
            next_map_id: 1,
        }
    }
}

pub(crate) struct Process {
    pub pid: u32,
    pub main_tid: u32,
    pub ipc: Rc<RefCell<Ipc>>,
    pub registry: std::collections::BTreeMap<String, RegistryKey>,
    pub mutexes: std::collections::BTreeMap<String, MutexState>,
    pub semaphores: std::collections::BTreeMap<String, SemaphoreState>,
    pub imagelists: std::collections::BTreeMap<u32, ImageList>,
    pub clipboard: Clipboard,
    pub mmio: crate::hle::winmm::WinMm,
    pub loader: crate::loader::Loader,
    pub crt: crate::hle::msvcrt::Crt,
    pub env: std::collections::BTreeMap<String, String>,
    pub mappings: std::collections::BTreeMap<u32, crate::hle::win2k::MappedView>,
    pub sync_seq: u32,
    pub last_time_poll: u64,
    pub cursor: u32,
    pub show: i32,
    pub keys: [u8; 32],
    pub heaps: BTreeSet<u32>,
    tls: u64,
    pub filter: u32,
    pub error_mode: u32,
    pub defer_pos: std::collections::BTreeMap<u32, Vec<DeferPos>>,
    pub hooks: std::collections::BTreeMap<u32, (i32, u32, u32)>,
    pub atoms: std::collections::BTreeMap<u16, String>,
    pub item_data: std::collections::BTreeMap<(u32, usize), u32>,
    pub priority_class: u32,
    pub wsa_started: u32,
    #[cfg(not(target_arch = "wasm32"))]
    pub sockets: crate::hle::wsock::native::Sockets,
    pub pending_spawn: Option<(String, String, u32, bool)>,
    pub com_stack: Vec<ComActivation>,
    pub class_objects: std::collections::BTreeMap<u32, ClassObject>,
    pub window_enums: std::collections::BTreeMap<(u32, usize), std::vec::IntoIter<u32>>,
}

impl Default for Process {
    fn default() -> Self {
        Self {
            pid: 1,
            main_tid: 1,
            ipc: Rc::new(RefCell::new(Ipc::default())),
            registry: Default::default(),
            mutexes: Default::default(),
            semaphores: Default::default(),
            imagelists: Default::default(),
            clipboard: Default::default(),
            mmio: Default::default(),
            loader: Default::default(),
            crt: Default::default(),
            env: Default::default(),
            mappings: Default::default(),
            sync_seq: 0,
            last_time_poll: 0,
            cursor: 0,
            show: 0,
            keys: [0; 32],
            heaps: Default::default(),
            tls: 0,
            filter: 0,
            error_mode: 0,
            defer_pos: Default::default(),
            hooks: Default::default(),
            atoms: Default::default(),
            item_data: Default::default(),
            priority_class: 0,
            wsa_started: 0,
            #[cfg(not(target_arch = "wasm32"))]
            sockets: Default::default(),
            pending_spawn: None,
            com_stack: Default::default(),
            class_objects: Default::default(),
            window_enums: Default::default(),
        }
    }
}
pub(crate) struct ClassObject {
    pub clsid: String,
    pub unknown: u32,
    pub context: u32,
    pub flags: u32,
    pub consumed: bool,
}
pub(crate) struct ComActivation {
    pub stage: u8, // 0=DllMain, 1=DllGetClassObject/QueryInterface, 2=CreateInstance, 3=Release
    pub scratch: u32,
    pub rclsid: u32,
    pub unk_outer: u32,
    pub riid: u32,
    pub ppv: u32,
    pub cf: u32,
    pub hr: u32,
    pub dll_get_cf: u32,
    pub pending_dll: Vec<u32>,
}
pub type DeferPos = (u32, i32, i32, i32, i32, u32);
pub type RegistryKey = std::collections::BTreeMap<String, (u32, Vec<u8>)>;

pub(crate) fn seed_win2k_registry(reg: &mut std::collections::BTreeMap<String, RegistryKey>) {
    let sz = |s: &str| {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        (1u32, b) // REG_SZ
    };
    let dw = |v: u32| (4u32, v.to_le_bytes().to_vec()); // REG_DWORD
    let cv = reg
        .entry(r"80000002\software\microsoft\windows nt\currentversion".into())
        .or_default();
    for (k, v) in [
        ("currentversion", sz("5.0")),
        ("currentbuildnumber", sz("2195")),
        ("productname", sz("Microsoft Windows 2000")),
        ("csdversion", sz("Service Pack 4")),
        ("currenttype", sz("Uniprocessor Free")),
        ("systemroot", sz(r"C:\WINNT")),
        ("installdate", dw(946_684_800)),
    ] {
        cv.entry(k.into()).or_insert(v);
    }
    let cpu = reg
        .entry(r"80000002\hardware\description\system\centralprocessor\0".into())
        .or_default();
    for (k, v) in [
        ("identifier", sz("x86 Family 6 Model 3 Stepping 3")),
        ("vendoridentifier", sz("GenuineIntel")),
        ("~mhz", dw(1000)),
    ] {
        cpu.entry(k.into()).or_insert(v);
    }
    reg.entry(r"80000001\control panel\international".into())
        .or_default()
        .entry("locale".into())
        .or_insert_with(|| sz("00000409"));
}

pub(crate) fn create_mutex(m: &mut Machine, initial_owner: bool, raw_name: String) -> Result<u32> {
    let (key, exists) = if raw_name.is_empty() {
        m.win.sync_seq += 1;
        (format!("#mutex:{}", m.win.sync_seq), false)
    } else {
        let lower = raw_name.to_lowercase();
        let ex = m.win.mutexes.contains_key(&lower);
        (lower, ex)
    };
    let tid = m.sched.active_tid;
    if !exists {
        m.win.mutexes.insert(
            key.clone(),
            MutexState {
                owner: initial_owner.then_some(tid),
                depth: u32::from(initial_owner),
                abandoned: false,
            },
        );
    }
    let handle = m.handles.insert(Handle::Mutex(key));
    fail(m, if exists { 183 } else { 0 }, handle)
}

pub fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "GetLocalTime" | "LocalFree" | "FlushFileBuffers" | "DeleteFileA" => 1,
        "GetFileSize" | "LocalAlloc" | "WaitForSingleObject" | "GetCurrentDirectoryA" => 2,
        "CreateMutexA" => 3,
        "GetFileTime" | "CreateEventA" | "RaiseException" => 4,
        "CreateThread" => 6,
        "GetACP"
        | "GetOEMCP"
        | "TlsAlloc"
        | "GetCurrentThreadId"
        | "GetCurrentProcessId"
        | "GetCurrentProcess"
        | "GetEnvironmentStringsW"
        | "GetEnvironmentStringsA"
        | "GetEnvironmentStrings" => 0,
        "GetVersionExA"
        | "GetStartupInfoA"
        | "GetStartupInfoW"
        | "HeapDestroy"
        | "GetFileType"
        | "SetHandleCount"
        | "GetSystemTimeAsFileTime"
        | "TlsGetValue"
        | "TlsFree"
        | "InitializeCriticalSection"
        | "DeleteCriticalSection"
        | "EnterCriticalSection"
        | "TryEnterCriticalSection"
        | "LeaveCriticalSection"
        | "FreeEnvironmentStringsW"
        | "FreeEnvironmentStringsA"
        | "SetUnhandledExceptionFilter"
        | "LoadLibraryA"
        | "IsProcessorFeaturePresent" => 1,
        "TlsSetValue"
        | "GetCPInfo"
        | "IsBadReadPtr"
        | "IsBadWritePtr"
        | "InitializeCriticalSectionAndSpinCount" => 2,
        "GetModuleFileNameA" | "HeapCreate" | "HeapSize" => 3,
        "GetLocaleInfoA" | "GetStringTypeW" => 4,
        "GetStringTypeA" => 5,
        "MultiByteToWideChar" | "LCMapStringA" | "LCMapStringW" => 6,
        "WideCharToMultiByte" => 8,
        _ => return crate::hle::win2k::argc(n),
    })
}
pub(crate) fn fail(m: &mut Machine, err: u32, value: u32) -> Result<u32> {
    m.memory.write_u32(m.cpu.fs_base + 0x34, err)?;
    Ok(value)
}
pub(crate) fn ansi(m: &Machine, p: u32) -> Result<String> {
    let mut bytes = Vec::new();
    for i in 0..32768 {
        let c = m.memory.read_u8(p + i)?;
        if c == 0 {
            return Ok(encoding_rs::SHIFT_JIS
                .decode_without_bom_handling(&bytes)
                .0
                .into_owned());
        }
        bytes.push(c);
    }
    Err("unterminated ANSI string".into())
}
pub(crate) fn copy_a(m: &mut Machine, s: &str, p: u32, cap: u32) -> Result<u32> {
    let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(s);
    let n = bytes.len() as u32;
    if cap <= n {
        return Ok(n + 1);
    }
    m.memory.write(p, &bytes)?;
    m.memory.write_u8(p + n, 0)?;
    Ok(n)
}
fn convert(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let wide = n.ends_with('W') || n == "WideCharToMultiByte";
    let out_wide = n.ends_with('W') || n == "MultiByteToWideChar";
    let cp = match a[0] {
        65001 => encoding_rs::UTF_8,
        1252 => encoding_rs::WINDOWS_1252,
        _ => encoding_rs::SHIFT_JIS,
    };
    let len = a[3];
    if len > 1 << 24 && len != u32::MAX {
        return fail(m, 87, 0);
    }
    let mut s = if len == u32::MAX {
        let mut text = if wide {
            m.memory.string(a[2], true)?
        } else {
            ansi(m, a[2])?
        };
        text.push('\0');
        text
    } else if wide {
        String::from_utf16_lossy(
            &m.memory
                .bytes(a[2], len as usize * 2)?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        cp.decode_without_bom_handling(m.memory.bytes(a[2], len as usize)?)
            .0
            .into_owned()
    };
    if n.starts_with("LCMap") {
        if a[1] & 0x200 != 0 {
            s = s.to_uppercase()
        }
        if a[1] & 0x100 != 0 {
            s = s.to_lowercase()
        }
    }
    let bytes: Vec<u8> = if out_wide {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        let (b, _, loss) = cp.encode(&s);
        if n == "WideCharToMultiByte" && a[7] != 0 {
            m.memory.write_u32(a[7], loss as u32)?
        }
        if loss {
            let mut out = Vec::new();
            for ch in s.chars() {
                let mut temp = [0; 4];
                let (b, _, err) = cp.encode(ch.encode_utf8(&mut temp));
                if err {
                    out.push(if a.len() > 6 && a[6] != 0 {
                        m.memory.read_u8(a[6])?
                    } else {
                        b'?'
                    })
                } else {
                    out.extend_from_slice(&b)
                }
            }
            out
        } else {
            b.into_owned()
        }
    };
    let count = bytes.len() as u32 / if out_wide { 2 } else { 1 };
    if a[5] != 0 {
        if a[5] < count {
            return fail(m, 122, 0);
        }
        m.memory.write(a[4], &bytes)?;
    }
    Ok(count)
}
pub fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let h = a.first().copied().unwrap_or(0);
    let mem = &mut m.memory;
    Ok(match n {
        "CreateMutexA" => {
            let name = if a[2] != 0 {
                ansi(m, a[2])?
            } else {
                String::new()
            };
            return create_mutex(m, a[1] != 0, name);
        }
        "CreateEventA" => {
            let name = if a[3] != 0 {
                ansi(m, a[3])?
            } else {
                String::new()
            };
            let (manual, signaled) = (a[1] != 0, a[2] != 0);
            let named = if !name.is_empty() {
                let key = name.to_ascii_lowercase();
                let mut ipc = m.win.ipc.borrow_mut();
                if ipc.events.contains_key(&key) {
                    drop(ipc);
                    let _ = fail(m, 183, 0)?; // ERROR_ALREADY_EXISTS
                } else {
                    ipc.events.insert(key.clone(), (manual, signaled));
                }
                Some(key)
            } else {
                None
            };
            m.handles.insert(Handle::Event {
                manual,
                signaled,
                name: named,
            })
        }
        "CreateThread" => {
            let tid = m.spawn_thread(a[1], a[2], a[3])?;
            if a[4] & 4 != 0 {
                m.sched.threads.get_mut(&tid).unwrap().suspend_count = 1;
            }
            if a[5] != 0 {
                m.memory.write_u32(a[5], tid)?;
            }
            m.handles.insert(Handle::Thread(tid))
        }
        "WaitForSingleObject" => return Err("WaitForSingleObject routed via hle".into()),
        "GetFileSize" => {
            let Some(Handle::File { path, .. }) = m.handles.table.get(&h) else {
                return fail(m, 6, u32::MAX);
            };
            if a[1] != 0 {
                mem.write_u32(a[1], 0)?;
            }
            let Some(len) = m.vfs.file_size(path) else {
                return fail(m, 6, u32::MAX);
            };
            len as u32
        }
        "GetFileTime" => {
            for &p in &a[1..] {
                if p != 0 {
                    mem.write(p, &132223104000000000u64.to_le_bytes())?;
                }
            }
            1
        }
        "GetLocalTime" => {
            for (i, x) in crate::hle::win2k::clock_fields(m.clock_us)
                .into_iter()
                .enumerate()
            {
                mem.write_u16(h + i as u32 * 2, x)?;
            }
            0
        }
        "FlushFileBuffers" => m.handles.table.contains_key(&h) as u32,
        "GetCurrentDirectoryA" => {
            let cwd = m.vfs.cwd.replace('/', "\\");
            copy_a(m, &cwd, a[1], h)?
        }
        "LocalAlloc" => m.heap.alloc(mem, a[1], h & 0x40 != 0)?,
        "LocalFree" => {
            if m.heap.free(h) {
                0
            } else {
                h
            }
        }
        "DeleteFileA" => {
            let path = m.vfs.resolve(&ansi(m, h)?);
            m.vfs.materialize(&path)?;
            if m.handles
                .table
                .values()
                .any(|item| matches!(item,Handle::File{path:p,..}if p==&path))
            {
                return fail(m, 32, 0);
            }
            if !m.vfs.remove_overlay(&path) {
                return fail(m, 2, 0);
            }
            1
        }
        "GetVersionExA" => {
            let size = mem.read_u32(h)?;
            if !matches!(size, 148 | 156) {
                return fail(m, 87, 0);
            }
            mem.bytes_mut(h, size as usize)?.fill(0);
            // Windows 2000 Professional NT 5.0 Build 2195 Service Pack 4
            for (i, x) in [size, 5, 0, 2195, 2].into_iter().enumerate() {
                mem.write_u32(h + i as u32 * 4, x)?;
            }
            mem.write(h + 20, b"Service Pack 4\0")?;
            if size == 156 {
                mem.write_u16(h + 148, 4)?; // wServicePackMajor
                mem.write_u16(h + 150, 0)?; // wServicePackMinor
                mem.write_u8(h + 154, 1)?; // wProductType = VER_NT_WORKSTATION
            }
            1
        }
        "GetStartupInfoA" | "GetStartupInfoW" => {
            mem.bytes_mut(h, 68)?.fill(0);
            mem.write_u32(h, 68)?;
            mem.write_u16(h + 48, 1)?;
            0
        }
        "GetCurrentThreadId" => {
            if m.sched.active_tid == crate::thread::MAIN_TID {
                m.win.main_tid
            } else {
                m.sched.active_tid
            }
        }
        "GetCurrentProcessId" => m.win.pid,
        "IsProcessorFeaturePresent" => matches!(h, 3 | 6 | 10) as u32, // MMX, SSE (XMMI), SSE2 (XMMI64)
        "GetCurrentProcess" => u32::MAX,
        "GetSystemTimeAsFileTime" => {
            mem.write(h, &(132223104000000000u64 + m.clock_us * 10).to_le_bytes())?;
            0
        }
        "GetModuleFileNameA" => {
            let path = if h == 0 || h == m.base {
                m.path.clone()
            } else if let Some(md) = m.win.loader.by_base(h) {
                md.path.replace('/', "\\")
            } else {
                return fail(m, 126, 0);
            };
            copy_a(m, &path, a[1], a[2])?
        }
        "GetFileType" => match m.handles.table.get(&h) {
            Some(Handle::File { .. }) => 1,
            Some(_) => 2,
            None => 0,
        },
        "SetHandleCount" => h.min(2048),
        "HeapCreate" => {
            let p = m.heap.alloc(mem, 32, true)?;
            if p != 0 {
                m.win.heaps.insert(p);
            }
            p
        }
        "HeapSize" => m.heap.size(a[2]).unwrap_or(u32::MAX),
        "HeapDestroy" => (m.win.heaps.remove(&h) && m.heap.free(h)) as u32,
        "TlsAlloc" => {
            let i = m.win.tls.trailing_ones();
            if i >= 64 {
                return fail(m, 8, u32::MAX);
            }
            m.win.tls |= 1 << i;
            mem.write_u32(m.cpu.fs_base + 0xe10 + 4 * i, 0)?;
            i
        }
        "TlsFree" | "TlsGetValue" | "TlsSetValue" => {
            if h >= 64 || m.win.tls & (1 << h) == 0 {
                return fail(m, 87, 0);
            }
            let p = m.cpu.fs_base + 0xe10 + 4 * h;
            match n {
                "TlsFree" => {
                    m.win.tls &= !(1 << h);
                    1
                }
                "TlsSetValue" => {
                    mem.write_u32(p, a[1])?;
                    1
                }
                _ => {
                    mem.write_u32(m.cpu.fs_base + 0x34, 0)?;
                    mem.read_u32(p)?
                }
            }
        }
        "InitializeCriticalSection" | "DeleteCriticalSection" => {
            mem.bytes_mut(h, 24)?.fill(0);
            mem.write_u32(h + 4, u32::MAX)?;
            0
        }
        "InitializeCriticalSectionAndSpinCount" => {
            mem.bytes_mut(h, 24)?.fill(0);
            mem.write_u32(h + 4, u32::MAX)?;
            mem.write_u32(h + 20, a[1])?;
            1
        }
        "TryEnterCriticalSection" => {
            m.acquire_critical_section(h, m.sched.active_tid, false)? as u32
        }
        "LeaveCriticalSection" => {
            mem.check_write(h, 16)?;
            let depth = mem.read_u32(h + 8)?;
            if depth != 0 && mem.read_u32(h + 12)? == m.sched.active_tid {
                let count = mem.read_u32(h + 4)?;
                mem.write_u32(h + 4, count.wrapping_sub(1))?;
                mem.write_u32(h + 8, depth - 1)?;
                if depth == 1 {
                    mem.write_u32(h + 12, 0)?;
                    m.sched.dirty |= count != 0;
                }
            }
            0
        }
        "GetEnvironmentStringsW" | "GetEnvironmentStringsA" | "GetEnvironmentStrings" => {
            // A DLL's CRT takes its own snapshot, including changes made by the EXE.
            let mut block = String::new();
            for (key, value) in &m.win.env {
                block.push_str(key);
                block.push('=');
                block.push_str(value);
                block.push('\0');
            }
            if block.is_empty() {
                block.push('\0');
            }
            block.push('\0');
            let bytes: Vec<u8> = if n.ends_with('W') {
                block.encode_utf16().flat_map(u16::to_le_bytes).collect()
            } else {
                encoding_rs::SHIFT_JIS.encode(&block).0.into_owned()
            };
            let ptr = m.heap.alloc(
                mem,
                bytes
                    .len()
                    .try_into()
                    .map_err(|_| "environment too large")?,
                false,
            )?;
            if ptr != 0 {
                mem.write(ptr, &bytes)?;
            }
            ptr
        }
        "FreeEnvironmentStringsW" | "FreeEnvironmentStringsA" => m.heap.free(h) as u32,
        "SetUnhandledExceptionFilter" => std::mem::replace(&mut m.win.filter, h),
        "IsBadReadPtr" => mem.bytes(h, a[1] as usize).is_err() as u32,
        "IsBadWritePtr" => mem.bytes_mut(h, a[1] as usize).is_err() as u32,
        "GetACP" | "GetOEMCP" => 932,
        "GetCPInfo" => {
            let p = a[1];
            mem.bytes_mut(p, 20)?.fill(0);
            let dbcs = matches!(h, 0 | 1 | 932);
            mem.write_u32(p, if dbcs { 2 } else { 1 })?;
            mem.write_u8(p + 4, b'?')?;
            if dbcs {
                mem.write(p + 6, &[0x81, 0x9f, 0xe0, 0xfc])?;
            }
            1
        }
        "MultiByteToWideChar" | "WideCharToMultiByte" | "LCMapStringA" | "LCMapStringW" => {
            convert(m, n, a)?
        }
        "GetLocaleInfoA" => {
            let value = match a[1] & 0xffff {
                0x1004 => "932",
                1 => "0411",
                0x1001 => "0411",
                0xb => "932",
                0x14 => ".",
                0x15 => ",",
                _ => return fail(m, 1004, 0),
            };
            if a[3] == 0 {
                return Ok(value.len() as u32 + 1);
            }
            if a[3] <= value.len() as u32 {
                return fail(m, 122, 0);
            }
            copy_a(m, value, a[2], a[3])? + 1
        }
        "GetStringTypeA" | "GetStringTypeW" => {
            let w = n.ends_with('W');
            let j = (!w) as usize;
            let count = a[j + 2];
            if count > 65536 {
                return fail(m, 87, 0);
            }
            for i in 0..count {
                let c = if w {
                    mem.read_u16(a[j + 1] + i * 2)?
                } else {
                    mem.read_u8(a[j + 1] + i)? as u16
                };
                let c = char::from_u32(c as u32).unwrap_or('\u{fffd}');
                let mask = c.is_uppercase() as u16
                    | (c.is_lowercase() as u16) << 1
                    | (c.is_ascii_digit() as u16) << 2
                    | (c.is_whitespace() as u16) << 3
                    | (c.is_ascii_punctuation() as u16) << 4
                    | (c.is_control() as u16) << 5
                    | (matches!(c, ' ' | '\t') as u16) << 6
                    | (c.is_ascii_hexdigit() as u16) << 7
                    | (c.is_alphabetic() as u16) << 8;
                mem.write_u16(a[j + 3] + 2 * i, mask)?;
            }
            1
        }
        "LoadLibraryA" => return Err("LoadLibraryA routed via hle".into()),
        _ => return crate::hle::win2k::invoke(m, n, a),
    })
}
