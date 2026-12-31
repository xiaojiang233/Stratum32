//! Cooperative Win32 worker threads with per-thread stacks, TEBs, message
//! queues, and event/thread waits. Only the active thread lives on `Machine`.
use crate::{
    bridge::{self, Call},
    cpu::{Cpu, EAX, ESP},
    gui::Message,
    runtime::{PEB, TEB},
    vfs::Handle,
    Machine, Result, State,
};
use std::collections::{BTreeMap, VecDeque};

pub(crate) const MAIN_TID: u32 = 1;
pub(crate) const WAIT_OBJECT_0: u32 = 0;
pub(crate) const WAIT_TIMEOUT: u32 = 0x102;
const WORKER_STACK: u32 = 256 * 1024;
pub(crate) const PREEMPT_STEPS: u64 = 4096;

pub(crate) enum WaitKind {
    CriticalSection(u32),
    Objects {
        handles: Vec<u32>,
        msg_queue: bool,
        wait_all: bool,
        deadline_us: Option<u64>,
    },
}

pub(crate) struct PendingWait {
    pub call: Call,
    pub kind: WaitKind,
}

pub(crate) struct Thread {
    pub teb: u32,
    pub stack_base: u32,
    pub cpu: Cpu,
    pub frames: Vec<bridge::Frame>,
    pub queue: VecDeque<Message>,
    pub wait: Option<PendingWait>,
    pub exited: Option<u32>,
    pub suspend_count: u32,
    pub yield_state: Option<crate::Yield>,
}

impl Thread {
    fn runnable(&self) -> bool {
        self.exited.is_none() && self.wait.is_none() && self.suspend_count == 0
    }
}

impl Scheduler {
    pub(crate) fn active_blocked(&self) -> bool {
        self.threads
            .get(&self.active_tid)
            .is_some_and(|t| !t.runnable())
    }
}

#[derive(Default)]
pub(crate) struct ThreadPriority {
    pub relative: i32,
    pub disable_boost: bool,
}

pub(crate) struct Scheduler {
    pub active_tid: u32,
    pub next_tid: u32,
    pub threads: BTreeMap<u32, Thread>,
    // The main thread may not have a saved context yet. Keep the requested
    // priority by TID independently of cooperative scheduling.
    pub priorities: BTreeMap<u32, ThreadPriority>,
    pub slice_steps: u64,
    pub dirty: bool,
    pub has_waiters: bool,
    pub next_deadline_us: Option<u64>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            active_tid: MAIN_TID,
            next_tid: MAIN_TID + 1,
            threads: BTreeMap::new(),
            priorities: BTreeMap::new(),
            slice_steps: 0,
            dirty: false,
            has_waiters: false,
            next_deadline_us: None,
        }
    }
}

impl Machine {
    pub(crate) fn ensure_main_thread(&mut self) {
        self.sched
            .threads
            .entry(MAIN_TID)
            .or_insert_with(|| Thread {
                teb: TEB,
                stack_base: self.memory.size() - crate::runtime::STACK_SIZE,
                cpu: Cpu::default(),
                frames: Vec::new(),
                queue: VecDeque::new(),
                wait: None,
                exited: None,
                suspend_count: 0,
                yield_state: None,
            });
    }

    pub(crate) fn spawn_thread(&mut self, stack_req: u32, start: u32, param: u32) -> Result<u32> {
        if start < bridge::THUNK_BASE {
            self.memory.fetch(start)?;
        }
        let stack_size = stack_req.max(WORKER_STACK).div_ceil(4096) * 4096;
        let stack_base =
            self.virtual_mem
                .virtual_alloc(&mut self.memory, 0, stack_size, 0x3000, 4)?;
        if stack_base == 0 {
            return Err("out of memory for thread stack".into());
        }
        let teb = self
            .virtual_mem
            .virtual_alloc(&mut self.memory, 0, 4096, 0x3000, 4)?;
        if teb == 0 {
            return Err("out of memory for thread TEB".into());
        }
        let stack_top = stack_base + stack_size;
        let tid = self.sched.next_tid;
        self.sched.next_tid += 1;
        // Initialize TEB: SEH tail, stack bounds, self pointer, TEB->PEB, tid.
        self.memory.write_u32(teb, u32::MAX)?;
        self.memory.write_u32(teb + 4, stack_top)?;
        self.memory.write_u32(teb + 8, stack_base)?;
        self.memory.write_u32(teb + 0x18, teb)?;
        self.memory.write_u32(teb + 0x20, 1)?;
        self.memory.write_u32(teb + 0x24, tid)?;
        self.memory.write_u32(teb + 0x30, PEB)?;
        let sp = stack_top - 8;
        self.memory.write_u32(sp, bridge::THREAD_RETURN)?;
        self.memory.write_u32(sp + 4, param)?;
        let mut cpu = Cpu {
            fs_base: teb,
            eip: start,
            ..Cpu::default()
        };
        cpu.regs[ESP] = sp;
        // Both participants must be visible to preemption even if the
        // main thread has never blocked or saved its first context.
        self.ensure_main_thread();
        self.sched.threads.insert(
            tid,
            Thread {
                teb,
                stack_base,
                cpu,
                frames: Vec::new(),
                queue: VecDeque::new(),
                wait: None,
                exited: None,
                suspend_count: 0,
                yield_state: None,
            },
        );
        Ok(tid)
    }

