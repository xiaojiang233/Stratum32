//! High-frequency Windows 2000 kernel32.dll services:
//! INI profiles, directory search/metadata, file mappings, sync/atomics, env, and lstr*.
use crate::{
    vfs::{FindEntry, Handle},
    win::{ansi, copy_a, fail},
    Machine, Result,
};

#[derive(Clone)]
pub(crate) struct MappedView {
    pub path: String,
    pub size: u32,
    pub writable: bool,
    pub ipc_id: u32,
    pub name: Option<String>,
}

pub(crate) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "GetVersion"
        | "GetSystemDefaultLCID"
        | "GetUserDefaultLCID"
        | "GetUserDefaultLangID"
        | "GetSystemDefaultLangID"
        | "GetUserDefaultUILanguage"
        | "GetSystemDefaultUILanguage"
        | "GetThreadLocale"
        | "GetCurrentThread"
        | "GetErrorMode"
        | "SetFileApisToOEM"
        | "AreFileApisANSI"
        | "DebugBreak"
        | "AllocConsole"
        | "FreeConsole" => 0,
        "FindClose"
        | "RemoveDirectoryA"
        | "RemoveDirectoryW"
        | "DeleteFileW"
        | "CreateDirectoryW"
        | "SetCurrentDirectoryA"
        | "SetCurrentDirectoryW"
        | "GetFileAttributesA"
        | "GetFileAttributesW"
        | "SetEvent"
        | "ResetEvent"
        | "PulseEvent"
        | "ReleaseMutex"
        | "InterlockedIncrement"
        | "InterlockedDecrement"
        | "UnmapViewOfFile"
        | "FreeLibrary"
        | "LoadLibraryW"
        | "lstrlenA"
        | "lstrlenW"
        | "OutputDebugStringA"
        | "OutputDebugStringW"
        | "GlobalFree"
        | "GlobalLock"
        | "GlobalUnlock"
        | "GlobalSize"
        | "GlobalCompact"
        | "GlobalHandle"
        | "LocalFree"
        | "LocalLock"
        | "LocalUnlock"
        | "LocalSize"
        | "SetEndOfFile"
        | "FreeResource"
        | "LockResource"
        | "UnhandledExceptionFilter"
        | "IsDBCSLeadByte"
        | "GetVersionExW"
        | "GetSystemInfo"
        | "GlobalMemoryStatus"
        | "GlobalMemoryStatusEx"
        | "IsBadCodePtr"
        | "DisableThreadLibraryCalls"
        | "GetSystemTime"
        | "ExitThread"
        | "SetErrorMode"
        | "GetProcessVersion"
        | "InitializeSListHead"
        | "SetDefaultDllDirectories"
        | "SetThreadLocale"
        | "GlobalAddAtomA"
        | "GlobalAddAtomW"
        | "GlobalFindAtomA"
        | "GlobalFindAtomW"
        | "GlobalDeleteAtom"
        | "ConvertDefaultLocale"
        | "GetPriorityClass"
        | "GetDriveTypeA"
        | "GetDriveTypeW"
        | "IsValidCodePage"
        | "GetTimeZoneInformation"
        | "ClearCommBreak"
        | "SetCommBreak"
        | "_lclose" => 1,
        "FindFirstFileA"
        | "FindFirstFileW"
        | "FindNextFileA"
        | "FindNextFileW"
        | "GetSystemDirectoryA"
        | "GetSystemDirectoryW"
        | "GetWindowsDirectoryA"
        | "GetWindowsDirectoryW"
        | "GetSystemWindowsDirectoryA"
        | "GetSystemWindowsDirectoryW"
        | "GetCurrentDirectoryW"
        | "GetTempPathA"
        | "GetTempPathW"
        | "SetFileAttributesA"
        | "SetFileAttributesW"
        | "MoveFileA"
        | "MoveFileW"
        | "SetEnvironmentVariableA"
        | "SetEnvironmentVariableW"
        | "GetComputerNameA"
        | "SleepEx"
        | "InterlockedExchange"
        | "lstrcpyA"
        | "lstrcpyW"
        | "lstrcatA"
        | "lstrcatW"
        | "lstrcmpA"
        | "lstrcmpW"
        | "lstrcmpiA"
        | "lstrcmpiW"
        | "GlobalAlloc"
        | "LocalAlloc"
        | "LoadResource"
        | "SizeofResource"
        | "TerminateProcess"
        | "SetStdHandle"
        | "SetThreadPriority"
        | "WinExec"
        | "SetConsoleCtrlHandler"
        | "GetConsoleMode"
        | "SetConsoleMode"
        | "CompareFileTime"
        | "FileTimeToSystemTime"
        | "SystemTimeToFileTime"
        | "FileTimeToLocalFileTime"
        | "LocalFileTimeToFileTime"
        | "EnumSystemCodePagesA"
        | "EnumSystemCodePagesW"
        | "IsValidLocale"
        | "SetPriorityClass"
        | "GetExitCodeProcess"
        | "GetLogicalDriveStringsA"
        | "GetLogicalDriveStringsW"
        | "GetFileInformationByHandle"
        | "FatalAppExitA"
        | "EnumSystemLocalesA"
        | "GetNumberOfConsoleInputEvents"
        | "EscapeCommFunction"
        | "GetCommState"
        | "PurgeComm"
        | "GetCommMask"
        | "GetCommModemStatus"
        | "SetCommTimeouts"
        | "SetCommState"
        | "_lopen" => 2,
        "CopyFileA"
        | "CopyFileW"
        | "ReleaseSemaphore"
        | "VirtualQuery"
        | "CreateMutexW"
        | "GetEnvironmentVariableA"
        | "GetEnvironmentVariableW"
        | "ExpandEnvironmentStringsA"
        | "GetModuleFileNameW"
        | "InterlockedCompareExchange"
        | "MulDiv"
        | "lstrcpynA"
        | "lstrcpynW"
        | "GlobalReAlloc"
        | "LocalReAlloc"
        | "FindResourceA"
        | "FindResourceW"
        | "GetProfileIntA"
        | "GetProfileIntW"
        | "WriteProfileStringA"
        | "WriteProfileStringW"
        | "OpenFile"
        | "DosDateTimeToFileTime"
        | "FileTimeToDosDateTime"
        | "OpenEventA"
        | "OpenMutexA"
        | "OpenMutexW"
        | "OpenFileMappingA"
        | "LoadLibraryExA"
        | "LoadLibraryExW"
        | "InitializeCriticalSectionEx"
        | "GetShortPathNameA"
        | "GetShortPathNameW"
        | "GlobalGetAtomNameA"
        | "GlobalGetAtomNameW"
        | "HeapValidate"
        | "FlushInstructionCache"
        | "ClearCommError"
        | "SetupComm"
        | "_lread"
        | "_hread"
        | "_llseek" => 3,
        "GetFullPathNameA"
        | "GetFullPathNameW"
        | "GetPrivateProfileIntA"
        | "GetPrivateProfileIntW"
        | "WritePrivateProfileStringA"
        | "WritePrivateProfileStringW"
        | "WaitForMultipleObjects"
        | "CreateEventW"
        | "CreateSemaphoreA"
        | "CreateSemaphoreW"
        | "VirtualProtect"
        | "SetFileTime"
        | "GetTempFileNameA"
        | "GetTempFileNameW"
        | "VerSetConditionMask"
        | "VerifyVersionInfoA"
        | "VerifyVersionInfoW"
        | "GetDiskFreeSpaceExA"
        | "GetDiskFreeSpaceExW"
        | "RtlUnwind"
        | "GetLocaleInfoA"
        | "GetLocaleInfoW"
        | "GetOverlappedResult"
        | "PeekConsoleInputA"
        | "ReadConsoleInputA" => 4,
        "MapViewOfFile" | "GetProfileStringA" | "GetProfileStringW" | "GetProcessTimes"
        | "WriteConsoleA" => 5,
        "GetPrivateProfileStringA"
        | "GetPrivateProfileStringW"
        | "CreateFileMappingA"
        | "CreateFileMappingW"
        | "SearchPathA"
        | "SearchPathW"
        | "MapViewOfFileEx"
        | "CompareStringA"
        | "CompareStringW"
        | "GetTimeFormatA"
        | "GetDateFormatA" => 6,
        "FormatMessageA" | "FormatMessageW" => 7,
        "GetDiskFreeSpaceA" | "GetDiskFreeSpaceW" => 5,
        "GetVolumeInformationA" | "GetVolumeInformationW" => 8,
        "DeviceIoControl" => 8,
        "CreateProcessA" | "CreateProcessW" => 10,
        _ => return None,
    })
}

fn copy_w(m: &mut Machine, s: &str, p: u32, cap: u32) -> Result<u32> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let n = units.len() as u32;
    if cap == 0 || cap <= n {
        return Ok(n + 1);
    }
    for (i, &u) in units.iter().enumerate() {
        m.memory.write_u16(p + i as u32 * 2, u)?;
    }
    m.memory.write_u16(p + n * 2, 0)?;
    Ok(n)
}

fn read_str(m: &Machine, p: u32, wide: bool) -> Result<String> {
    if wide {
        m.memory.string(p, true)
    } else {
        ansi(m, p)
    }
}

fn flags_to_protect(flags: u8) -> u32 {
    match (
        flags & crate::memory::READ != 0,
        flags & crate::memory::WRITE != 0,
        flags & crate::memory::EXEC != 0,
    ) {
        (false, false, false) => 0x01, // PAGE_NOACCESS
        (true, false, false) => 0x02,  // PAGE_READONLY
        (_, true, false) => 0x04,      // PAGE_READWRITE
        (_, false, true) => 0x20,      // PAGE_EXECUTE_READ
        (_, true, true) => 0x40,       // PAGE_EXECUTE_READWRITE
    }
}

fn write_str(m: &mut Machine, s: &str, p: u32, cap: u32, wide: bool) -> Result<u32> {
    if wide {
        copy_w(m, s, p, cap)
    } else {
        copy_a(m, s, p, cap)
    }
}

