# phantom-v8 会话交接文档

> **交接时间**: 2026-12-28  
> **工作目录**: `d:\Program Files\Antigravitywork\phantom-v8`  
> **规范基准**: `DEVELOPMENT_SPEC.md` (v4.1 极简微内核终审版)  
> **目标仓库**: `https://github.com/machine-gun-tt`

---

## 1. 当前总体进度

项目已从零搭建 Cargo Workspace（3 个核心 crate：`mathk-sys`、`phantom-core`、`phantom-py`），并完成了 M0~M4 的主体代码骨架与大部分模块实现，当前处于 **Step 5（网络层加固、V8 API 接线与真 PNG Canvas）收尾排错** 阶段，紧接 **Step 6（`phantom-py` 完整接口、全量验收与 GitHub 同步）**。

- **Git 历史**：
  - `58bfff4` `feat(m0,m1): bootstrap workspace, mathk-sys, core-v8 runtime pool, webidl & pyo3 async binding`
  - `93e1afb` `feat: complete M0-M4 phantom-v8 runtime`
  - 当前工作区有大量未提交修改/新增文件（含将原 `crates/phantom-net` 合并重整入 `crates/phantom-core/src/net/`）。
- **工具链注意事项**：
  - Windows 目标锁定 `x86_64-pc-windows-msvc`。
  - 在非登录 PowerShell 中执行 Cargo 命令时，需前置 `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"`。
  - Python 路径：`D:\Python_Box\Python310\python.exe`。

---

## 2. 现有代码结构（已落盘文件）

```text
crates/
├── mathk-sys/
│   ├── build.rs                 # MSVC (/fp:strict /O2) 与 GCC/Clang (-ffp-contract=off) 适配
│   ├── csrc/                    # glibc fdlibm (s_sin.c, branred.c, sincostab.c 等)
│   └── src/lib.rs
├── phantom-core/
│   ├── src/
│   │   ├── lib.rs, error.rs, limits.rs, profile.rs, clock.rs, mathk_bridge.rs
│   │   ├── canvas.rs            # tiny-skia + png 真 PNG Canvas
│   │   ├── crypto.rs            # ring + RustCrypto SubtleCrypto
│   │   ├── dom/                 # mod.rs, parser.rs (html5ever 流式解析), selector.rs
│   │   ├── net/                 # mod.rs, transport.rs, cookie.rs, ssrf.rs
│   │   └── runtime/
│   │       ├── mod.rs, allocator.rs, pool.rs, isolate_slot.rs, watchdog.rs
│   │       ├── snapshot.rs, trampoline.rs, webidl.rs, webidl_binder.rs
│   │       └── v8_bridges.rs, v8_dom.rs, v8_net.rs
│   └── tests/
│       ├── m2_dom_mathk_crypto.rs
│       ├── m3_net.rs
│       ├── step3_webidl_math_crypto_clock.rs
│       └── step4_dom_v8_streaming.rs
└── phantom-py/
    └── src/lib.rs
```

---

## 3. 当前阻塞：`cargo check --workspace --all-targets` 的 7 处编译错误

截至交接时，`phantom-core`（`lib` 与 `lib test`）共有 **7 处已知编译错误**（`v8 = "135.1.1"`），需在新会话第一步立即修复：

1. **`crates/phantom-core/src/runtime/v8_dom.rs:83 & 330`** (`E0593`)
   - `doc.set_accessor_with_setter(scope, k.into(), doc_get_cookie, doc_set_cookie)` 报错：`doc_set_cookie` 当前签名为 4 个参数，但 `AccessorNameSetterCallback` 需要 **5 个参数**（需补全第 5 个返回值/回调参数 `mut _rv: v8::ReturnValue<()>` 或对应 `v8 135.1.1` 签名）。
2. **`crates/phantom-core/src/runtime/v8_net.rs:23`** (`E0061`)
   - `xhr_ctor_tmpl.instance_template().set_internal_field_count(0)`：`instance_template()` 在 `v8 135` 需要传入 `scope` 参数（即 `instance_template(scope)`）。
3. **`crates/phantom-core/src/runtime/v8_net.rs:147 & 391`** (`E0599`)
   - `IoSuspendGuard::enter(Arc::clone(w))` 不存在。需查看 `crates/phantom-core/src/runtime/watchdog.rs` 中 `IoSuspendGuard` 的实际构造函数名（例如 `new`）并对齐。
4. **`crates/phantom-core/src/runtime/v8_net.rs:237`** (`E0599`)
   - `args.is_construct_call()` 在 `v8::FunctionCallbackArguments` 上不存在（`v8 135` 中通常使用 `args.is_construct_call()` 的替代方式，如判断 `args.new_target()` 是否非 `undefined` / `is_object()`）。
5. **`crates/phantom-core/src/runtime/v8_net.rs:297`** (`E0499`)
   - `this.set(scope, k.into(), v8::Boolean::new(scope, is_async).into())` 双重可变借用 `*scope`：需先把 `let val = v8::Boolean::new(scope, is_async).into();` 绑定到局部变量再传入 `this.set(scope, k.into(), val)`。
6. **`crates/phantom-core/src/runtime/webidl.rs:59`** (`E0609`)
   - `profile.limits.max_sync_xhr_concurrency` 字段在 `crates/phantom-core/src/limits.rs` 的 `SecurityLimits` 中缺失（需在 `SecurityLimits` 补齐该字段及默认值，如 `W / 2` 或合理正整数，并在 `Default` 中初始化）。

---

## 4. 下一步执行清单（按顺序推进）

1. **修复 Step 5 编译错误并跑通 `cargo check` / `cargo test`**：
   - 修复上述 `v8_dom.rs`、`v8_net.rs`、`webidl.rs`/`limits.rs` 的 7 处编译错误。
   - 运行 `cargo check --workspace --all-targets` 确认 0 error，随后运行 `cargo test -p phantom-core` 验证 `m2_dom_mathk_crypto`、`m3_net`、`step3_webidl_math_crypto_clock`、`step4_dom_v8_streaming` 全部通过。
2. **完成 Step 5 剩余加固与验证**：
   - 核对 `v8_net.rs`、`v8_dom.rs`、`v8_bridges.rs`、`canvas.rs`、`net/` 是否严格遵守红线（`catch_unwind` 包裹 `extern "C"`、无裸 `isolate.enter()`/`exit()` 跨早退、无 `unwrap()`/`expect()`、不掩盖 `OutOfMemory`/`Timeout`、同步 XHR 遵守 `IoSuspendGuard` + 并发信号量、Anti-SSRF/Cookie/压缩炸弹限制生效）。
3. **完成 Step 6（`phantom-py` 完整接口与全量验收）**：
   - 完善 `crates/phantom-py/src/lib.rs` 同步 & `asyncio` 接口，确保持有 Rust 锁或处于 V8 回调栈期间绝不调用 `Python::with_gil`。
   - 使用 `maturin` + `D:\Python_Box\Python310\python.exe` 构建并跑通 Python 端验收测试。
   - 运行 `cargo clippy --workspace --all-targets -- -D warnings` 保证零警告（`clippy::unwrap_used = "deny"`、`unsafe_op_in_unsafe_fn = "deny"`）。
   - 跑通 `DEVELOPMENT_SPEC.md` SLA 基准验证（Snapshot 恢复 `< 1ms`、Tier-0 单核 `> 500 QPS`、WebIDL 5 项合规、死循环/512MB ArrayBuffer/+32MB GC 逃生舱/时区隔离）。
4. **整理并推送至 GitHub**：
   - 清理临时文件，提交干净的 commit 并推送到 `https://github.com/machine-gun-tt` 对应仓库。
