# Stratum32 架构

## 运行路径

```text
CLI ──────────┐
              ├─ Machine::load ── PE32 映射 → 重定位 → IAT → 页保护 → 进程环境
Vite → WASM ──┘       │
                      └─ Machine::run_slice → 批量执行或单步
                             ├─ 普通 EIP → CpuBackend::run_blocks / step
                             ├─ thunk     → bridge::dispatch → hle → 内存 / VFS / Output
                             └─ 返回哨兵 → 恢复回调上下文 / 下一条 TLS 回调 / 入口 / 退出
```

[Machine](crates/stratum32-core/src/lib.rs) 持有进程的所有可变状态。宿主负责选择文件、等待和呈现输出。模拟程序通过虚拟地址访问内存，核心库不依赖宿主 Win32、Wine 或文件系统。网络默认关闭，原生宿主可以授权特定 TCP 或 UDP 对端，浏览器可以授权一个 HTTPS 源。

[加载器](crates/stratum32-core/src/pe.rs) 校验 MZ、PE 签名、i386、PE32 可选头及目录范围。先按 RVA 将头和各节复制到初始为零的内存，按实际基址差处理 HIGHLOW，跳过 ABSOLUTE 填充。Import Directory 优先读 OriginalFirstThunk，缺失时读 FirstThunk。按名称或 #序号绑定后写回 IAT，最后按节设置 R/W/X。TLS 回调数组包含重定位后的 VA，入口前按顺序调用 callback(base, DLL_PROCESS_ATTACH, NULL)。

## 内存布局

以默认 64 MiB 和仓库中的 hello.exe 为例。区间右端不包含在内。未映射页禁止访问，页大小为 4 KiB。

```text
00000000 ─ 00010000    空指针保护区
00010000 ─ 00011000    TEB，FS 基址
00011000 ─ 00012000    PEB
00012000 ─ 00014000    Ldr、进程参数、映像路径
00014000 ─ 00020000    命令行 A / W，W 从 00018000 开始
00020000 ─ 00030000    InLoadOrderModuleList 结点和模块名
          …
00400000 ─ 00404000    ImageBase，入口 00401000，含 .text / .rdata / .reloc
00410000 ─ 02188000    ProcessHeap，首个可分配地址 00411000
02188000 ─ 03EFF000    VirtualAlloc 区域，按页保留和提交
03EFF000 ─ 03F00000    栈保护页
03F00000 ─ 04000000    1 MiB 用户栈，ESP 向低地址增长
                       ── 以下为合成地址，不占用线性内存 ──
70000000 …             HLE DLL 模块句柄
7EFFFFF4 / F8 / FC    工作线程返回 / TLS 返回 / 主入口返回
7F000000 …             IAT thunk，每项相隔 4 字节
7FFFFFF0               call_guest 回调返回哨兵
```

Config.memory_size、Config.image_base 可覆盖默认值。映像必须位于进程结构之后。堆起点为映像末尾向上对齐 64 KiB，堆与虚拟分配区的分界在堆起点和栈保护页之间的中点，向上按页对齐。栈固定在内存末端。

CLI 和网页用同一个 `guest_memory_size` 校验 64–1024 MiB 的选择。单文件默认 64 MiB，目录模式 512 MiB。网页在加载 EXE 或 Reset 时重新分配后备内存。子进程继承容量，每个进程独立分配。单次申请仍受所在分配区和碎片限制。`GlobalMemoryStatus` 和 `GlobalMemoryStatusEx` 读客体内存总量与两个分配区的空闲量，虚拟区保留的地址在释放前计为占用。

[进程初始化](crates/stratum32-core/src/runtime.rs) 设置 FS:[0] 为 SEH 链尾 0xFFFFFFFF，FS:[0x18] 指向 TEB，FS:[0x30] 指向 PEB，FS:[0x34] 存放 LastError。PEB+0x08 为映像基址，+0x0C 指向 Ldr（+0x0C 是双向循环链表头），+0x10 指向进程参数（+0x40 是命令行 UNICODE_STRING），+0x18 为进程堆。

## 执行和调试

[CpuBackend](crates/stratum32-core/src/cpu/mod.rs) 接收 Cpu 和 Memory。默认后端为 [BlockInterpreter](crates/stratum32-core/src/cpu/block.rs)：按基本块将 `iced-x86` 解码结果降维为紧凑微指令（支持常用整数、x87 热点指令、冷门指令回退槽与 `FallbackTerm`），通过 `Memory::code_gen` 代际计数替代每指令字节比对，并在块内直连跳转目标、使用局部 `LazyFlags` 延迟计算算术标志位、对前向无重叠 `rep movs*` / `rep stos*` 做整块快路径拷贝；内存 1/2/4 字节读写在单页内走内联快路径，移位改为 O(1) 位运算。单步、断点与 `--trace-from` 仍走精确单指令路径。同时保留 `CachedInterpreter` 与 `Interpreter` 便于对照验证。通过 `Machine::set_backend` 替换后端。浏览器另外提供可选的 WASM 动态编译后端。

