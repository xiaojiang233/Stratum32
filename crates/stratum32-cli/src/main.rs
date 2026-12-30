use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    time::Duration,
};
use stratum32_core::{gui::*, Config, Machine, Output, Result, State, Yield};

const HELP: &str =
    "stratum32-cli [--imports [--json]] [--dump-frame PATH.ppm] [--trace | --trace-all] [--regs] [--gui-test] [--game-dir] [--memory-mib 64..1024] [--limit N] [--frames N] [--close-at N] [--break HEX] [--trace-from N] [--key frame:vk:scan:duration] [--mount guest=local] [--allow-tcp IPv4:PORT] [--allow-udp IPv4:PORT] [--network-full] program.exe [arguments...]";

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn dump_ppm(path: &str, w: u32, h: u32, rgba: &[u8]) -> Result<()> {
    let mut buf = format!("P6\n{w} {h}\n255\n").into_bytes();
    buf.reserve((w * h * 3) as usize);
    for px in rgba.as_chunks::<4>().0.iter() {
        buf.extend_from_slice(&px[..3]);
    }
    fs::write(path, buf).map_err(|e| format!("{path}: {e}"))
}

// Build an allowlist at mount time. Guest names are never joined onto host paths.
fn mount_folder(machine: &mut Machine, dir: &Path, guest: &str) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = format!(r"{guest}\{}", entry.file_name().to_string_lossy());
        if kind.is_dir() {
            mount_folder(machine, &path, &name)?;
        } else if kind.is_file() {
            let size = entry.metadata().map_err(|e| e.to_string())?.len();
            machine
                .vfs
                .mount_lazy(&name, move || fs::read(path).map_err(|e| e.to_string()));
            machine.vfs.note_file_size(&name, size);
        }
    }
    Ok(())
}

/// Exercise input at message-pump boundaries. The program paints every pixel.
#[derive(Default)]
struct GuiCheck {
    stage: usize,
    previous: Vec<u8>,
}

impl GuiCheck {
    fn drive(&mut self, m: &mut Machine) -> Result<()> {
        let (w, h, rgba) = m
            .framebuffer()
            .ok_or("GUI test expected a visible window")?;
        if self.stage == 0 {
            eprintln!(
                "[gui] {} {w}x{h} RGBA",
                m.window_title().unwrap_or_default()
            );
        } else {
            let changed = self
                .previous
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks::<4>().0.iter())
                .filter(|(a, b)| a != b)
                .count();
            let label = if self.stage == 1 { "Space" } else { "Click" };
            eprintln!("[gui] {label} changed {changed} pixels");
            if changed == 0 {
                return Err("expected a repaint after input".into());
            }
        }
        self.previous = rgba.to_vec();
        let (x, y) = if m.dialog_open() {
            (w / 2, h / 2 + 39)
        } else {
            (w * 3 / 4, h * 2 / 3)
        };
        let events: &[(u32, u32, u32)] = match self.stage {
            0 => &[(WM_KEYDOWN, 32, 1), (WM_KEYUP, 32, 0xc0000001)],
            1 => {
                for (id, wp) in [(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
                    m.post_pointer(id, wp, x as i32, y as i32)?;
                }
                &[]
            }
            2 => &[(WM_CLOSE, 0, 0)],
            _ => return Err("WM_CLOSE did not terminate the program".into()),
        };
        for &(id, wp, lp) in events {
            if !m.post_input(id, wp, lp) {
                return Err(format!("could not post {id:#x}"));
            }
        }
        self.stage += 1;
        Ok(())
    }
}

