# Stratum32

用 Rust 编写的浏览器端 Win32 用户态模拟器。原生 CLI 和 WebAssembly 共用 PE32 加载器、x86 解释器、多进程协作调度器及 Win32 HLE。客户程序只在模拟内存中执行，运行时无需 Windows 内核、Linux 或 Wine。

仓库内置两个由 C 源码交叉编译的 PE32 示例程序，在浏览器与 CLI 中执行同一份机器码。架构设计参见 [ARCHITECTURE.md](ARCHITECTURE.md)。

| 示例 | 源码 | 说明 |
| --- | --- | --- |
| [Controls Showcase](web/public/controls.exe) | [controls.c](fixtures/controls.c) | 默认启动。覆盖编辑框、密码框、复选/单选按钮、滚动条、菜单、A/W `MessageBox` 与窗口最小化/最大化/还原 |
| [Hello](web/public/hello.exe) | [hello.c](fixtures/hello.c) | 最小控制台程序，验证 `GetStdHandle`、`WriteFile` 与 `ExitProcess(0)` |

## 目录结构

```text
Stratum32/
├── Cargo.toml                  # Rust 工作空间配置
├── ARCHITECTURE.md             # 架构、内存布局与子系统说明
├── LICENSE                     # MIT 许可证
├── crates/
│   ├── stratum32-core/         # 核心库：PE32、CPU/BlockInterpreter、进程/线程/IPC、VFS、GDI/Classic、DirectX 7/8/9、Win32 HLE
│   ├── stratum32-cli/          # 原生命令行运行器、导入表扫描器与 --gui-test 回归入口
│   └── stratum32-wasm/         # WebAssembly 绑定（多进程调度、帧缓冲、音频与字体回退桥接）
├── fixtures/                   # 示例与测试程序 C 源码及构建脚本（controls.c、hello.c、readfile.c、build.ps1）
└── web/                        # Vite + TypeScript 前端
    ├── public/                 # 静态资源与内置示例（controls.exe、hello.exe、mark.svg）
    ├── scripts/                # WASM 构建与 Playwright 冒烟/可选回归脚本
    └── src/                    # 界面、只读 C:\ 文件管理器、Canvas/WebGL2 显示与 Web Audio 流式混音
```

## 原生运行

在仓库根目录执行（已验证 Rust 1.91.1）：

```sh
cargo test --locked --workspace
cargo run -- web/public/hello.exe
cargo run -- --trace --regs web/public/hello.exe
cargo run -- --gui-test --regs web/public/controls.exe
```

`hello.exe` 输出 `Hello from Stratum32!`（CRLF），执行 25 步后以 `ExitProcess(0)` 退出（最终 `EIP=00401038`）。API Trace 与寄存器写入 stderr，CLI 将客户退出码传回宿主。

挂载外部资源或运行本地程序目录：

```sh
cargo run -- --trace --regs --limit 2000000 --mount "C:\game\data.bin=./data.bin" app.exe arg1
cargo run --release -- --game-dir --limit 50000000 --dump-frame out.ppm /path/to/app.exe
```

原生 WinSock 默认离线。确实需要联网时，可以给当前进程单独授权一个或多个 IPv4 对端。例如本机服务监听 8080 端口时，可以运行以下命令。

```sh
cargo run -- --allow-tcp 127.0.0.1:8080 client.exe
cargo run -- --allow-udp 127.0.0.1:8080 client.exe
# 仅用于可信程序。允许访问外网、局域网和本机服务
cargo run --release -- --game-dir --memory-mib 1024 --network-full /path/to/client.exe
```

TCP 和 UDP 分别授权，每个参数都能重复使用。只想连接固定服务器时，优先使用这些参数。加上 `--network-full` 会放开当前进程的 IPv4 目标限制，允许系统 DNS 解析、TCP 出站连接、UDP 绑定端口和多对端收发。程序可以向外发送挂载数据，绑定 UDP 端口后也可以接收其他主机的数据。每个进程最多 32 个套接字，阻塞连接和收发超时为 3 秒。支持 UDP 和已连接 TCP 的 `FIONBIO`。暂不支持 TCP 监听、非阻塞连接或通用 `select`。网页联网使用单独的 WinINet 授权。