    pub(crate) fn current_stack_bounds(&self) -> Result<(u32, u32)> {
        if self.sched.active_tid == MAIN_TID {
            Ok((
                self.memory.read_u32(TEB + 8)?,
                self.memory.read_u32(TEB + 4)?,
            ))
        } else {
            Ok((
                self.memory.read_u32(self.cpu.fs_base + 8)?,
                self.memory.read_u32(self.cpu.fs_base + 4)?,
            ))
        }
    }

    pub(crate) fn thread_queue_mut(&mut self) -> &mut VecDeque<Message> {
        let tid = self.sched.active_tid;
        if tid == MAIN_TID {
            &mut self.gui.queue
        } else {
            &mut self.sched.threads.get_mut(&tid).unwrap().queue
        }
    }

    pub(crate) fn drain_ipc_messages(&mut self) {
        let mut ipc = self.win.ipc.borrow_mut();
        let my_tid = self.win.main_tid;
        let mut keep = VecDeque::new();
        while let Some((tid, fields)) = ipc.thread_msgs.pop_front() {
            if tid == my_tid {
                self.gui.queue.push_back(Message {
                    fields,
                    time: (self.clock_us / 1000) as u32,
                    point: self.gui.point,
                });
                self.sched.dirty = true;
            } else {
                keep.push_back((tid, fields));
            }
        }
        ipc.thread_msgs = keep;
    }

    pub(crate) fn post_thread_message(&mut self, tid: u32, fields: [u32; 4]) -> bool {
        let msg = Message {
            fields,
            time: (self.clock_us / 1000) as u32,
            point: self.gui.point,
        };
        if tid == MAIN_TID || tid == self.win.main_tid {
            self.gui.queue.push_back(msg);
            self.sched.dirty = true;
            true
        } else if let Some(t) = self.sched.threads.get_mut(&tid) {
            if t.exited.is_some() {
                return false;
            }
            t.queue.push_back(msg);
            self.sched.dirty = true;
            true
        } else {
            let _ = self.flush_ipc_views();
            self.win
                .ipc
                .borrow_mut()
                .thread_msgs
                .push_back((tid, fields));
            true
        }
    }

    pub(crate) fn signal_event(&mut self, handle: u32) {
        let name = if let Some(Handle::Event { signaled, name, .. }) =
            self.handles.table.get_mut(&handle)
        {
            *signaled = true;
            self.sched.dirty = true;
            name.clone()
        } else {
            None
        };
        if let Some(key) = name {
            if let Some(entry) = self.win.ipc.borrow_mut().events.get_mut(&key) {
                entry.1 = true;
            }
        }
    }

