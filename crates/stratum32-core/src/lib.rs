//! Portable Win32 user-mode interpreter. No host filesystem or wall clock.
mod alloc;
pub mod bridge;
mod classic;
pub mod cpu;
mod display;
mod dx;
mod gdi;
pub mod gui;
mod hle;
mod loader;
pub mod memory;
mod pe;
mod rsrc;
pub mod runtime;
mod thread;
pub mod vfs;
mod win;

use alloc::Arena;
use bridge::Imports;
use cpu::{BlockInterpreter, Cpu, CpuBackend};
use memory::{Memory, PAGE, RW};
use std::collections::VecDeque;
use vfs::{Handles, Vfs};

pub type Result<T> = std::result::Result<T, String>;
pub const DEFAULT_MEMORY: usize = 64 * 1024 * 1024;
pub const GAME_MEMORY: usize = 512 << 20;

/// Shared host-facing limit. Keep room for bindings and files in wasm32.
pub fn guest_memory_size(game: bool, mib: Option<u32>) -> Result<usize> {
    match mib {
        None if game => Ok(GAME_MEMORY),
        None => Ok(DEFAULT_MEMORY),
        Some(n @ 64..=1024) => Ok((n as usize) << 20),
        _ => Err("Guest memory must be between 64 and 1024 MiB".into()),
    }
}
pub const DEFAULT_DESKTOP: (i32, i32) = (1024, 768);

