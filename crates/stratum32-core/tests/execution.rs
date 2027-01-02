use stratum32_core::{
    cpu::{Cpu, CpuBackend, Interpreter, EAX, ECX, EDI, ESI, ESP},
    memory::{Memory, EXEC, PAGE, READ, RW},
    runtime::{PEB, TEB},
    Config, Machine, Output, State,
};

const HELLO: &[u8] = include_bytes!("../../../web/public/hello.exe");

#[test]
fn mul_rm32_reads_edx_before_writing_the_high_half() {
    use stratum32_core::cpu::EDX;
    let mut mem = Memory::new(4096).unwrap();
    mem.protect(0, PAGE, RW | EXEC).unwrap();
    mem.write(0, &[0xf7, 0xe2]).unwrap(); // mul edx
    for (a, b, lo, hi) in [
        (u32::MAX, 2, 0xfffffffe, 1),
        (20, 0xcccccccd, 4, 16),
        (6, 7, 42, 0),
    ] {
        let mut cpu = Cpu::default();
        cpu.regs[EAX] = a;
        cpu.regs[EDX] = b;
        cpu.eflags |= 0x801;
        Interpreter.step(&mut cpu, &mut mem).unwrap();
        assert_eq!((cpu.regs[EAX], cpu.regs[EDX]), (lo, hi));
        assert_eq!(cpu.eflags & 0x801, if hi == 0 { 0 } else { 0x801 });
    }
}

#[test]
fn file_program_yields_for_sleep_and_resumes() {
    let mut m = Machine::load(include_bytes!("../../../fixtures/readfile.exe"), config()).unwrap();
    m.vfs.mount("Data.txt", b"VFS passed".to_vec());
    assert_eq!(
        m.run_slice(500).unwrap(),
        State::Yield(stratum32_core::Yield::Sleep(10))
    );
    assert!(m.drain_output().is_empty());
    assert_eq!(m.run_slice(500).unwrap(), State::Exited(0));
    assert_eq!(
        m.drain_output(),
        vec![Output::Stdout(b"VFS passed".to_vec())]
    );
}

fn config() -> Config {
    Config {
        memory_size: 8 << 20,
        ..Default::default()
    }
}
fn patch32(buf: &mut [u8], at: usize, val: u32) {
    buf[at..at + 4].copy_from_slice(&val.to_le_bytes());
}

#[test]
fn fault_retires_only_the_successful_prefix() {
    use stratum32_core::cpu::{BlockInterpreter, CachedInterpreter};
    // mov eax,1 / neg eax / mov ebx,[eax] faults at the third instruction.
    let mut pe = HELLO.to_vec();
    pe[0x400..0x409].copy_from_slice(&[0xb8, 1, 0, 0, 0, 0xf7, 0xd8, 0x8b, 0x18]);
    for budget in [2, 16] {
        let backends: [Box<dyn CpuBackend>; 3] = [
            Box::new(Interpreter),
            Box::<CachedInterpreter>::default(),
            Box::<BlockInterpreter>::default(),
        ];
        for backend in backends {
            let mut m = Machine::load(&pe, config()).unwrap();
            m.set_backend(backend);
            if budget == 2 {
                assert_eq!(m.run_slice(budget).unwrap(), State::Running);
            }
            for _ in 0..2 {
                assert!(m.run_slice(16).unwrap_err().contains("0x00401007"));
                assert_eq!(m.steps, 2);
                assert_eq!(m.cpu.eip, m.entry + 7);
                assert_eq!(m.cpu.regs[EAX], u32::MAX);
                assert_eq!(m.cpu.eflags & 0x8d5, 0x95);
            }
        }
    }
}

#[test]
fn real_pe_runs_with_and_without_rebase() {
    for base in [0x400000, 0x200000] {
        let mut m = Machine::load(
            HELLO,
            Config {
                image_base: Some(base),
                ..config()
            },
        )
        .unwrap();
        assert_eq!(m.cpu.eip, base + 0x1000);
        assert_eq!(m.memory.read_u32(TEB).unwrap(), u32::MAX);
        assert_eq!(m.memory.read_u32(TEB + 0x18).unwrap(), TEB);
        assert_eq!(m.memory.read_u32(TEB + 0x30).unwrap(), PEB);
        assert_eq!(m.memory.read_u32(PEB + 8).unwrap(), base);
        let ldr = m.memory.read_u32(PEB + 12).unwrap();
        let first = m.memory.read_u32(ldr + 12).unwrap();
        assert_eq!(m.memory.read_u32(first + 0x18).unwrap(), base);
        assert!(m.memory.write_u8(m.entry, 0).is_err());
        m.trace = base == 0x400000;
        assert_eq!(m.run_slice(5).unwrap(), State::Running);
        assert_eq!(m.run_slice(100).unwrap(), State::Exited(0));
        let events = m.drain_output();
        assert!(events.contains(&Output::Stdout(b"Hello from Stratum32!\r\n".to_vec())));
        assert_eq!(events.len(), if m.trace { 4 } else { 1 });
        if m.trace {
            assert!(
                matches!(events.last(),Some(Output::Trace(line)) if line.contains("ExitProcess(0x00000000)"))
            );
        }
    }
}