fn wildcard_match(pat: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (
        pat.to_lowercase().chars().collect(),
        text.to_lowercase().chars().collect(),
    );
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            match_ti = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn write_find_data(m: &mut Machine, p: u32, entry: &FindEntry, wide: bool) -> Result<()> {
    let size = if wide { 592 } else { 320 };
    m.memory.bytes_mut(p, size)?.fill(0);
    m.memory.write_u32(p, 0x80)?; // FILE_ATTRIBUTE_NORMAL
    m.memory.write_u32(p + 32, entry.size)?;
    if wide {
        copy_w(m, &entry.name, p + 44, 260)?;
    } else {
        copy_a(m, &entry.name, p + 44, 260)?;
    }
    Ok(())
}

fn parse_ini_section(text: &str, section: &str) -> Vec<(String, String)> {
    let target = section.to_ascii_lowercase();
    let mut active = false;
    let mut pairs = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with(';') || t.starts_with('#') {
            continue;
        }
        if let Some(rest) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            active = rest.trim().to_ascii_lowercase() == target;
            continue;
        }
        if active {
            if let Some((k, v)) = t.split_once('=') {
                pairs.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    pairs
}

fn ini_write(text: &str, section: &str, key: Option<&str>, val: Option<&str>) -> String {
    let target = section.to_ascii_lowercase();
    let mut out = Vec::<String>::new();
    let mut in_sec = false;
    let mut saw_sec = false;
    let mut wrote_key = false;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if in_sec && !wrote_key {
                if let (Some(k), Some(v)) = (key, val) {
                    out.push(format!("{k}={v}"));
                    wrote_key = true;
                }
            }
            in_sec = rest.trim().to_ascii_lowercase() == target;
            if in_sec {
                saw_sec = true;
                if key.is_none() {
                    // Delete entire section.
                    continue;
                }
            }
            out.push(line.to_string());
            continue;
        }
        if in_sec {
            if key.is_none() {
                continue;
            }
            if let (Some(k), Some(v)) = (key, t.split_once('=')) {
                if v.0.trim().eq_ignore_ascii_case(k) {
                    if let Some(new_v) = val {
                        out.push(format!("{k}={new_v}"));
                    }
                    wrote_key = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    if in_sec && !wrote_key {
        if let (Some(k), Some(v)) = (key, val) {
            out.push(format!("{k}={v}"));
        }
    } else if !saw_sec {
        if let (Some(k), Some(v)) = (key, val) {
            out.push(format!("[{section}]"));
            out.push(format!("{k}={v}"));
        }
    }
    let mut s = out.join("\r\n");
    if !s.is_empty() {
        s.push_str("\r\n");
    }
    s
}

pub(crate) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<u32> {
    let wide = n.ends_with('W');
    match n {
        "GetVersion" => Ok(0x0893_0005), // Windows 2000 NT 5.0 Build 2195
        "GetVersionExW" => {
            let h = a[0];
            let size = m.memory.read_u32(h)?;
            if !matches!(size, 276 | 284) {
                return fail(m, 87, 0);
            }
            m.memory.bytes_mut(h, size as usize)?.fill(0);
            for (i, x) in [size, 5, 0, 2195, 2].into_iter().enumerate() {
                m.memory.write_u32(h + i as u32 * 4, x)?;
            }
            copy_w(m, "Service Pack 4", h + 20, 128)?;
            if size == 284 {
                m.memory.write_u16(h + 276, 4)?; // wServicePackMajor
                m.memory.write_u16(h + 278, 0)?; // wServicePackMinor
                m.memory.write_u8(h + 282, 1)?; // wProductType = VER_NT_WORKSTATION
            }
            Ok(1)
        }
        "GetSystemInfo" => {
            let p = a[0];
            m.memory.bytes_mut(p, 36)?.fill(0);
            m.memory.write_u16(p, 0)?; // PROCESSOR_ARCHITECTURE_INTEL
            m.memory.write_u32(p + 4, crate::memory::PAGE)?;
            m.memory.write_u32(p + 8, 0x0001_0000)?; // lpMinimumApplicationAddress
            m.memory.write_u32(p + 12, 0x7ffe_ffff)?; // lpMaximumApplicationAddress
            m.memory.write_u32(p + 16, 1)?; // dwActiveProcessorMask
            m.memory.write_u32(p + 20, 1)?; // dwNumberOfProcessors
            m.memory.write_u32(p + 24, 586)?; // PROCESSOR_INTEL_PENTIUM
            m.memory.write_u32(p + 28, 0x10000)?; // dwAllocationGranularity
            m.memory.write_u16(p + 32, 6)?; // wProcessorLevel
            m.memory.write_u16(p + 34, 0x0303)?; // wProcessorRevision
            Ok(0)
        }
        "GlobalMemoryStatus" => {
            let p = a[0];
            let total = m.memory.size();
            let avail = total / 2;
            m.memory.bytes_mut(p, 32)?.fill(0);
            m.memory.write_u32(p, 32)?;
            m.memory.write_u32(p + 4, 50)?; // dwMemoryLoad
            m.memory.write_u32(p + 8, total)?;
            m.memory.write_u32(p + 12, avail)?;
            m.memory.write_u32(p + 16, total)?;
            m.memory.write_u32(p + 20, avail)?;
            m.memory.write_u32(p + 24, 0x7fff_0000)?;
            m.memory
                .write_u32(p + 28, 0x7fff_0000 - total.min(0x7000_0000))?;
            Ok(0)
        }
        "GlobalMemoryStatusEx" => {
            let p = a[0];
            if m.memory.read_u32(p)? != 64 {
                return fail(m, 87, 0);
            }
            let total = m.memory.size() as u64;
            let avail = total / 2;
            m.memory.bytes_mut(p, 64)?.fill(0);
            m.memory.write_u32(p, 64)?;
            m.memory.write_u32(p + 4, 50)?;
            m.memory.write(p + 8, &total.to_le_bytes())?;
            m.memory.write(p + 16, &avail.to_le_bytes())?;
            m.memory.write(p + 24, &total.to_le_bytes())?;
            m.memory.write(p + 32, &avail.to_le_bytes())?;
            m.memory.write(p + 40, &0x7fff_0000u64.to_le_bytes())?;
            m.memory.write(
                p + 48,
                &(0x7fff_0000u64 - total.min(0x7000_0000)).to_le_bytes(),
            )?;
            Ok(1)
        }
        "IsBadCodePtr" => {
            if a[0] == 0 {
                return Ok(1);
            }
            Ok(m.memory
                .page_flags(a[0])
                .is_none_or(|f| f & crate::memory::READ == 0) as u32)
        }
        "VirtualProtect" => {
            let (addr, size, prot, old_ptr) = (a[0], a[1], a[2], a[3]);
            if old_ptr == 0 || size == 0 {
                return fail(m, 87, 0);
            }
            let Some(old_flags) = m.memory.page_flags(addr) else {
                return fail(m, 487, 0);
            };
            let new_flags = match prot & 0xff {
                0x01 => 0,                                              // PAGE_NOACCESS
                0x02 => crate::memory::READ,                            // PAGE_READONLY
                0x04 | 0x08 => crate::memory::RW, // PAGE_READWRITE / WRITECOPY
                0x10 => crate::memory::READ | crate::memory::EXEC, // PAGE_EXECUTE
                0x20 => crate::memory::READ | crate::memory::EXEC, // PAGE_EXECUTE_READ
                0x40 | 0x80 => crate::memory::RW | crate::memory::EXEC, // PAGE_EXECUTE_READWRITE
                _ => return fail(m, 87, 0),
            };
            let page_start = addr & !(crate::memory::PAGE - 1);
            let Some(end) = addr.checked_add(size) else {
                return fail(m, 487, 0);
            };
            let page_end = (end + crate::memory::PAGE - 1) & !(crate::memory::PAGE - 1);
            // Validate and write lpflOldProtect before removing write access on target pages.
            m.memory.write_u32(old_ptr, flags_to_protect(old_flags))?;
            if m.memory
                .protect(page_start, page_end - page_start, new_flags)
                .is_err()
            {
                return fail(m, 487, 0);
            }
            Ok(1)
        }
        "VirtualQuery" => {
            let (addr, buf, len) = (a[0], a[1], a[2]);
            if len < 28 || buf == 0 {
                return fail(m, 87, 0);
            }
            let Some(flags) = m.memory.page_flags(addr) else {
                return fail(m, 87, 0);
            };
            let base = addr & !(crate::memory::PAGE - 1);
            let mut end = base + crate::memory::PAGE;
            while end < m.memory.size() && m.memory.page_flags(end) == Some(flags) {
                end += crate::memory::PAGE;
            }
            let prot = flags_to_protect(flags);
            let state = if flags == 0 { 0x10000 } else { 0x1000 }; // MEM_FREE / MEM_COMMIT
            m.memory.bytes_mut(buf, 28)?.fill(0);
            m.memory.write_u32(buf, base)?;
            m.memory
                .write_u32(buf + 4, if flags == 0 { 0 } else { base })?;
            m.memory.write_u32(buf + 8, prot)?;
            m.memory.write_u32(buf + 12, end - base)?;
            m.memory.write_u32(buf + 16, state)?;
            m.memory.write_u32(buf + 20, prot)?;
            m.memory
                .write_u32(buf + 24, if flags == 0 { 0 } else { 0x20000 })?; // MEM_PRIVATE
            Ok(28)
        }
        "DisableThreadLibraryCalls" => {
            if let Some(md) = m.win.loader.by_base_mut(a[0]) {
                md.no_thread_calls = true;
                Ok(1)
            } else {
                fail(m, 126, 0)
            }
        }
        "FormatMessageA" | "FormatMessageW" => {
            let flags = a[0];
            let msg = if flags & 0x0400 != 0 && a[1] != 0 {
                read_str(m, a[1], wide)?
            } else {
                format!("Error {}", a[2])
            };
            if flags & 0x0100 != 0 {
                // FORMAT_MESSAGE_ALLOCATE_BUFFER
                let need = (msg.len() as u32 + 2) * if wide { 2 } else { 1 };
                let p = m.heap.alloc(&mut m.memory, need, true)?;
                let n = write_str(m, &msg, p, need / if wide { 2 } else { 1 }, wide)?;
                m.memory.write_u32(a[4], p)?;
                Ok(n)
            } else {
                write_str(m, &msg, a[4], a[5], wide)
            }
        }
        "GetLocaleInfoA" | "GetLocaleInfoW" => {
            let val = match a[1] & 0xfff {
                0x000e => ".", // LOCALE_SDECIMAL
                0x000f => ",", // LOCALE_STHOUSAND
                0x001d => "/", // LOCALE_SDATE
                0x001e => ":", // LOCALE_STIME
                0x001f => "M/d/yyyy",
                0x1004 => "0409", // LOCALE_ILANGUAGE
                _ => "",
            };
            if a[3] == 0 {
                Ok(val.len() as u32 + 1)
            } else {
                write_str(m, val, a[2], a[3], wide).map(|n| n + 1)
            }
        }
        "GetUserDefaultLCID" | "GetSystemDefaultLCID" | "GetThreadLocale" => Ok(0x0409),
        "GetUserDefaultLangID"
        | "GetSystemDefaultLangID"
        | "GetUserDefaultUILanguage"
        | "GetSystemDefaultUILanguage" => Ok(0x0409),
        "ConvertDefaultLocale" => Ok(match a[0] {
            0 | 0x0400 | 0x0800 | 0x0c00 | 0x1000 => 0x0409,
            v => v,
        }),
        "IsValidLocale" => Ok(matches!(
            a[0] & 0xffff,
            0x0409
                | 0x0809
                | 0x0411
                | 0x0804
                | 0x0404
                | 0x0412
                | 0x0407
                | 0x040c
                | 0x0c0a
                | 0x0410
                | 0x0419
                | 0x0416
                | 0x0816
        ) as u32),
        "EnumSystemCodePagesA" | "EnumSystemCodePagesW" => Ok(1),
        "GetPriorityClass" => Ok(if m.win.priority_class == 0 {
            0x20 // NORMAL_PRIORITY_CLASS
        } else {
            m.win.priority_class
        }),
        "SetPriorityClass" => {
            m.win.priority_class = a[1];
            Ok(1)
        }
        "GetDriveTypeA" | "GetDriveTypeW" => {
            let root = if a[0] == 0 {
                String::new()
            } else {
                read_str(m, a[0], wide)?
            };
            if root.is_empty() || root.to_ascii_uppercase().starts_with("C:") {
                Ok(3) // DRIVE_FIXED
            } else {
                Ok(1) // DRIVE_NO_ROOT_DIR
            }
        }
        "GetLogicalDriveStringsA" | "GetLogicalDriveStringsW" => {
            let s = "C:\\\0";
            let needed = s.len() as u32;
            if a[0] < needed + 1 || a[1] == 0 {
                return Ok(needed + 1);
            }
            if wide {
                for (i, u) in s.encode_utf16().chain(std::iter::once(0)).enumerate() {
                    m.memory.write_u16(a[1] + i as u32 * 2, u)?;
                }
            } else {
                m.memory.write(a[1], b"C:\\\0\0")?;
            }
            Ok(needed)
        }
        "GetDiskFreeSpaceExA" | "GetDiskFreeSpaceExW" => {
            let free: u64 = 2 << 30;
            let total: u64 = 4 << 30;
            for ptr in [a[1], a[3]] {
                if ptr != 0 {
                    m.memory.write(ptr, &free.to_le_bytes())?;
                }
            }
            if a[2] != 0 {
                m.memory.write(a[2], &total.to_le_bytes())?;
            }
            Ok(1)
        }
        "GetDiskFreeSpaceA" | "GetDiskFreeSpaceW" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 8)?; // sectors per cluster
            }
            if a[2] != 0 {
                m.memory.write_u32(a[2], 512)?; // bytes per sector
            }
            if a[3] != 0 {
                m.memory.write_u32(a[3], 524_288)?; // free clusters (2 GiB)
            }
            if a[4] != 0 {
                m.memory.write_u32(a[4], 1_048_576)?; // total clusters (4 GiB)
            }
            Ok(1)
        }
        "GetVolumeInformationA" | "GetVolumeInformationW" => {
            if a[1] != 0 && a[2] > 0 {
                write_str(m, "STRATUM", a[1], a[2], wide)?;
            }
            if a[3] != 0 {
                m.memory.write_u32(a[3], 0x3200_2000)?;
            }
            if a[4] != 0 {
                m.memory.write_u32(a[4], 255)?;
            }
            if a[5] != 0 {
                m.memory.write_u32(a[5], 0x0007_00ff)?;
            }
            if a[6] != 0 && a[7] > 0 {
                write_str(m, "NTFS", a[6], a[7], wide)?;
            }
            Ok(1)
        }
        "GetExitCodeProcess" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
            fail(m, 6, 0)
        }
        "CreateProcessA" | "CreateProcessW" => {
            let app = if a[0] != 0 {
                read_str(m, a[0], wide)?
            } else {
                String::new()
            };
            let cmd = if a[1] != 0 {
                read_str(m, a[1], wide)?
            } else {
                String::new()
            };
            if m.trace {
                m.output.push(crate::Output::Trace(format!(
                    "CreateProcess app={app:?} cmd={cmd:?}"
                )));
            }
            let target = if !app.is_empty() {
                app.clone()
            } else {
                let t = cmd.trim_start();
                if let Some(rest) = t.strip_prefix('"') {
                    rest.split('"').next().unwrap_or("").to_string()
                } else {
                    t.split_whitespace().next().unwrap_or("").to_string()
                }
            };
            let resolved = m.vfs.resolve(&target);
            if !target.is_empty() && m.vfs.exists(&resolved) {
                let rest = if !app.is_empty() {
                    cmd
                } else {
                    let t = cmd.trim_start();
                    if let Some(r) = t.strip_prefix('"') {
                        r.split_once('"')
                            .map_or("", |x| x.1)
                            .trim_start()
                            .to_string()
                    } else {
                        t.split_once(char::is_whitespace)
                            .map_or("", |x| x.1)
                            .trim_start()
                            .to_string()
                    }
                };
                let child_pid = {
                    let mut ipc = m.win.ipc.borrow_mut();
                    ipc.next_pid += 1;
                    ipc.next_pid
                };
                let hproc = m.handles.insert(Handle::Process(child_pid));
                let hthr = m.handles.insert(Handle::Process(child_pid));
                if a[9] != 0 {
                    m.memory.write_u32(a[9], hproc)?;
                    m.memory.write_u32(a[9] + 4, hthr)?;
                    m.memory.write_u32(a[9] + 8, child_pid)?; // dwProcessId
                    m.memory.write_u32(a[9] + 12, child_pid)?; // dwThreadId
                }
                m.win.pending_spawn = Some((resolved, rest, child_pid, a[4] != 0));
                Ok(1)
            } else {
                fail(m, 2, 0) // ERROR_FILE_NOT_FOUND
            }
        }
        "GetCurrentThread" => Ok(0xffff_fffe),
        "SetThreadPriority" | "SetStdHandle" | "FreeResource" => Ok(1),
        "SetEndOfFile" => {
            let Some(Handle::File {
                path,
                offset,
                writable,
                ..
            }) = m.handles.table.get(&a[0]).cloned()
            else {
                return fail(m, 6, 0);
            };
            if !writable {
                return fail(m, 5, 0);
            }
            if m.vfs.truncate_overlay(&path, offset as usize).is_err() {
                return fail(m, 112, 0);
            }
            Ok(1)
        }
        "IsDBCSLeadByte" | "UnhandledExceptionFilter" | "RtlUnwind" | "WinExec" => Ok(0),
        "OpenFile" => {
            let raw = ansi(m, a[0])?;
            let path = m.vfs.resolve(&raw);
            let _ = m.vfs.materialize(&path);
            let style = a[2];
            if a[1] != 0 {
                m.memory.bytes_mut(a[1], 136)?.fill(0);
                m.memory.write_u8(a[1], 136)?;
                let _ = copy_a(m, &path.replace('/', "\\"), a[1] + 8, 128);
            }
            if style & 0x4000 != 0 {
                // OF_EXIST
                return Ok(if m.vfs.files.contains_key(&path) {
                    1
                } else {
                    u32::MAX
                });
            }
            let writable = (style & 3) != 0 || (style & 0x1000) != 0;
            let readable = (style & 3) != 1;
            if style & 0x1000 != 0 {
                m.vfs.files.entry(path.clone()).or_default();
            } else if !m.vfs.files.contains_key(&path) {
                return fail(m, 2, u32::MAX);
            }
            Ok(m.handles.insert(Handle::File {
                path,
                offset: 0,
                readable,
                writable,
            }))
        }
        "_lopen" => {
            let path = m.vfs.resolve(&ansi(m, a[0])?);
            let _ = m.vfs.materialize(&path);
            if !m.vfs.files.contains_key(&path) {
                return Ok(u32::MAX);
            }
            Ok(m.handles.insert(Handle::File {
                path,
                offset: 0,
                readable: true,
                writable: (a[1] & 3) != 0,
            }))
        }
        "_lclose" => Ok(if m.handles.table.remove(&a[0]).is_some() {
            0
        } else {
            u32::MAX
        }),
        "_lread" | "_hread" => {
            let Some(Handle::File { path, offset, .. }) = m.handles.table.get_mut(&a[0]) else {
                return Ok(u32::MAX);
            };
            let data = m
                .vfs
                .files
                .get(path)
                .and_then(|v| v.get(*offset as usize..))
                .unwrap_or_default();
            let n = (a[2] as usize).min(data.len());
            if n > 0 {
                m.memory.write(a[1], &data[..n])?;
            }
            *offset += n as u32;
            Ok(n as u32)
        }
        "_llseek" => {
            let Some(Handle::File { path, offset, .. }) = m.handles.table.get_mut(&a[0]) else {
                return Ok(u32::MAX);
            };
            let len = m.vfs.files.get(path).map_or(0, Vec::len) as i64;
            let base = match a[2] {
                0 => 0i64,
                1 => *offset as i64,
                2 => len,
                _ => return Ok(u32::MAX),
            };
            let target = (base + a[1] as i32 as i64).clamp(0, len);
            *offset = target as u32;
            Ok(*offset)
        }
        "TerminateProcess" => {
            m.state = crate::State::Exited(a[1]);
            Ok(1)
        }
        "OutputDebugStringA" | "OutputDebugStringW" => {
            if a[0] != 0 && m.trace {
                let s = read_str(m, a[0], wide)?;
                m.output
                    .push(crate::Output::Trace(format!("OutputDebugString: {s}")));
            }
            Ok(0)
        }
        "GlobalAlloc" | "LocalAlloc" => {
            let zero = a[0] & 0x40 != 0;
            let p = m.heap.alloc(&mut m.memory, a[1].max(1), zero)?;
            Ok(p)
        }
        "GlobalReAlloc" | "LocalReAlloc" => {
            let zero = a[2] & 0x40 != 0;
            m.heap
                .realloc(&mut m.memory, a[0], a[1].max(1), zero, false)
        }
        "GlobalFree" | "LocalFree" => {
            if a[0] != 0 {
                m.heap.free(a[0]);
            }
            Ok(0)
        }
        "GlobalLock" | "LocalLock" | "GlobalHandle" => Ok(a[0]),
        "GlobalUnlock" | "LocalUnlock" => Ok(1),
        "GlobalSize" | "LocalSize" => Ok(m.heap.size(a[0]).unwrap_or(0)),
        "GlobalCompact" => Ok(16 << 20),
        "FindResourceA" | "FindResourceW" => {
            let (base, rsrc) = m.module_rsrc(a[0]);
            let res_name = crate::rsrc::ResId::from_param(&m.memory, a[1], wide)?;
            let res_type = crate::rsrc::ResId::from_param(&m.memory, a[2], wide)?;
            match crate::rsrc::find_resource(&m.memory, base, rsrc, &res_type, &res_name, 0) {
                Some((va, sz)) => {
                    let info = m.heap.alloc(&mut m.memory, 8, false)?;
                    m.memory.write_u32(info, va)?;
                    m.memory.write_u32(info + 4, sz)?;
                    Ok(info)
                }
                None => fail(m, 1813, 0),
            }
        }
        "LoadResource" => {
            if a[1] == 0 {
                return Ok(0);
            }
            m.memory.read_u32(a[1])
        }
        "LockResource" => Ok(a[0]),
        "SizeofResource" => {
            if a[1] == 0 {
                return Ok(0);
            }
            m.memory.read_u32(a[1] + 4)
        }
        "GetPrivateProfileStringW" => {
            let section = if a[0] == 0 {
                None
            } else {
                Some(m.memory.string(a[0], true)?)
            };
            let key = if a[1] == 0 {
                None
            } else {
                Some(m.memory.string(a[1], true)?)
            };
            let default = if a[2] == 0 {
                String::new()
            } else {
                m.memory.string(a[2], true)?
            };
            let path = m.vfs.resolve(&m.memory.string(a[5], true)?);
            let _ = m.vfs.materialize(&path);
            let text = m
                .vfs
                .files
                .get(&path)
                .map(|b| {
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling(b)
                        .0
                        .into_owned()
                })
                .unwrap_or_default();
            let result = match (section, key) {
                (Some(sec), Some(k)) => parse_ini_section(&text, &sec)
                    .into_iter()
                    .find(|(ek, _)| ek.eq_ignore_ascii_case(&k))
                    .map_or(default, |(_, v)| v),
                _ => default,
            };
            copy_w(m, &result, a[3], a[4])
        }
        "GetPrivateProfileIntW" => {
            let section = m.memory.string(a[0], true)?;
            let key = m.memory.string(a[1], true)?;
            let path = m.vfs.resolve(&m.memory.string(a[3], true)?);
            let _ = m.vfs.materialize(&path);
            let text = m
                .vfs
                .files
                .get(&path)
                .map(|b| {
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling(b)
                        .0
                        .into_owned()
                })
                .unwrap_or_default();
            Ok(parse_ini_section(&text, &section)
                .into_iter()
                .find(|(ek, _)| ek.eq_ignore_ascii_case(&key))
                .and_then(|(_, v)| v.parse::<i32>().ok())
                .map_or(a[2], |v| v as u32))
        }
        "WritePrivateProfileStringW" => {
            let section = m.memory.string(a[0], true)?;
            let key = if a[1] == 0 {
                None
            } else {
                Some(m.memory.string(a[1], true)?)
            };
            let val = if a[2] == 0 {
                None
            } else {
                Some(m.memory.string(a[2], true)?)
            };
            let path = m.vfs.resolve(&m.memory.string(a[3], true)?);
            let _ = m.vfs.materialize(&path);
            let text = m
                .vfs
                .files
                .get(&path)
                .map(|b| {
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling(b)
                        .0
                        .into_owned()
                })
                .unwrap_or_default();
            let updated = ini_write(&text, &section, key.as_deref(), val.as_deref());
            let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(&updated);
            if m.vfs.write_overlay(&path, bytes.into_owned()).is_err() {
                return fail(m, 112, 0);
            }
            Ok(1)
        }
        "GetProfileIntA" | "GetProfileIntW" => Ok(a[2]),
        "GetProfileStringA" | "GetProfileStringW" => {
            let def = if a[2] == 0 {
                String::new()
            } else {
                read_str(m, a[2], wide)?
            };
            write_str(m, &def, a[3], a[4], wide)
        }
        "WriteProfileStringA" | "WriteProfileStringW" => Ok(1),
        "lstrlenW" => Ok(m.memory.string(a[0], true)?.encode_utf16().count() as u32),
        "lstrcpyW" => {
            let s: Vec<u16> = m
                .memory
                .string(a[1], true)?
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            for (i, u) in s.iter().enumerate() {
                m.memory.write_u16(a[0] + i as u32 * 2, *u)?;
            }
            Ok(a[0])
        }
        "lstrcpynW" => {
            let n = a[2] as i32;
            if n <= 0 {
                return Ok(a[0]);
            }
            let s: Vec<u16> = m.memory.string(a[1], true)?.encode_utf16().collect();
            let copy = s.len().min((n - 1) as usize);
            for (i, u) in s[..copy].iter().enumerate() {
                m.memory.write_u16(a[0] + i as u32 * 2, *u)?;
            }
            m.memory.write_u16(a[0] + copy as u32 * 2, 0)?;
            Ok(a[0])
        }
        "lstrcatW" => {
            let base = m.memory.string(a[0], true)?.encode_utf16().count() as u32;
            let s: Vec<u16> = m
                .memory
                .string(a[1], true)?
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            for (i, u) in s.iter().enumerate() {
                m.memory.write_u16(a[0] + (base + i as u32) * 2, *u)?;
            }
            Ok(a[0])
        }
        "lstrcmpW" => Ok(m
            .memory
            .string(a[0], true)?
            .cmp(&m.memory.string(a[1], true)?) as i32 as u32),
        "lstrcmpiW" => {
            Ok(m.memory
                .string(a[0], true)?
                .to_lowercase()
                .cmp(&m.memory.string(a[1], true)?.to_lowercase()) as i32 as u32)
        }
        "GetSystemDirectoryA" | "GetSystemDirectoryW" => {
            write_str(m, r"C:\WINDOWS\system32", a[0], a[1], wide)
        }
        "GetWindowsDirectoryA"
        | "GetWindowsDirectoryW"
        | "GetSystemWindowsDirectoryA"
        | "GetSystemWindowsDirectoryW" => write_str(m, r"C:\WINDOWS", a[0], a[1], wide),
        "GetShortPathNameA" | "GetShortPathNameW" => {
            let s = read_str(m, a[0], wide)?;
            write_str(m, &s, a[1], a[2], wide)
        }
        "SetDefaultDllDirectories" | "SetThreadLocale" => Ok(1),
        "VerSetConditionMask" => {
            let mut mask = a[0];
            let cond = a[3] & 7;
            for bit in 0u32..8 {
                if a[2] & (1 << bit) != 0 {
                    let shift = bit * 3;
                    mask = (mask & !(7 << shift)) | (cond << shift);
                }
            }
            Ok(mask)
        }
        "VerifyVersionInfoA" | "VerifyVersionInfoW" => {
            let p = a[0];
            let type_mask = a[1];
            let cond_mask = a[2];
            let req_major = m.memory.read_u32(p + 4)?;
            let req_minor = m.memory.read_u32(p + 8)?;
            let req_build = m.memory.read_u32(p + 12)?;
            let req_plat = m.memory.read_u32(p + 16)?;
            let check = |cur: u32, req: u32, op: u32| -> bool {
                match op {
                    1 => cur == req,
                    2 => cur > req,
                    3 => cur >= req,
                    4 => cur < req,
                    5 => cur <= req,
                    _ => true,
                }
            };
            let mut ok = true;
            if type_mask & 0x02 != 0 {
                ok &= check(5, req_major, (cond_mask >> 3) & 7);
            }
            if type_mask & 0x01 != 0 && req_major == 5 {
                ok &= check(0, req_minor, cond_mask & 7);
            }
            if type_mask & 0x04 != 0 {
                ok &= check(2195, req_build, (cond_mask >> 6) & 7);
            }
            if type_mask & 0x08 != 0 {
                ok &= check(2, req_plat, (cond_mask >> 9) & 7);
            }
            if ok {
                Ok(1)
            } else {
                fail(m, 1150, 0) // ERROR_OLD_WIN_VERSION
            }
        }
        "GlobalAddAtomA" | "GlobalAddAtomW" => {
            let name = if a[0] <= 0xffff {
                format!("#{:#x}", a[0])
            } else {
                read_str(m, a[0], wide)?
            };
            if let Some((&atom, _)) = m
                .win
                .atoms
                .iter()
                .find(|(_, v)| v.eq_ignore_ascii_case(&name))
            {
                return Ok(atom as u32);
            }
            let atom = (0xc000u16..=0xfffe)
                .find(|id| !m.win.atoms.contains_key(id))
                .unwrap_or(0);
            if atom == 0 {
                return fail(m, 8, 0);
            }
            m.win.atoms.insert(atom, name);
            Ok(atom as u32)
        }
        "GlobalFindAtomA" | "GlobalFindAtomW" => {
            let name = if a[0] <= 0xffff {
                format!("#{:#x}", a[0])
            } else {
                read_str(m, a[0], wide)?
            };
            match m
                .win
                .atoms
                .iter()
                .find(|(_, v)| v.eq_ignore_ascii_case(&name))
            {
                Some((&atom, _)) => Ok(atom as u32),
                None => fail(m, 2, 0),
            }
        }
        "GlobalDeleteAtom" => {
            m.win.atoms.remove(&(a[0] as u16));
            Ok(0)
        }
        "GlobalGetAtomNameA" | "GlobalGetAtomNameW" => {
            let Some(s) = m.win.atoms.get(&(a[0] as u16)).cloned() else {
                return fail(m, 2, 0);
            };
            write_str(m, &s, a[1], a[2], wide)
        }
        "GetTempPathA" | "GetTempPathW" => write_str(m, r"C:\TEMP\", a[1], a[0], wide),
        "GetCurrentDirectoryW" => {
            let cwd = m.vfs.cwd.replace('/', "\\");
            copy_w(m, &cwd, a[1], a[0])
        }
        "SetCurrentDirectoryA" | "SetCurrentDirectoryW" => {
            let dir = m.vfs.resolve(&read_str(m, a[0], wide)?);
            m.vfs.cwd = dir;
            Ok(1)
        }
        "GetFullPathNameA" | "GetFullPathNameW" => {
            let resolved = m.vfs.resolve(&read_str(m, a[0], wide)?).replace('/', "\\");
            let written = write_str(m, &resolved, a[2], a[1], wide)?;
            if a[3] != 0 && a[1] > written {
                let off =
                    resolved.rfind('\\').map_or(0, |i| i as u32 + 1) * if wide { 2 } else { 1 };
                m.memory.write_u32(a[3], a[2] + off)?;
            }
            Ok(written)
        }
        "GetFileAttributesA" | "GetFileAttributesW" => {
            let path = m.vfs.resolve(&read_str(m, a[0], wide)?);
            if m.vfs.exists(&path) {
                return Ok(0x80); // FILE_ATTRIBUTE_NORMAL
            }
            if m.vfs.is_dir(&path) {
                return Ok(0x10); // FILE_ATTRIBUTE_DIRECTORY
            }
            fail(m, 2, u32::MAX)
        }
        "SetFileAttributesA" | "SetFileAttributesW" => Ok(1),
        "CreateDirectoryW" => {
            let path = m.vfs.resolve(&m.memory.string(a[0], true)?);
            if m.vfs.create_dir(&path) {
                Ok(1)
            } else {
                fail(m, 183, 0)
            }
        }
        "RemoveDirectoryA" | "RemoveDirectoryW" => {
            let path = m.vfs.resolve(&read_str(m, a[0], wide)?);
            match m.vfs.remove_dir(&path) {
                Ok(()) => Ok(1),
                Err(code) => fail(m, code, 0),
            }
        }
        "DeleteFileW" => {
            let path = m.vfs.resolve(&m.memory.string(a[0], true)?);
            if !m.vfs.remove_overlay(&path) {
                fail(m, 2, 0)
            } else {
                Ok(1)
            }
        }
        "MoveFileA" | "MoveFileW" => {
            let src = m.vfs.resolve(&read_str(m, a[0], wide)?);
            let dst = m.vfs.resolve(&read_str(m, a[1], wide)?);
            match m.vfs.rename_overlay(&src, &dst) {
                Ok(true) => Ok(1),
                Ok(false) => fail(m, 2, 0),
                Err(_) => fail(m, 112, 0),
            }
        }
        "CopyFileA" | "CopyFileW" => {
            let src = m.vfs.resolve(&read_str(m, a[0], wide)?);
            let dst = m.vfs.resolve(&read_str(m, a[1], wide)?);
            match m.vfs.copy_overlay(&src, &dst, a[2] != 0) {
                Ok(None) => Ok(1),
                Ok(Some(code)) => fail(m, code, 0),
                Err(_) => fail(m, 112, 0),
            }
        }
        "FindFirstFileA" | "FindFirstFileW" => {
            let raw = read_str(m, a[0], wide)?;
            let pat_full = m.vfs.resolve(&raw);
            let (dir, pat) = match pat_full.rsplit_once('/') {
                Some((d, p)) => (format!("{d}/"), p.to_string()),
                None => (String::new(), pat_full),
            };
            let mut entries = Vec::new();
            for full in m.vfs.all_names() {
                let Some(rest) = full.strip_prefix(&dir) else {
                    continue;
                };
                if rest.contains('/') || !wildcard_match(&pat, rest) {
                    continue;
                }
                let size = m.vfs.files.get(&full).map_or(0, |v| v.len() as u32);
                entries.push(FindEntry {
                    name: m.vfs.display_name(&full),
                    size,
                });
            }
            if entries.is_empty() {
                return fail(m, 2, u32::MAX);
            }
            write_find_data(m, a[1], &entries[0], wide)?;
            let h = m.handles.insert(Handle::Find { entries, index: 1 });
            Ok(h)
        }
        "FindNextFileA" | "FindNextFileW" => {
            let entry = {
                let Some(Handle::Find { entries, index }) = m.handles.table.get_mut(&a[0]) else {
                    return fail(m, 6, 0);
                };
                let Some(e) = entries.get(*index).cloned() else {
                    return fail(m, 18, 0); // ERROR_NO_MORE_FILES
                };
                *index += 1;
                e
            };
            write_find_data(m, a[1], &entry, wide)?;
            Ok(1)
        }
        "FindClose" => {
            if m.handles.table.remove(&a[0]).is_some() {
                Ok(1)
            } else {
                fail(m, 6, 0)
            }
        }
        "CreateFileMappingA" | "CreateFileMappingW" => {
            let writable = matches!(a[2] & 0xff, 4 | 8 | 0x40 | 0x80);
            let raw_name = if a[5] != 0 {
                read_str(m, a[5], wide)?
            } else {
                String::new()
            };
            let named = (!raw_name.is_empty()).then(|| raw_name.to_ascii_lowercase());
            let (path, file_size) = if a[0] == u32::MAX {
                (String::new(), a[4])
            } else {
                let Some(Handle::File { path, .. }) = m.handles.table.get(&a[0]) else {
                    return fail(m, 6, 0);
                };
                let p = path.clone();
                let sz = m.vfs.files.get(&p).map_or(0, Vec::len) as u32;
                (p, if a[4] == 0 { sz } else { a[4] })
            };
            if file_size == 0 {
                return fail(m, 1006, 0);
            }
            let ipc_id = if a[0] == u32::MAX {
                let mut ipc = m.win.ipc.borrow_mut();
                let id = ipc.next_map_id;
                ipc.next_map_id += 1;
                if let Some(ref nm) = named {
                    ipc.shared_maps
                        .entry(nm.clone())
                        .or_insert_with(|| vec![0u8; file_size as usize]);
                } else {
                    ipc.anon_maps
                        .entry(id)
                        .or_insert_with(|| vec![0u8; file_size as usize]);
                }
                id
            } else {
                0
            };
            Ok(m.handles.insert(Handle::Mapping {
                path,
                size: file_size,
                writable,
                ipc_id,
                name: named,
            }))
        }
        "GetFileInformationByHandle" => {
            if a[1] == 0 {
                return fail(m, 87, 0);
            }
            let Some(Handle::File { path, .. }) = m.handles.table.get(&a[0]).cloned() else {
                return fail(m, 6, 0);
            };
            let len = m.vfs.files.get(&path).map_or(0, |v| v.len()) as u64;
            m.memory.bytes_mut(a[1], 52)?.fill(0);
            m.memory.write_u32(a[1], 0x80)?; // FILE_ATTRIBUTE_NORMAL
            m.memory.write_u32(a[1] + 28, 1)?; // nNumberOfLinks
            m.memory.write_u32(a[1] + 32, (len >> 32) as u32)?; // nFileSizeHigh
            m.memory.write_u32(a[1] + 36, len as u32)?; // nFileSizeLow
            Ok(1)
        }
        "MapViewOfFile" | "MapViewOfFileEx" => {
            let Some(Handle::Mapping {
                path,
                size,
                writable,
                ipc_id,
                name,
            }) = m.handles.table.get(&a[0]).cloned()
            else {
                return fail(m, 6, 0);
            };
            let len = if a[4] == 0 {
                size.saturating_sub(a[3])
            } else {
                a[4]
            };
            let ptr = m
                .virtual_mem
                .virtual_alloc(&mut m.memory, 0, len.max(4096), 0x3000, 4)?;
            if ptr == 0 {
                return fail(m, 8, 0);
            }
            if !path.is_empty() {
                if let Some(bytes) = m.vfs.files.get(&path) {
                    let start = a[3] as usize;
                    let src = bytes.get(start..).unwrap_or_default();
                    let n = src.len().min(len as usize);
                    if n > 0 {
                        m.memory.write(ptr, &src[..n])?;
                    }
                }
            } else {
                let shared = {
                    let ipc = m.win.ipc.borrow();
                    if let Some(ref nm) = name {
                        ipc.shared_maps.get(nm).cloned()
                    } else if ipc_id != 0 {
                        ipc.anon_maps.get(&ipc_id).cloned()
                    } else {
                        None
                    }
                };
                if let Some(bytes) = shared {
                    let start = a[3] as usize;
                    let src = bytes.get(start..).unwrap_or_default();
                    let n = src.len().min(len as usize);
                    if n > 0 {
                        m.memory.write(ptr, &src[..n])?;
                    }
                }
            }
            m.win.mappings.insert(
                ptr,
                MappedView {
                    path,
                    size: len,
                    writable: writable && (a[1] & 2 != 0),
                    ipc_id,
                    name,
                },
            );
            Ok(ptr)
        }
        "UnmapViewOfFile" => {
            let Some(view) = m.win.mappings.remove(&a[0]) else {
                return fail(m, 487, 0);
            };
            if view.writable {
                let data = m.memory.bytes(a[0], view.size as usize)?.to_vec();
                if !view.path.is_empty() {
                    let _ = m.vfs.write_overlay(&view.path, data);
                } else {
                    let mut ipc = m.win.ipc.borrow_mut();
                    if let Some(ref nm) = view.name {
                        ipc.shared_maps.insert(nm.clone(), data);
                    } else if view.ipc_id != 0 {
                        ipc.anon_maps.insert(view.ipc_id, data);
                    }
                }
            }
            let _ = m.virtual_mem.virtual_free(&mut m.memory, a[0], 0, 0x8000);
            Ok(1)
        }
        "GetPrivateProfileStringA" => {
            let section = if a[0] == 0 {
                None
            } else {
                Some(ansi(m, a[0])?)
            };
            let key = if a[1] == 0 {
                None
            } else {
                Some(ansi(m, a[1])?)
            };
            let default = if a[2] == 0 {
                String::new()
            } else {
                ansi(m, a[2])?
            };
            let path = m.vfs.resolve(&ansi(m, a[5])?);
            let _ = m.vfs.materialize(&path);
            let text = m
                .vfs
                .files
                .get(&path)
                .map(|b| {
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling(b)
                        .0
                        .into_owned()
                })
                .unwrap_or_default();
            let result = match (section, key) {
                (Some(sec), Some(k)) => parse_ini_section(&text, &sec)
                    .into_iter()
                    .find(|(ek, _)| ek.eq_ignore_ascii_case(&k))
                    .map_or(default, |(_, v)| v),
                _ => default,
            };
            copy_a(m, &result, a[3], a[4])
        }
        "GetPrivateProfileIntA" => {
            let section = ansi(m, a[0])?;
            let key = ansi(m, a[1])?;
            let path = m.vfs.resolve(&ansi(m, a[3])?);
            let _ = m.vfs.materialize(&path);
            let text = m
                .vfs
                .files
                .get(&path)
                .map(|b| {
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling(b)
                        .0
                        .into_owned()
                })
                .unwrap_or_default();
            let val = parse_ini_section(&text, &section)
                .into_iter()
                .find(|(ek, _)| ek.eq_ignore_ascii_case(&key))
                .and_then(|(_, v)| v.parse::<i32>().ok())
                .map_or(a[2], |v| v as u32);
            Ok(val)
        }
        "WritePrivateProfileStringA" => {
            let section = ansi(m, a[0])?;
            let key = if a[1] == 0 {
                None
            } else {
                Some(ansi(m, a[1])?)
            };
            let val = if a[2] == 0 {
                None
            } else {
                Some(ansi(m, a[2])?)
            };
            let path = m.vfs.resolve(&ansi(m, a[3])?);
            let _ = m.vfs.materialize(&path);
            let text = m
                .vfs
                .files
                .get(&path)
                .map(|b| {
                    encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling(b)
                        .0
                        .into_owned()
                })
                .unwrap_or_default();
            let updated = ini_write(&text, &section, key.as_deref(), val.as_deref());
            let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(&updated);
            if m.vfs.write_overlay(&path, bytes.into_owned()).is_err() {
                return fail(m, 112, 0);
            }
            Ok(1)
        }
        "InterlockedIncrement" => {
            let v = m.memory.read_u32(a[0])?.wrapping_add(1);
            m.memory.write_u32(a[0], v)?;
            Ok(v)
        }
        "InterlockedDecrement" => {
            let v = m.memory.read_u32(a[0])?.wrapping_sub(1);
            m.memory.write_u32(a[0], v)?;
            Ok(v)
        }
        "InterlockedExchange" => {
            let old = m.memory.read_u32(a[0])?;
            m.memory.write_u32(a[0], a[1])?;
            Ok(old)
        }
        "InterlockedCompareExchange" => {
            let old = m.memory.read_u32(a[0])?;
            if old == a[2] {
                m.memory.write_u32(a[0], a[1])?;
            }
            Ok(old)
        }
        "SetEvent" => {
            if matches!(m.handles.table.get(&a[0]), Some(Handle::Event { .. })) {
                m.signal_event(a[0]);
                Ok(1)
            } else {
                fail(m, 6, 0)
            }
        }
        "ResetEvent" => {
            let name = if let Some(Handle::Event { signaled, name, .. }) =
                m.handles.table.get_mut(&a[0])
            {
                *signaled = false;
                name.clone()
            } else {
                return fail(m, 6, 0);
            };
            if let Some(key) = name {
                if let Some(entry) = m.win.ipc.borrow_mut().events.get_mut(&key) {
                    entry.1 = false;
                }
            }
            Ok(1)
        }
        "PulseEvent" => {
            m.signal_event(a[0]);
            let name = if let Some(Handle::Event { signaled, name, .. }) =
                m.handles.table.get_mut(&a[0])
            {
                *signaled = false;
                name.clone()
            } else {
                return fail(m, 6, 0);
            };
            if let Some(key) = name {
                if let Some(entry) = m.win.ipc.borrow_mut().events.get_mut(&key) {
                    entry.1 = false;
                }
            }
            Ok(1)
        }
        "ReleaseMutex" => {
            let Some(Handle::Mutex(key)) = m.handles.table.get(&a[0]).cloned() else {
                return fail(m, 6, 0);
            };
            let tid = m.sched.active_tid;
            let Some(mx) = m.win.mutexes.get_mut(&key) else {
                return fail(m, 6, 0);
            };
            if mx.owner != Some(tid) {
                return fail(m, 288, 0); // ERROR_NOT_OWNER
            }
            mx.depth = mx.depth.saturating_sub(1);
            if mx.depth == 0 {
                mx.owner = None;
                m.sched.dirty = true;
            }
            Ok(1)
        }
        "CreateEventW" => {
            let name = if a[3] != 0 {
                m.memory.string(a[3], true)?
            } else {
                String::new()
            };
            let (manual, signaled) = (a[1] != 0, a[2] != 0);
            let named = if !name.is_empty() {
                let key = name.to_ascii_lowercase();
                let mut ipc = m.win.ipc.borrow_mut();
                if ipc.events.contains_key(&key) {
                    drop(ipc);
                    let _ = fail(m, 183, 0)?;
                } else {
                    ipc.events.insert(key.clone(), (manual, signaled));
                }
                Some(key)
            } else {
                None
            };
            Ok(m.handles.insert(Handle::Event {
                manual,
                signaled,
                name: named,
            }))
        }
        "CreateMutexW" => {
            let name = if a[2] != 0 {
                m.memory.string(a[2], true)?
            } else {
                String::new()
            };
            crate::win::create_mutex(m, a[1] != 0, name)
        }
        "CreateSemaphoreA" | "CreateSemaphoreW" => {
            let init = a[1] as i32;
            let max = a[2] as i32;
            if max <= 0 || init < 0 || init > max {
                return fail(m, 87, 0);
            }
            let raw_name = if a[3] != 0 {
                read_str(m, a[3], wide)?
            } else {
                String::new()
            };
            let (key, exists) = if raw_name.is_empty() {
                m.win.sync_seq += 1;
                (format!("#sem:{}", m.win.sync_seq), false)
            } else {
                let lower = raw_name.to_lowercase();
                let ex = m.win.semaphores.contains_key(&lower);
                (lower, ex)
            };
            if !exists {
                m.win
                    .semaphores
                    .insert(key.clone(), crate::win::SemaphoreState { count: init, max });
            }
            let h = m.handles.insert(Handle::Semaphore(key));
            fail(m, if exists { 183 } else { 0 }, h)
        }
        "ReleaseSemaphore" => {
            let Some(Handle::Semaphore(key)) = m.handles.table.get(&a[0]).cloned() else {
                return fail(m, 6, 0);
            };
            let release = a[1] as i32;
            if release <= 0 {
                return fail(m, 87, 0);
            }
            let Some(sm) = m.win.semaphores.get_mut(&key) else {
                return fail(m, 6, 0);
            };
            let prev = sm.count;
            let Some(next) = prev.checked_add(release).filter(|&v| v <= sm.max) else {
                return fail(m, 298, 0); // ERROR_TOO_MANY_POSTS
            };
            sm.count = next;
            m.sched.dirty = true;
            if a[2] != 0 {
                m.memory.write_u32(a[2], prev as u32)?;
            }
            Ok(1)
        }
        "SleepEx" => {
            m.clock_us += a[0] as u64 * 1000;
            m.state = crate::State::Yield(crate::Yield::Sleep(a[0]));
            Ok(0)
        }
        "GetEnvironmentVariableA" | "GetEnvironmentVariableW" => {
            let key = read_str(m, a[0], wide)?.to_ascii_uppercase();
            let Some(val) = m.win.env.get(&key).cloned() else {
                return fail(m, 203, 0); // ERROR_ENVVAR_NOT_FOUND
            };
            write_str(m, &val, a[1], a[2], wide)
        }
        "SetEnvironmentVariableA" | "SetEnvironmentVariableW" => {
            let key = read_str(m, a[0], wide)?.to_ascii_uppercase();
            if a[1] == 0 {
                m.win.env.remove(&key);
            } else {
                let val = read_str(m, a[1], wide)?;
                m.win.env.insert(key, val);
            }
            Ok(1)
        }
        "ExpandEnvironmentStringsA" => {
            let src = ansi(m, a[0])?;
            let mut out = String::new();
            let mut rest = src.as_str();
            while let Some(s) = rest.find('%') {
                out.push_str(&rest[..s]);
                let after = &rest[s + 1..];
                if let Some(e) = after.find('%') {
                    let k = &after[..e];
                    if let Some(v) = m.win.env.get(&k.to_ascii_uppercase()) {
                        out.push_str(v);
                    } else {
                        out.push('%');
                        out.push_str(k);
                        out.push('%');
                    }
                    rest = &after[e + 1..];
                } else {
                    out.push('%');
                    rest = after;
                }
            }
            out.push_str(rest);
            copy_a(m, &out, a[1], a[2]).map(|v| v + 1)
        }
        "GetComputerNameA" => {
            let cap = m.memory.read_u32(a[1])?;
            let name = "STRATUM32";
            if cap <= name.len() as u32 {
                m.memory.write_u32(a[1], name.len() as u32 + 1)?;
                return fail(m, 234, 0);
            }
            let n = copy_a(m, name, a[0], cap)?;
            m.memory.write_u32(a[1], n)?;
            Ok(1)
        }
        "GetModuleFileNameW" => {
            let path = if a[0] == 0 || a[0] == m.base {
                m.path.clone()
            } else if let Some(md) = m.win.loader.by_base(a[0]) {
                md.path.replace('/', "\\")
            } else {
                return fail(m, 126, 0);
            };
            copy_w(m, &path, a[1], a[2])
        }
        "FreeLibrary" => {
            if let Some(md) = m.win.loader.by_base_mut(a[0]) {
                md.refs = md.refs.saturating_sub(1);
                Ok(1)
            } else if m.imports.modules.iter().any(|(_, h)| *h == a[0]) {
                Ok(1)
            } else {
                fail(m, 126, 0)
            }
        }
        "MulDiv" => {
            let prod = (a[0] as i32 as i64) * (a[1] as i32 as i64);
            let div = a[2] as i32 as i64;
            if div == 0 {
                return Ok(u32::MAX);
            }
            let rounded = if (prod >= 0) == (div >= 0) {
                (prod + div / 2) / div
            } else {
                (prod - div / 2) / div
            };
            Ok(i32::try_from(rounded).map_or(u32::MAX, |v| v as u32))
        }
        "lstrlenA" => Ok(ansi(m, a[0])?.len() as u32),
        "lstrcpyA" => {
            let s = ansi(m, a[1])?;
            let (b, _, _) = encoding_rs::SHIFT_JIS.encode(&s);
            m.memory.write(a[0], &b)?;
            m.memory.write_u8(a[0] + b.len() as u32, 0)?;
            Ok(a[0])
        }
        "lstrcpynA" => {
            let n = a[2] as i32;
            if n <= 0 {
                return Ok(a[0]);
            }
            let s = ansi(m, a[1])?;
            let (b, _, _) = encoding_rs::SHIFT_JIS.encode(&s);
            let copy = b.len().min((n - 1) as usize);
            m.memory.write(a[0], &b[..copy])?;
            m.memory.write_u8(a[0] + copy as u32, 0)?;
            Ok(a[0])
        }
        "lstrcatA" => {
            let dst = ansi(m, a[0])?;
            let src = ansi(m, a[1])?;
            let (db, _, _) = encoding_rs::SHIFT_JIS.encode(&dst);
            let (sb, _, _) = encoding_rs::SHIFT_JIS.encode(&src);
            m.memory.write(a[0] + db.len() as u32, &sb)?;
            m.memory.write_u8(a[0] + (db.len() + sb.len()) as u32, 0)?;
            Ok(a[0])
        }
        "lstrcmpA" => {
            let x = ansi(m, a[0])?;
            let y = ansi(m, a[1])?;
            Ok(x.cmp(&y) as i32 as u32)
        }
        "lstrcmpiA" => {
            let x = ansi(m, a[0])?.to_lowercase();
            let y = ansi(m, a[1])?.to_lowercase();
            Ok(x.cmp(&y) as i32 as u32)
        }
        "SetFileApisToOEM" => Ok(0),
        "AreFileApisANSI" => Ok(1),
        "GetErrorMode" => Ok(m.win.error_mode),
        "GetProcessVersion" => Ok(0x0005_0000), // NT 5.0 (Windows 2000)
        "InitializeCriticalSectionEx" => {
            m.memory.bytes_mut(a[0], 24)?.fill(0);
            m.memory.write_u32(a[0] + 4, u32::MAX)?;
            m.memory.write_u32(a[0] + 20, a[1])?;
            Ok(1)
        }
        "InitializeSListHead" => {
            if a[0] != 0 {
                m.memory.bytes_mut(a[0], 8)?.fill(0);
            }
            Ok(0)
        }
        "SetErrorMode" => {
            let prev = m.win.error_mode;
            m.win.error_mode = a[0];
            Ok(prev)
        }
        "SetConsoleCtrlHandler" => Ok(1),
        "GetConsoleMode" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 7)?; // ENABLE_PROCESSED | LINE | ECHO
            }
            Ok(1)
        }
        "SetConsoleMode" => Ok(1),
        "GetSystemTime" => {
            let t = m.clock_us / 1000;
            for (i, x) in [
                2020u16,
                1,
                3,
                1,
                ((t / 3_600_000) % 24) as u16,
                ((t / 60_000) % 60) as u16,
                ((t / 1000) % 60) as u16,
                (t % 1000) as u16,
            ]
            .into_iter()
            .enumerate()
            {
                m.memory.write_u16(a[0] + i as u32 * 2, x)?;
            }
            Ok(0)
        }
        "CompareFileTime" => {
            let r = |p: u32| -> Result<u64> {
                Ok(u64::from_le_bytes(
                    m.memory.bytes(p, 8)?.try_into().unwrap(),
                ))
            };
            let (x, y) = (r(a[0])?, r(a[1])?);
            Ok(x.cmp(&y) as i32 as u32)
        }
        "FileTimeToLocalFileTime" | "LocalFileTimeToFileTime" => {
            let raw = m.memory.bytes(a[0], 8)?.to_vec();
            m.memory.write(a[1], &raw)?;
            Ok(1)
        }
        "FileTimeToSystemTime" => {
            let ft = u64::from_le_bytes(m.memory.bytes(a[0], 8)?.try_into().unwrap());
            let (year, month, dow, day, hour, min, sec, ms) = filetime_to_ymdhms(ft);
            for (i, x) in [year, month, dow, day, hour, min, sec, ms]
                .into_iter()
                .enumerate()
            {
                m.memory.write_u16(a[1] + i as u32 * 2, x)?;
            }
            Ok(1)
        }
        "SystemTimeToFileTime" => {
            let rd = |i: u32| m.memory.read_u16(a[0] + i * 2);
            let ft = ymdhms_to_filetime(rd(0)?, rd(1)?, rd(3)?, rd(4)?, rd(5)?, rd(6)?, rd(7)?);
            m.memory.write(a[1], &ft.to_le_bytes())?;
            Ok(1)
        }
        "DosDateTimeToFileTime" => {
            let (date, time) = (a[0] as u16, a[1] as u16);
            let year = 1980 + ((date >> 9) & 0x7f);
            let month = ((date >> 5) & 0x0f).max(1);
            let day = (date & 0x1f).max(1);
            let hour = (time >> 11) & 0x1f;
            let min = (time >> 5) & 0x3f;
            let sec = (time & 0x1f) * 2;
            let ft = ymdhms_to_filetime(year, month, day, hour, min, sec, 0);
            m.memory.write(a[2], &ft.to_le_bytes())?;
            Ok(1)
        }
        "FileTimeToDosDateTime" => {
            let ft = u64::from_le_bytes(m.memory.bytes(a[0], 8)?.try_into().unwrap());
            let (year, month, _, day, hour, min, sec, _) = filetime_to_ymdhms(ft);
            let y = year.saturating_sub(1980).min(127);
            let date = (y << 9) | ((month & 0xf) << 5) | (day & 0x1f);
            let time = ((hour & 0x1f) << 11) | ((min & 0x3f) << 5) | ((sec / 2) & 0x1f);
            if a[1] != 0 {
                m.memory.write_u16(a[1], date)?;
            }
            if a[2] != 0 {
                m.memory.write_u16(a[2], time)?;
            }
            Ok(1)
        }
        "SetFileTime" => Ok(m.handles.table.contains_key(&a[0]) as u32),
        "GetProcessTimes" => {
            let now = (132_223_104_000_000_000u64 + m.clock_us * 10).to_le_bytes();
            let zero = 0u64.to_le_bytes();
            if a[1] != 0 {
                m.memory.write(a[1], &now)?;
            }
            if a[2] != 0 {
                m.memory.write(a[2], &zero)?;
            }
            if a[3] != 0 {
                m.memory.write(a[3], &zero)?;
            }
            if a[4] != 0 {
                m.memory.write(a[4], &((m.clock_us * 10).to_le_bytes()))?;
            }
            Ok(1)
        }
        "OpenMutexA" | "OpenMutexW" => {
            let name = read_str(m, a[2], wide)?.to_lowercase();
            if name.is_empty() || !m.win.mutexes.contains_key(&name) {
                return fail(m, 2, 0); // ERROR_FILE_NOT_FOUND
            }
            Ok(m.handles.insert(Handle::Mutex(name)))
        }
        "OpenEventA" => {
            let name = ansi(m, a[2])?.to_ascii_lowercase();
            let found = m.win.ipc.borrow().events.get(&name).copied();
            if let Some((manual, signaled)) = found {
                Ok(m.handles.insert(Handle::Event {
                    manual,
                    signaled,
                    name: Some(name),
                }))
            } else {
                fail(m, 2, 0)
            }
        }
        "OpenFileMappingA" => {
            let name = ansi(m, a[2])?.to_ascii_lowercase();
            let sz = m
                .win
                .ipc
                .borrow()
                .shared_maps
                .get(&name)
                .map(|v| v.len() as u32);
            if let Some(size) = sz {
                Ok(m.handles.insert(Handle::Mapping {
                    path: String::new(),
                    size,
                    writable: a[0] & 2 != 0,
                    ipc_id: 0,
                    name: Some(name),
                }))
            } else {
                fail(m, 2, 0)
            }
        }
        "GetTempFileNameA" | "GetTempFileNameW" => {
            let dir = read_str(m, a[0], wide)?;
            let prefix = read_str(m, a[1], wide)?;
            let pfx: String = prefix.chars().take(3).collect();
            let unique = if a[2] != 0 {
                a[2] as u16
            } else {
                m.win.sync_seq = m.win.sync_seq.wrapping_add(1);
                (m.win.sync_seq & 0xffff).max(1) as u16
            };
            let full = format!(
                "{}\\{pfx}{unique:04X}.TMP",
                dir.trim_end_matches(['\\', '/'])
            );
            if a[2] == 0 {
                let _ = m.vfs.write_overlay(&full, vec![]);
            }
            write_str(m, &full, a[3], 260, wide)?;
            Ok(unique as u32)
        }
        "SearchPathA" | "SearchPathW" => {
            let file = read_str(m, a[1], wide)?;
            let ext = if a[2] != 0 {
                read_str(m, a[2], wide)?
            } else {
                String::new()
            };
            let target = if file.contains('.') || ext.is_empty() {
                file
            } else {
                format!("{file}{ext}")
            };
            let candidates = if a[0] != 0 {
                read_str(m, a[0], wide)?
                    .split(';')
                    .map(|d| format!("{}\\{target}", d.trim_end_matches(['\\', '/'])))
                    .collect::<Vec<_>>()
            } else {
                vec![
                    format!("{}\\{target}", m.vfs.cwd),
                    format!("C:\\WINDOWS\\system32\\{target}"),
                    format!("C:\\{target}"),
                ]
            };
            if let Some(hit) = candidates.into_iter().find(|p| m.vfs.exists(p)) {
                let norm = m.vfs.resolve(&hit).replace('/', "\\");
                let written = write_str(m, &norm, a[4], a[3], wide)?;
                if a[5] != 0 && a[3] > written {
                    let off =
                        norm.rfind('\\').map_or(0, |i| i as u32 + 1) * if wide { 2 } else { 1 };
                    m.memory.write_u32(a[5], a[4] + off)?;
                }
                Ok(written)
            } else {
                fail(m, 2, 0)
            }
        }
        "DeviceIoControl" => {
            // Honest ring-0/device boundary: invalid handle -> 6, otherwise NOT_SUPPORTED (50).
            if !m.handles.table.contains_key(&a[0]) {
                fail(m, 6, 0)
            } else {
                fail(m, 50, 0)
            }
        }
        "ExitThread" => {
            if m.sched.active_tid == crate::thread::MAIN_TID {
                m.state = crate::State::Exited(a[0]);
            }
            Ok(0)
        }
        "DebugBreak" => Ok(0),
        "FlushInstructionCache" => Ok(1),
        "AllocConsole" | "FreeConsole" => Ok(1),
        "WriteConsoleA" => {
            let bytes = m.memory.bytes(a[1], a[2] as usize)?.to_vec();
            m.output.push(crate::Output::Stdout(bytes));
            if a[3] != 0 {
                m.memory.write_u32(a[3], a[2])?;
            }
            Ok(1)
        }
        "PeekConsoleInputA" | "ReadConsoleInputA" => {
            if a[3] != 0 {
                m.memory.write_u32(a[3], 0)?;
            }
            Ok(1)
        }
        "GetNumberOfConsoleInputEvents" => {
            if a[1] != 0 {
                m.memory.write_u32(a[1], 0)?;
            }
            Ok(1)
        }
        "GetOverlappedResult" => {
            if a[2] != 0 {
                m.memory.write_u32(a[2], 0)?;
            }
            fail(m, 996, 0) // ERROR_IO_INCOMPLETE
        }
        "FatalAppExitA" => {
            let msg = if a[1] != 0 {
                ansi(m, a[1])?
            } else {
                "FatalAppExit".into()
            };
            m.output
                .push(crate::Output::Stderr(format!("{msg}\n").into_bytes()));
            m.state = crate::State::Exited(1);
            Ok(0)
        }
        "EscapeCommFunction" | "ClearCommBreak" | "SetCommBreak" | "ClearCommError"
        | "GetCommState" | "PurgeComm" | "SetupComm" | "GetCommMask" | "GetCommModemStatus"
        | "SetCommTimeouts" | "SetCommState" => fail(m, 6, 0), // ERROR_INVALID_HANDLE (no virtual serial port)
        "HeapValidate" => Ok((a[0] == m.heap_handle || m.win.heaps.contains(&a[0])) as u32),
        "IsValidCodePage" => Ok(matches!(
            a[0],
            37 | 437 | 850 | 932 | 936 | 949 | 950 | 1250..=1258 | 20127 | 28591 | 65000 | 65001
        ) as u32),
        "GetTimeZoneInformation" => {
            if a[0] == 0 {
                return fail(m, 87, u32::MAX);
            }
            m.memory.bytes_mut(a[0], 172)?.fill(0);
            Ok(0) // TIME_ZONE_ID_UNKNOWN (UTC)
        }
        "CompareStringA" | "CompareStringW" => {
            let read_counted = |m: &Machine, ptr: u32, count: i32, wide: bool| -> Result<String> {
                if ptr == 0 {
                    return Ok(String::new());
                }
                if count < 0 {
                    return read_str(m, ptr, wide);
                }
                if wide {
                    let mut out = Vec::with_capacity(count as usize);
                    for i in 0..count as u32 {
                        out.push(m.memory.read_u16(ptr + i * 2)?);
                    }
                    Ok(String::from_utf16_lossy(&out))
                } else {
                    let bytes = m.memory.bytes(ptr, count as usize)?;
                    Ok(bytes.iter().map(|&b| b as char).collect())
                }
            };
            let s1 = read_counted(m, a[2], a[3] as i32, wide)?;
            let s2 = read_counted(m, a[4], a[5] as i32, wide)?;
            let ord = if a[1] & 1 != 0 {
                s1.to_lowercase().cmp(&s2.to_lowercase())
            } else {
                s1.cmp(&s2)
            };
            Ok(match ord {
                std::cmp::Ordering::Less => 1,
                std::cmp::Ordering::Equal => 2,
                std::cmp::Ordering::Greater => 3,
            })
        }
        "GetTimeFormatA" => {
            let t = m.clock_us / 1000;
            let (hh, mm, ss) = if a[2] != 0 {
                (
                    m.memory.read_u16(a[2] + 8)?,
                    m.memory.read_u16(a[2] + 10)?,
                    m.memory.read_u16(a[2] + 12)?,
                )
            } else {
                (
                    ((t / 3_600_000) % 24) as u16,
                    ((t / 60_000) % 60) as u16,
                    ((t / 1000) % 60) as u16,
                )
            };
            let s = format!("{hh:02}:{mm:02}:{ss:02}");
            if a[5] == 0 {
                Ok(s.len() as u32 + 1)
            } else {
                Ok(copy_a(m, &s, a[4], a[5])? + 1)
            }
        }
        "GetDateFormatA" => {
            let (yr, mo, dy) = if a[2] != 0 {
                (
                    m.memory.read_u16(a[2])?,
                    m.memory.read_u16(a[2] + 2)?,
                    m.memory.read_u16(a[2] + 6)?,
                )
            } else {
                (2000u16, 2u16, 17u16)
            };
            let s = format!("{mo:02}/{dy:02}/{yr:04}");
            if a[5] == 0 {
                Ok(s.len() as u32 + 1)
            } else {
                Ok(copy_a(m, &s, a[4], a[5])? + 1)
            }
        }
        _ => Err(format!("unimplemented API kernel32.dll!{n}")),
    }
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        _ => 28,
    }
}