`run_slice(budget)` 在预算耗尽、让出执行权、回调结束、退出或错误时返回，并在入口处轮询音频通知。默认每步推进虚拟时钟 1 微秒（Direct3D 或已开始显示独占 DirectDraw 主表面时，每 256 步推进 1 微秒，避免一次绘制消耗整个定时周期、让 `WM_TIMER` 持续占用消息泵）；音频流游标可通过 `advance_audio(ms)` 独立按墙钟推进，保证帧率低于 60 FPS 时 BGM 仍维持 1× 音高和速度。Sleep 额外计入请求的时长，消息泵空闲时由宿主通过 `advance_time` 计入经过的时间。`drain_output` 取走按产生顺序排队的 stdout、stderr 和 API Trace。WriteFile 的输出先于该调用的返回值日志。

## x86 → WASM 热点基本块

[WasmJit](crates/stratum32-core/src/cpu/block/jit.rs) 仅在 wasm32 构建。Web 顶栏的 JIT 开关通过 `Emulator.set_cpu_backend("jit" | "block")` 切换所有现有进程的后端，保留 CPU 状态和客体内存。派生进程继承选择，各自持有缓存。Web 启动时优先读取 `?jit=1` 或 `?jit=0`，其次读取本地偏好，默认使用基本块解释器。差分测试也可通过 `set_cpu_backend("interpreter")` 选择单指令解释器。`jit_stats()` 依次返回编译模块数、动态代码完成的客体指令数、宿主编译或执行失败次数、编译执行的普通访存指令数（不计隐式栈访问，计入 PUSH 和间接转移的显式内存源）和模块内不同基本块之间的直连跳转次数。后五项是正常返回的动态调用数、访存退出次数、暂存数据字节数（单向，不含表头）、降温次数和动态执行的 x87 指令数。这些计数跨进程汇总，切换后端后清零。单独的 `foreground_jit_retired` 与 `steps` 取同一前台进程。计算动态覆盖率时必须在同一个进程、同一次后端安装期间取两者的增量，避免将启动器指令计入游戏。

### 编译与直连

[代码生成器](crates/stratum32-core/src/cpu/block/jit/emit.rs) 复用 BlockInterpreter 的 Op 和指令地址表。支持 8/16/32 位 MOV、ADD、SUB、CMP、AND、OR、XOR、TEST、INC、DEC，寄存器 NEG/NOT，扩展到 32 位寄存器的 MOVZX/MOVSX，LEA、PUSH 寄存器、立即数或内存、POP 寄存器、LEAVE、无 REP 的 LODS/STOS、XLAT、CLC/STC、NOP、直接 JMP、全部 16 个条件的直接 Jcc，以及使用 ECX 的 LOOP、LOOPE、LOOPNE、JECXZ。[整数扩展](crates/stratum32-core/src/cpu/block/jit/emit/integer.rs) 支持 SHL/SHR/SAR 的立即数形式和寄存器的 CL 形式、32 位二或三操作数 IMUL、无符号 DIV r/m32。另支持 SETcc 低字节、CMOVcc r32,r/m32 和 CDQ。[x87 路径](crates/stratum32-core/src/cpu/block/jit/emit/x87.rs) 使用与解释器相同的 f64 环形栈、有效位和状态字，支持常见浮点加载、存储、算术、比较、交换、释放和取状态字。栈条件或操作数不满足要求时在该条指令前退出。高 8 位寄存器 AH、BH、CH、DH 支持上述算术、逻辑和比较的立即数形式，可直连 FNSTSW AX 后的 TEST AH。x87 支持单、双精度内存算术、反向减法和寄存器比较，FCOMPP、FUCOMPP 在验证两个栈槽后才弹栈。其他未支持的形式保留在解释路径。