#[test]
fn tls_callback_runs_before_entry() {
    let mut pe = HELLO.to_vec();
    let opt = u32::from_le_bytes(pe[0x3c..0x40].try_into().unwrap()) as usize + 24;
    patch32(&mut pe, opt + 96 + 9 * 8, 0x2100);
    patch32(&mut pe, opt + 96 + 9 * 8 + 4, 24);
    patch32(&mut pe, 0x700 + 12, 0x402120);
    patch32(&mut pe, 0x720, 0x401100);
    // mov eax,fs:[30h] / ret 12
    pe[0x500..0x509].copy_from_slice(&[0x64, 0xa1, 0x30, 0, 0, 0, 0xc2, 12, 0]);
    let mut m = Machine::load(&pe, config()).unwrap();
    assert_eq!(m.cpu.eip, 0x401100);
    let sp = m.cpu.regs[ESP];
    assert_eq!(m.memory.read_u32(sp + 4).unwrap(), m.base);
    assert_eq!(m.memory.read_u32(sp + 8).unwrap(), 1);
    assert_eq!(m.memory.read_u32(sp + 12).unwrap(), 0);
    m.run_slice(3).unwrap();
    assert_eq!(m.cpu.eip, m.entry);
    assert_eq!(m.cpu.regs[EAX], PEB);
    assert_eq!(m.run_slice(100).unwrap(), State::Exited(0));
}

#[test]
fn ordinal_and_missing_api_identify_the_call() {
    for ordinal in [false, true] {
        let mut pe = HELLO.to_vec();
        if ordinal {
            patch32(&mut pe, 0x654, 0x80000027);
        } else {
            let name = b"GetStdHandle";
            let off = pe.windows(name.len()).position(|s| s == name).unwrap();
            pe[off] = b'X';
        }
        let mut m = Machine::load(&pe, config()).unwrap();
        let err = m.run_slice(100).unwrap_err();
        assert!(err.contains("EIP=0x7f"));
        assert!(
            err.contains(if ordinal {
                "kernel32.dll!#39"
            } else {
                "kernel32.dll!XetStdHandle"
            }),
            "{err}"
        );
    }
}

#[test]
fn rejects_truncation_wrong_arch_and_bad_relocations() {
    for n in [0, 1, 50, 100, 500, 1024, 1500, HELLO.len() - 1] {
        assert!(Machine::load(&HELLO[..n], config()).is_err());
    }
    let mut pe = HELLO.to_vec();
    patch32(&mut pe, 0x804, u32::MAX);
    assert!(Machine::load(&pe, config()).is_err());
    let mut pe = HELLO.to_vec();
    let at = u32::from_le_bytes(pe[0x3c..0x40].try_into().unwrap()) as usize;
    pe[at + 4] = 0x64;
    assert!(Machine::load(&pe, config()).is_err());
}

#[test]
fn page_boundaries_and_execute_only() {
    let mut mem = Memory::new(8192).unwrap();
    mem.protect(0, PAGE, RW).unwrap();
    mem.write_u32(1, 0x12345678).unwrap();
    assert_eq!(mem.read_u16(2).unwrap(), 0x3456);
    assert!(mem.write_u32(PAGE - 2, 1).is_err());
    assert!(mem.read_u32(u32::MAX).is_err());
    mem.write_u8(PAGE - 1, 0x90).unwrap();
    mem.protect(0, PAGE, EXEC).unwrap();
    mem.protect(PAGE, PAGE, READ).unwrap();
    assert!(mem.read_u8(0).is_err());
    let mut cpu = Cpu {
        eip: PAGE - 1,
        ..Default::default()
    };
    Interpreter.step(&mut cpu, &mut mem).unwrap();
    assert_eq!(cpu.eip, PAGE);
    assert!(Interpreter
        .step(&mut cpu, &mut mem)
        .unwrap_err()
        .contains("EIP=0x00001000"));
}

#[test]
fn flags_subregisters_branch_shift_and_error_context() {
    let mut mem = Memory::new(4096).unwrap();
    mem.protect(0, PAGE, RW | EXEC).unwrap();
    mem.write(
        0,
        &[
            0xb4, 0x7f, // mov ah,7f
            0x80, 0xc4, 1, // add ah,1
            0x70, 2, // jo +2
            0x0f, 0x0b, 0x66, 0xd1, 0xe0, // shl ax,1
            0x0f, 0x0b, // ud2
        ],
    )
    .unwrap();
    let mut c = Cpu::default();
    for _ in 0..2 {
        Interpreter.step(&mut c, &mut mem).unwrap();
    }
    assert_eq!(c.regs[EAX], 0x8000);
    assert_eq!(c.eflags & 0x881, 0x880);
    for _ in 0..2 {
        Interpreter.step(&mut c, &mut mem).unwrap();
    }
    assert_eq!(c.regs[EAX], 0);
    assert_eq!(c.eflags & 0x841, 0x841);
    let err = Interpreter.step(&mut c, &mut mem).unwrap_err();
    assert!(err.contains("EIP=0x0000000c [0F, 0B]"), "{err}");
    assert_eq!(c.eip, 12);
}

#[test]
fn rep_yields_between_iterations() {
    let mut mem = Memory::new(4096).unwrap();
    mem.protect(0, PAGE, RW | EXEC).unwrap();
    mem.write(0, &[0xf3, 0xa4]).unwrap();
    mem.write(100, b"test").unwrap();
    let mut c = Cpu::default();
    c.regs[ECX] = 4;
    c.regs[ESI] = 100;
    c.regs[EDI] = 200;
    for _ in 0..4 {
        assert_eq!(c.eip, 0);
        Interpreter.step(&mut c, &mut mem).unwrap();
    }
    assert_eq!(c.regs[ECX], 0);
    assert_eq!(c.eip, 2);
    assert_eq!(mem.bytes(200, 4).unwrap(), b"test");
}