fn run() -> Result<u32> {
    let mut args = env::args().skip(1);
    let mut trace = false;
    let mut all_calls = false;
    let mut keys = std::collections::BTreeMap::<u64, Vec<(u8, u8, bool)>>::new();
    let mut regs = false;
    let mut gui_test = None;
    let mut game = false;
    let mut frame_limit = u64::MAX;
    let mut close_at = None::<u64>;
    let mut polls = 0;
    let mut last_frame = 0;
    let start = std::time::Instant::now();
    let mut breakpoint = None;
    let mut trace_from = u64::MAX;
    let mut mounts = vec![];
    let mut profile = false;
    let mut scan_imports = false;
    let mut peers = Vec::new();
    let mut network_full = false;
    let mut memory_mib = None;
    let mut json_out = false;
    let mut dump_frame = None::<String>;
    let mut samples = std::collections::BTreeMap::<u32, u64>::new();
    let mut limit = None::<u64>;
    let file = loop {
        let arg = args.next().ok_or(HELP)?;
        match arg.as_str() {
            "--imports" => scan_imports = true,
            "--json" => json_out = true,
            "--dump-frame" => dump_frame = Some(args.next().ok_or(HELP)?),
            "--profile" => profile = true,
            "--trace" => trace = true,
            "--trace-all" => {
                trace = true;
                all_calls = true;
            }
            "--key" => {
                let key = args.next().ok_or(HELP)?;
                let fields = key
                    .split(':')
                    .map(|s| s.parse::<u64>())
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|_| HELP)?;
                let [f, vk, scan, length] = fields[..] else {
                    return Err(HELP.into());
                };
                let vk = u8::try_from(vk).map_err(|_| HELP)?;
                let scan = u8::try_from(scan).map_err(|_| HELP)?;
                keys.entry(f).or_default().push((vk, scan, true));
                keys.entry(f.checked_add(length).ok_or(HELP)?)
                    .or_default()
                    .push((vk, scan, false));
            }
            "--regs" => regs = true,
            "--gui-test" => gui_test = Some(GuiCheck::default()),
            "--game-dir" => game = true,
            "--frames" => frame_limit = args.next().ok_or(HELP)?.parse().map_err(|_| HELP)?,
            "--close-at" => close_at = Some(args.next().ok_or(HELP)?.parse().map_err(|_| HELP)?),
            "--trace-from" => trace_from = args.next().ok_or(HELP)?.parse().map_err(|_| HELP)?,
            "--break" => {
                breakpoint = Some(
                    u32::from_str_radix(args.next().ok_or(HELP)?.trim_start_matches("0x"), 16)
                        .map_err(|_| HELP)?,
                )
            }
            "--limit" => limit = Some(args.next().ok_or(HELP)?.parse().map_err(|_| HELP)?),
            "--memory-mib" => {
                memory_mib = Some(args.next().ok_or(HELP)?.parse::<u32>().map_err(|_| HELP)?)
            }
            "--network-full" => network_full = true,
            "--allow-tcp" | "--allow-udp" => {
                let peer = args
                    .next()
                    .ok_or(HELP)?
                    .parse::<std::net::SocketAddrV4>()
                    .map_err(|_| "expected IPv4:port")?;
                peers.push((arg == "--allow-tcp", peer));
            }
            "--mount" => mounts.push(args.next().ok_or(HELP)?),
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(0);
            }
            _ if arg.starts_with('-') => return Err(HELP.into()),
            _ => break arg,
        }
    };
    let read = |path: &str| fs::read(path).map_err(|e| format!("{path}: {e}"));
    if scan_imports {
        let bytes = read(&file)?;
        let imports = stratum32_core::inspect_imports(&bytes)?;
        let mut total = 0usize;
        let mut ok_count = 0usize;
        if json_out {
            let mut dll_items = Vec::with_capacity(imports.len());
            for (dll, syms) in imports {
                let mut missing = Vec::new();
                let mut supported = 0usize;
                for s in &syms {
                    total += 1;
                    if stratum32_core::api_supported(&dll, s) {
                        ok_count += 1;
                        supported += 1;
                    } else {
                        missing.push(json_escape(s));
                    }
                }
                dll_items.push(format!(
                    "{{\"name\":{},\"supported\":{},\"total\":{},\"missing\":[{}]}}",
                    json_escape(&dll),
                    supported,
                    syms.len(),
                    missing.join(",")
                ));
            }
            let pct = if total == 0 {
                "null".to_string()
            } else {
                format!("{:.4}", ok_count as f64 * 100.0 / total as f64)
            };
            println!(
                "{{\"file\":{},\"supported\":{},\"total\":{},\"percent\":{},\"dlls\":[{}]}}",
                json_escape(&file),
                ok_count,
                total,
                pct,
                dll_items.join(",")
            );
            return Ok(0);
        }
        for (dll, syms) in imports {
            let mut missing = Vec::new();
            let mut supported = 0usize;
            for s in &syms {
                total += 1;
                if stratum32_core::api_supported(&dll, s) {
                    ok_count += 1;
                    supported += 1;
                } else {
                    missing.push(s.as_str());
                }
            }
            println!("{dll}: {supported}/{} supported", syms.len());
            if !missing.is_empty() {
                println!("  missing: {}", missing.join(", "));
            }
        }
        if total == 0 {
            println!("Total: 0/0 (N/A)");
        } else {
            println!(
                "Total: {ok_count}/{total} ({:.1}%)",
                ok_count as f64 * 100.0 / total as f64
            );
        }
        return Ok(0);
    }
    let name = Path::new(&file).file_name().ok_or(HELP)?.to_string_lossy();
    let config = Config {
        path: if game {
            format!(r"C:\game\{name}")
        } else {
            format!(r"C:\{name}")
        },
        memory_size: stratum32_core::guest_memory_size(game, memory_mib)?,
        args: args.collect::<Vec<_>>().join(" "),
        ..Config::default()
    };
    let mut machine = Machine::load(&read(&file)?, config)?;
    #[cfg(target_arch = "wasm32")]
    if network_full || !peers.is_empty() {
        return Err("raw sockets require a native CLI".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if network_full {
        eprintln!("Full network access enabled for this guest (including DNS, local services and UDP bind).");
        machine.set_network_full(true);
    }
    #[cfg(not(target_arch = "wasm32"))]
    for (tcp, peer) in peers {
        if tcp {
            machine.allow_tcp(peer)?;
        } else {
            machine.allow_udp(peer)?;
        }
    }
    machine.trace = trace;
    if game {
        let path = fs::canonicalize(&file).map_err(|e| e.to_string())?;
        mount_folder(
            &mut machine,
            path.parent().ok_or("missing game directory")?,
            r"C:\game",
        )?;
    }
    for mount in mounts {
        let (guest, local) = mount.split_once('=').ok_or(HELP)?;
        machine.vfs.mount(guest, read(local)?);
    }
    let limit = limit.unwrap_or(if game { 2_000_000_000 } else { 10_000_000 });
    let mut procs: Vec<Machine> = vec![machine];
    let mut active = 0usize;
    let mut fg = 0usize;
    let mut blocked_streak = 0usize;
    let result = loop {
        let machine = &mut procs[active];
        if active == fg && close_at == Some(machine.frame_count()) {
            if !machine.post_input(WM_CLOSE, 0, 0) {
                return Err("no window to close".into());
            }
            close_at = None;
        }
        if let Some(events) = keys.remove(&machine.frame_count()) {
            for (vk, scan, down) in events {
                eprintln!(
                    "[input] frame={} vk={vk} scan={scan} down={down}",
                    machine.frame_count()
                );
                machine.set_key(vk.into(), scan, down);
            }
        }
        if active == fg && machine.frame_count() >= frame_limit {
            break Ok(0);
        }
        if active == fg && game && polls > 500 {
            break Err("no Present or software redraw in 500 polls".into());
        }
        if machine.steps >= limit {
            break Err(format!("step limit reached, EIP={:#010x}", machine.cpu.eip));
        }
        if active == fg && breakpoint == Some(machine.cpu.eip) {
            eprintln!("[break] EIP={:#010x}", machine.cpu.eip);
            break Ok(0);
        }
        let single = active == fg && (breakpoint.is_some() || machine.steps >= trace_from);
        if active == fg && machine.steps >= trace_from {
            let c = &machine.cpu;
            let sp = c.regs[4];
            eprintln!(
                "{:08X} {:08X?} {:x} [esp]={:08X}",
                c.eip,
                c.regs,
                c.eflags,
                machine.memory.read_u32(sp).unwrap_or(0)
            );
        }
        let state = machine.run_slice((limit - machine.steps).min(if single {
            1
        } else {
            4096.min(trace_from - machine.steps)
        }) as u32);
        if active == fg && profile {
            *samples.entry(machine.cpu.eip).or_default() += 1;
        }
        for output in machine.drain_output() {
            match output {
                Output::Stdout(data) => io::stdout().write_all(&data),
                Output::Stderr(data) => io::stderr().write_all(&data),
                Output::Trace(line)
                    if game
                        && !all_calls
                        && matches!(
                            line.split('(').next(),
                            Some(
                                "winmm.dll!timeGetTime"
                                    | "kernel32.dll!HeapAlloc"
                                    | "kernel32.dll!HeapFree"
                                    | "kernel32.dll!EnterCriticalSection"
                                    | "kernel32.dll!LeaveCriticalSection"
                            )
                        ) =>
                {
                    Ok(())
                }
                Output::Trace(line) => writeln!(io::stderr(), "[api p{active}] {line}"),
            }
            .map_err(|e| e.to_string())?;
        }
        let spawned = if procs[active].has_pending_spawn() {
            procs[active].spawn_pending()?
        } else {
            None
        };
        if let Some(child) = spawned {
            eprintln!("[spawn] launching child process p{}", procs.len());
            procs.push(child);
            fg = procs.len() - 1;
            active = fg;
            blocked_streak = 0;
            continue;
        }
        let live_count = procs
            .iter()
            .filter(|p| !matches!(p.state(), State::Exited(_)))
            .count();
        let next_live = |cur: usize, list: &[Machine]| {
            (1..=list.len())
                .map(|off| (cur + off) % list.len())
                .find(|&i| !matches!(list[i].state(), State::Exited(_)))
        };
        match state {
            Ok(State::Running) => {
                blocked_streak = 0;
                if live_count > 1 && procs[active].steps.is_multiple_of(16384) {
                    if let Some(n) = next_live(active, &procs) {
                        active = n;
                    }
                }
            }
            Ok(State::Yield(Yield::Sleep(ms))) => {
                blocked_streak = 0;
                if live_count > 1 {
                    if let Some(n) = next_live(active, &procs) {
                        active = n;
                    }
                } else if !game {
                    std::thread::sleep(Duration::from_millis(ms as u64));
                }
            }
            Ok(State::Yield(Yield::Wait)) => {
                blocked_streak += 1;
                if blocked_streak >= live_count * 4 {
                    break Err("all processes waiting".into());
                }
                if let Some(n) = next_live(active, &procs) {
                    if n != active {
                        active = n;
                        continue;
                    }
                }
                break Err("all processes waiting".into());
            }
            Ok(State::Yield(reason)) => {
                blocked_streak = 0;
                if let Some(test) = &mut gui_test {
                    if let Err(e) = test.drive(&mut procs[fg]) {
                        break Err(e);
                    }
                } else if live_count > 1 && active != fg {
                    if let Some(n) = next_live(active, &procs) {
                        active = n;
                    }
                } else if reason == Yield::Poll || procs[fg].has_timers() {
                    // A game can update its DirectDraw primary surface in place
                    // without calling Flip or incrementing the Present counter.
                    let software_redraw = game && procs[fg].take_dirty_rect().is_some();
                    if software_redraw || procs[fg].frame_count() != last_frame {
                        polls = 0;
                        last_frame = procs[fg].frame_count()
                    } else {
                        polls += 1;
                    }
                    if dump_frame.is_some()
                        && !game
                        && polls >= 5
                        && procs[fg].framebuffer().is_some()
                    {
                        break Ok(0);
                    }
                    if !game {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    procs[fg].advance_time(10);
                    if live_count > 1 {
                        if let Some(n) = next_live(active, &procs) {
                            active = n;
                        }
                    }
                } else {
                    if let Some(ref p) = dump_frame {
                        if let Some((w, h, rgba)) = procs[fg].framebuffer() {
                            dump_ppm(p, w, h, rgba)?;
                            eprintln!("[frame] wrote {w}x{h} -> {p}");
                        }
                    }
                    break Err(
                        "waiting for GUI input. Use --gui-test or run in the browser".into(),
                    );
                }
            }
            Ok(State::CallbackReturned(_)) => break Err("unexpected host callback".into()),
            Ok(State::Exited(code)) => {
                procs[active].mark_exited_ipc(code);
                if active == fg {
                    if gui_test.is_some_and(|test| test.stage != 3) {
                        break Err("program exited before completing the GUI test".into());
                    }
                    break Ok(code);
                }
                eprintln!("[proc] p{active} exited ({code})");
                if let Some(n) = next_live(active, &procs) {
                    active = n;
                } else {
                    break Ok(code);
                }
            }
            Err(e) if e.contains("deadlock") && live_count > 1 => {
                blocked_streak += 1;
                if blocked_streak >= live_count * 2 {
                    break Err(e);
                }
                if let Some(n) = next_live(active, &procs) {
                    active = n;
                    continue;
                }
                break Err(e);
            }
            Err(e) => break Err(e),
        }
    };
    let machine = &procs[fg];
    if game {
        for (i, p) in procs.iter().enumerate() {
            eprintln!(
                "[proc p{i}] state={:?} steps={} eip={:#010x} frames={}",
                p.state(),
                p.steps,
                p.cpu.eip,
                p.frame_count()
            );
        }
        eprintln!(
            "presents={} steps={} {:.2} MIPS ({:.2}s)",
            machine.frame_count(),
            machine.steps,
            machine.steps as f64 / start.elapsed().as_secs_f64() / 1e6,
            start.elapsed().as_secs_f64()
        );
    }
    if profile {
        let total: u64 = samples.values().sum();
        let mut top: Vec<_> = samples.into_iter().collect();
        top.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
        eprintln!("[profile] {total} samples (top 20):");
        for (ip, count) in top.into_iter().take(20) {
            eprintln!(
                "  {ip:#010x}: {count:6} ({:5.1}%)",
                count as f64 * 100.0 / total.max(1) as f64
            );
        }
    }
    if let Some(ref p) = dump_frame {
        if let Some((w, h, rgba)) = machine.framebuffer() {
            let _ = dump_ppm(p, w, h, rgba);
        }
    }
    if regs || result.is_err() {
        for (i, (name, value)) in [
            "EAX", "ECX", "EDX", "EBX", "ESP", "EBP", "ESI", "EDI", "EIP", "EFLAGS", "FS",
        ]
        .iter()
        .zip(machine.cpu.snapshot())
        .enumerate()
        {
            eprint!("{name}={value:08X} ");
            if i == 3 || i == 7 {
                eprintln!();
            }
        }
        eprintln!("\nsteps={}", machine.steps);
    }
    result
}

fn main() {
    match run() {
        Ok(code) => std::process::exit(code as i32),
        Err(e) => {
            eprintln!("Stratum32: {e}");
            std::process::exit(1);
        }
    }
}