常用参数：

- `--mount guest=local`：可重复指定，仅将指定文件读入内存 VFS，运行时改写不落盘。
- `--game-dir` 将目标程序所在目录延迟挂载到 `C:\game\`，默认分配 512 MiB 客体内存。单文件默认 64 MiB。
- `--memory-mib N` 可以覆盖默认容量，接受 64 到 1024 之间的整数。该容量包含 PE 映像、栈、堆和虚拟分配区。单次 `VirtualAlloc` 还受虚拟分配区的连续空闲空间限制。
- `--imports [--json]`：静态扫描 PE32 导入表与 HLE 覆盖率。
- `--dump-frame PATH.ppm`：导出当前帧缓冲为 PPM 图像。
- `--gui-test`：针对内置 GUI 示例注入空格、点击与 `WM_CLOSE` 并校验像素变化与退出。
- `--break HEX` / `--trace-from N` / `--trace-all` / `--profile` / `--frames N` / `--close-at N` / `--key frame:vk:scan:duration`。

## 在浏览器中运行

已验证 Node.js 24、npm 11 和 wasm-pack 0.15.2。新环境准备工具链：

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
cargo check --workspace --target wasm32-unknown-unknown
```

启动开发服务：

```sh
cd web
npm ci
npm run dev
```

打开 Vite 输出的本地地址即可运行 Controls Showcase（追加 `?demo=hello` 可停在控制台示例入口）。

- **Open files** / 拖入文件：加载单个 `.exe` 及附加资源到 `C:\` 根目录。
- **Open folder** / 拖入目录：按需延迟只读挂载整个目录到 `C:\`。根目录仅含一个 `.exe` 时自动运行；含多个 `.exe` 时打开只读文件管理器供选择。
- **Files**：打开只读 `C:\` 文件管理器，支持目录浏览、文本/图片/音频/十六进制预览及直接运行其中任意 `.exe`。
- **分辨率切换器**：`Auto` 保留紧凑窗口。9 档固定分辨率从 640×480 到 1920×1080，切换时更新客体桌面、显示模式和全屏缓冲区。窗口化 D3D8/9 程序仍可指定自己的后备缓冲尺寸。
- **启动设置** 点击文件名，在 **Guest memory** 选择 Auto 或 64 MiB 到 1 GiB 的固定容量。在 **Launch arguments** 填启动参数，点 **Reset** 重新创建进程。Auto 按单文件 64 MiB、目录 512 MiB 分配。子进程使用相同容量，浏览器还需要为文件、图形和运行时留出空间。
- **联网** 默认离线。点击文件名，可输入单个 HTTPS 源（例如 `https://registry.npmjs.org`）并按回车，仅允许该站点的 GET。也可勾选 **Full network access**，允许当前程序和子进程向任意 HTTP(S) 地址发请求、上传数据和跟随重定向，包括局域网和本机地址。网页仍受 CORS、混合内容、端口和本地网络策略约束，无法直接使用 TCP/UDP 套接字。
- **撤销授权** 清空站点或取消勾选即可断网。重置、切换程序和新增挂载也会清除授权。程序可能把挂载数据写进 URL 或请求体，请只给可信程序授权。
- **实验性 WASM JIT** 顶栏的 **JIT** 开关可在运行中切换后端，保留程序进度。首次默认关闭，使用 `BlockInterpreter`。浏览器会记住手动选择。打开链接时，`?jit=1` 或 `?jit=0` 优先于已保存的设置。热点循环支持嵌套回边、跨块调用与返回、受检间接跳转和常用 x87 浮点指令。悬停在步数上可查看前台进程本次开启 JIT 后由编译代码执行的指令数。稀疏访问每页先暂存 64 字节，密集访问可升级为 512 字节或整页，连续扫描会预取受检窗口。频繁切换页面时可以按需装页。前向 REP MOVS 可在受检范围内批量复制，普通跨页操作数和写代码页仍经解释器检查。
- **控制与调试**：**Run** (`F5`)、**Pause** (`F6`)、**Step** (`F10`)、**Reset** (`Shift+F5`)、**API Trace** 开关、**HEX/DEC** 寄存器进制切换、全屏切换。挂载目录时自动关闭 `API Trace` 以提高吞吐，并将不超过 256 KiB 的 `.cfg`/`.ini`/`.sav`/`.save`/`.dat` 运行时修改按目录名存入 `localStorage`。