    /// Returns `Some(result)` when the wait is immediately satisfied.
    pub(crate) fn try_satisfy_wait(
        &mut self,
        tid: u32,
        handles: &[u32],
        msg_queue: bool,
        wait_all: bool,
        deadline_us: Option<u64>,
    ) -> Option<u32> {
        let is_signaled = |s: &Self, h: u32| match s.handles.table.get(&h) {
            Some(Handle::Mutex(key)) => s
                .win
                .mutexes
                .get(key)
                .is_none_or(|mx| mx.owner.is_none() || mx.owner == Some(tid)),
            Some(Handle::Semaphore(key)) => {
                s.win.semaphores.get(key).is_some_and(|sm| sm.count > 0)
            }
            Some(Handle::Event { signaled, name, .. }) => {
                if let Some(key) = name {
                    s.win
                        .ipc
                        .borrow()
                        .events
                        .get(key)
                        .is_some_and(|&(_, sig)| sig)
                } else {
                    *signaled
                }
            }
            Some(Handle::Process(pid)) => s.win.ipc.borrow().exited_pids.contains_key(pid),
            Some(Handle::Thread(target)) => {
                if *target == MAIN_TID {
                    matches!(s.state, State::Exited(_))
                } else {
                    s.sched
                        .threads
                        .get(target)
                        .is_some_and(|t| t.exited.is_some())
                }
            }
            _ => false,
        };
        let consume = |s: &mut Self, h: u32| -> bool {
            let mut abandoned = false;
            match s.handles.table.get_mut(&h) {
                Some(Handle::Event {
                    manual: false,
                    signaled,
                    name,
                }) => {
                    *signaled = false;
                    if let Some(key) = name {
                        if let Some(entry) = s.win.ipc.borrow_mut().events.get_mut(key) {
                            entry.1 = false;
                        }
                    }
                }
                Some(Handle::Mutex(key)) => {
                    if let Some(mx) = s.win.mutexes.get_mut(key) {
                        abandoned = mx.abandoned;
                        mx.abandoned = false;
                        mx.owner = Some(tid);
                        mx.depth += 1;
                    }
                }
                Some(Handle::Semaphore(key)) => {
                    if let Some(sm) = s.win.semaphores.get_mut(key) {
                        sm.count = (sm.count - 1).max(0);
                    }
                }
                _ => {}
            }
            abandoned
        };
        if wait_all {
            let all_ok = !handles.is_empty() && handles.iter().all(|&h| is_signaled(self, h));
            if all_ok {
                let mut any_abandoned = false;
                for &h in handles {
                    any_abandoned |= consume(self, h);
                }
                return Some(if any_abandoned { 0x80 } else { WAIT_OBJECT_0 });
            }
        } else {
            for (idx, &h) in handles.iter().enumerate() {
                if is_signaled(self, h) {
                    let abandoned = consume(self, h);
                    let base = if abandoned { 0x80 } else { WAIT_OBJECT_0 };
                    return Some(base + idx as u32);
                }
            }
        }
        if msg_queue {
            let has_msg = if tid == MAIN_TID {
                !self.gui.queue.is_empty()
            } else {
                self.sched
                    .threads
                    .get(&tid)
                    .is_some_and(|t| !t.queue.is_empty())
            };
            if has_msg {
                return Some(WAIT_OBJECT_0 + handles.len() as u32);
            }
        }
        if deadline_us.is_some_and(|d| self.clock_us >= d) {
            return Some(WAIT_TIMEOUT);
        }
        None
    }

    // x86 RTL_CRITICAL_SECTION. A woken waiter must claim ownership before
    // its suspended EnterCriticalSection call can return to guest code.
    pub(crate) fn acquire_critical_section(
        &mut self,
        ptr: u32,
        tid: u32,
        queued: bool,
    ) -> Result<bool> {
        let mem = &mut self.memory;
        mem.check_write(ptr, 16)?;
        let owner = mem.read_u32(ptr + 12)?;
        if owner != 0 && owner != tid {
            return Ok(false);
        }
        let depth = mem.read_u32(ptr + 8)?;
        if !queued {
            let count = mem.read_u32(ptr + 4)?;
            mem.write_u32(ptr + 4, count.wrapping_add(1))?;
        }
        mem.write_u32(ptr + 8, depth.wrapping_add(1))?;
        mem.write_u32(ptr + 12, tid)?;
        Ok(true)
    }

    pub(crate) fn block_current(&mut self, call: Call, kind: WaitKind) {
        let tid = self.sched.active_tid;
        self.ensure_main_thread();
        if let Some(t) = self.sched.threads.get_mut(&tid) {
            if let WaitKind::Objects {
                deadline_us: Some(d),
                ..
            } = kind
            {
                self.sched.next_deadline_us =
                    Some(self.sched.next_deadline_us.map_or(d, |cur| cur.min(d)));
            }
            t.wait = Some(PendingWait { call, kind });
            t.yield_state = None;
            self.sched.has_waiters = true;
        }
        self.sched.slice_steps = 0;
        self.state = State::Yield(crate::Yield::Wait);
    }

    pub(crate) fn exit_current_thread(&mut self) -> Result<()> {
        let tid = self.sched.active_tid;
        self.ensure_main_thread();
        let code = self.cpu.regs[EAX];
        self.finish_thread(tid, code);
        if self.sched.threads.values().all(|t| t.exited.is_some()) {
            self.state = State::Exited(code);
        } else {
            self.sched.slice_steps = 0;
            self.switch_to_runnable()?;
        }
        Ok(())
    }

