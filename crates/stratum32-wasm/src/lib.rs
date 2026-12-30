use stratum32_core::{Config, Machine, Output, State, Yield};
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(module = "/src/font.js")]
extern "C" {
    fn rasterize(text: &str, height: u32, bold: bool) -> Vec<u8>;
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    #[derive(Clone)]
    #[wasm_bindgen(
        typescript_type = "{ readPixels(commands: Uint32Array, id: number, rect: Uint32Array): Uint8Array }"
    )]
    pub type GpuHost;
    #[wasm_bindgen(method,catch,js_name=readPixels)]
    fn read_pixels(
        this: &GpuHost,
        commands: &[u32],
        id: u32,
        rect: &[u32],
    ) -> Result<Vec<u8>, JsValue>;
}

#[cfg(target_arch = "wasm32")]
impl GpuHost {
    fn install(&self, m: &mut Machine) {
        let host = self.clone();
        m.set_gpu_reader(move |commands, id, rect| host.read_pixels(commands, id, &rect).ok());
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct Backend {
    name: String,
    stats: Vec<std::rc::Rc<std::cell::Cell<stratum32_core::cpu::JitStats>>>,
}

#[cfg(target_arch = "wasm32")]
impl Backend {
    fn install(&mut self, machine: &mut Machine) {
        use stratum32_core::cpu::{BlockInterpreter, Interpreter, WasmJit};
        match self.name.as_str() {
            "jit" => {
                let jit = WasmJit::default();
                self.stats.push(jit.counters());
                machine.set_backend(Box::new(jit));
            }
            "interpreter" => machine.set_backend(Box::new(Interpreter)),
            _ => machine.set_backend(Box::<BlockInterpreter>::default()),
        }
    }
}

#[wasm_bindgen]
pub struct Emulator {
    #[cfg(target_arch = "wasm32")]
    backend: Backend,
    #[cfg(target_arch = "wasm32")]
    gpu_host: Option<GpuHost>,
    procs: Vec<Machine>,
    active: usize,
    fg: usize,
    blocked_streak: usize,
    slice_turns: u32,
}

#[wasm_bindgen]
pub struct ConsoleEvent {
    kind: String,
    data: Vec<u8>,
}

#[wasm_bindgen]
impl ConsoleEvent {
    #[wasm_bindgen(getter)]
    pub fn kind(&self) -> String {
        self.kind.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn data(&self) -> Vec<u8> {
        self.data.clone()
    }
}

#[wasm_bindgen]
impl Emulator {
    #[wasm_bindgen(constructor)]
    pub fn new(
        pe: &[u8],
        path: &str,
        args: &str,
        large_memory: Option<bool>,
        memory_mib: Option<u32>,
    ) -> Result<Emulator, String> {
        let large = large_memory.unwrap_or_else(|| path.starts_with(r"C:\game\"));
        let config = Config {
            memory_size: stratum32_core::guest_memory_size(large, memory_mib)?,
            path: path.into(),
            args: args.into(),
            ..Config::default()
        };
        let mut machine = Machine::load(pe, config)?;
        machine.enable_gpu();
        machine.enable_midi();
        #[cfg(target_arch = "wasm32")]
        machine.set_font_renderer(rasterize);
        Ok(Self {
            #[cfg(target_arch = "wasm32")]
            backend: Backend::default(),
            #[cfg(target_arch = "wasm32")]
            gpu_host: None,
            procs: vec![machine],
            active: 0,
            fg: 0,
            blocked_streak: 0,
            slice_turns: 0,
        })
    }

    fn vfs_owner(&self) -> usize {
        if self.procs[self.active].vfs.request().is_some() {
            self.active
        } else {
            self.fg
        }
    }

    // Take ownership of the buffer wasm-bindgen already copied into linear
    // memory. A second full copy can cost hundreds of MiB for game archives.
    pub fn mount(&mut self, path: &str, bytes: Vec<u8>) {
        let idx = self.vfs_owner();
        self.procs[idx].vfs.mount(path, bytes);
    }
    pub fn enable_range_reads(&mut self) {
        self.procs[self.fg].vfs.enable_range_reads();
    }
    pub fn requested_range(&self) -> Option<Vec<u32>> {
        self.procs[self.vfs_owner()]
            .vfs
            .requested_range()
            .map(|(offset, len)| vec![offset, len])
    }
    pub fn supply_range(&mut self, path: &str, offset: u32, bytes: Vec<u8>) -> Result<(), String> {
        let idx = self.vfs_owner();
        self.procs[idx].vfs.supply_range(path, offset, bytes)
    }
    pub fn defer_file(&mut self, path: &str, size: f64) {
        let vfs = &mut self.procs[self.fg].vfs;
        vfs.defer(path);
        if size.is_finite() && size >= 0.0 {
            vfs.note_file_size(path, size as u64);
        }
    }
    pub fn defer(&mut self, path: &str) {
        self.procs[self.fg].vfs.defer(path)
    }
    pub fn requested(&self) -> Option<String> {
        self.procs[self.active]
            .vfs
            .request()
            .or_else(|| self.procs[self.fg].vfs.request())
            .map(str::to_string)
    }
    pub fn set_internet_enabled(&mut self, enabled: bool) {
        for proc in &mut self.procs {
            proc.set_internet_enabled(enabled);
        }
    }
    pub fn set_internet_access(&mut self, enabled: bool, full: bool) {
        for proc in &mut self.procs {
            proc.set_internet_access(enabled, full);
        }
    }
    pub fn internet_method(&self) -> Option<String> {
        self.procs[self.active].internet_method().map(str::to_owned)
    }
    pub fn internet_headers(&self) -> Option<String> {
        self.procs[self.active]
            .internet_headers()
            .map(str::to_owned)
    }
    pub fn internet_upload(&self) -> Vec<u8> {
        self.procs[self.active]
            .internet_upload()
            .unwrap_or_default()
            .to_vec()
    }
    pub fn internet_request(&self) -> Option<String> {
        self.procs[self.active]
            .internet_request()
            .map(str::to_owned)
    }
    pub fn complete_internet(
        &mut self,
        status: u32,
        content_type: &str,
        body: &[u8],
        error: u32,
    ) -> bool {
        self.procs[self.active].complete_internet(status, content_type, body, error)
    }
    pub fn changed(&mut self) -> Option<String> {
        self.procs[self.fg].vfs.take_change()
    }
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.procs[self.fg].vfs.get(path).map(<[u8]>::to_vec)
    }
    #[cfg(target_arch = "wasm32")]
    pub fn set_gpu_host(&mut self, host: GpuHost) {
        for m in &mut self.procs {
            host.install(m);
        }
        self.gpu_host = Some(host);
    }

    pub fn take_gpu(&mut self) -> Vec<u32> {
        self.procs[self.fg].take_gpu()
    }
    /// Borrow GPU command words only until the next WASM call: [ptr, len].
    pub fn take_gpu_view(&mut self) -> Vec<u32> {
        let words = self.procs[self.fg].take_gpu_slice();
        if words.is_empty() {
            return vec![];
        }
        vec![words.as_ptr() as u32, words.len() as u32]
    }
    pub fn take_midi(&mut self) -> Vec<u32> {
        self.procs[self.fg].take_midi()
    }
    pub fn take_audio(&mut self) -> Vec<u32> {
        self.procs[self.fg].take_audio()
    }
    pub fn frame_count(&self) -> f64 {
        self.procs[self.fg].frame_count() as f64
    }
    pub fn key(&mut self, vk: u32, scan: u8, down: bool) {
        self.procs[self.fg].set_key(vk, scan, down)
    }
    pub fn modal(&self) -> bool {
        self.procs[self.fg].dialog_open()
    }

    #[cfg(target_arch = "wasm32")]
    pub fn set_cpu_backend(&mut self, name: &str) -> Result<(), String> {
        if !matches!(name, "block" | "interpreter" | "jit") {
            return Err(format!("unknown CPU backend: {name}"));
        }
        self.backend.name = name.into();
        self.backend.stats.clear();
        for machine in &mut self.procs {
            self.backend.install(machine);
        }
        Ok(())
    }

    /// Generated instructions retired by the same process as `steps`,
    /// since the last backend installation. A launcher may still be running.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(getter)]
    pub fn foreground_jit_retired(&self) -> f64 {
        // install() runs in process order both on backend changes and spawn.
        self.backend
            .stats
            .get(self.fg)
            .map_or(0.0, |s| s.get().retired as f64)
    }

    /// Totals across processes: compiled blocks, JIT instructions, host failures,
    /// ordinary memory instructions, direct inter-block transfers, successful
    /// invocations, memory exits, bytes staged, cooldowns, compiled x87 ops.
    #[cfg(target_arch = "wasm32")]
    pub fn jit_stats(&self) -> Vec<f64> {
        let mut totals = vec![0.0; 10];
        for counters in &self.backend.stats {
            let s = counters.get();
            totals[0] += s.compiled as f64;
            totals[1] += s.retired as f64;
            totals[2] += s.failures as f64;
            totals[3] += s.memory_ops as f64;
            totals[4] += s.links as f64;
            totals[5] += s.calls as f64;
            totals[6] += s.misses as f64;
            totals[7] += s.staged as f64;
            totals[8] += s.cooldowns as f64;
            totals[9] += s.x87_ops as f64;
        }
        totals
    }

    pub fn set_trace(&mut self, enabled: bool) {
        for p in &mut self.procs {
            p.trace = enabled;
        }
    }

    pub fn set_resolution(&mut self, width: i32, height: i32) -> Result<(), String> {
        for p in &mut self.procs {
            p.set_resolution(width, height)?;
        }
        Ok(())
    }

    pub fn set_auto_resolution(&mut self) -> Result<(), String> {
        for p in &mut self.procs {
            p.set_auto_resolution()?;
        }
        Ok(())
    }

    pub fn step(&mut self) -> Result<(), String> {
        self.procs[self.active].step()?;
        self.handle_post_step()
    }

    fn next_live(&self, cur: usize) -> Option<usize> {
        (1..=self.procs.len())
            .map(|off| (cur + off) % self.procs.len())
            .find(|&i| !matches!(self.procs[i].state(), State::Exited(_)))
    }

    fn handle_post_step(&mut self) -> Result<(), String> {
        // Preserve ownership of the pending thunk across an asynchronous request.
        if self.procs[self.active].internet_request().is_some() {
            return Ok(());
        }
        if let Some(spawn_path) = self.procs[self.active]
            .pending_spawn_path()
            .map(str::to_owned)
        {
            if self.procs[self.active].vfs.request_if_deferred(&spawn_path) {
                return Ok(());
            }
            if let Some(mut child) = self.procs[self.active].spawn_pending()? {
                child.enable_gpu();
                child.enable_midi();
                child.set_internet_access(
                    self.procs[self.active].internet_enabled(),
                    self.procs[self.active].internet_full(),
                );
                #[cfg(target_arch = "wasm32")]
                {
                    child.set_font_renderer(rasterize);
                    if let Some(host) = &self.gpu_host {
                        host.install(&mut child);
                    }
                    self.backend.install(&mut child);
                }
                self.procs.push(child);
                self.fg = self.procs.len() - 1;
                self.active = self.fg;
                self.blocked_streak = 0;
                self.slice_turns = 0;
                return Ok(());
            }
        }
        let live_count = self
            .procs
            .iter()
            .filter(|p| !matches!(p.state(), State::Exited(_)))
            .count();
        match self.procs[self.active].state() {
            State::Running => {
                self.blocked_streak = 0;
                self.slice_turns += 1;
                if live_count > 1 && self.slice_turns >= 2 {
                    self.slice_turns = 0;
                    if let Some(n) = self.next_live(self.active) {
                        self.active = n;
                    }
                }
            }
            State::Yield(Yield::Sleep(_)) => {
                self.blocked_streak = 0;
                self.slice_turns = 0;
                if live_count > 1 {
                    if let Some(n) = self.next_live(self.active) {
                        self.active = n;
                    }
                }
            }
            State::Yield(Yield::Wait) => {
                self.slice_turns = 0;
                if live_count > 1 {
                    self.blocked_streak += 1;
                    if self.blocked_streak >= live_count * 4 {
                        return Err("all processes waiting".into());
                    }
                    if let Some(n) = self.next_live(self.active) {
                        if n != self.active {
                            self.active = n;
                        }
                    }
                }
            }
            State::Yield(_) => {
                self.blocked_streak = 0;
                self.slice_turns = 0;
                if live_count > 1 && self.active != self.fg {
                    if let Some(n) = self.next_live(self.active) {
                        self.active = n;
                    }
                }
            }
            State::CallbackReturned(_) => return Err("unexpected host callback".into()),
            State::Exited(code) => {
                self.procs[self.active].mark_exited_ipc(code);
                self.blocked_streak = 0;
                self.slice_turns = 0;
                if self.active != self.fg {
                    if let Some(n) = self.next_live(self.active) {
                        self.active = n;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn run_slice(&mut self, budget: u32) -> Result<(), String> {
        let turns = self.procs.len().max(1);
        for _ in 0..turns {
            let live_count = self
                .procs
                .iter()
                .filter(|p| !matches!(p.state(), State::Exited(_)))
                .count();
            let before = self.active;
            match self.procs[self.active].run_slice(budget) {
                Ok(_) => {
                    self.handle_post_step()?;
                    if self.active == before || self.procs.len() == 1 || self.requested().is_some()
                    {
                        break;
                    }
                }
                Err(e) if e.contains("deadlock") && live_count > 1 => {
                    self.blocked_streak += 1;
                    if self.blocked_streak >= live_count * 2 {
                        return Err(e);
                    }
                    if let Some(n) = self.next_live(self.active) {
                        self.active = n;
                    } else {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    #[wasm_bindgen(getter)]
    pub fn exit_code(&self) -> Option<u32> {
        match self.procs[self.fg].state() {
            State::Exited(code) => Some(code),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn sleep_ms(&self) -> Option<u32> {
        match self.procs[self.fg].state() {
            State::Yield(Yield::Sleep(ms)) => Some(ms),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn window_title(&self) -> Option<String> {
        self.procs[self.fg].window_title().map(str::to_owned)
    }

    #[wasm_bindgen(getter)]
    pub fn waiting(&self) -> bool {
        self.procs[self.fg].state() == State::Yield(Yield::Message)
    }

    #[wasm_bindgen(getter)]
    pub fn polling(&self) -> bool {
        self.procs[self.fg].state() == State::Yield(Yield::Poll)
    }

    #[wasm_bindgen(getter)]
    pub fn has_timers(&self) -> bool {
        self.procs[self.fg].has_timers() || self.procs[self.fg].caret_active()
    }

    #[wasm_bindgen(getter)]
    pub fn is_multiprocess(&self) -> bool {
        self.procs.len() > 1
    }

    pub fn advance_time(&mut self, ms: u32) {
        for p in &mut self.procs {
            if !matches!(p.state(), State::Exited(_)) {
                p.advance_time(ms);
            }
        }
    }

    pub fn advance_audio(&mut self, ms: u32) {
        self.procs[self.fg].advance_audio(ms);
    }

    pub fn set_window_active(&mut self, active: bool) {
        self.procs[self.fg].set_window_active(active);
    }

    pub fn take_cursor_warp(&mut self) -> Option<u32> {
        self.procs[self.fg].take_cursor_warp()
    }

    pub fn mouse_motion(&mut self, dx: i32, dy: i32) {
        self.procs[self.fg].mouse_motion(dx, dy);
    }

    pub fn post_input(&mut self, id: u32, wp: u32, lp: u32) -> Result<bool, String> {
        if (stratum32_core::gui::WM_MOUSEMOVE..=stratum32_core::gui::WM_MOUSEHWHEEL).contains(&id) {
            self.procs[self.fg].post_pointer(id, wp, lp as i16 as i32, lp as i32 >> 16)
        } else {
            Ok(self.procs[self.fg].post_input(id, wp, lp))
        }
    }

    /// Borrow the RGBA bytes only until the next WASM call. Metadata is
    /// [pointer, width, height, dirtyX, dirtyY, dirtyWidth, dirtyHeight].
    pub fn take_frame(&mut self) -> Vec<u32> {
        let Some([x, y, w, h]) = self.procs[self.fg].take_dirty_rect() else {
            return vec![];
        };
        let Some((width, height, data)) = self.procs[self.fg].framebuffer() else {
            return vec![];
        };
        vec![data.as_ptr() as u32, width, height, x, y, w, h]
    }

    #[wasm_bindgen(getter)]
    pub fn steps(&self) -> f64 {
        self.procs[self.fg].steps as f64
    }

    #[wasm_bindgen(getter)]
    pub fn memory_size(&self) -> u32 {
        self.procs[self.fg].memory.size()
    }

    pub fn registers(&self) -> Vec<u32> {
        self.procs[self.fg].cpu.snapshot().to_vec()
    }

    pub fn drain_output(&mut self) -> Vec<ConsoleEvent> {
        let multi = self.procs.len() > 1;
        let mut out = Vec::new();
        for (i, p) in self.procs.iter_mut().enumerate() {
            for event in p.drain_output() {
                let (kind, data) = match event {
                    Output::Trace(line) => {
                        let line = if multi {
                            format!("[p{i}] {line}")
                        } else {
                            line
                        };
                        ("api", line.into_bytes())
                    }
                    Output::Stdout(bytes) => ("stdout", bytes),
                    Output::Stderr(bytes) => ("stderr", bytes),
                };
                out.push(ConsoleEvent {
                    kind: kind.into(),
                    data,
                });
            }
        }
        out
    }
}