`npm run dev` 和 `npm run build` 都会先运行 `npm run wasm`，将绑定与 WASM 输出到 git 忽略的 `web/src/pkg/`。`web/scripts/wasm.mjs` 会优先使用项目内 `.tools/bin` 与 `.tools/node_modules/wasm-pack/binary`，再回退到 `PATH`。

### 测试带资源目录的 32 位程序

1. 先点当前文件名，取消 **Run after opening a folder EXE**。使用 **Open folder** 选择包含 EXE、DLL 和资源子目录的完整目录。
2. 多个 EXE 时从 **Files** 选目标程序。确认容量，按需填写参数。例如测试原版 Half-Life 的 OpenGL 路径时，可选 `hl.exe` 并填写 `-game valve -gl -windowed`。点 **Reset** 应用。
3. 需要联网时，在重置后选择授权，再点 **Run**。出现故障时先保留日志中的首个未实现 API、模块名和 EIP。可用 CLI 的 `--imports` 查看静态导入，运行时动态加载的库需要另外检查。

《红色警戒 2》共和国之辉 1.0 可直接用 **Open folder** 选中含 `Ra2.exe`、`Game.exe` 和 `Ra2.mix` 的解压目录，在 **Files** 中启动 `Ra2.exe`，让它创建游戏进程。单机遭遇战不需要联网。网页上的分辨率控制初始桌面，游戏进入 DirectDraw 独占模式后以游戏设置为准。例如从 1920×1080 桌面切换到 1024×768 时，800×600 的启动图应居中显示。

启动时游戏会扫描自定义地图。如果停留在“载入中”但指令数还在增长，可以先等它完成。如果状态已变为 `Fault`，请保留 Console 中第一条错误，等待无法恢复执行。网页的 `redraws/s` 表示画布更新次数，`s since redraw` 表示距上次更新的秒数。在含 `war of world.mpr` 的版本中，如果不玩这张自定义地图，可以临时把它移到挂载目录之外再打开目录。游戏和模拟器都不需要改动。若持续显示 `Waiting for input`，检查是否弹出了错误对话框。命令行排查大目录时请显式增大 `--limit`，默认 20 亿步可能在主菜单出现前用完。

图形兼容性测试需要启用 WebGL2。当前使用独立 PE32 程序验证了下表中的部分绘制路径，尚未在 Half-Life 系列游戏中验证启动、关卡渲染或帧率。网页端仍不提供原生 WinSock 联机。

## 构建与测试

```sh
# Rust 检查与测试
cargo fmt --all -- --check
cargo test --locked --workspace
cargo build --locked -p stratum32-cli
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo check --locked --workspace --target wasm32-unknown-unknown

# Web 构建与 Playwright 冒烟测试（使用 Edge 时设置 BROWSER_CHANNEL=msedge）
cd web
npm run build
npm run test:jit
# 可选，繁体中文版 RA2 1.0，游戏设置 1024×768，桌面默认 1920×1080
# 检查启动图、存档列表、选图、遭遇战和战场，可用 STRATUM32_RESOLUTION 指定初始桌面
GAME_DIR="/path/to/ra2" npm run test:ra2
GAME_DIR="/path/to/ra2" STRATUM32_JIT=1 npm run test:ra2
# 固定输入，从启动跑到战场共约 92 亿步，每 2 亿步核对步数和寄存器
GAME_DIR="/path/to/ra2" ROUNDS=2 npm run bench:ra2
# 只验证主菜单，便于比较不同地图目录的启动时间与指令数
GAME_DIR="/path/to/ra2" npm run test:ra2 -- --menu-only
# PE32 经 WGL、OpenGL 和 DX9 真实调用 WebGL2，检查画布和客体读回的像素
npm run test:apis
# 可选，目录启动、惰性元数据查询、512 MiB 和 1 GiB 的实际分配及末端读写
npm run test:apis -- --large-memory
# 本机回环测试，运行上面编译的 CLI，并分别验证允许访问和默认拒绝
npm run test:winsock
# 可选，真实访问 npm 公共注册表，逐字节比较 PE 读到的 JSON
npm run test:apis:live
npm run bench:jit
# 可选，使用解压后的官方 0.13 体验版。可加 BASELINE_PKG 指向旧版生成的 web/src/pkg
GAME_DIR="/path/to/th06-trial" ROUNDS=3 npm run bench:th06
# 脱离页面的对比默认沿用历史基线 128 MiB。也可以测当前目录默认值
GAME_DIR="/path/to/th06-trial" MEMORY_MIB=512 ROUNDS=3 npm run bench:th06
# 完整页面，包括 WebGL2 与浏览器调度，可选 BASELINE_DIST 指向旧版 web/dist
GAME_DIR="/path/to/th06-trial" ROUNDS=2 npm run bench:th06:fps
npm run bench:pe
npm test
STRATUM32_JIT=1 npm test
npm run preview
```