    pub(crate) fn finish_thread(&mut self, tid: u32, code: u32) {
        let (stack_base, teb) = {
            let t = self.sched.threads.get_mut(&tid).unwrap();
            t.exited = Some(code);
            if let Some(PendingWait {
                kind: WaitKind::CriticalSection(ptr),
                ..
            }) = t.wait.take()
            {
                // Remove the dead waiter without releasing the owner's lock.
                if let Ok(count) = self.memory.read_u32(ptr + 4) {
                    let _ = self.memory.write_u32(ptr + 4, count.wrapping_sub(1));
                }
            }
            (t.stack_base, t.teb)
        };
        self.sched.dirty = true;
        // Mark any mutexes owned by the exiting thread as abandoned so waiters wake with WAIT_ABANDONED_0.
        for mx in self.win.mutexes.values_mut() {
            if mx.owner == Some(tid) {
                mx.owner = None;
                mx.depth = 0;
                mx.abandoned = true;
            }
        }
        // The main stack and TEB are reserved by the process loader.
        if tid == MAIN_TID {
            return;
        }
        // Free stack/TEB once exited (handle entry remains until CloseHandle).
        let _ = self
            .virtual_mem
            .virtual_free(&mut self.memory, stack_base, 0, 0x8000);
        let _ = self
            .virtual_mem
            .virtual_free(&mut self.memory, teb, 0, 0x8000);
    }

    fn swap_to(&mut self, next_tid: u32) -> Result<()> {
        let cur_tid = self.sched.active_tid;
        if cur_tid == next_tid {
            return Ok(());
        }
        let mut cur_cpu = std::mem::take(&mut self.cpu);
        let mut cur_frames = std::mem::take(&mut self.frames);
        self.ensure_main_thread();
        if let Some(cur) = self.sched.threads.get_mut(&cur_tid) {
            cur.cpu = std::mem::take(&mut cur_cpu);
            cur.frames = std::mem::take(&mut cur_frames);
            cur.yield_state = match self.state {
                State::Yield(y) if y != crate::Yield::Wait => Some(y),
                _ => None,
            };
        }
        let next = self
            .sched
            .threads
            .get_mut(&next_tid)
            .ok_or("missing scheduled thread")?;
        self.cpu = std::mem::take(&mut next.cpu);
        self.frames = std::mem::take(&mut next.frames);
        self.state = next.yield_state.take().map_or(State::Running, State::Yield);
        self.sched.active_tid = next_tid;
        self.sched.slice_steps = 0;
        Ok(())
    }

    pub(crate) fn wake_threads(&mut self) -> Result<()> {
        if !self.sched.has_waiters {
            self.sched.dirty = false;
            return Ok(());
        }
        let deadline_due = self
            .sched
            .next_deadline_us
            .is_some_and(|d| self.clock_us >= d);
        if !self.sched.dirty && !deadline_due && self.win.ipc.borrow().events.is_empty() {
            return Ok(());
        }
        self.sched.dirty = false;
        let mut any_waiters = false;
        let mut next_deadline: Option<u64> = None;
        let tids: Vec<u32> = self.sched.threads.keys().copied().collect();
        for tid in tids {
            let pending = self.sched.threads.get_mut(&tid).and_then(|t| t.wait.take());
            let Some(wait) = pending else { continue };
            let (result, deadline_us) = match &wait.kind {
                WaitKind::CriticalSection(ptr) => (
                    self.acquire_critical_section(*ptr, tid, true)?.then_some(0),
                    None,
                ),
                WaitKind::Objects {
                    handles,
                    msg_queue,
                    wait_all,
                    deadline_us,
                } => (
                    self.try_satisfy_wait(tid, handles, *msg_queue, *wait_all, *deadline_us),
                    *deadline_us,
                ),
            };
            if let Some(result) = result {
                if tid != self.sched.active_tid {
                    // Completing a wait edits the other thread's saved context.
                    // This isn't a scheduling turn: preserve the running thread's
                    // quantum even when a backend returns early on a JIT miss.
                    let prev = self.sched.active_tid;
                    let elapsed = self.sched.slice_steps;
                    self.swap_to(tid)?;
                    self.complete_call(wait.call, result);
                    self.swap_to(prev)?;
                    self.sched.slice_steps = elapsed;
                } else {
                    self.complete_call(wait.call, result);
                }
            } else {
                any_waiters = true;
                if let Some(d) = deadline_us {
                    next_deadline = Some(next_deadline.map_or(d, |cur| cur.min(d)));
                }
                self.sched.threads.get_mut(&tid).unwrap().wait = Some(wait);
            }
        }
        self.sched.has_waiters = any_waiters;
        self.sched.next_deadline_us = next_deadline;
        Ok(())
    }