[区域生成](crates/stratum32-core/src/cpu/block/jit/emit/region.rs) 参考 [v86 的控制流组织](https://github.com/copy/v86/blob/d7a5364d4c760cd9f758a3b5fe6654180f3c1e80/src/rust/control_flow.rs)。直接回边或调用目标通常命中 32 次后，从缓存中沿已解码的目标、顺序后继和调用返回点收集最多 64 块、512 条指令，JIT 解码缓存最多保留 98,304 块，每代最多编译 2,048 个区域模块。遇到不支持的指令只收录前缀。通常要求存在回到入口的边。当已解码块达到 1024 个或本代生成的模块累计达到 1 MiB 后，只有直接回边参与预热。按入口可编译前缀长度累计，每次最少计 8 条，累计 61440 条后尝试编译。新区域直接按需装页，频繁短退出会触发冷却。若直线前缀至少含 96 条指令且能到达 RET，也可以编译频繁调用的长子程序。前向边直接落入相邻块或通过嵌套的 WASM `block` 和 `br` 直连。仅回到入口且没有 RET 的区域直接跳回 `loop`，有内部回边或多块返回路径时保留 `br_table` 分派。寄存器和标志保留在 WASM 局部变量中。生成器从块尾反向检查算术标志，只在后续寄存器指令必定覆盖全部算术标志时省去中间计算。读标志、可能的访存异常和其他提前退出都会终止分析。每条边都检查剩余预算，放不下完整后继时返回调度器。

直接 CALL 同时收集被调函数和返回点。间接 CALL/JMP 只保留解释执行时观测到的最多三个不同地址作为候选，每次执行均重新读取并比较目标。RET 和 RET imm16 从受检客体栈取真实返回地址，可返回同一区域内多个已知调用点。目标不匹配或未收录时按真实 EIP 退出，已完成的压栈或弹栈不会重做。客体地址不能直接作为 `br_table` 下标。

解释回退沿 [BlockInterpreter](crates/stratum32-core/src/cpu/block.rs) 的已有链接继续执行，在热入口、尚未解码的目标、异常和代码代际变化处返回。切片起点、访存退出后的后缀和普通前向后继不单独升温。若短退出时解码缓存已有新后继，每个区域最多重建三次。两个后端共享同一段受检执行循环。解码时标记指令出错时需要恢复的状态。普通整数单目标操作只需保存标志，x87 保存浮点状态，其他复杂操作仍在 CPU 副本上执行。失败时先向调度器返回已经完成的指令数，再通过精确单步报告故障。无效解码和 PUSHAD 直接交给单步，REP 批量访问失败时按单次迭代重试。

累计至少 262,144 条解释执行的指令后，若期间编译代码完成的指令少于 4,096 条，暂停采样最多 262,144 条指令。期间直接调用同一个 BlockInterpreter，仍按传入预算、线程切片和 thunk 边界返回。恢复采样时补齐新解码的块。解码器每次清空都会递增 epoch，即使代码页代际没变，块 ID 复用也会使旧编译结果失效。

### 访存、异常与失效

- **指令提交** CALL [mem] 和 PUSH [mem] 先受检读取源，再检查压栈地址，成功后才更新栈和 ESP。CMOV 条件为假时仍检查内存源。DIV 在写回前用无符号比较检查 `EDX < divisor`，不成立时退出，由精确解释路径区分除零和商溢出。唤醒另一个等待线程时保留当前线程已用的时间片，避免 JIT 的不同退出位置改变实际抢占顺序。
- **稀疏页表** 每个区域只记住访问范围。首次未命中记录 64 字节对齐的小段，同页多次访问可升级为 512 字节或完整 4 KiB 页。若两行足够接近，就把它们放在 512 字节段的中间，按 64 字节对齐并限制在同一页内。只有相邻密集页触发的顺序扫描才跳过这次局部扩展。连续两个密集页确定方向后，预测后续整页，逐步扩大窗口。预测只改变暂存范围，不能触发客体异常。每页最多一份副本，栈和普通访存共享。按客体页号低 8 位直接索引 256 个槽，冲突替换发生在上次写回之后。整个 [WASM 暂存区](crates/stratum32-core/src/cpu/block/jit/engine.js) 固定为 128 KiB。扣除表头并为每个槽保留一段空间后，最多容纳 26 个整页（512 字节段也占一个名额）。连续扫描时整批换窗。当宽段超过两个时，在至少完成 512 条且没有访存未命中的调用结束后统计使用情况，连续八次未使用的宽段会被淘汰。读标记与写回位分开保存。
- **按需装页** 当短运行在暂存至少 8 KiB 后仍遇到未命中，区域可以改用按需装页。每次调用从空表开始，生成代码通过同步的 `refill` 请求一个页。支持多内存的引擎通过[固定的装页模块](crates/stratum32-core/src/cpu/block/jit/pager.rs)直接从 WASM 调用受检的 `refill`，其他引擎使用 JS 实现。只有该固定模块同时导入宿主内存和暂存区，宿主侧只读。每次调用都重新指定客体和权限表范围，校验地址、宽度、页权限和剩余容量。槽冲突、跨页、越界、写可执行页或没有空位时回退。只有本次装入的页会占用暂存区，最多 30 页。首次访问通常只复制一个 512 字节片段。只有紧邻上次完整装入的页时才预测整页。同一页出现其他访问时补齐缺少的部分，保留本次调用中已写入的数据。成功返回后仅将脏片段或脏页交给 Rust 复核并写回。调用结束或抛错时立即关闭装页权限，动态代码只能访问私有暂存区。
- **批量复制** 大工作集在直连循环内使用 Memory 的受检批量复制，不计入生成代码执行量。小工作集的前向 REP MOVSB/MOVSW/MOVSD 在剩余预算和 ECX 均至少为 64 时可使用按操作数宽度生成的 WASM `memory.copy`。Rust 先验证两个不重叠的连续区间及所有涉及的页面，每次最多 64 KiB，禁止写可执行页。只有复制完整成功且返回的长度正确才提交，按实际元素数更新 ESI、EDI、ECX 和步数。未完成时 EIP 保持在 REP，反向、重叠、短尾和无法验证的访问由解释器处理。三个宽度的通用复制模块不缓存任何客体地址。
- **权限与寻址** 在预先暂存的路径中，[Rust](crates/stratum32-core/src/cpu/block/jit/pages.rs) 从当前 Memory 重新检查权限并紧凑复制已记录的可读范围。只有可读写且不可执行的页获得写标记。每槽有客体基址、长度与权限、暂存区偏移和脏标记。[生成的访存代码](crates/stratum32-core/src/cpu/block/jit/emit/memory.rs) 用 32 位回绕计算基址、变址、比例、位移与 FS。只有权限符合且无符号 `地址 - 客体基址 <= 长度 - 操作数宽度` 时才使用暂存区偏移。未映射槽无权限，同槽不同页或跨界操作数无法通过检查。块内 MOV 写入后紧邻的同宽、同寻址读取可复用刚检查过的可读写范围。若各页恰好连续、完整、可读写且不可执行，宿主在受检切片与私有暂存区间直接复制，省去一次收集和一次分发。只有正常返回、步数有效且有脏数据时才写回。生成模块无法访问 Rust 线性内存。
- **精确退出** 普通操作数无法装页、跨页、访问特殊映射或权限不符时，在该指令改变状态前退出。先写回已完成指令的脏区、寄存器、EIP、EFLAGS 和步数，再从对应 EIP 由解释器重试并按需派发 SEH。失败的读改写保留原标志，失败的 LODS/STOS 保留原指针。宿主陷阱丢弃暂存状态并移除故障模块。
- **换页与失效** 预先暂存的区域以 128 条指令为基础，按需装页不足 8 KiB 时以 64 条为基础，达到 8 KiB 时以 256 条为基础（每条指令暂存不超过 64 字节时保留编译执行）。完成的指令少于基础值加上按暂存字节数折算的成本时，记录缺乏进展的短退出。满窗替换不再视作进展，排除预算尾部，长运行可抵消短退出。通常积累 8 次后暂用解释器。大工作集的基础值为 1024 条，每暂存 32 字节增加一条，积累 4 次后回退，按入口前缀长度累计约 16,384 条后再试，反复失败时依次延长到 65,536 和 262,144。可执行页写入经 Memory 完成并立即结束当前执行段。内存实例、`Memory::code_gen`、thunk 上界变化或解码缓存重置时，一并清除区域和直连关系。CSP 禁止动态编译时该实例保持解释执行。

## NT 用户态 ABI

[ntdll.dll](crates/stratum32-core/src/hle/ntdll.rs) 通过现有 IAT 和 GetProcAddress 绑定，i386 stdcall 以 32 位槽传参。Nt 与 Zw 共用 10 个服务，返回 NTSTATUS，失败时保留调用线程的 LastError。另有 7 个 Rtl 入口。这里只实现用户态导入，不解析系统调用号或执行宿主内核调用。

- `NtAllocateVirtualMemory`、`NtProtectVirtualMemory`、`NtFreeVirtualMemory` 和 `NtQueryVirtualMemory` 使用当前进程伪句柄，分配支持 ZeroBits 为 0。与 kernel32 共用虚拟分配记录和页权限，分别表示保留、已提交及 PAGE_NOACCESS。基本信息查询可区分映像、映射视图和私有区域。
- 进程查询支持基本信息和调试端口，线程与系统查询支持基本信息。时钟与性能计数器来自虚拟时间。句柄和堆与 Win32 API 互通。实际栈调用测试见 [ntdll.rs](crates/stratum32-core/src/bridge/tests/ntdll.rs)。

## 新增 Win32 DLL 或 API

1. 在 [hle](crates/stratum32-core/src/hle/mod.rs) 下建立 DLL 模块，例如 user32.rs。在 signature 中按小写 DLL 名和区分大小写的函数名匹配，返回 Abi 和 32 位参数槽数量。序号导入以 #数字 标识，仅注册已经确认的映射。
2. 在 invoke 中路由到实现。参数从 args[0] 开始。用 Memory 读取指针和字符串，A 入口按 CP932（`encoding_rs`）编解码，W 入口采用 UTF-16LE。用句柄表管理宿主状态，按 API 约定返回值并维护当前线程 TEB (`FS:[0x34]`) 的 LastError。未实现的调用返回错误，保留 DLL!函数名。
3. [桥接层](crates/stratum32-core/src/bridge.rs) 从 [ESP] 取返回地址，从 [ESP+4] 起取参数。成功时写 EAX、恢复 EIP。stdcall 移除返回地址和参数，cdecl 只移除返回地址。直接导入和 GetProcAddress 共用绑定表。静态未知导入在首次调用时报错，动态查找未知函数时报错。
4. 在 [桥接测试](crates/stratum32-core/src/bridge/tests.rs) 中通过实际栈调用，验证返回值、ESP、内存副作用、错误路径及 Trace。kernel32.dll 和 msvcrt.dll!puts 分别展示了两种 ABI。

## GUI 回调和调度

`Machine::call_guest(addr, args, abi)` 检查可执行地址、栈空间和嵌套深度，保存 CPU 快照，在客体栈上放置返回哨兵和参数，再由原来的解释器循环执行。最多嵌套 64 层。到达哨兵时取 EAX，检查 stdcall 或 cdecl 预期的 ESP，恢复 CPU。独立调用返回 `CallbackReturned(value)`。HLE 的 `Action::Callback` 还携带原调用及完成函数，例如 CreateWindowEx 同步发送 WM_CREATE，DispatchMessage 调用 WndProc，DefWindowProc 处理 WM_CLOSE 时可再次回调 WM_DESTROY。只有原 API 完成时才平栈并打印一次 Trace。

[消息队列](crates/stratum32-core/src/gui.rs) 合并连续鼠标移动、重复重绘和同一定时器的通知。[协作式调度器](crates/stratum32-core/src/thread.rs) 支持 `CreateThread` 创建的工作线程：每个线程分配独立 256 KiB 栈、TEB（共享 PEB，独立 `FS:[0]` SEH 链、`FS:[0x18]`、`FS:[0x24]` tid 与 `FS:[0x34]` LastError）及独立消息队列，每 4096 步轮转抢占；仅有活跃线程位于 `Machine::{cpu, frames}` 上，并由 `dirty` / `has_waiters` / `next_deadline_us` 标记避免空转扫描。[浏览器](web/src/main.ts) 用 requestAnimationFrame 分片执行（普通 GUI 每批 512 步、最多 16 批、6 ms 预算；游戏模式每批 16384 步、最多 128 批、13 ms 预算并在 `Present` 后按 60 Hz 限帧）。

| 返回状态 | 如何恢复 |
| --- | --- |
| Yield::Message | GetMessage 无匹配消息或 MessageBox 等待选择。EIP 保留在 thunk，栈和步数不变。输入、定时器或光标刷新后重试（存在待加载延迟文件时不切换到工作线程） |
| Yield::Poll | 空 PeekMessage、Direct3D Present 或 WGL SwapBuffers 后交还宿主，下一帧继续执行 |
| Yield::Sleep(ms) | Sleep 已完成平栈，CLI 等待或浏览器到达唤醒时间后继续 |
| Yield::Wait | 线程阻塞在 `WaitForSingleObject` / `MsgWaitForMultipleObjects`，由事件置位、线程退出、消息投递或超时唤醒 |

## 显示模式与像素尺寸

[Display](crates/stratum32-core/src/display.rs) 保存单个虚拟显示器的当前模式与进程内保存的模式。USER 的 [DEVMODEA/W](crates/stratum32-core/src/hle/win2k_user/display.rs) 枚举和切换、系统指标、GDI 设备能力、DirectDraw 和 D3D8/9 共享该状态。标准模式为 60 Hz。切换会通知顶层窗口 `WM_DISPLAYCHANGE`，测试模式不改变当前显示。

固定分辨率下，Classic 按桌面像素宽高分配 RGBA 表面，窗口保留客户坐标。Auto 保留紧凑合成。DirectDraw 重建主表面和后备表面的客体分配及行距，切换时必须先解锁并释放 DC，且需要有足够的堆空间。D3D8/9 全屏设备更新后备缓冲、视口和 WebGL 输出，旧表面有外部引用时保留原分配。程序显式指定的全屏模式优先，窗口化交换链按程序请求的尺寸运行。

## Classic 软件绘制

[user32](crates/stratum32-core/src/hle/user32.rs) 支持主顶层窗口（`gui.window` + `graphics.front`）及多个次级顶层窗口（`gui.secondary` + `gui.z_order` + `graphics.surfaces`），共享 `Get/SetWindowLongA/W`、坐标转换、捕获与消息投递，同时保持单窗口示例像素完全不变。窗口矩形采用桌面坐标，扣除外框、19px 标题栏、可选 20px 菜单栏及 `WS_EX_CLIENTEDGE` 后得到客户区。`GetClientRect`、客户 DC、`WM_PAINT` 及子控件位置都使用从零开始的客户坐标。

- [GDI](crates/stratum32-core/src/gdi/) 保存主客户表面、`surfaces` 次级窗口表面、兼容 DC 和位图。DIB 可以直接引用客体内存。系统色和画刷使用 COLORREF，写入显示表面时转为 RGBA。
- [Classic](crates/stratum32-core/src/classic/) 在合成帧时先通过 `cache_missing_glyphs` 经由 `set_font_renderer`（浏览器端为 [font.js](crates/stratum32-wasm/src/font.js)）缓存非内置字形，再按桌面、主窗口、Z 序次级窗口、展开的 `ComboBox` 下拉列表与对话框顺序合成。控件覆盖 BUTTON、STATIC、单行 EDIT、SCROLLBAR、LISTBOX、COMBOBOX、`msctls_progress32` 与 `msctls_trackbar32`。
- [输入](crates/stratum32-core/src/classic/input.rs) 通过 `post_pointer` 先按逆 Z 序命中测试可见次级窗口（标题栏拖动、关闭按钮、下拉列表与子控件），再落回主窗口。菜单与按钮产生 `WM_COMMAND`，列表与组合框产生 `LBN_SELCHANGE`/`CBN_SELCHANGE`，滚动条产生 `WM_HSCROLL` 或 `WM_VSCROLL`。独占 DirectDraw 自绘对话框同样遵循子窗口 Z 序与鼠标捕获，消息的 `lParam` 使用客户区坐标，`MSG.pt` 保留屏幕坐标。`MessageBox` 打开时阻断底层所有顶层窗口点击。
- [WASM](crates/stratum32-wasm/src/lib.rs) 的 `take_frame` 导出像素指针、尺寸和脏区。纯客户绘制时把脏区平移到桌面，窗口或控件状态变化时合成整帧。[Canvas](web/src/display.ts) 每次重新创建 WASM 内存视图，在下一次 WASM 调用前用 `putImageData` 提交。CLI 直接读取相同的帧缓冲。

## 图形管线

- [OLE32](crates/stratum32-core/src/hle/ole32.rs) 在当前进程内管理 `CoRegisterClassObject` 的注册引用和撤销令牌。`CoCreateInstance` 先按 CLSID 与上下文匹配可用注册项，调用客体的 `QueryInterface(IID_IClassFactory)`，未匹配时再查 `InprocServer32`。两条路径共用客体 `CreateInstance` 与 `Release` 回调，不提供跨进程 COM 封送。
- **COM vtable ABI**（[dx/mod.rs](crates/stratum32-core/src/dx/mod.rs)、[dx/abi.rs](crates/stratum32-core/src/dx/abi.rs)）：在客户堆分配接口对象，首 DWORD 指向只读 vtable，槽位填入可复用 thunk。支持 `IDirectDraw7`/`IDirectDrawSurface7`/`IDirectDrawPalette`/`IDirectDrawClipper`、`IDirect3D8`/`IDirect3DDevice8`/纹理/表面/顶点与索引缓冲、`IDirectInput8A`/`IDirectInputDevice8A`（键盘与手柄空枚举）、`IDirectSound8`/`IDirectSoundBuffer8`/`IDirectSoundNotify`，共享引用计数并严格按 `接口::方法名` 报错。
- **DirectDraw 7 → 软件帧缓冲**（[dx/ddraw.rs](crates/stratum32-core/src/dx/ddraw.rs)）：支持 8/16/24/32 bpp 表面、`DDSCAPS_COMPLEX | DDSCAPS_FLIP` 后备缓冲、`Blt`/`BltFast`（填充、色键透明与缩放）、`Flip` 与 `GetDC`/`ReleaseDC` 互通，直接输出到 `graphics.front`。
- **Direct3D 8 → WebGL2**（[dx/d3d.rs](crates/stratum32-core/src/dx/d3d.rs)、[dx/resources.rs](crates/stratum32-core/src/dx/resources.rs)、[web/src/directx.ts](web/src/directx.ts)）：支持 DXT1/DXT3/DXT5 软解压、双纹理阶段（`op=7` 41 字 header + 9 字/顶点含 `uv1`）、离屏 RenderTarget FBO（`op=8`）、矩阵/UV 变换（保留 `D3DFVF_XYZRHW`）、6 字段 `D3DVIEWPORT8`（`gl.depthRange(minZ, maxZ)`）与相邻 quad 批处理。
- **Direct3D 9** 的[适配层](crates/stratum32-core/src/dx/d3d9.rs)使用独立的 32 位 COM 虚表和 IID，按 56 字节的 D3DPRESENT_PARAMETERS 和 D3D9 表面描述处理参数。将 FVF、采样状态、流偏移及带符号的 BaseVertexIndex 转入共用固定管线。绑定资源由设备持有引用，解绑、Reset 或销毁时释放。[D3D9Ex](crates/stratum32-core/src/dx/ex.rs) 与基础接口共用虚表前缀，仅 Ex 对象支持扩展 IID 和新增槽位。4× MSAA 主缓冲使用 RGB8 和 DEPTH_COMPONENT16 多采样缓冲，Present 时通过 blit 解析到无 alpha 画布。未覆盖的 HRESULT 方法返回 D3DERR_NOTAVAILABLE。[浏览器测试](web/scripts/apis.mjs)从内存构造 PE，经 IAT、虚表和 WebGL2 绘制三角形，回读前景和背景像素。

### WGL 和传统 OpenGL

[GDI 和 WGL 分派](crates/stratum32-core/src/dx/gl/mod.rs)将像素格式关联到窗口，按客体线程记录 HDC 与 HGLRC，检查当前上下文和跨线程占用。扩展查询返回已注册的客体 thunk，未支持的名字返回空指针。`SwapBuffers` 触发与 Present 相同的显示和调度路径。

- [顶点处理](crates/stratum32-core/src/dx/gl/vertex.rs)按 x86 参数宽度读取标量、向量和数组，拆分四边形，对顶点做模型视图与投影变换，将 OpenGL 剪裁空间的深度换算到共用绘制格式。命令 14 携带颜色掩码、剔除方向、点大小、裁剪矩形、雾、模板与多边形偏移状态。
- [单面光照](crates/stratum32-core/src/dx/gl/lighting.rs)在设置光源时将位置和聚光方向转至眼空间，提交顶点时用模型视图矩阵的逆转置变换法线。支持 8 盏光源、环境光、漫反射、镜面反射、发射色、距离衰减与聚光。平面着色时拆分共享顶点的图元，为每个图元选择指定顶点的颜色。
- [纹理](crates/stratum32-core/src/dx/gl/texture.rs)按解包行长与对齐处理 RGB、RGBA、BGR、BGRA 等格式，命令 15 和 16 分别更新子区域和整级图像。两组坐标、纹理矩阵和采样状态分开维护。
- [显示列表](crates/stratum32-core/src/dx/gl/lists.rs)在录制时复制顶点、矩阵和像素数据。回放按当前绑定与矩阵执行，列表引用在回放时解析。每个上下文最多保存 16 MiB 列表数据，嵌套深度最多 32 层，单次调用另有工作量上限。

### DX9 顶点、资源和着色器

[顶点声明](crates/stratum32-core/src/dx/declaration.rs)保留原始元素供 GetDeclaration 读取。固定管线与 UP 绘制使用流 0。可编程管线按 DCL 语义和索引匹配声明，支持 0–15 号顶点流，每个流独立检查偏移、步幅和缓冲区容量。绘制前按最短流限制索引，并将半精度、归一化整数、打包颜色等展开为 float4。命令 17 携带每顶点的属性槽数，固定管线继续用命令 7。

[纹理资源](crates/stratum32-core/src/dx/resources.rs)按 mip 级别连续分配。立方体每级含六个面，体积纹理每级的宽、高、深分别减半至 1。表面和体积视图保留所有者，按所有者、级别与面共享锁。二维和立方体纹理支持 DXT1/3/5 解码。命令 4、13 上传二维各级，20 上传立方体或体积数据。立方体边长上限 2048，体积纹理各维上限 256。

[着色器对象](crates/stratum32-core/src/dx/shader.rs)保存原始字节码供 GetFunction 使用。[翻译器](crates/stratum32-core/src/dx/shader/translate.rs)只向固定 GLSL ES 模板写入经过检查的操作和数字，跳过注释。每个程序限制在 8192 个 DWORD、768 条输入指令和 192 KiB 生成源码内。子程序最多内联 4 层，展开后最多 2048 条指令。每次着色器调用最多执行 4096 次循环迭代，达到上限时退出循环。无法翻译的程序在创建时返回 D3DERR_INVALIDCALL。

- 命令 10、11、12 分别绑定着色器、修改常量和重置状态。VS 和 PS 分别有 256 和 224 个 float4 常量，另各有 16 个 int4 和 16 个 BOOL。WebGL2 使用两个 std140 常量块，按两阶段代码和采样类型缓存最多 32 个程序组合。
- 命令 18 传递额外采样器。PS 使用槽 0–15，VS 的 D3D9 编号 257–260 映射到槽 16–19。SM2/3 按声明核对纹理维度。[PS 1.x](crates/stratum32-core/src/dx/shader/translate/legacy.rs)从绑定推导维度，并行指令完成两边求值后再写回。命令 21 和 22 分别传递凹凸映射状态和隐式采样器维度。
- 命令 19 绑定至多四个同尺寸的单采样颜色目标，纹理目标限二维第 0 级。绑定前先上传脏数据，拒绝在同一次绘制中读写同一个纹理。纹理首行对应 FBO 的 y=0。若后缓冲区与其他目标同时绑定，先暂存后缓冲区颜色，在切换或显示时翻转复制回画布。

### 同步读回和验证

[网页显示层](web/src/display.ts)向 [WASM](crates/stratum32-wasm/src/lib.rs) 注册同步读回接口。`glReadPixels`、`glCopyTexImage2D`、`glCopyTexSubImage2D` 和 `GetRenderTargetData` 会先提交尚未显示的绘制命令，读取指定区域，再由 Rust 检查返回长度并按客体格式写回。OpenGL 从下向上排列像素，D3D9 按顶行优先写入同尺寸同格式的系统内存表面。宿主回调不重入运行中的虚拟机。

[浏览器测试](web/scripts/apis.mjs)从内存构造 PE32，经导入表、COM 虚表和 WebGL2 绘制，并检查画布及客体读回值。测试覆盖已列出的具体路径，未做全指令一致性认证，也未验证 Half-Life 系列。

## 流式音频、SEH 和系统接口

- **DirectSound + MMIO 流式 BGM**（[dx/sound.rs](crates/stratum32-core/src/dx/sound.rs)、[hle/winmm.rs](crates/stratum32-core/src/hle/winmm.rs)、[web/src/game.ts](web/src/game.ts)）：`winmm.dll` 从 VFS 直接提供 128 KiB 客体 `MMIO_ALLOCBUF` 窗口并支持按需延迟读取，同时为缺失的手柄和波形设备返回无设备状态；`IDirectSoundNotify` 按 `audio_us` 真实音频游标触发播放偏移事件及 `DSBPN_OFFSETSTOP`，唤醒工作线程续填缓冲。`Unlock` 在播放中的流式缓冲上发送增量 PCM 补丁（`op=2`），`SetVolume`/`SetPan` 实时更新增益与声像。浏览器端对一次性音效使用 `AudioBufferSourceNode`，对流式 BGM 使用内联 `AudioWorkletNode`（6 秒立体声环形缓冲 + 线性插值重采样）。
- **WinMM MIDI 输出** 通过[虚拟端口](crates/stratum32-core/src/hle/winmm/midi.rs)排队短消息、重置和双声道音量。浏览器的[合成器](web/src/midi.ts)响应 16 通道、32 复音、音符开关、力度、通道及复音压力、弯音、延音、音量、表情、声像和程序切换。支持无回调、窗口消息和 stdcall 函数回调。长消息只识别 GM 系统重置类 SysEx，其他消息返回不支持。无外部音色库或硬件端口，CLI 默认无设备。
- **SEH 与硬件异常**（[bridge/seh.rs](crates/stratum32-core/src/bridge/seh.rs)）：支持按当前线程 `FS:[0]` 异常链派发 `RaiseException` 以及 `#DE`（除零/商溢出）和访问违例（AV）硬件异常（无处理器时保持显式报错），并应用客体修改后的 `CONTEXT`。
- **WinINet** 由[兼容层](crates/stratum32-core/src/hle/wininet.rs)维护每进程会话、连接、请求和读取游标。同步操作挂起时保留原 thunk、ESP 和活动进程。收到传输结果后重试同一调用，HTTP 错误状态仍可读取响应体，传输错误写入线程的 LastError。[浏览器](web/src/internet.ts)默认离线。单站模式逐次检查 HTTPS 源，只允许无自定义头和请求体的 GET，拒绝重定向。用户手动开启完全访问后，当前程序和子进程可以访问任意 HTTP(S) 站点，包括本机和局域网，允许常用请求方法、受限请求头、二进制上传和重定向。两种模式都遵循浏览器跨域限制，不携带 Cookie、Authorization 或 referrer。请求超时 15 秒，单次上传上限 8 MiB，每进程最多 64 个句柄、8 MiB 已缓冲响应体。撤销时中止在途传输，已发送的数据无法收回。重置、换程序或增加挂载均清除授权。CLI 的 WinINet 仍离线。
- **[原生 WinSock](crates/stratum32-core/src/hle/wsock/native.rs)** 按进程维护分协议的 IPv4 对端列表。受限模式的 connect 和 sendto 逐次核对 IP 和端口，UDP 由操作系统筛选响应来源。显式启用 `--network-full` 才开放系统 DNS、UDP bind、多对端收发和广播选项。`gethostbyname` 的 hostent 存放在线程专用客体缓冲区。UDP 及已连接 TCP 支持 FIONBIO。TCP_NODELAY 和 SO_BROADCAST 可在连接或绑定前配置。MSG_PEEK 通过宿主套接字查看数据，不消耗接收队列。接收前校验完整输出缓冲区，不跨调用保留客体指针。权限切换或最终 WSACleanup 关闭进程所有套接字。WSAGetLastError 与 GetLastError 共用线程的 TEB 字段。
- **INI 配置** 的[兼容层](crates/stratum32-core/src/hle/win2k/profile.rs)将 Profile 系列指向虚拟 `C:\WINDOWS\win.ini`，PrivateProfile 系列使用调用者指定的虚拟路径。A/W 接口共用解析、大小写无关的 ASCII 键匹配和 VFS 写入层。文件有 UTF-16LE BOM 时保留原编码，其他文件按 CP932 处理。部分缓冲区读取和整节枚举分别保留一个、两个终止符。已登记但未挂载的文件先交由宿主加载，再用原参数重试读写。
- **延迟 VFS 与存档** 由[虚拟文件系统](crates/stratum32-core/src/vfs.rs)保存规范路径、原始文件名和宿主提供的 64 位长度。目录查询只遍历匹配的有序键范围，合并显式和隐式子目录。GetFileAttributesEx 与 FindFirstFileEx 可直接读取长度，实际文件内容优先于挂载信息。SetFilePointerEx 接收两个 DWORD 组成的有符号位移，超出当前 32 位文件偏移范围时失败并保留原位置。[浏览器](web/src/game.ts)预加载选中的 EXE 和同目录 DLL。打开延迟文件或加载尚未读取的 DLL 时挂起当前调用，请求文件后重试。小型配置与存档文件（`.cfg`、`.ini`、`.sav`、`.save`、`.dat`，≤ 256 KiB）按目录名通过 localStorage 持久化。
- **[DLL 加载](crates/stratum32-core/src/loader.rs)** 保留显式相对路径中的目录，在当前目录下解析。无目录的名称依次查找 EXE 目录、当前目录、系统目录和根目录。首个匹配项为延迟挂载文件时优先等它就绪。静态导入生成的 thunk 与真实模块分开处理，加载后 GetModuleHandle 优先返回客体模块基址。
- **多进程派生与共享 IPC**（[lib.rs](crates/stratum32-core/src/lib.rs)、[stratum32-wasm](crates/stratum32-wasm/src/lib.rs)）：`CreateProcessA/W` 设置 `pending_spawn` 后立即中断 `run_slice`，由宿主（CLI 或 WASM）加载子 EXE 并调用 `spawn_pending()` 创建共享 `Ipc` 与 VFS 的子进程；`WaitForSingleObject` 等待子进程句柄时交还宿主调度。

## 后续扩展

D3D9 实例化、自动生成 mip 链、更多输入语义与格式、OpenGL 双面光照及多窗口后缓冲、硬件 MIDI、DirectShow、异步 WinSock 及 WASM 热点块的间接跳转优化。