pub struct Config {
    pub memory_size: usize,
    pub image_base: Option<u32>,
    pub path: String,
    pub args: String,
    pub desktop: (i32, i32),
}
impl Default for Config {
    fn default() -> Self {
        Self {
            memory_size: DEFAULT_MEMORY,
            image_base: None,
            path: r"C:\app.exe".into(),
            args: String::new(),
            desktop: DEFAULT_DESKTOP,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum State {
    Running,
    Yield(Yield),
    CallbackReturned(u32),
    Exited(u32),
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Yield {
    Message,
    Poll,
    Sleep(u32),
    Wait,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Trace(String),
}

pub struct Machine {
    dx: dx::DirectX,
    internet: hle::wininet::Internet,
    win: win::Process,
    pub cpu: Cpu,
    pub memory: Memory,
    pub base: u32,
    pub entry: u32,
    pub(crate) rsrc: (u32, u32),
    pub vfs: Vfs,
    pub stdin: VecDeque<u8>,
    pub trace: bool,
    pub steps: u64,
    backend: Box<dyn CpuBackend>,
    state: State,
    path: String,
    imports: Imports,
    callbacks: VecDeque<u32>,
    frames: Vec<bridge::Frame>,
    sched: thread::Scheduler,
    gui: gui::Gui,
    graphics: gdi::Graphics,
    classic: classic::Classic,
    display: display::Display,
    heap_handle: u32,
    heap: Arena,
    virtual_mem: Arena,
    handles: Handles,
    output: Vec<Output>,
    clock_us: u64,
}

pub fn api_supported(dll: &str, name: &str) -> bool {
    hle::signature(&bridge::Symbol {
        dll: dll.to_ascii_lowercase(),
        name: name.to_owned(),
    })
    .is_some()
}

pub fn inspect_imports(bytes: &[u8]) -> Result<Vec<(String, Vec<String>)>> {
    pe::inspect_imports(bytes)
}

impl Machine {
    pub fn load(bytes: &[u8], config: Config) -> Result<Self> {
        let mut memory = Memory::new(config.memory_size)?;
        let mut imports = Imports::new();
        let limit = memory
            .size()
            .checked_sub(runtime::STACK_SIZE + PAGE)
            .ok_or("memory too small for stack")?;
        let image = pe::load(bytes, &mut memory, limit, config.image_base, &mut imports)?;
        let heap_handle = memory::align(image.end, 65536)?;
        if heap_handle + 2 * PAGE >= limit {
            return Err("no space for heap".into());
        }
        let split = memory::align(heap_handle + (limit - heap_handle) / 2, PAGE)?;
        memory.protect(heap_handle, split - heap_handle, RW)?;
        let mut cmd = format!("\"{}\"", config.path);
        if !config.args.is_empty() {
            cmd.push(' ');
            cmd.push_str(&config.args);
        }
        runtime::init(
            &mut memory,
            image.base,
            heap_handle,
            &imports,
            &config.path,
            &cmd,
        )?;
        let mut m = Self {
            dx: Default::default(),
            internet: Default::default(),
            win: Default::default(),
            cpu: Cpu {
                fs_base: runtime::TEB,
                ..Cpu::default()
            },
            memory,
            base: image.base,
            entry: image.entry,
            rsrc: image.rsrc,
            path: config.path,
            imports,
            callbacks: image.tls.into(),
            frames: Vec::new(),
            sched: Default::default(),
            gui: gui::Gui::default(),
            graphics: gdi::Graphics::default(),
            classic: classic::Classic::default(),
            display: display::Display::new(config.desktop),
            heap_handle,
            heap: Arena::new(heap_handle + PAGE, split),
            virtual_mem: Arena::new(split, limit),
            vfs: Vfs::default(),
            handles: Handles::new(),
            backend: Box::<BlockInterpreter>::default(),
            state: State::Running,
            trace: false,
            output: Vec::new(),
            stdin: VecDeque::new(),
            steps: 0,
            clock_us: 0,
        };
        m.vfs.cwd = m
            .path
            .rsplit_once(['\\', '/'])
            .map_or("C:", |(dir, _)| dir)
            .into();
        win::seed_win2k_registry(&mut m.win.registry);
        loader::patch_crt_data(&mut m, image.base, image.end)?;
        m.enter()?;
        Ok(m)
    }
    pub(crate) fn module_rsrc(&self, hmod: u32) -> (u32, (u32, u32)) {
        if hmod == 0 || hmod == self.base {
            (self.base, self.rsrc)
        } else if let Some(md) = self.win.loader.by_base(hmod) {
            (md.base, md.rsrc)
        } else {
            (hmod, (0, 0))
        }
    }
    pub fn set_backend(&mut self, backend: Box<dyn CpuBackend>) {
        self.backend = backend;
    }
    pub fn drain_output(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.output)
    }
    pub fn state(&self) -> State {
        self.state
    }

    /// A host resumes after a yield by calling step again once it is ready.
    pub fn step(&mut self) -> Result<State> {
        let state = self.step_inner()?;
        self.compose_frame()?;
        Ok(state)
    }

    fn step_inner(&mut self) -> Result<State> {
        if matches!(self.state, State::Exited(_)) {
            return Ok(self.state);
        }
        self.drain_ipc_messages();
        if self.sched.dirty
            || self
                .sched
                .next_deadline_us
                .is_some_and(|d| self.clock_us >= d)
        {
            self.wake_threads()?;
        }
        if self.sched.has_waiters
            && self
                .sched
                .threads
                .get(&self.sched.active_tid)
                .is_some_and(|t| t.wait.is_some())
            && !self.switch_to_runnable()?
        {
            return Ok(State::Yield(Yield::Wait));
        }
        self.state = State::Running;
        let ip = self.cpu.eip;
        match ip {
            bridge::RETURN => self.returned(),
            bridge::TLS_RETURN => self.enter()?,
            bridge::THREAD_RETURN => self.exit_current_thread()?,
            bridge::GUEST_RETURN => self
                .finish_guest()
                .map_err(|e| format!("EIP={ip:#010x}: {e}"))?,
            bridge::THUNK_BASE.. => self
                .dispatch()
                .map_err(|e| format!("EIP={ip:#010x}: {e}"))?,
            _ => {
                if let Err(err) = self.backend.step(&mut self.cpu, &mut self.memory) {
                    if !bridge::try_raise_hardware(self, &err)? {
                        return Err(err);
                    }
                    // Dispatching SEH did not retire the faulting instruction.
                    // Keep single-step accounting consistent with run_blocks.
                    return Ok(self.state);
                }
            }
        }
        if let State::Yield(y) = self.state {
            if self.handle_thread_yield(y)? {
                return Ok(self.state);
            }
            if y == Yield::Message {
                return Ok(self.state);
            }
        }
        self.retire(1);
        if !self.sched.threads.is_empty() {
            self.maybe_preempt()?;
        }
        Ok(self.state)
    }

    pub fn run_slice(&mut self, budget: u32) -> Result<State> {
        self.poll_audio()?;
        if !self.sched.threads.is_empty() {
            self.wake_threads()?;
        }
        if budget == 1 {
            self.step_inner()?;
            self.compose_frame()?;
            return Ok(self.state);
        }
        let mut remaining = budget;
        while remaining > 0 {
            if matches!(self.state, State::Exited(_))
                || self.win.pending_spawn.is_some()
                || self.vfs.request().is_some()
            {
                break;
            }
            self.drain_ipc_messages();
            if self.sched.dirty
                || self
                    .sched
                    .next_deadline_us
                    .is_some_and(|d| self.clock_us >= d)
            {
                self.wake_threads()?;
            }
            if self.sched.has_waiters
                && self
                    .sched
                    .threads
                    .get(&self.sched.active_tid)
                    .is_some_and(|t| t.wait.is_some())
                && !self.switch_to_runnable()?
            {
                self.state = State::Yield(Yield::Wait);
                break;
            }
            if self.cpu.eip < bridge::THREAD_RETURN {
                self.state = State::Running;
                let cap = if self.sched.threads.len() > 1 {
                    remaining.min(
                        thread::PREEMPT_STEPS
                            .saturating_sub(self.sched.slice_steps)
                            .max(1) as u32,
                    )
                } else {
                    remaining
                };
                let ran = match self.backend.run_blocks(
                    &mut self.cpu,
                    &mut self.memory,
                    cap,
                    bridge::THREAD_RETURN,
                ) {
                    Ok(n) => n,
                    Err(err) => {
                        if bridge::try_raise_hardware(self, &err)? {
                            continue;
                        }
                        return Err(err);
                    }
                };
                self.retire(ran);
                remaining = remaining.saturating_sub(ran);
                if self.sched.threads.len() > 1 {
                    self.sched.slice_steps += ran as u64;
                    if self.sched.slice_steps >= thread::PREEMPT_STEPS {
                        self.sched.slice_steps = 0;
                        self.switch_to_runnable()?;
                    }
                }
                continue;
            }
            if self.step_inner()? != State::Running
                || self.win.pending_spawn.is_some()
                || self.vfs.request().is_some()
            {
                break;
            }
            remaining -= 1;
        }
        self.compose_frame()?;
        Ok(self.state)
    }

    fn retire(&mut self, count: u32) {
        let before = self.steps;
        self.steps += u64::from(count);
        // At the desktop rate a DirectDraw paint handler can take longer
        // than its own timer period, starving the game's idle loop forever.
        self.clock_us += if self.dx.render.width != 0 || self.direct_primary() {
            self.steps / 256 - before / 256
        } else {
            u64::from(count)
        };
    }

    pub fn has_pending_spawn(&self) -> bool {
        self.win.pending_spawn.is_some()
    }
    pub fn pending_spawn_path(&self) -> Option<&str> {
        self.win
            .pending_spawn
            .as_ref()
            .map(|(p, _, _, _)| p.as_str())
    }
    pub fn mark_exited_ipc(&self, code: u32) {
        self.win
            .ipc
            .borrow_mut()
            .exited_pids
            .insert(self.win.pid, code);
    }
    pub fn flush_ipc_views(&mut self) -> Result<()> {
        let views: Vec<(u32, crate::hle::win2k::MappedView)> = self
            .win
            .mappings
            .iter()
            .map(|(&addr, v)| (addr, v.clone()))
            .collect();
        for (addr, view) in views {
            if view.writable && (view.ipc_id != 0 || view.name.is_some()) {
                let data = self.memory.bytes(addr, view.size as usize)?.to_vec();
                let mut ipc = self.win.ipc.borrow_mut();
                if let Some(ref nm) = view.name {
                    ipc.shared_maps.insert(nm.clone(), data);
                } else if view.ipc_id != 0 {
                    ipc.anon_maps.insert(view.ipc_id, data);
                }
            }
        }
        Ok(())
    }
    pub fn spawn_pending(&mut self) -> Result<Option<Self>> {
        let Some((path, args, pid, inherit_handles)) = self.win.pending_spawn.take() else {
            return Ok(None);
        };
        self.flush_ipc_views()?;
        let norm = vfs::normalize(&path);
        self.vfs.materialize(&norm)?;
        let bytes = self
            .vfs
            .files
            .get(&norm)
            .ok_or_else(|| format!("missing child executable {path}"))?
            .clone();
        let display_path = norm.replace('/', "\\");
        let mut child = Self::load(
            &bytes,
            Config {
                memory_size: self.memory.size() as usize,
                image_base: None,
                path: display_path,
                args,
                desktop: self.desktop_size(),
            },
        )?;
        child.display = self.display;
        child.trace = self.trace;
        child.vfs = std::mem::take(&mut self.vfs);
        child.win.pid = pid;
        child.win.main_tid = pid;
        child.win.ipc = std::rc::Rc::clone(&self.win.ipc);
        child.win.mutexes = self
            .win
            .mutexes
            .iter()
            .map(|(k, st)| {
                let mut cloned = st.clone();
                cloned.owner = None;
                cloned.depth = 0;
                cloned.abandoned = false;
                (k.clone(), cloned)
            })
            .collect();
        child.win.env = self.win.env.clone();
        child.win.registry = self.win.registry.clone();
        if inherit_handles {
            for (&h, obj) in &self.handles.table {
                if matches!(obj, vfs::Handle::Event { .. } | vfs::Handle::Mapping { .. }) {
                    child.handles.table.insert(h, obj.clone());
                }
            }
        }
        Ok(Some(child))
    }
}