    pub(crate) fn has_runnable_worker(&self) -> bool {
        self.sched
            .threads
            .iter()
            .any(|(&tid, t)| tid != MAIN_TID && tid != self.sched.active_tid && t.runnable())
    }

    pub(crate) fn maybe_preempt(&mut self) -> Result<()> {
        if self.sched.threads.len() <= 1 {
            return Ok(());
        }
        self.sched.slice_steps += 1;
        if self.sched.slice_steps < PREEMPT_STEPS {
            return Ok(());
        }
        self.sched.slice_steps = 0;
        self.switch_to_runnable()?;
        Ok(())
    }

    pub(crate) fn switch_to_runnable(&mut self) -> Result<bool> {
        self.wake_threads()?;
        let cur = self.sched.active_tid;
        let tids: Vec<u32> = self.sched.threads.keys().copied().collect();
        // Round-robin starting after `cur`.
        let pick = tids
            .iter()
            .copied()
            .filter(|&t| t > cur)
            .chain(tids.iter().copied().filter(|&t| t <= cur))
            .find(|&t| {
                let th = &self.sched.threads[&t];
                th.runnable() && t != cur
            });
        if let Some(next) = pick {
            self.swap_to(next)?;
            return Ok(true);
        }
        // Stay on current if it is still runnable.
        let cur_runnable = self.sched.threads.get(&cur).is_none_or(Thread::runnable);
        if !cur_runnable {
            if let Some(d) = self.sched.next_deadline_us {
                if d > self.clock_us {
                    self.clock_us = d;
                }
                self.wake_threads()?;
                let woken = tids
                    .iter()
                    .copied()
                    .filter(|&t| t > cur)
                    .chain(tids.iter().copied().filter(|&t| t <= cur))
                    .find(|&t| {
                        let th = &self.sched.threads[&t];
                        th.runnable()
                    });
                if let Some(next) = woken {
                    self.swap_to(next)?;
                    self.state = State::Running;
                    return Ok(true);
                }
            }
            if cur != MAIN_TID {
                self.swap_to(MAIN_TID)?;
                let main_blocked = self
                    .sched
                    .threads
                    .get(&MAIN_TID)
                    .is_some_and(|t| !t.runnable());
                if main_blocked {
                    return Err("deadlock: main thread and all worker threads are blocked".into());
                }
                // Restore main thread's yield state if it was waiting on input/poll.
                return Ok(false);
            }
        }
        Ok(false)
    }

    pub(crate) fn handle_thread_yield(&mut self, yield_state: crate::Yield) -> Result<bool> {
        if self.sched.threads.is_empty() {
            return Ok(false);
        }
        self.wake_threads()?;
        if yield_state == crate::Yield::Wait {
            // Current thread just blocked on a handle/queue wait.
            let switched = self.switch_to_runnable()?;
            if !switched && self.sched.active_tid == MAIN_TID {
                // Waiting on a spawned child process or pending spawn must yield to the host scheduler.
                let waiting_child = self.win.pending_spawn.is_some()
                    || self.sched.threads.get(&MAIN_TID).is_some_and(|t| {
                        matches!(
                            t.wait.as_ref().map(|w| &w.kind),
                            Some(WaitKind::Objects { handles, .. })
                                if handles.iter().any(|h| matches!(self.handles.table.get(h), Some(Handle::Process(_))))
                        )
                    });
                if !waiting_child
                    && self
                        .sched
                        .threads
                        .get(&MAIN_TID)
                        .is_some_and(|t| t.wait.is_some())
                {
                    return Err("deadlock: main thread blocked with no runnable worker".into());
                }
            }
            return Ok(switched);
        }
        // Main thread hit Message/Poll/Sleep: run any ready worker threads first,
        // unless returning immediately to load a deferred VFS file.
        if self.sched.active_tid == MAIN_TID
            && self.vfs.request().is_none()
            && self.has_runnable_worker()
        {
            let switched = self.switch_to_runnable()?;
            if switched {
                self.state = State::Running;
                return Ok(true);
            }
        }
        Ok(false)
    }
}
