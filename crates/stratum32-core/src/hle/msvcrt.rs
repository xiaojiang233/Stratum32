//! Win2000 MSVCRT.DLL core C runtime subset (Abi::Cdecl).
//! Variadic functions read extra slots lazily from the guest stack or va_list.
use crate::{
    bridge::{Abi, Action, Call, InvokeOutcome},
    cpu::ESP,
    Machine, Output, Result, State,
};
use std::collections::BTreeMap;

const FILE_STRUCT_SIZE: u32 = 32; // MSVC6 sizeof(FILE) == 32

#[derive(Default)]
pub(crate) struct Crt {
    rng: u32,
    atexit: Vec<u32>,
    init_cur: u32,
    init_end: u32,
    exit_code: u32,
    globals: Option<Globals>,
    files: BTreeMap<u32, CrtFile>,
}

struct Globals {
    iob: u32,     // 3 * 32 bytes (stdin, stdout, stderr)
    argc: u32,    // int*
    argv: u32,    // char***
    commode: u32, // int*
    fmode: u32,   // int*
}

struct CrtFile {
    path: String,
    offset: usize,
    readable: bool,
    writable: bool,
    append: bool,
    eof: bool,
    err: bool,
    std_fd: Option<u32>, // 0=stdin, 1=stdout, 2=stderr
}

pub(crate) fn argc(n: &str) -> Option<u32> {
    Some(match n {
        "__p___argc" | "__p___argv" | "__p__commode" | "__p__fmode" | "__iob_func" | "_errno"
        | "rand" | "getchar" | "abort" | "_acmdln" | "_wcmdln" | "_adjust_fdiv" | "_commode"
        | "_fmode" | "_EH_prolog" => 0,
        "malloc" | "free" | "_msize" | "strlen" | "_strdup" | "atoi" | "atol" | "atof" | "puts"
        | "putchar" | "printf" | "exit" | "_exit" | "atexit" | "srand" | "abs" | "labs"
        | "fclose" | "fflush" | "fgetc" | "getc" | "feof" | "ferror" | "clearerr" | "_fileno"
        | "strerror" | "wcslen" | "__set_app_type" | "__setusermatherr" | "time" | "localtime"
        | "_wcsrev" | "_wtol" | "_wtoi" | "_wcsupr" | "_wcslwr" | "towupper" | "towlower"
        | "iswspace" | "iswdigit" | "iswalpha" | "iswxdigit" | "_wcsdup" | "??2@YAPAXI@Z"
        | "??3@YAXPAX@Z" => 1,
        "calloc" | "realloc" | "strcpy" | "strcat" | "strcmp" | "_stricmp" | "stricmp"
        | "strchr" | "strrchr" | "strstr" | "strtod" | "sprintf" | "vprintf" | "fprintf"
        | "sscanf" | "fopen" | "fputs" | "fputc" | "putc" | "ftell" | "wcscpy" | "wcscmp"
        | "wcscat" | "wcschr" | "wcsrchr" | "wcsstr" | "wcsspn" | "_wcsicmp" | "iswctype"
        | "_initterm" | "_controlfp" | "_XcptFilter" | "tolower" | "toupper" | "isspace"
        | "isdigit" | "isalpha" | "isalnum" | "isxdigit" | "isupper" | "islower" | "sqrt"
        | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "floor" | "ceil" | "fabs" | "log"
        | "log10" | "exp" => 2,
        "memcpy" | "memmove" | "memset" | "memcmp" | "memchr" | "strncpy" | "strncat"
        | "strncmp" | "_strnicmp" | "strtol" | "strtoul" | "_snprintf" | "vsprintf"
        | "vfprintf" | "fgets" | "fseek" | "wcsncpy" | "wcsncmp" | "_wcsnicmp" | "wcstol"
        | "wcstoul" | "__dllonexit" => 3,
        "_vsnprintf" | "fread" | "fwrite" | "atan2" | "pow" | "fmod" | "_except_handler3" => 4,
        "__getmainargs" | "__wgetmainargs" => 5,
        _ => return None,
    })
}

fn ensure_globals(m: &mut Machine) -> Result<u32> {
    if let Some(g) = &m.win.crt.globals {
        return Ok(g.iob);
    }
    let page = m.heap.alloc(&mut m.memory, 256, true)?;
    if page == 0 {
        return Err("out of memory for CRT globals".into());
    }
    let iob = page;
    let argc_p = page + 96;
    let argv_p = page + 100;
    let argv_arr = page + 104;
    let commode = page + 120;
    let fmode = page + 124;
    let prog = page + 128;
    let exe_name = m.path.clone();
    let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(&exe_name);
    let take = bytes.len().min(120);
    m.memory.write(prog, &bytes[..take])?;
    m.memory.write_u8(prog + take as u32, 0)?;
    m.memory.write_u32(argc_p, 1)?;
    m.memory.write_u32(argv_arr, prog)?;
    m.memory.write_u32(argv_arr + 4, 0)?;
    m.memory.write_u32(argv_p, argv_arr)?;
    for fd in 0u32..3 {
        let p = iob + fd * FILE_STRUCT_SIZE;
        m.memory.write_u32(p + 16, fd)?; // _file
        m.win.crt.files.insert(
            p,
            CrtFile {
                path: String::new(),
                offset: 0,
                readable: fd == 0,
                writable: fd != 0,
                append: false,
                eof: false,
                err: false,
                std_fd: Some(fd),
            },
        );
    }
    m.win.crt.rng = 1;
    m.win.crt.globals = Some(Globals {
        iob,
        argc: argc_p,
        argv: argv_p,
        commode,
        fmode,
    });
    Ok(iob)
}

fn split_cmdline(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = cmd.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut arg = String::new();
        let mut quoted = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                let mut slashes = 1usize;
                while chars.peek() == Some(&'\\') {
                    chars.next();
                    slashes += 1;
                }
                if chars.peek() == Some(&'"') {
                    for _ in 0..slashes / 2 {
                        arg.push('\\');
                    }
                    if slashes % 2 == 1 {
                        chars.next();
                        arg.push('"');
                    }
                } else {
                    for _ in 0..slashes {
                        arg.push('\\');
                    }
                }
            } else if ch == '"' {
                if quoted && chars.peek() == Some(&'"') {
                    chars.next();
                    arg.push('"');
                } else {
                    quoted = !quoted;
                }
            } else if !quoted && ch.is_whitespace() {
                break;
            } else {
                arg.push(ch);
            }
        }
        out.push(arg);
    }
    out
}

fn f64_from_args(lo: u32, hi: u32) -> f64 {
    f64::from_bits(((hi as u64) << 32) | lo as u64)
}