fn ymdhms_to_filetime(y: u16, mo: u16, d: u16, h: u16, mi: u16, s: u16, ms: u16) -> u64 {
    let mut days = 0i64;
    for yr in 1601..y as i64 {
        days += if is_leap(yr) { 366 } else { 365 };
    }
    for m in 1..mo as i64 {
        days += days_in_month(y as i64, m);
    }
    days += d.saturating_sub(1) as i64;
    let secs = days * 86_400 + h as i64 * 3600 + mi as i64 * 60 + s as i64;
    ((secs * 1000 + ms as i64) * 10_000).max(0) as u64
}

fn filetime_to_ymdhms(ft: u64) -> (u16, u16, u16, u16, u16, u16, u16, u16) {
    let total_ms = ft / 10_000;
    let ms = (total_ms % 1000) as u16;
    let total_s = total_ms / 1000;
    let sec = (total_s % 60) as u16;
    let total_m = total_s / 60;
    let min = (total_m % 60) as u16;
    let total_h = total_m / 60;
    let hour = (total_h % 24) as u16;
    let mut days = (total_h / 24) as i64;
    let dow = ((days + 1) % 7) as u16; // 1601-01-01 was Monday (1)
    let mut y = 1601i64;
    loop {
        let len = if is_leap(y) { 366 } else { 365 };
        if days < len {
            break;
        }
        days -= len;
        y += 1;
    }
    let mut mo = 1i64;
    while mo <= 12 {
        let len = days_in_month(y, mo);
        if days < len {
            break;
        }
        days -= len;
        mo += 1;
    }
    (
        y as u16,
        mo as u16,
        dow,
        (days + 1) as u16,
        hour,
        min,
        sec,
        ms,
    )
}