[JIT 验证脚本](web/scripts/jit.mjs) 直接加载上一步构建的绑定。差分测试比较寄存器、EIP、EFLAGS、步数、内存回读及异常状态。微基准先预热 10 万条指令，再报告 7 轮各 100 万条指令的耗时中位数。4 KiB 步长测试覆盖原有 64 KiB 工作集、512 KiB 工作集和读写不同页的循环，并检查实际编译执行的访存数量，避免把长期解释回退计为优化成功。

### Win32 程序对比

[程序基准](web/scripts/bench-pe.mjs) 默认运行仓库里的原版 `controls.exe`，启动窗口、点击 Reset 512 次后关闭。还可以用匹配版本的 Win32 命令行 `FASM.EXE` 和源码目录，让汇编器在模拟器内重新构建自身。脚本只在 Stratum32 内执行 PE，不下载或分发第三方二进制文件。

本次使用 [flat assembler 1.73.35 源码](https://github.com/tgrysztar/fasm/tree/225ce90e81e69877ab42505f7713e3d3fd531d42)。在上游 `SOURCE/WIN32` 目录中用同版本宿主汇编器运行 `fasm FASM.ASM FASM.EXE`，再从本仓库的 `web` 目录运行以下命令。大小写敏感的文件系统需为源码中引用的 `.INC` 文件提供小写文件名或软链接。

```sh
npm run bench:pe -- /path/to/SOURCE/WIN32/FASM.EXE /path/to/SOURCE
```

每次新建虚拟机，以 16,384 条为一个执行片。两后端先各预热一次，再交替顺序各测 5 次并输出原始耗时和中位数。墙钟计时包含客体运行、动态编译与模拟 API，排除加载 PE、挂载文件、结果校验和浏览器呈现。脚本校验退出码、寄存器、步数与控制台输出，两个后端生成的 PE 必须逐字节一致。仅与宿主构建比较时忽略时间戳和 PE 校验和。FASM 自己打印的秒数来自模拟时钟。运行结果见 [JIT 基准记录](JIT_BENCHMARKS.md)。

静态部署产物位于 `web/dist/`，需通过 HTTP 提供并保证 `.wasm` 使用 `application/wasm` MIME 类型。

## 重建内置示例

运行已有示例无需交叉编译器。如需重建，安装 LLVM-MinGW 后在仓库根目录执行：

```sh
pwsh -File fixtures/build.ps1
```

仅重建 `hello.exe`：

```sh
i686-w64-mingw32-clang -Os -mno-sse -nostdlib -fno-stack-protector fixtures/hello.c -o web/public/hello.exe -Wl,-e,_start,--subsystem,console,--no-insert-timestamp,-s -lkernel32
```

`-mno-sse` 用于避免生成未覆盖的 SIMD 序列；部分单元测试依赖 `hello.exe` 的既有节布局验证重定位、TLS 与异常路径，切换链接器版本后需复核测试。文件 I/O 测试程序 [readfile.c](fixtures/readfile.c) 可配合 `--mount Data.txt=fixtures/hello.c` 运行。

## 兼容性范围

| 模块 | 当前范围 |
| --- | --- |
| PE32 | i386、页对齐节、HIGHLOW 重定位、名称与序号 IAT、导出表与前向转发、`.rsrc` 资源目录（`RT_BITMAP`、`RT_MENU`、`RT_STRING`、`RT_DIALOG` 含 `DLGTEMPLATEEX`、`RT_ACCELERATOR`）及进程附加 TLS 回调 |
| CPU | 整数运算、位/移位、控制流、串指令、平坦模式段寄存器、x87 浮点、MMX1、`CPUID`/`RDTSC` 与常用 SSE/SSE2（默认 `BlockInterpreter` 基本块微指令后端） |
| 进程与调度 | 协作式多线程（独立 256 KiB 栈/TEB/消息队列）、多进程派生（`CreateProcessA/W` + 共享 IPC）、`FS:[0]` SEH 异常链与 `#DE`/AV 硬件异常派发、确定性虚拟时钟与独立音频时钟 |
| [ntdll](crates/stratum32-core/src/hle/ntdll.rs) | i386 用户态 `Nt*` / `Zw*` 入口，支持当前进程虚拟内存、进程与线程基本信息、系统基本信息、计时和关闭句柄，另含 `Rtl*` 堆、版本和线程错误码操作 |
| [kernel32 / win2k](crates/stratum32-core/src/hle/win2k.rs) | 模块加载与释放、内存、同步文件 I/O、内存映射、INI 键值与整节读写（含延迟挂载、CP932 和带 BOM 的 UTF-16LE）、英日日期时间格式（A/W）、闰日校验、子目录与通配搜索、延迟 VFS 文件大小、`GetFileAttributesExA/W`、`FindFirstFileExA/W`、`GetFileSizeEx`、`SetFilePointerEx`（当前文件内容偏移限 32 位）、事件/线程/互斥量/`WaitFor*`、`Interlocked*`、环境与错误码 |
| [user32 / win2k_user / controls](crates/stratum32-core/src/hle/user32.rs) | 多顶层窗口与 Z 序、模态/非模态与 `WS_CHILD` 透明对话框（含 `DWL_DLGPROC`）、子控件子类化与更新矩形（`InvalidateRect`/`GetUpdateRect`/`ValidateRect`/`BeginPaint`/`UpdateWindow`）、`WM_ACTIVATEAPP`/`WM_ACTIVATE`/`WM_DRAWITEM`、菜单、定时器、剪贴板、常见标准与通用控件 |
| [gdi32](crates/stratum32-core/src/hle/gdi32.rs) | 软件 DC（主窗口与次级表面）、画笔/画刷/调色板、文本（含宿主 Canvas 字体回退）、矩形/椭圆/线条、兼容位图、1–32 位 DIB、`BitBlt`/`StretchBlt`/`PatBlt` 常用光栅操作 |
| [comctl32 / comdlg32 / shell32 / ole32 / oleaut32 / version / shlwapi / imm32](crates/stratum32-core/src/hle/mod.rs) | 常用通用控件初始化、文件/颜色对话框、Shell 辅助函数、进程内 COM 类工厂注册与激活、版本查询、盘符、UNC、路径合并与规范化、文件扩展名和命令行参数（ANSI 按 CP932、宽字符按 UTF-16 计算地址）与 IME 兼容存根 |
| [msvcrt](crates/stratum32-core/src/hle/msvcrt.rs) | Win2000 常用 `cdecl` CRT 子集：堆分配、`mem*`/`str*`/`wcs*`/`is*`/`to*`、变参 `printf`/`scanf`、stdio `FILE*`、数学、`rand`/`srand`、启动与退出回调 |
| [winmm / advapi32](crates/stratum32-core/src/hle/winmm.rs) | `timeGetTime`、`mmio*`（128 KiB 客体缓冲 + 延迟加载）、浏览器 WinMM MIDI 输出（基础波形、16 通道、32 复音、无外置音色库），手柄与 waveOut 无设备回退、进程私有注册表 |
| [WinSock](crates/stratum32-core/src/hle/wsock.rs) | IPv4 地址转换、字节序、线程错误码、启动引用计数。原生端支持按对端授权或显式完全访问、`gethostbyname`、TCP 客户端、UDP、`MSG_PEEK`、`FIONBIO` 和常用套接字选项。网页端保留离线行为 |
| DirectX 7/8/9 ([dx](crates/stratum32-core/src/dx/mod.rs)) | `ddraw.dll`（DirectDraw 7 主/后备表面、调色板、裁剪器、脏矩形局部刷新、RGB565 快路径、`Blt`/`BltFast`、`Flip`、`GetDC`/`ReleaseDC`）、`d3d8.dll`（固定管线、双纹理、DXT1/3/5 解压、RenderTarget FBO → WebGL2）、`dinput8.dll`（键盘与手柄空枚举）、`dsound.dll`（含 `IDirectSoundNotify` 与 `AudioWorklet` 流式 PCM） |
| [WGL 和 OpenGL](crates/stratum32-core/src/dx/gl/mod.rs) | GDI 像素格式、按线程绑定上下文、扩展查询、交换缓冲区。支持传统即时模式、客户端数组、索引绘制、显示列表、矩阵栈、双纹理、单面顶点光照、雾、平面与平滑着色、裁剪矩形、深度、模板与混合，以及颜色读回和纹理复制。GLU 支持 `gluPerspective`、`gluLookAt`、`gluOrtho2D`。 |
| [Direct3D 9 / 9Ex](crates/stratum32-core/src/dx/d3d9.rs) | 模式枚举、窗口与全屏、设备创建与重置、FVF、顶点和索引缓冲、UP 绘制、Present/PresentEx。支持 2D、立方体及体积纹理的 mip 链、逐级锁定和上传。可同时写 4 个同尺寸的单采样颜色目标，支持 `GetRenderTargetData`。主缓冲区可单独启用 4× MSAA。 |
| [DX9 着色器](crates/stratum32-core/src/dx/shader/translate.rs) | 将 VS 1.1、PS 1.1–1.4、VS/PS 2.x 和 3.0 的常用字节码翻译成 GLSL ES。支持最多 16 路顶点流、地址寄存器、浮点/整数/布尔常量、条件、循环、子程序、谓词、矩阵、导数、纹理采样、深度与多颜色输出。16 个像素采样器和 4 个顶点采样器独立绑定。 |
| [WinINet](crates/stratum32-core/src/hle/wininet.rs) | 网页支持 `InternetOpenUrlA/W` 和 `InternetConnect` → `HttpOpenRequest` → `HttpSendRequest`，可查询状态码、类型和长度，分段读取或定位。完全访问可用 GET、HEAD、POST、PUT、PATCH、DELETE、OPTIONS 及受限自定义请求头。单次上传及每进程缓存响应体上限各 8 MiB，超时 15 秒，不带浏览器凭据。 |
| 边界 | 暂未实现硬件 MIDI/CD 音轨合成、物理手柄与未注册 DLL（如 DirectShow） |

### 图形兼容性边界

- OpenGL 侧面向使用固定管线的旧程序。尚缺双面光照、现代 OpenGL 的可编程接口和多窗口独立后缓冲。图形命令由网页的 WebGL2 执行。
- DX9 接收已编译的着色器令牌，没有提供 HLSL 源码编译器。设备能力会向网页客体报告 VS/PS 3.0，仍有寄存器组合、精度、插值和资源格式未覆盖。暂不支持实例化、自动生成 mip、共享资源或在多采样后缓冲上附加其他颜色目标。
- [浏览器回归](web/scripts/apis.mjs)会检查 OpenGL 显示列表、光照、模板和像素读回、多个着色器版本、分支与循环、纹理面与切片、离屏回采方向及多重采样。具体实现限制见[架构说明](ARCHITECTURE.md#图形管线)。

未知指令会报告 EIP 和指令字节，未知导入在调用时报告 EIP 与 `DLL!函数名`。请仅运行可信的自编译或本地自有程序。许可证采用 [MIT](LICENSE)。
