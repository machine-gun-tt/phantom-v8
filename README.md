# phantom-v8

基于 Rust + V8 (`rusty_v8`) 构建的高性能、内存安全、支持 Python (`PyO3`) 异步绑定的原生 Web 运行时引擎。

## 项目简介

`phantom-v8` 旨在提供一个轻量级、高并发、可精确控制浏览器指纹与执行环境的 JS/Web 运行时。它不依赖完整的 Chromium 进程，而是直接在 Rust 工作线程中调度多槽本地 `OwnedIsolate`，结合流式 HTML/DOM 解析、确定性数学/Canvas 管线与可插拔网络传输层，适用于自动化测试、脚本沙箱执行、Web 环境仿真与高并发协议分析。

## 核心特性

- **原生 V8 多槽并发调度**
  - 每工作线程多槽 `OwnedIsolate` 池化复用，支持按 OS 预烘焙 Snapshot 缓存与 `EmbedderData` `O(1)` 动态 Profile（UA、时区、平台等）切换。
  - 仅在异步 Promise 退尽 V8 C++ 调用栈后切槽；同步阻塞 I/O 通过 `IoSuspendGuard` 与信号量受控挂起。
- **全口径内存安全与防崩溃保护**
  - `BoundedArrayBufferAllocator`：64MB 堆外内存硬顶，超限直接抛出 `RangeError`。
  - `near_heap_limit_callback`：托管堆触顶时提供 `+32MB` 一次性退栈逃生舱并安全重建 Isolate，防止 V8 GC `abort()` 宿主进程。
  - `Watchdog` 超时强杀（精确扣除同步 I/O 耗时），死循环脚本不伤同线程邻槽。
- **WebIDL 合规与原生 DOM / Web API**
  - 原生实现 `Window -> WindowProperties -> EventTarget` 原型链、原型级 Accessor、`Illegal constructor` / `Illegal invocation` 校验，零外层 JS Polyfill。
  - 基于 `SlotMap<NodeKey, DomNode>` + `html5ever` 的流式 HTML 解析，支持 `<script>` 暂停与 `document.write`。
  - 内置 `DeterministicCanvas`、`SubtleCrypto`（`ring` + 纯 Rust `RustCrypto`）、`SessionClock`（Virtual / Wall 模式）与 5MB `StorageArea`。
- **可插拔网络传输层 (`phantom-net`)**
  - 通过 `Transport` Trait 解耦，内置 `CassetteTransport`（离线回放/录制）与纯 Rust `RustlsTransport`（`reqwest` + `rustls` + `CancellationToken`），支持完整 `CookieJar` 域/路径匹配。
- **Python 异步绑定 (`phantom-py`)**
  - 基于 `PyO3` + `pyo3-async-runtimes`，支持与 Python `asyncio` 无缝集成。

## Workspace 结构

- `crates/mathk-sys`：确定性数学库 C/Rust FFI 封装（严格浮点模式）
- `crates/phantom-core`：V8 运行时核心、Profile 引擎、WebIDL、DOM、Canvas、Crypto、Clock 与 Storage
- `crates/phantom-net`：`Transport` 抽象、`CassetteTransport`、`RustlsTransport` 与 `CookieJar`
- `crates/phantom-py`：Python 原生扩展模块（`maturin` 构建）

## 环境要求

- **Rust**：1.80+（Windows 需使用 `x86_64-pc-windows-msvc` 工具链与 MSVC C++ Build Tools）
- **Python**（可选，仅构建 `phantom-py` 时需要）：Python 3.10+ 与 `maturin`

## 快速开始

### 1. 编译与测试（Rust Workspace）

```bash
git clone https://github.com/machine-gun-tt/phantom-v8.git
cd phantom-v8

# 代码检查
cargo clippy --workspace --all-targets -- -D warnings

# 运行全部单元测试与集成测试
cargo test --workspace
```

### 2. 构建 Python 扩展（可选）

```bash
cd crates/phantom-py
maturin develop --release
```

### 3. 基本使用（Rust）

```rust
use phantom_core::profile::DeviceProfile;
use phantom_core::runtime::pool::RuntimePool;

// 初始化运行时池并执行脚本
let pool = RuntimePool::new(Default::default())?;
let profile = DeviceProfile::default();
let result = pool.eval_with_profile(&profile, "1 + 1")?;
```

## 隔离字体库配置 (`assets/fonts/`)

为保证 Windows 与 Linux 渲染逐字节一致，`FontRegistry` 严格禁用宿主机系统字体加载（永不调用 `load_system_fonts()`），仅从仓库下的 OS 隔离目录读取字体文件：

- `assets/fonts/win11/`
- `assets/fonts/win10/`
- `assets/fonts/macos/`

出于字体版权合规要求，本仓库不随代码分发字体二进制文件（`.gitignore` 已自动忽略 `assets/fonts/**/*.{ttf,otf,ttc}`）。部署或本地开发时，请按需将本机或已获授权的 `.ttf` / `.otf` 字体文件（例如 Windows 下的 `arial.ttf`、`segoeui.ttf`、`times.ttf`、`cour.ttf`、`consola.ttf`）拷贝至对应 OS 目录即可，引擎会自动加载。

## 开源协议

MIT / Apache-2.0