fn set_fpu_st0(m: &mut Machine, val: f64) -> Result<()> {
    // x86 cdecl returns floating-point values in ST(0).
    m.cpu.fpu.push(val)
}

fn format_c(m: &Machine, fmt_ptr: u32, va_base: u32) -> Result<Vec<u8>> {
    let mut fmt = Vec::new();
    for i in 0..32768 {
        let b = m.memory.read_u8(fmt_ptr + i)?;
        if b == 0 {
            break;
        }
        fmt.push(b);
    }
    let mut out = Vec::new();
    let mut i = 0;
    let mut arg_idx = 0u32;
    let next_u32 = |idx: &mut u32| -> Result<u32> {
        let v = m.memory.read_u32(va_base + *idx * 4)?;
        *idx += 1;
        Ok(v)
    };
    while i < fmt.len() {
        if fmt[i] != b'%' {
            out.push(fmt[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= fmt.len() {
            break;
        }
        if fmt[i] == b'%' {
            out.push(b'%');
            i += 1;
            continue;
        }
        let mut left = false;
        let mut plus = false;
        let mut space = false;
        let mut zero = false;
        let mut alt = false;
        while i < fmt.len() {
            match fmt[i] {
                b'-' => left = true,
                b'+' => plus = true,
                b' ' => space = true,
                b'0' => zero = true,
                b'#' => alt = true,
                _ => break,
            }
            i += 1;
        }
        let mut width: Option<usize> = None;
        if i < fmt.len() && fmt[i] == b'*' {
            i += 1;
            let w = next_u32(&mut arg_idx)? as i32;
            if w < 0 {
                left = true;
                width = Some((-w) as usize);
            } else {
                width = Some(w as usize);
            }
        } else {
            let mut w = 0usize;
            let mut has = false;
            while i < fmt.len() && fmt[i].is_ascii_digit() {
                w = w * 10 + (fmt[i] - b'0') as usize;
                i += 1;
                has = true;
            }
            if has {
                width = Some(w);
            }
        }
        let mut prec: Option<usize> = None;
        if i < fmt.len() && fmt[i] == b'.' {
            i += 1;
            if i < fmt.len() && fmt[i] == b'*' {
                i += 1;
                let p = next_u32(&mut arg_idx)? as i32;
                if p >= 0 {
                    prec = Some(p as usize);
                }
            } else {
                let mut p = 0usize;
                while i < fmt.len() && fmt[i].is_ascii_digit() {
                    p = p * 10 + (fmt[i] - b'0') as usize;
                    i += 1;
                }
                prec = Some(p);
            }
        }
        let mut is_long64 = false;
        while i < fmt.len() && matches!(fmt[i], b'l' | b'h' | b'I') {
            if fmt[i] == b'I' && fmt.get(i + 1..i + 3) == Some(b"64") {
                is_long64 = true;
                i += 3;
                continue;
            }
            if fmt[i] == b'l' && fmt.get(i + 1) == Some(&b'l') {
                is_long64 = true;
                i += 2;
                continue;
            }
            i += 1;
        }
        if i >= fmt.len() {
            break;
        }
        let spec = fmt[i];
        i += 1;
        let pad_write = |out: &mut Vec<u8>, body: &[u8], sign: &[u8]| {
            let total = body.len() + sign.len();
            let pad = width.unwrap_or(0).saturating_sub(total);
            if left {
                out.extend_from_slice(sign);
                out.extend_from_slice(body);
                out.resize(out.len() + pad, b' ');
            } else if zero && prec.is_none() {
                out.extend_from_slice(sign);
                out.resize(out.len() + pad, b'0');
                out.extend_from_slice(body);
            } else {
                out.resize(out.len() + pad, b' ');
                out.extend_from_slice(sign);
                out.extend_from_slice(body);
            }
        };
        match spec {
            b'd' | b'i' => {
                let v = if is_long64 {
                    let lo = next_u32(&mut arg_idx)? as u64;
                    let hi = next_u32(&mut arg_idx)? as u64;
                    ((hi << 32) | lo) as i64
                } else {
                    next_u32(&mut arg_idx)? as i32 as i64
                };
                let (sign, mag): (&[u8], u64) = if v < 0 {
                    (b"-", v.unsigned_abs())
                } else if plus {
                    (b"+", v as u64)
                } else if space {
                    (b" ", v as u64)
                } else {
                    (b"", v as u64)
                };
                let mut digits = if prec == Some(0) && mag == 0 {
                    String::new()
                } else {
                    mag.to_string()
                };
                if let Some(p) = prec {
                    while digits.len() < p {
                        digits.insert(0, '0');
                    }
                }
                pad_write(&mut out, digits.as_bytes(), sign);
            }
            b'u' | b'x' | b'X' | b'o' | b'p' => {
                let v = if is_long64 && spec != b'p' {
                    let lo = next_u32(&mut arg_idx)? as u64;
                    let hi = next_u32(&mut arg_idx)? as u64;
                    (hi << 32) | lo
                } else {
                    next_u32(&mut arg_idx)? as u64
                };
                let mut digits = match spec {
                    b'u' => format!("{v}"),
                    b'o' => format!("{v:o}"),
                    b'x' => format!("{v:x}"),
                    b'X' => format!("{v:X}"),
                    _ => format!("{v:08X}"),
                };
                if prec == Some(0) && v == 0 {
                    digits.clear();
                }
                if let Some(p) = prec {
                    while digits.len() < p {
                        digits.insert(0, '0');
                    }
                }
                let prefix: &[u8] = if alt && v != 0 {
                    match spec {
                        b'x' => b"0x",
                        b'X' => b"0X",
                        b'o' => b"0",
                        _ => b"",
                    }
                } else {
                    b""
                };
                pad_write(&mut out, digits.as_bytes(), prefix);
            }
            b'c' => {
                let ch = next_u32(&mut arg_idx)? as u8;
                let pad = width.unwrap_or(0).saturating_sub(1);
                if left {
                    out.push(ch);
                    out.resize(out.len() + pad, b' ');
                } else {
                    out.resize(out.len() + pad, b' ');
                    out.push(ch);
                }
            }
            b's' => {
                let p = next_u32(&mut arg_idx)?;
                let mut s = if p == 0 {
                    b"(null)".to_vec()
                } else {
                    let mut buf = Vec::new();
                    for k in 0..32768 {
                        let b = m.memory.read_u8(p + k)?;
                        if b == 0 {
                            break;
                        }
                        buf.push(b);
                    }
                    buf
                };
                if let Some(lim) = prec {
                    s.truncate(lim);
                }
                let pad = width.unwrap_or(0).saturating_sub(s.len());
                if left {
                    out.extend_from_slice(&s);
                    out.resize(out.len() + pad, b' ');
                } else {
                    out.resize(out.len() + pad, b' ');
                    out.extend_from_slice(&s);
                }
            }
            b'f' | b'e' | b'E' | b'g' | b'G' => {
                let lo = next_u32(&mut arg_idx)?;
                let hi = next_u32(&mut arg_idx)?;
                let v = f64_from_args(lo, hi);
                let p = prec.unwrap_or(6);
                let raw = match spec {
                    b'e' => format!("{v:.p$e}"),
                    b'E' => format!("{v:.p$E}"),
                    b'g' | b'G' => {
                        let p = p.max(1);
                        let s = format!("{v:.p$}");
                        if s.contains('.') {
                            s.trim_end_matches('0').trim_end_matches('.').to_string()
                        } else {
                            s
                        }
                    }
                    _ => format!("{v:.p$}"),
                };
                let (sign, body): (&[u8], &[u8]) = if let Some(rest) = raw.strip_prefix('-') {
                    (b"-", rest.as_bytes())
                } else if plus {
                    (b"+", raw.as_bytes())
                } else if space {
                    (b" ", raw.as_bytes())
                } else {
                    (b"", raw.as_bytes())
                };
                pad_write(&mut out, body, sign);
            }
            other => {
                out.push(b'%');
                out.push(other);
            }
        }
    }
    Ok(out)
}

fn c_bytes(m: &Machine, p: u32) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for i in 0..32768 {
        let b = m.memory.read_u8(p + i)?;
        if b == 0 {
            return Ok(out);
        }
        out.push(b);
    }
    Err("unterminated C string".into())
}

fn write_c_bytes(m: &mut Machine, dst: u32, bytes: &[u8]) -> Result<()> {
    m.memory.write(dst, bytes)?;
    m.memory.write_u8(dst + bytes.len() as u32, 0)
}

fn next_init_step(m: &mut Machine, _call: &Call, _result: u32) -> Result<InvokeOutcome> {
    while m.win.crt.init_cur < m.win.crt.init_end {
        let ptr = m.memory.read_u32(m.win.crt.init_cur)?;
        m.win.crt.init_cur += 4;
        if ptr != 0 {
            return Ok(InvokeOutcome::Next {
                addr: ptr,
                args: Vec::new(),
                abi: Abi::Cdecl,
            });
        }
    }
    Ok(InvokeOutcome::Done(0))
}

fn next_atexit_step(m: &mut Machine, _call: &Call, _result: u32) -> Result<InvokeOutcome> {
    if let Some(cb) = m.win.crt.atexit.pop() {
        return Ok(InvokeOutcome::Next {
            addr: cb,
            args: Vec::new(),
            abi: Abi::Cdecl,
        });
    }
    m.state = State::Exited(m.win.crt.exit_code);
    Ok(InvokeOutcome::Done(0))
}

fn do_sscanf(m: &mut Machine, src_ptr: u32, fmt_ptr: u32, va_base: u32) -> Result<u32> {
    let src = c_bytes(m, src_ptr)?;
    let fmt = c_bytes(m, fmt_ptr)?;
    let mut si = 0usize;
    let mut fi = 0usize;
    let mut ai = 0u32;
    let mut matched = 0u32;
    while fi < fmt.len() {
        if fmt[fi].is_ascii_whitespace() {
            while fi < fmt.len() && fmt[fi].is_ascii_whitespace() {
                fi += 1;
            }
            while si < src.len() && src[si].is_ascii_whitespace() {
                si += 1;
            }
            continue;
        }
        if fmt[fi] != b'%' {
            if si >= src.len() || src[si] != fmt[fi] {
                break;
            }
            si += 1;
            fi += 1;
            continue;
        }
        fi += 1;
        if fi >= fmt.len() {
            break;
        }
        if fmt[fi] == b'%' {
            if si >= src.len() || src[si] != b'%' {
                break;
            }
            si += 1;
            fi += 1;
            continue;
        }
        while fi < fmt.len() && matches!(fmt[fi], b'l' | b'h') {
            fi += 1;
        }
        if fi >= fmt.len() {
            break;
        }
        let spec = fmt[fi];
        fi += 1;
        if spec != b'c' {
            while si < src.len() && src[si].is_ascii_whitespace() {
                si += 1;
            }
        }
        let out_ptr = m.memory.read_u32(va_base + ai * 4)?;
        ai += 1;
        match spec {
            b'd' | b'i' | b'u' | b'x' | b'X' => {
                let start = si;
                if si < src.len() && matches!(src[si], b'+' | b'-') {
                    si += 1;
                }
                let radix = if matches!(spec, b'x' | b'X') {
                    if src.get(si..si + 2) == Some(b"0x") || src.get(si..si + 2) == Some(b"0X") {
                        si += 2;
                    }
                    16
                } else {
                    10
                };
                let dstart = si;
                while si < src.len() && (src[si] as char).is_digit(radix) {
                    si += 1;
                }
                if si == dstart {
                    break;
                }
                let text = std::str::from_utf8(&src[start..si]).unwrap_or("0");
                let v = if matches!(spec, b'd' | b'i') {
                    text.parse::<i32>().unwrap_or(0) as u32
                } else {
                    u32::from_str_radix(text.trim_start_matches('+'), radix).unwrap_or(0)
                };
                m.memory.write_u32(out_ptr, v)?;
                matched += 1;
            }
            b's' => {
                let start = si;
                while si < src.len() && !src[si].is_ascii_whitespace() {
                    si += 1;
                }
                if si == start {
                    break;
                }
                write_c_bytes(m, out_ptr, &src[start..si])?;
                matched += 1;
            }
            b'c' => {
                if si >= src.len() {
                    break;
                }
                m.memory.write_u8(out_ptr, src[si])?;
                si += 1;
                matched += 1;
            }
            _ => break,
        }
    }
    Ok(matched)
}

fn write_to_file(m: &mut Machine, fp: u32, data: &[u8]) -> Result<usize> {
    let Some(f) = m.win.crt.files.get_mut(&fp) else {
        return Ok(0);
    };
    if let Some(fd) = f.std_fd {
        if fd == 1 {
            m.output.push(Output::Stdout(data.to_vec()));
            return Ok(data.len());
        } else if fd == 2 {
            m.output.push(Output::Stderr(data.to_vec()));
            return Ok(data.len());
        }
        return Ok(0);
    }
    if !f.writable {
        f.err = true;
        return Ok(0);
    }
    let path = f.path.clone();
    let vfs_file = m.vfs.files.entry(path.clone()).or_default();
    if f.append {
        f.offset = vfs_file.len();
    }
    let end = f.offset + data.len();
    if vfs_file.len() < end {
        vfs_file.resize(end, 0);
    }
    vfs_file[f.offset..end].copy_from_slice(data);
    f.offset = end;
    m.vfs.changed.insert(path);
    Ok(data.len())
}

pub(crate) fn invoke(m: &mut Machine, n: &str, a: &[u32]) -> Result<Action> {
    let sp = m.cpu.regs[ESP];
    let ret_val = match n {
        "__iob_func" => ensure_globals(m)?,
        "__p___argc" => {
            ensure_globals(m)?;
            m.win.crt.globals.as_ref().unwrap().argc
        }
        "__p___argv" => {
            ensure_globals(m)?;
            m.win.crt.globals.as_ref().unwrap().argv
        }
        "__p__commode" => {
            ensure_globals(m)?;
            m.win.crt.globals.as_ref().unwrap().commode
        }
        "__p__fmode" => {
            ensure_globals(m)?;
            m.win.crt.globals.as_ref().unwrap().fmode
        }
        "__getmainargs" => {
            ensure_globals(m)?;
            let g = m.win.crt.globals.as_ref().unwrap();
            let argc_v = m.memory.read_u32(g.argc)?;
            let argv_v = m.memory.read_u32(g.argv)?;
            let env_p = m.heap.alloc(&mut m.memory, 8, true)?;
            m.memory.write_u32(a[0], argc_v)?;
            m.memory.write_u32(a[1], argv_v)?;
            m.memory.write_u32(a[2], env_p)?;
            0
        }
        "__wgetmainargs" => {
            ensure_globals(m)?;
            let cmd = m.memory.string(crate::runtime::CMD_W, true)?;
            let mut parts = split_cmdline(&cmd);
            if parts.is_empty() {
                parts.push(m.path.clone());
            }
            let argc_v = parts.len() as u32;
            let argv_arr = m.heap.alloc(&mut m.memory, (argc_v + 1) * 4, true)?;
            for (i, part) in parts.iter().enumerate() {
                let units: Vec<u16> = part.encode_utf16().chain(std::iter::once(0)).collect();
                let ptr = m.heap.alloc(&mut m.memory, units.len() as u32 * 2, true)?;
                for (j, &u) in units.iter().enumerate() {
                    m.memory.write_u16(ptr + j as u32 * 2, u)?;
                }
                m.memory.write_u32(argv_arr + i as u32 * 4, ptr)?;
            }
            m.memory.write_u32(argv_arr + argc_v * 4, 0)?;
            let env_arr = m.heap.alloc(&mut m.memory, 8, true)?;
            if a[0] != 0 {
                m.memory.write_u32(a[0], argc_v)?;
            }
            if a[1] != 0 {
                m.memory.write_u32(a[1], argv_arr)?;
            }
            if a[2] != 0 {
                m.memory.write_u32(a[2], env_arr)?;
            }
            0
        }
        "_errno" => m.cpu.fs_base + 0x34,
        "_controlfp" => a[0],
        "__set_app_type" | "_XcptFilter" | "__setusermatherr" => 0,
        "_except_handler3" => 1, // ExceptionContinueSearch
        "time" => {
            let secs = (m.clock_us / 1_000_000) as u32 + 946_684_800; // 2000-01-01 baseline
            if a[0] != 0 {
                m.memory.write_u32(a[0], secs)?;
            }
            secs
        }
        "localtime" => {
            let tm = m.heap.alloc(&mut m.memory, 36, true)?;
            m.memory.write_u32(tm + 12, 1)?; // tm_mday = 1
            m.memory.write_u32(tm + 20, 100)?; // tm_year = 2000 - 1900
            tm
        }
        "wcschr" => {
            let target = a[1] as u16;
            let mut p = a[0];
            let mut hit = 0;
            for _ in 0..32768 {
                let u = m.memory.read_u16(p)?;
                if u == target {
                    hit = p;
                    break;
                }
                if u == 0 {
                    break;
                }
                p += 2;
            }
            hit
        }
        "wcsrchr" => {
            let target = a[1] as u16;
            let mut p = a[0];
            let mut hit = 0;
            for _ in 0..32768 {
                let u = m.memory.read_u16(p)?;
                if u == target {
                    hit = p;
                }
                if u == 0 {
                    break;
                }
                p += 2;
            }
            hit
        }
        "wcsstr" => {
            let hay = m.memory.string(a[0], true)?;
            let needle = m.memory.string(a[1], true)?;
            if needle.is_empty() {
                a[0]
            } else if let Some(byte_pos) = hay.find(&needle) {
                let utf16_off = hay[..byte_pos].encode_utf16().count() as u32;
                a[0] + utf16_off * 2
            } else {
                0
            }
        }
        "wcsspn" => {
            let hay = m.memory.string(a[0], true)?;
            let accept = m.memory.string(a[1], true)?;
            hay.chars()
                .take_while(|c| accept.contains(*c))
                .map(char::len_utf16)
                .sum::<usize>() as u32
        }
        "_wcsicmp" => {
            let x = m.memory.string(a[0], true)?.to_lowercase();
            let y = m.memory.string(a[1], true)?.to_lowercase();
            x.cmp(&y) as i32 as u32
        }
        "_wcsnicmp" => {
            let n = a[2] as usize;
            let x: String = m
                .memory
                .string(a[0], true)?
                .chars()
                .take(n)
                .flat_map(char::to_lowercase)
                .collect();
            let y: String = m
                .memory
                .string(a[1], true)?
                .chars()
                .take(n)
                .flat_map(char::to_lowercase)
                .collect();
            x.cmp(&y) as i32 as u32
        }
        "_wcsupr" | "_wcslwr" => {
            let up = n == "_wcsupr";
            let mut p = a[0];
            for _ in 0..32768 {
                let u = m.memory.read_u16(p)?;
                if u == 0 {
                    break;
                }
                if let Some(ch) = char::from_u32(u as u32) {
                    let next = if up {
                        ch.to_uppercase().next()
                    } else {
                        ch.to_lowercase().next()
                    };
                    if let Some(n) = next {
                        if (n as u32) <= 0xffff && n as u16 != u {
                            m.memory.write_u16(p, n as u16)?;
                        }
                    }
                }
                p += 2;
            }
            a[0]
        }
        "towupper" => char::from_u32(a[0] & 0xffff)
            .and_then(|c| c.to_uppercase().next())
            .map_or(a[0] & 0xffff, |c| c as u32),
        "towlower" => char::from_u32(a[0] & 0xffff)
            .and_then(|c| c.to_lowercase().next())
            .map_or(a[0] & 0xffff, |c| c as u32),
        "iswspace" => char::from_u32(a[0] & 0xffff).is_some_and(char::is_whitespace) as u32,
        "iswdigit" => char::from_u32(a[0] & 0xffff).is_some_and(|c| c.is_ascii_digit()) as u32,
        "iswalpha" => char::from_u32(a[0] & 0xffff).is_some_and(char::is_alphabetic) as u32,
        "iswxdigit" => char::from_u32(a[0] & 0xffff).is_some_and(|c| c.is_ascii_hexdigit()) as u32,
        "wcstol" | "wcstoul" => {
            let s = m.memory.string(a[0], true)?;
            let trimmed = s.trim_start();
            let base = if a[2] == 0 { 10 } else { a[2].clamp(2, 36) };
            let (base, digits) = if (a[2] == 0 || a[2] == 16)
                && (trimmed.starts_with("0x") || trimmed.starts_with("0X"))
            {
                (16, &trimmed[2..])
            } else {
                (base, trimmed)
            };
            let take = digits
                .find(|c: char| !c.is_digit(base) && c != '-' && c != '+')
                .unwrap_or(digits.len());
            let parsed = if n == "wcstol" {
                i32::from_str_radix(&digits[..take], base).unwrap_or(0) as u32
            } else {
                u32::from_str_radix(&digits[..take], base).unwrap_or(0)
            };
            if a[1] != 0 {
                let consumed =
                    (s.len() - trimmed.len() + (trimmed.len() - digits.len()) + take) as u32;
                m.memory.write_u32(a[1], a[0] + consumed * 2)?;
            }
            parsed
        }
        "_wcsrev" => {
            let s = m.memory.string(a[0], true)?;
            let mut rev: Vec<u16> = s.encode_utf16().collect();
            rev.reverse();
            for (i, u) in rev.iter().enumerate() {
                m.memory.write_u16(a[0] + i as u32 * 2, *u)?;
            }
            a[0]
        }
        "wcsncmp" => {
            let lim = a[2] as usize;
            let mut x: Vec<u16> = m.memory.string(a[0], true)?.encode_utf16().collect();
            let mut y: Vec<u16> = m.memory.string(a[1], true)?.encode_utf16().collect();
            x.truncate(lim);
            y.truncate(lim);
            x.cmp(&y) as i32 as u32
        }
        "_wtol" | "_wtoi" => {
            let s = m.memory.string(a[0], true)?;
            let t = s.trim_start();
            let end = t
                .char_indices()
                .take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && matches!(c, '+' | '-')))
                .last()
                .map_or(0, |(i, c)| i + c.len_utf8());
            t[..end].parse::<i32>().unwrap_or(0) as u32
        }
        "iswctype" => {
            let ch = char::from_u32(a[0]).unwrap_or('\0');
            let mask = a[1];
            let mut r = 0u32;
            if mask & 0x0001 != 0 && ch.is_ascii_uppercase() {
                r |= 1;
            }
            if mask & 0x0002 != 0 && ch.is_ascii_lowercase() {
                r |= 2;
            }
            if mask & 0x0004 != 0 && ch.is_ascii_digit() {
                r |= 4;
            }
            if mask & 0x0008 != 0 && ch.is_whitespace() {
                r |= 8;
            }
            if mask & 0x0010 != 0 && ch.is_ascii_punctuation() {
                r |= 0x10;
            }
            if mask & 0x0020 != 0 && ch.is_control() {
                r |= 0x20;
            }
            if mask & 0x0080 != 0 && ch.is_ascii_hexdigit() {
                r |= 0x80;
            }
            if mask & 0x0100 != 0 && ch.is_alphabetic() {
                r |= 0x100;
            }
            r
        }
        "??2@YAPAXI@Z" => m.heap.alloc(&mut m.memory, a[0].max(1), false)?,
        "??3@YAXPAX@Z" => {
            if a[0] != 0 {
                m.heap.free(a[0]);
            }
            0
        }
        "atexit" => {
            m.win.crt.atexit.push(a[0]);
            0
        }
        "__dllonexit" => {
            let (func, pbegin, pend) = (a[0], a[1], a[2]);
            if pbegin != 0 && pend != 0 {
                let begin = m.memory.read_u32(pbegin)?;
                let end = m.memory.read_u32(pend)?;
                if begin != 0 && begin != u32::MAX && end >= begin {
                    let count = (end - begin) / 4;
                    let cap = m.heap.size(begin).unwrap_or(0) / 4;
                    let target = if count < cap {
                        begin
                    } else {
                        let new_cap = (cap.max(16) * 2).min(4096);
                        let grown =
                            m.heap
                                .realloc(&mut m.memory, begin, new_cap * 4, true, false)?;
                        if grown != 0 {
                            m.memory.write_u32(pbegin, grown)?;
                            grown
                        } else {
                            0
                        }
                    };
                    if target != 0 {
                        m.memory.write_u32(target + count * 4, func)?;
                        m.memory.write_u32(pend, target + (count + 1) * 4)?;
                        return Ok(Action::Return(func));
                    }
                }
            }
            m.win.crt.atexit.push(func);
            func
        }
        "_initterm" => {
            m.win.crt.init_cur = a[0];
            m.win.crt.init_end = a[1];
            while m.win.crt.init_cur < m.win.crt.init_end {
                let ptr = m.memory.read_u32(m.win.crt.init_cur)?;
                m.win.crt.init_cur += 4;
                if ptr != 0 {
                    return Ok(Action::Invoke {
                        addr: ptr,
                        args: Vec::new(),
                        abi: Abi::Cdecl,
                        finish: next_init_step,
                    });
                }
            }
            0
        }
        "exit" => {
            m.win.crt.exit_code = a[0];
            if let Some(cb) = m.win.crt.atexit.pop() {
                return Ok(Action::Invoke {
                    addr: cb,
                    args: Vec::new(),
                    abi: Abi::Cdecl,
                    finish: next_atexit_step,
                });
            }
            m.state = State::Exited(a[0]);
            0
        }
        "_exit" => {
            m.state = State::Exited(a[0]);
            0
        }
        "abort" => {
            m.state = State::Exited(3);
            0
        }
        "malloc" => m.heap.alloc(&mut m.memory, a[0].max(1), false)?,
        "calloc" => {
            let Some(bytes) = a[0].checked_mul(a[1]) else {
                return Ok(Action::Return(0));
            };
            m.heap.alloc(&mut m.memory, bytes.max(1), true)?
        }
        "realloc" => m.heap.realloc(&mut m.memory, a[0], a[1], false, false)?,
        "free" => {
            if a[0] != 0 {
                m.heap.free(a[0]);
            }
            0
        }
        "_msize" => m.heap.size(a[0]).unwrap_or(0),
        "memcpy" | "memmove" => {
            let bytes = m.memory.bytes(a[1], a[2] as usize)?.to_vec();
            m.memory.write(a[0], &bytes)?;
            a[0]
        }
        "memset" => {
            m.memory.bytes_mut(a[0], a[2] as usize)?.fill(a[1] as u8);
            a[0]
        }
        "memcmp" => {
            let x = m.memory.bytes(a[0], a[2] as usize)?;
            let y = m.memory.bytes(a[1], a[2] as usize)?;
            x.cmp(y) as i32 as u32
        }
        "memchr" => {
            let needle = a[1] as u8;
            let hay = m.memory.bytes(a[0], a[2] as usize)?;
            hay.iter()
                .position(|&b| b == needle)
                .map_or(0, |i| a[0] + i as u32)
        }
        "strlen" => c_bytes(m, a[0])?.len() as u32,
        "strcpy" => {
            let s = c_bytes(m, a[1])?;
            write_c_bytes(m, a[0], &s)?;
            a[0]
        }
        "strncpy" => {
            let n = a[2] as usize;
            let s = c_bytes(m, a[1])?;
            let copy = s.len().min(n);
            m.memory.write(a[0], &s[..copy])?;
            if copy < n {
                m.memory.bytes_mut(a[0] + copy as u32, n - copy)?.fill(0);
            }
            a[0]
        }
        "strcat" => {
            let dst = c_bytes(m, a[0])?;
            let src = c_bytes(m, a[1])?;
            write_c_bytes(m, a[0] + dst.len() as u32, &src)?;
            a[0]
        }
        "strncat" => {
            let dst = c_bytes(m, a[0])?;
            let mut src = c_bytes(m, a[1])?;
            src.truncate(a[2] as usize);
            write_c_bytes(m, a[0] + dst.len() as u32, &src)?;
            a[0]
        }
        "strcmp" => {
            let x = c_bytes(m, a[0])?;
            let y = c_bytes(m, a[1])?;
            x.cmp(&y) as i32 as u32
        }
        "strncmp" => {
            let lim = a[2] as usize;
            let mut x = c_bytes(m, a[0])?;
            let mut y = c_bytes(m, a[1])?;
            x.truncate(lim);
            y.truncate(lim);
            x.cmp(&y) as i32 as u32
        }
        "_stricmp" | "stricmp" => {
            let x = c_bytes(m, a[0])?;
            let y = c_bytes(m, a[1])?;
            x.iter()
                .map(u8::to_ascii_lowercase)
                .cmp(y.iter().map(u8::to_ascii_lowercase)) as i32 as u32
        }
        "_strnicmp" => {
            let lim = a[2] as usize;
            let mut x = c_bytes(m, a[0])?;
            let mut y = c_bytes(m, a[1])?;
            x.truncate(lim);
            y.truncate(lim);
            x.iter()
                .map(u8::to_ascii_lowercase)
                .cmp(y.iter().map(u8::to_ascii_lowercase)) as i32 as u32
        }
        "strchr" | "strrchr" => {
            let s = c_bytes(m, a[0])?;
            let ch = a[1] as u8;
            if ch == 0 {
                a[0] + s.len() as u32
            } else {
                let pos = if n == "strchr" {
                    s.iter().position(|&b| b == ch)
                } else {
                    s.iter().rposition(|&b| b == ch)
                };
                pos.map_or(0, |i| a[0] + i as u32)
            }
        }
        "strstr" => {
            let hay = c_bytes(m, a[0])?;
            let ndl = c_bytes(m, a[1])?;
            if ndl.is_empty() {
                a[0]
            } else {
                hay.windows(ndl.len())
                    .position(|w| w == ndl.as_slice())
                    .map_or(0, |i| a[0] + i as u32)
            }
        }
        "_strdup" => {
            let s = c_bytes(m, a[0])?;
            let p = m.heap.alloc(&mut m.memory, s.len() as u32 + 1, false)?;
            if p != 0 {
                write_c_bytes(m, p, &s)?;
            }
            p
        }
        "_wcsdup" => {
            let s = m.memory.string(a[0], true)?;
            let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let p = m
                .heap
                .alloc(&mut m.memory, (units.len() * 2) as u32, false)?;
            if p != 0 {
                for (i, u) in units.iter().enumerate() {
                    m.memory.write_u16(p + i as u32 * 2, *u)?;
                }
            }
            p
        }
        "atoi" | "atol" => {
            let s = String::from_utf8_lossy(&c_bytes(m, a[0])?).to_string();
            let t = s.trim_start();
            let end = t
                .char_indices()
                .take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && matches!(c, '+' | '-')))
                .last()
                .map_or(0, |(i, c)| i + c.len_utf8());
            t[..end].parse::<i32>().unwrap_or(0) as u32
        }
        "atof" => {
            let s = String::from_utf8_lossy(&c_bytes(m, a[0])?).to_string();
            let t = s.trim_start();
            let v = t
                .split_whitespace()
                .next()
                .and_then(|tok| tok.parse::<f64>().ok())
                .unwrap_or(0.0);
            set_fpu_st0(m, v)?;
            0
        }
        "strtol" | "strtoul" => {
            let bytes = c_bytes(m, a[0])?;
            let mut i = 0;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let neg = if bytes.get(i) == Some(&b'-') {
                i += 1;
                true
            } else {
                if bytes.get(i) == Some(&b'+') {
                    i += 1;
                }
                false
            };
            let mut base = a[2];
            if base == 0 {
                if bytes.get(i..i + 2) == Some(b"0x") || bytes.get(i..i + 2) == Some(b"0X") {
                    base = 16;
                    i += 2;
                } else if bytes.get(i) == Some(&b'0') {
                    base = 8;
                } else {
                    base = 10;
                }
            } else if base == 16
                && (bytes.get(i..i + 2) == Some(b"0x") || bytes.get(i..i + 2) == Some(b"0X"))
            {
                i += 2;
            }
            let dstart = i;
            while i < bytes.len() && (bytes[i] as char).is_digit(base.clamp(2, 36)) {
                i += 1;
            }
            if a[1] != 0 {
                m.memory
                    .write_u32(a[1], a[0] + if i == dstart { 0 } else { i as u32 })?;
            }
            let num = std::str::from_utf8(&bytes[dstart..i]).unwrap_or("0");
            let mag = u64::from_str_radix(num, base.clamp(2, 36)).unwrap_or(0);
            if n == "strtol" {
                let s = if neg { -(mag as i64) } else { mag as i64 };
                s.clamp(i32::MIN as i64, i32::MAX as i64) as i32 as u32
            } else {
                let v = if neg { mag.wrapping_neg() } else { mag };
                v as u32
            }
        }
        "strtod" => {
            let s = String::from_utf8_lossy(&c_bytes(m, a[0])?).to_string();
            let t = s.trim_start();
            let tok = t.split_whitespace().next().unwrap_or("");
            let v = tok.parse::<f64>().unwrap_or(0.0);
            if a[1] != 0 {
                let off = if tok.is_empty() {
                    0
                } else {
                    (s.len() - t.len() + tok.len()) as u32
                };
                m.memory.write_u32(a[1], a[0] + off)?;
            }
            set_fpu_st0(m, v)?;
            0
        }
        "wcslen" => m.memory.string(a[0], true)?.encode_utf16().count() as u32,
        "wcscpy" => {
            let s: Vec<u8> = m
                .memory
                .string(a[1], true)?
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            m.memory.write(a[0], &s)?;
            a[0]
        }
        "wcsncpy" => {
            let n = a[2] as usize;
            let units: Vec<u16> = m.memory.string(a[1], true)?.encode_utf16().collect();
            for i in 0..n {
                let v = units.get(i).copied().unwrap_or(0);
                m.memory.write_u16(a[0] + i as u32 * 2, v)?;
            }
            a[0]
        }
        "wcscmp" => {
            let x = m.memory.string(a[0], true)?;
            let y = m.memory.string(a[1], true)?;
            x.encode_utf16().cmp(y.encode_utf16()) as i32 as u32
        }
        "wcscat" => {
            let dst_len = m.memory.string(a[0], true)?.encode_utf16().count() as u32;
            let s: Vec<u8> = m
                .memory
                .string(a[1], true)?
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            m.memory.write(a[0] + dst_len * 2, &s)?;
            a[0]
        }
        "tolower" => (a[0] as u8).to_ascii_lowercase() as u32,
        "toupper" => (a[0] as u8).to_ascii_uppercase() as u32,
        "isspace" => (a[0] as u8).is_ascii_whitespace() as u32,
        "isdigit" => (a[0] as u8).is_ascii_digit() as u32,
        "isalpha" => (a[0] as u8).is_ascii_alphabetic() as u32,
        "isalnum" => (a[0] as u8).is_ascii_alphanumeric() as u32,
        "isxdigit" => (a[0] as u8).is_ascii_hexdigit() as u32,
        "isupper" => (a[0] as u8).is_ascii_uppercase() as u32,
        "islower" => (a[0] as u8).is_ascii_lowercase() as u32,
        "puts" => {
            let mut bytes = c_bytes(m, a[0])?;
            bytes.push(b'\n');
            m.output.push(Output::Stdout(bytes));
            0
        }
        "putchar" => {
            let c = a[0] as u8;
            m.output.push(Output::Stdout(vec![c]));
            c as u32
        }
        "getchar" => m.stdin.pop_front().map_or(u32::MAX, |b| b as u32),
        "printf" => {
            let bytes = format_c(m, a[0], sp + 8)?;
            let len = bytes.len() as u32;
            m.output.push(Output::Stdout(bytes));
            len
        }
        "vprintf" => {
            let bytes = format_c(m, a[0], a[1])?;
            let len = bytes.len() as u32;
            m.output.push(Output::Stdout(bytes));
            len
        }
        "fprintf" => {
            let bytes = format_c(m, a[1], sp + 12)?;
            write_to_file(m, a[0], &bytes)? as u32
        }
        "vfprintf" => {
            let bytes = format_c(m, a[1], a[2])?;
            write_to_file(m, a[0], &bytes)? as u32
        }
        "sprintf" => {
            let bytes = format_c(m, a[1], sp + 12)?;
            write_c_bytes(m, a[0], &bytes)?;
            bytes.len() as u32
        }
        "vsprintf" => {
            let bytes = format_c(m, a[1], a[2])?;
            write_c_bytes(m, a[0], &bytes)?;
            bytes.len() as u32
        }
        "_snprintf" | "_vsnprintf" => {
            let bytes = if n == "_snprintf" {
                format_c(m, a[2], sp + 16)?
            } else {
                format_c(m, a[2], a[3])?
            };
            let cap = a[1] as usize;
            let copy = bytes.len().min(cap);
            if copy > 0 {
                m.memory.write(a[0], &bytes[..copy])?;
            }
            if copy < cap {
                m.memory.write_u8(a[0] + copy as u32, 0)?;
                bytes.len() as u32
            } else {
                u32::MAX
            }
        }
        "sscanf" => do_sscanf(m, a[0], a[1], sp + 12)?,
        "fopen" => {
            ensure_globals(m)?;
            let path = m.vfs.resolve(&crate::win::ansi(m, a[0])?);
            let mode = String::from_utf8_lossy(&c_bytes(m, a[1])?).to_string();
            m.vfs.materialize(&path)?;
            let plus = mode.contains('+');
            let readable = mode.starts_with('r') || plus;
            let writable = mode.starts_with('w') || mode.starts_with('a') || plus;
            let append = mode.starts_with('a');
            if mode.starts_with('r') && !m.vfs.files.contains_key(&path) {
                return Ok(Action::Return(0));
            }
            if mode.starts_with('w') {
                m.vfs.files.insert(path.clone(), Vec::new());
            } else {
                m.vfs.files.entry(path.clone()).or_default();
            }
            let offset = if append { m.vfs.files[&path].len() } else { 0 };
            let fp = m.heap.alloc(&mut m.memory, FILE_STRUCT_SIZE, true)?;
            if fp == 0 {
                return Ok(Action::Return(0));
            }
            m.memory.write_u32(fp + 16, fp)?;
            m.win.crt.files.insert(
                fp,
                CrtFile {
                    path,
                    offset,
                    readable,
                    writable,
                    append,
                    eof: false,
                    err: false,
                    std_fd: None,
                },
            );
            fp
        }
        "fclose" => {
            if let Some(f) = m.win.crt.files.remove(&a[0]) {
                if f.writable && f.std_fd.is_none() {
                    m.vfs.changed.insert(f.path);
                }
                if f.std_fd.is_none() {
                    m.heap.free(a[0]);
                }
                0
            } else {
                u32::MAX
            }
        }
        "fflush" => 0,
        "fread" => {
            let Some(item_bytes) = a[1].checked_mul(a[2]) else {
                return Ok(Action::Return(0));
            };
            let Some(f) = m.win.crt.files.get_mut(&a[3]) else {
                return Ok(Action::Return(0));
            };
            if let Some(0) = f.std_fd {
                let n = (item_bytes as usize).min(m.stdin.len());
                for b in m.memory.bytes_mut(a[0], n)? {
                    *b = m.stdin.pop_front().unwrap();
                }
                if n < item_bytes as usize {
                    f.eof = true;
                }
                return Ok(Action::Return(if a[1] == 0 { 0 } else { n as u32 / a[1] }));
            }
            if !f.readable || f.std_fd.is_some() {
                return Ok(Action::Return(0));
            }
            let data = m
                .vfs
                .files
                .get(&f.path)
                .and_then(|v| v.get(f.offset..))
                .unwrap_or_default();
            let n = (item_bytes as usize).min(data.len());
            if n > 0 {
                m.memory.write(a[0], &data[..n])?;
            }
            f.offset += n;
            if n < item_bytes as usize {
                f.eof = true;
            }
            if a[1] == 0 {
                0
            } else {
                n as u32 / a[1]
            }
        }
        "fwrite" => {
            let Some(item_bytes) = a[1].checked_mul(a[2]) else {
                return Ok(Action::Return(0));
            };
            let data = m.memory.bytes(a[0], item_bytes as usize)?.to_vec();
            let written = write_to_file(m, a[3], &data)?;
            if a[1] == 0 {
                0
            } else {
                written as u32 / a[1]
            }
        }
        "fseek" => {
            let Some(f) = m.win.crt.files.get_mut(&a[0]) else {
                return Ok(Action::Return(u32::MAX));
            };
            let len = m.vfs.files.get(&f.path).map_or(0, Vec::len) as i64;
            let base = match a[2] {
                0 => 0,
                1 => f.offset as i64,
                2 => len,
                _ => return Ok(Action::Return(u32::MAX)),
            };
            let next = base + a[1] as i32 as i64;
            if next < 0 {
                return Ok(Action::Return(u32::MAX));
            }
            f.offset = next as usize;
            f.eof = false;
            0
        }
        "ftell" => m
            .win
            .crt
            .files
            .get(&a[0])
            .map_or(u32::MAX, |f| f.offset as u32),
        "fgets" => {
            let max = a[1] as i32;
            if max <= 0 {
                return Ok(Action::Return(0));
            }
            let Some(f) = m.win.crt.files.get_mut(&a[2]) else {
                return Ok(Action::Return(0));
            };
            let limit = (max - 1) as usize;
            let mut buf = Vec::new();
            if f.std_fd == Some(0) {
                while buf.len() < limit {
                    let Some(b) = m.stdin.pop_front() else {
                        f.eof = true;
                        break;
                    };
                    buf.push(b);
                    if b == b'\n' {
                        break;
                    }
                }
            } else if f.readable && f.std_fd.is_none() {
                let data = m
                    .vfs
                    .files
                    .get(&f.path)
                    .and_then(|v| v.get(f.offset..))
                    .unwrap_or_default();
                for &b in data.iter().take(limit) {
                    buf.push(b);
                    f.offset += 1;
                    if b == b'\n' {
                        break;
                    }
                }
                if buf.is_empty() {
                    f.eof = true;
                }
            }
            if buf.is_empty() {
                0
            } else {
                write_c_bytes(m, a[0], &buf)?;
                a[0]
            }
        }
        "fputs" => {
            let bytes = c_bytes(m, a[0])?;
            write_to_file(m, a[1], &bytes)? as u32
        }
        "fputc" | "putc" => {
            let b = a[0] as u8;
            if write_to_file(m, a[1], &[b])? == 1 {
                b as u32
            } else {
                u32::MAX
            }
        }
        "fgetc" | "getc" => {
            let Some(f) = m.win.crt.files.get_mut(&a[0]) else {
                return Ok(Action::Return(u32::MAX));
            };
            if f.std_fd == Some(0) {
                match m.stdin.pop_front() {
                    Some(b) => b as u32,
                    None => {
                        f.eof = true;
                        u32::MAX
                    }
                }
            } else if f.readable && f.std_fd.is_none() {
                let b = m
                    .vfs
                    .files
                    .get(&f.path)
                    .and_then(|v| v.get(f.offset))
                    .copied();
                match b {
                    Some(v) => {
                        f.offset += 1;
                        v as u32
                    }
                    None => {
                        f.eof = true;
                        u32::MAX
                    }
                }
            } else {
                u32::MAX
            }
        }
        "feof" => m.win.crt.files.get(&a[0]).is_some_and(|f| f.eof) as u32,
        "ferror" => m.win.crt.files.get(&a[0]).is_some_and(|f| f.err) as u32,
        "clearerr" => {
            if let Some(f) = m.win.crt.files.get_mut(&a[0]) {
                f.eof = false;
                f.err = false;
            }
            0
        }
        "_fileno" => m.memory.read_u32(a[0] + 16).unwrap_or(u32::MAX),
        "strerror" => {
            let p = m.heap.alloc(&mut m.memory, 32, true)?;
            write_c_bytes(m, p, format!("error {}", a[0]).as_bytes())?;
            p
        }
        "abs" | "labs" => (a[0] as i32).wrapping_abs() as u32,
        "srand" => {
            m.win.crt.rng = a[0];
            0
        }
        "rand" => {
            m.win.crt.rng = m.win.crt.rng.wrapping_mul(214013).wrapping_add(2531011);
            (m.win.crt.rng >> 16) & 0x7fff
        }
        "sqrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "floor" | "ceil" | "fabs"
        | "log" | "log10" | "exp" => {
            let x = f64_from_args(a[0], a[1]);
            let v = match n {
                "sqrt" => x.sqrt(),
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "asin" => x.asin(),
                "acos" => x.acos(),
                "atan" => x.atan(),
                "floor" => x.floor(),
                "ceil" => x.ceil(),
                "fabs" => x.abs(),
                "log" => x.ln(),
                "log10" => x.log10(),
                _ => x.exp(),
            };
            set_fpu_st0(m, v)?;
            0
        }
        "atan2" | "pow" | "fmod" => {
            let x = f64_from_args(a[0], a[1]);
            let y = f64_from_args(a[2], a[3]);
            let v = match n {
                "atan2" => x.atan2(y),
                "pow" => x.powf(y),
                _ => x % y,
            };
            set_fpu_st0(m, v)?;
            0
        }
        _ => return Err(format!("unimplemented API msvcrt.dll!{n}")),
    };
    Ok(Action::Return(ret_val))
}
