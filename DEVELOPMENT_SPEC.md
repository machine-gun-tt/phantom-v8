# phantom-v8 工程开发落地规范与实施蓝图 (v4.1 极简微内核终审版)

> 本文档为 `phantom-v8` 独立仓库的唯一权威工程实施规范（已完成四轮架构/协议/安全/编译排雷与微内核瘦身收敛）。新开发会话必须以本文档为准绳，严格控制代码体量（全仓核心 Rust 代码预算 **4,500 ~ 5,500 行**，严禁过度抽象），按 M0 -> M4 增量编译验证推进。

---

## 1. 项目总纲与核心 SLA 红线

### 1.1 系统定位
构建一套**零 Chrome/CEF/Node 运行时依赖、分析态与生产态同核异态、Windows (`x86_64-pc-windows-msvc`) 与 Linux (`x86_64-unknown-linux-gnu`) 渲染与浮点逐字节一致、面向不可信混淆 JS/WASM 具备严密资源与网络隔离、由 Python 零门槛同步/`asyncio` 调用**的高性能原生 Rust + V8 Web 运行时引擎。

### 1.2 硬性验收指标 (SLA)
* **会话恢复延迟**：基于预烘焙分层 Snapshot 创建全新 `v8::Context` 并注入动态设备身份 **< 1.0 ms**（Tier-0 **< 0.5 ms**）。
* **并发与吞吐**：Tier-0 纯算法签名单核 **> 500 QPS**；Tier-1/2 有状态页面挑战在 8 核容器内稳定承载 **50~150 并发在途会话**。
* **全口径内存边界**：常驻池 + 150 并发在途会话总 RSS **< 1.6 GB**；单会话托管堆 + 堆外内存（`ArrayBuffer` / WASM / DOM / Canvas / Blob）合并硬上限 **192 MB**，超限优雅抛错回收，**绝不引发宿主进程 `abort()` 或 OS OOM**。
* **零泄漏与零僵尸**：超时、异常、主动取消或宿主退出时，**零孤儿线程、零僵尸进程、零滞留 Socket FD、零跨界 UAF**。
* **生产镜像体积**：Linux Docker 运行时镜像 **< 180 MB**。

---

## 2. 宿主机工具链现实与跨平台编译准则（M0 前置铁律）

经宿主机实测，开发机为 Windows（已装 Python 3.10、Git、Go、Node、`mingw64_gcc`，尚未装 `rustup` 与 MSVC C++ 工具链）。在动手写业务代码前必须遵守以下 4 条编译准则：

1. **Windows 必须锁定 `x86_64-pc-windows-msvc` 目标（严禁用 `windows-gnu`）**
   * `v8` crate (`rusty_v8`) 官方仅提供 `x86_64-pc-windows-msvc`、`x86_64-unknown-linux-gnu`、`aarch64-unknown-linux-gnu` 与 macOS 的预编译二进制静态库；若误用 `x86_64-pc-windows-gnu`，Cargo 会尝试从源码编译整套 Chromium V8 并直接失败。
   * 下载预编译 `librusty_v8` 时若 GitHub Releases 网络较慢，支持配置环境变量 `RUSTY_V8_MIRROR` 或走本机代理加速。
2. **`core-mathk` C 编译器浮点标志必须按编译器分支适配**
   * `crates/mathk-sys/build.rs` 严禁无脑硬编码 GCC 参数！必须判断 `target_env` / `compiler.is_like_msvc()`：
     * **MSVC (`cl.exe`)**：传 `/fp:strict` 与 `/O2`（并补充必要的 `<stdint.h>` 标准类型兼容宏，避免 GNU C 扩展语法报错）；
     * **GCC / Clang**：传 `-ffp-contract=off`、`-fno-fast-math`、`-O2`，严格禁止 FMA 融合乘加指令改变 IEEE-754 尾数最低位。
3. **零 CMake 阻塞的加密与网络双后端 Feature 设计**
   * **`SubtleCrypto` 零 CMake 化**：弃用在 Windows 下强依赖 `CMake + NASM + libclang` 的 `aws-lc-rs`，改用全平台零外部工具链开箱即编的 **`ring`**（提供 SHA-1/256/384/512、HMAC、PBKDF2、HKDF、AES-GCM、ECDSA P-256/P-384）搭配纯 Rust **`RustCrypto`**（`rsa`、`aes`、`cbc`、`ctr` 补齐 RSA-OAEP / PKCS1v15 / AES-CBC / AES-CTR）。
   * **`core-net` `Transport` Trait 解耦**：
     * 默认同时内置 `CassetteTransport`（断网离线磁带重放）与 `RustlsTransport`（基于纯 Rust `reqwest` + `rustls`，Windows 零 CMake/NASM 即可跑通完整 Cookie/Sec-Fetch/Accept-CH/Anti-SSRF 协议状态机测试）；
     * 通过 Cargo Feature `boring-tls`（Linux Docker 生产默认开启，Windows 装齐 `CMake + NASM + LLVM` 后亦可开启）启用 `WreqBoringTransport`（基于 `wreq` BoringSSL 精确复刻 Chrome JA3/JA4 与 HTTP/2 帧序）。
4. **渐进式编译纪律**：每完成一个 Crate 甚至一个子模块，必须立即跑通 `cargo check` 与对应单元测试，**严禁不跑编译器一次性盲写数千行跨 Crate 代码**。

---

## 3. 代码优雅度与系统安全七大铁律

### 铁律 1：跨 FFI 边界零 Panic（防止 C++ ABI 未定义行为）
* Rust `panic!` 跨越 `extern "C"` V8 回调属于 **UB（直接段错误或栈损坏）**。
* 所有 V8 `extern "C"` 静态蹦床入口最外层必须包裹 `std::panic::catch_unwind`，意外 panic 一律转为 `scope.throw_exception(...)`。Workspace 全局开启 `clippy::unwrap_used = "deny"` 与 `unsafe_op_in_unsafe_fn = "deny"`，运行路径统一走 `thiserror` 强类型 `Result<T, EngineError>`。

### 铁律 2：严格区分 V8 C++ 栈帧边界（异步退栈切槽 vs 同步 XHR 阻塞）
* 每个 V8 工作线程（`W = num_cpus * 2`）本地持有 `K = 6~8` 个常驻 `OwnedIsolate` 槽位（彻底消除 `OwnedIsolate` `!Send` 跨线程移动风险与 `v8::Locker` 争用）。
* **绝对禁忌**：当 V8 C++ 执行栈尚未退出时（即身处 `extern "C"` 原生回调内部），**严禁在同一线程切去执行其他 `OwnedIsolate` 槽位**！
  1. **异步操作（99% 场景：`fetch`、异步 `XHR`、`setTimeout`、`SubtleCrypto`、`Worker` 消息）**：原生回调登记任务并立即返回 `v8::Promise` -> **JS 调用栈正常执行到底并完全退出 V8 C++ 栈帧** -> 工作线程安全切去服务同线程其他就绪槽位 -> Tokio I/O 完成后投递事件回该线程唤醒对应槽位调 `PromiseResolver::resolve` + `perform_microtask_checkpoint()`。
  2. **同步 XHR（`xhr.open(..., false)`）**：因 V8 C++ 栈未退，当前工作线程通过 `IoSuspendGuard` 暂停该槽位的 CPU 看门狗计时，并在当前线程 `recv_timeout(net_timeout)` 同步阻塞等待 Tokio I/O 返回；同时用全局信号量限制并发处于同步 XHR 阻塞的线程数 `<= W / 2`，确保其余工作线程永远通畅不被饿死。

### 铁律 3：`SlotMap` Arena DOM + `SecondaryMap` Wrapper 同一性缓存
* **零循环引用存储**：DOM 节点统一存入连续内存 `slotmap::SlotMap<NodeKey, DomNode>`，父子兄弟关系全部存 8 字节 `Copy` 句柄 `NodeKey`，彻底杜绝 `Rc<RefCell<Node>>` 引用环泄漏与重入 `BorrowMutError`。
* **JS 对象同一性保证（`===` 与 Expando 持久化）**：每个 Realm（主 `window` 或 `iframe`）维护 `WrapperCache: slotmap::SecondaryMap<NodeKey, v8::Global<v8::Object>>`。任何 DOM 查询返回 `NodeKey` 时，必须先查 `WrapperCache`：命中则直接返回已有 `v8::Global` 对应的同一个 JS 对象实例，保证 `document.getElementById('a') === document.getElementById('a')` 为 `true` 且脚本动态挂载的 `el._customProp` 永不丢失；会话结束时随 `Session` `O(1)` 一次性整表释放。

### 铁律 4：256 字节位图 O(1) 静态蹦床 + `kNonMasking` 零污染探针
* **固定指针表**：所有 WebIDL 类构造器、方法、getter、setter 仅绑定固定的 **4 个 `extern "C"` 静态蹦床函数**，通过 `FunctionTemplate` `data` 槽携带连续整数 `ApiId(u32)`，以 `handlers.get(api_id as usize)` 数组 `O(1)` 分发，使 `SnapshotCreator` 的 `external_references` 静态数组永久固定不变。
* **0.3ns 无锁 API 触达位图**：每个 `Session` 内部仅用栈上/内联 **`touch_bits: [u64; 32]`（支持 2048 个 API，仅占 256 字节！）** 记录已调用的 `ApiId`（`touch_bits[id >> 6] |= 1 << (id & 63)`）。既用于导出 `target.manifest.json`，又支持生产态极低开销的金丝雀风控暗改漂移检测，且对已补对象描述符产生 **0% 副作用**。
* **非遮蔽缺失属性发现（仅 `mode="trace"`）**：仅在分析态使用带 `PropertyHandlerFlags::kNonMasking | PropertyHandlerFlags::kOnlyInterceptStrings` 的 V8 拦截器挂载于宿主对象——`kNonMasking` 保证**唯有当对象自身与整条原型链均不存在该属性（即将返回 `undefined`）时才触发记录 `missing_apis`**，绝不破坏 `Reflect.ownKeys`、`Object.getOwnPropertyDescriptor` 与正常内联缓存速度。

### 铁律 5：全口径内存配额账本与 `+32MB` GC 逃生舱
1. **堆外限流器 `BoundedArrayBufferAllocator`**：接管 `v8::CreateParams::array_buffer_allocator`，以 `AtomicUsize` 硬限单实例 `ArrayBuffer` BackingStore 与 `WebAssembly.Memory`（默认 `64 MB`），超限返回空指针使 V8 优雅抛 JS `RangeError`。
2. **`near_heap_limit_callback` 一次性逃生舱**：GC 中途首次触顶时，原子置位 `tainted = true`、调用 `isolate_handle.terminate_execution()`，并**立即返回 `current_limit + 32 * 1024 * 1024`（32MB 退栈缓冲）**，严禁原样返回旧值导致 V8 `FatalProcessOutOfMemory` `abort()` 杀掉整个 Python 宿主进程；退栈后立即销毁该污点 `OwnedIsolate` 并从内存 Snapshot 重建补槽。
3. **外部内存联动与几何护栏**：`DomArena`、`Canvas`、`BlobURLStore` 内存变动同步上报 `adjust_amount_of_external_allocated_memory`；画布尺寸、DOM 节点数/深度、流式解压体积全部受 `SecurityLimits` 硬约束。

### 铁律 6：单向锁序（零 PyO3 GIL 死锁）
* 持有任何 Rust 锁或处于 V8 回调栈期间，**绝对禁止调用 `Python::with_gil`**。告警回调统一走有界无锁通道 `try_send` 异步外发；同步等待集成 `py.check_signals()` 保证即时响应 `Ctrl+C`。

### 铁律 7：不可信第三方 JS 沙箱纵深防御
* **协议白名单**：仅允许 `https:`、`http:`、`blob:`、`data:`、`about:blank`，物理封禁 `file:` 等本地协议。
* **Anti-SSRF & Anti-DNS-Rebinding**：配代理时强制远端代理解析 DNS（`socks5h` / HTTP `CONNECT` 域名透传）；直连时在底层连接拿到解析后 `IpAddr` 瞬间硬阻断 Loopback (`127.0.0.0/8`, `::1`)、私网 (`10/8`, `172.16/12`, `192.168/16`)、CGNAT (`100.64/10`) 与云元数据链路本地段 (`169.254.0.0/16`, `fe80::/10`)，仅本地单测显式传 `allow_private_ip_for_test = true` 时放行。
* **脱敏与 FD 瞬时回收**：代理账密在一切日志与报表中掩码脱敏；单会话专属连接池在 `Session::drop` 时立即关闭底层空闲 Socket 并受全局连接 `Semaphore` 背压约束。

---

## 4. 安全与资源护栏默认参数表 (`SecurityLimits`)

位于 `crates/phantom-core/src/limits.rs`，支持构建 `Runtime` 时按需微调：

| 参数字段 | 默认值 | 防护边界说明 |
|---|---|---|
| `v8_managed_heap_limit_mb` | `128 MB` | V8 JS 托管堆上限 |
| `v8_heap_escape_headroom_mb` | `32 MB` | `near_heap_limit` 一次性退栈逃生缓冲 |
| `off_heap_array_buffer_limit_mb` | `64 MB` | `ArrayBuffer` + `WASM` 线性内存堆外硬顶 |
| `max_canvas_dimension` | `4096 px` | 单张 Canvas 宽/高像素上限（防 16GB 位图炸弹） |
| `max_session_canvas_bytes` | `32 MB` | 单会话累计画布缓冲上限 |
| `max_dom_nodes` | `50,000` | 单页面 `SlotMap` 最大节点数 |
| `max_dom_depth` | `256` | DOM 树最大嵌套深度（防布局/选择器递归爆栈） |
| `max_blob_store_bytes` | `32 MB` | 单会话 `URL.createObjectURL` 累计驻留上限 |
| `max_storage_bytes_per_origin` | `5 MB` | `localStorage` / `sessionStorage` 单源配额 |
| `max_workers_per_session` | `4` | 单会话最大并发 `Web Worker` 数 |
| `max_iframes_per_session` | `8` | 单会话最大子 `iframe` Realm 数 |
| `max_http_decoded_body_bytes` | `16 MB` | 单次 HTTP 响应解压后最大字节数（防压缩炸弹） |
| `max_trace_unique_events` | `10,000` | 分析态环形去重事件缓冲上限 |
| `sync_js_timeout_ms` | `3,000 ms` | 单次同步 JS/WASM/ReDoS 执行超时（自动扣除同步 XHR 等待） |
| `net_request_timeout_ms` | `12,000 ms` | 单次网络请求超时 |
| `session_wall_timeout_ms` | `25,000 ms` | 会话总生命周期墙钟硬上限 |

---

## 5. 八大核心模块深水区实现规格

### 5.1 分层与按 OS 预烘焙 Snapshot 缓存 + 动态身份读取 (`core-v8` & `core-profile`)
* **解决“静态 Snapshot vs 多系统原型差异 vs 单会话裂变值”矛盾**：
  1. `Runtime` 初始化时在内存中一次性预烘焙轻量 `SnapshotBlob` 字典（每份仅 `0.4~1.2 MB`，总耗时 `< 60ms`）：`(Tier0, Desktop)`、`(Tier1, Desktop)`、`(Tier2, WinDesktop)`、`(Tier2, MacDesktop)`，以及加载 `manifest_path` 时按需烘焙并缓存对应的 `RecipeSnapshot`。
  2. **OS 专属接口物理隔离**：例如桌面端 Snapshot 绝不暴露移动端专属触控构造器或错位的 `maxTouchPoints`，Windows 与 macOS 原型面严格对齐各自真机 `webidl_schema.json`。
  3. **动态身份零拷贝读取**：所有设备个体数值（`userAgent`、`hardwareConcurrency`、`screen.*`、`innerWidth`、`languages` 等）**绝不作为常量硬编码进 Snapshot**，而是由 Snapshot 中固化的原生 Getter 蹦床在运行时通过 `context.get_aligned_pointer_from_embedder_data(1)` 以 `O(1)` 读取当前 `SessionIdentity`（由真实母本 + `xxh3_64(proxy_ip)` 种子确定性裂变产出，且同 `Isolate` 槽在切换代理地区时同步调用 `DateTimeConfigurationChangeNotification` 刷新 ICU 时区）。

### 5.2 WebIDL 原型链五项一致性合规矩阵（反检测核心命门）
`crates/phantom-core/src/runtime/webidl.rs` 的声明式工厂必须 100% 满足以下 5 项浏览器规范不变量：
1. **原型挂载位置**：所有接口属性/方法均定义在 `Interface.prototype`（即 `ft.prototype_template()`）上而非实例自身（`Object.hasOwn(navigator, 'userAgent') === false`；唯独 `[Unforgeable]` 属性如 `window.location`、`window.document`、`window.top`、`document.location` 定义在实例自身且 `configurable: false`）。
2. **Getter / Setter 函数元数据**：属性 Getter 的 `.name` 必须为 `"get <propName>"`（如 `"get userAgent"`）、`.length === 0`；Setter 的 `.name` 必须为 `"set <propName>"`、`.length === 1`；所有原生方法与 Getter/Setter **必须调用 `remove_prototype()`**（使其 `.prototype === undefined` 且 `new getter()` 抛 `TypeError: ... is not a constructor`），`Function.prototype.toString.call(fn)` 原生输出 `"function <name>() { [native code] }"`。
3. **非法构造拦截**：非可构造接口（`Window`, `Document`, `Navigator`, `HTMLElement` 等）直接由 JS 调用 `new Navigator()` 时必须抛 `TypeError: Illegal constructor`（内部 C++ 实例化走 `instance_template().new_instance()` 不触发 JS 构造回调）；允许构造的接口（`Event`, `CustomEvent`, `XMLHttpRequest`, `Headers`, `URL`, `Blob`, `MutationObserver` 等）按规范校验参数个数。
4. **接收者品牌校验（Brand Check）**：绑定 `v8::Signature::new(scope, interface_ft)` 或校验 `InternalField(0)` 类型标签，使 `Navigator.prototype.__lookupGetter__('userAgent').call({})` 原生抛 `TypeError: Illegal invocation`；特例：`Window` 全局接口上的属性/方法在 receiver 为 `undefined`/`null`/`globalProxy` 时隐式绑定至当前 `window`。
5. **`Symbol.toStringTag` 与 `WindowProperties` 继承链**：所有原型对象配置 `@@toStringTag`（`{ value: "Navigator", writable: false, enumerable: false, configurable: true }`）；`window` 严格复刻完整四层原型链：**`window` -> `Window.prototype` -> `WindowProperties`（挂载按元素 `id`/`name` 的 Named Property 访问器）-> `EventTarget.prototype` -> `Object.prototype`**；引擎内部**零外层 JS Polyfill 包装脚本**，确保 `Error.stack` 与 `Error.prepareStackTrace` 100% 纯净无泄露。

### 5.3 `html5ever` 流式 `<script>` 暂停解析与生命周期状态机 (`core-dom`)
* **严禁一次性全量解析 HTML 后再批量跑脚本**（会导致瑞数等脚本执行时看到 `document.readyState !== "loading"` 且后续 `<body>` 已提前存在而直接暴毙）！
* **标准实现**：使用 `html5ever` 的流式 Tokenizer + `TreeSink` 驱动机制（响应 `TokenizerResult::Script(node_key)`）：
  1. 解析启动时 `document.readyState = "loading"`；
  2. 每当闭合一个同步 `<script>` 标签时，**立即暂停 HTML Tokenizer 推进**：
     * 若为外链 `<script src="...">`，先经 `core-net` 拉取源码（携带 `Sec-Fetch-Dest: script`）；
     * 将 `document.currentScript` 设为当前 `<script>` 节点，进入 V8 执行该脚本（脚本此时查看 DOM 只能看到自身及之前的节点，可正常读取并 `remove()` 自身或前置 `<meta>`）；
     * 若脚本执行期间调用了 `document.write(chunk)`，将 `chunk` 直接压入当前 Tokenizer 输入流光标正前方原地继续解析！
     * 脚本退出后清空 `document.currentScript = null` 并刷一次微任务检查点（`perform_microtask_checkpoint()`，精确对齐浏览器每跑完一个宏任务脚本立即清空微任务的规范！），随后恢复 Tokenizer 继续向后解析 HTML！
  3. HTML 文档流解析到底后：`document.readyState = "interactive"` -> 按序执行 `defer` 脚本队列 -> 派发 `document` 的 `DOMContentLoaded` (`bubbles: true`) -> 待同步关联资源就绪后 `document.readyState = "complete"` -> 派发 `window` 的 `load` 与 `pageshow` 事件。
* **完整 CSS3 选择器桥接**：采用 `selectors` + `cssparser` crate，为轻量 `Copy` 视图 `ArenaElementRef<'a>(&'a DomArena, NodeKey)` 实现 `selectors::Element`（约 150 行纯查表代码），一次到位支持 `:not()`, `:nth-child()`, 属性匹配与组合器，且天然隔离 Shadow DOM 边界。
* **URL / Origin / Location 闭合**：`window.location === document.location` 指向同一 `[Unforgeable]` 实例；所有相对 URL 统一基于 `doc.base_url()` 解析；`history.pushState / replaceState` 校验同源并原地更新 `location` 视图。

### 5.4 会话完成判定策略 (`CompletionPolicy`) 与双模时钟 (`ClockMode`)
1. **`CompletionPolicy`（解决常驻心跳 `setInterval` 卡死或异步验证提前退出的核心状态机）**：
   * `WaitUntil::CookiePresent(Vec<String>)`：目标挑战 Cookie 写入 `CookieVault` 且在途 XHR/Fetch 归零时立即提前结算返回；
   * `WaitUntil::NavigationOrReload`：捕获脚本调用 `location.reload()` / `location.assign()` / `location.replace()` 或 `<meta http-equiv="refresh">` 信号时判定首轮算参完成（可配置 `follow_reload: bool` 自动走完第二跳拿业务正文）；
   * `WaitUntil::NetworkQuiet { idle_ms: 200, max_wait_ms: 5000 }`：默认策略——`window.onload` 后当在途网络请求为 0 且无短期一次性 `setTimeout (<= 500ms)` 待执行、持续静默 `idle_ms` 即返回，**自动忽略周期性后台心跳 `setInterval`**；
   * **驻留 RPC 模式**：页面初始化后会话不销毁，供 Python 连续高频调用 `sess.call_js("window._sign", [payload])` 复用同一上下文算签。
2. **双模时钟 (`ClockMode`)**：
   * **在线默认 `RealTimeCompensated`**：按真实单调墙钟等待定时器（确保上报给目标网关的时间戳与物理网络 RTT 严丝合缝，绝不出现“30ms 内上报未来 1000ms 时间戳”穿帮），在 `mode="trace"` 下仅补偿扣除进入 Rust 探针自身的微秒级记录耗时，并遵守嵌套 >5 层定时器 `>= 4ms` 规范钳制。
   * **离线磁带重放 `DeterministicVirtual`**：搭配 `FixtureCassette` 时锁死初始 `recorded_epoch_ms` 与确定性 PRNG 熵源（驱动 `Math.random` 与 `crypto.getRandomValues`），虚拟推进定时器时钟，使含 3 秒延时的复杂挑战在断网本地 **< 10ms** 内确定性复现。

### 5.5 现代 API、渲染、网络状态机与行为合成要点
* **原生异步 `SubtleCrypto`**：基于 `ring` + `RustCrypto` 在后台线程池执行重度密码学运算并通过 `PromiseResolver` 异步结算，覆盖 `digest`、`importKey/exportKey/generateKey`、`encrypt/decrypt` (`AES-GCM/CBC/CTR`, `RSA-OAEP`)、`sign/verify` (`HMAC`, `ECDSA`, `RSASSA-PKCS1-v1_5`)、`deriveBits/deriveKey` (`PBKDF2`, `HKDF`)。
* **动态模块与 Worker**：支持 `BlobURLStore` (`URL.createObjectURL`)、V8 `HostImportModuleDynamicallyCallback` 动态 `import()`、同 `Isolate` 多 `Context` `iframe`（独立 `Explicit MicrotaskQueue`）、以及受 `CancellationToken` 管控的独立线程 `Web Worker`（上限 4 个，支持 `WASM`）。
* **双后端渲染 (`CanvasBackend` Trait)**：`FontRegistry` 按 `assets/fonts/{win11,win10,macos}/` 物理隔离（**严禁调用 `load_system_fonts()`**）；默认纯 Rust `tiny-skia` + `cosmic-text` + `taffy` 盒模型布局；`--features full-skia` 启用预编译 `skia-safe` 支持 `COLRv1` / `sbix` 彩色 Emoji 与原厂级光栅化轮廓；像素输出仅对 `10 <= alpha <= 245` 抗锯齿边缘做同 `seed` 恒定的 `±1 LSB` 微扰。
* **浏览器级网络状态机 (`core-net`)**：单 Session H2 连接强复用（Stream ID `1, 3, 5...` 递增，`Drop` 时即时关连接防 FD 耗尽）、`CookieVault`（网络层全带 vs `document.cookie` 物理滤除 `HttpOnly`）、`Sec-Fetch-*` 按发起源自动切换、`Accept-CH` 高熵头动态升维、解压前记录 `wire_bytes` 供 `PerformanceResourceTiming` 查询、16MB 解压限流、Anti-SSRF 私网/云元数据 IP 拦截。
* **可信行为合成器 (`BehaviorSynthesizer`)**：Rust 层按 Minimum-Jerk 轨迹与对数正态时间抖动直接构造原生 `isTrusted === true` 的 `PointerEvent` / `MouseEvent` / `TouchEvent` / `FocusEvent`，多坐标系与 `performance.now()` 严格自洽。

---

## 6. 极简 3-Crate 微内核拓扑与代码体量预算（防过度工程铁律）

### 6.1 为什么要从多 Crate 收敛为“3-Crate 微内核 + Feature 插件”？
1. **彻底消灭 `v8 <-> dom` 跨 Crate 循环依赖胶水**：V8 回调与 `WrapperCache` 强依赖 DOM 节点，而 `<script>` 解析与 `EventTarget` 又反向回调 V8。若拆成多个独立 Crate，Rust 禁止循环依赖会逼出数千行 `Box<dyn Any>` 与冗余 Trait 胶水代码；统一收拢在 `phantom-core` 内部子模块后，直接强类型零开销互调，代码量直降 35%。
2. **85% 数据驱动 vs 15% 活性内核（严禁手写几百个 BOM 类文件）**：85% 的浏览器环境表面积（原型继承树、只读指纹属性、常量、WebGL 150+ 参数枚举）统一由 **`runtime/webidl_binder.rs`（<= 350 行）读取 `webidl_schema.json` 循环自动装配**；手写 Rust 仅聚焦约 20 个真状态活性点（DOM 树增删查、事件冒泡、XHR/Fetch、Cookie、Canvas 2D 指令、SubtleCrypto、Timer、Worker）。
3. **按需编译积木（默认极简纯血版，重武器 Feature 插件化）**：
   * **默认构建（`default = ["net-rustls", "render-tiny"]`）**：仅依赖预编译 `v8` + 14 个 C 数学函数 + 纯 Rust 生态，零 CMake/NASM/Skia 编译负担，最终交付给 Python **仅单个 `_native.pyd` / `_native.so` 文件（约 34 MB，其中预编译 V8 占 28 MB，自研机器码仅 ~5 MB）**，覆盖 85%+ 挑战场景。
   * **可选增强特性（`--features boring-tls,full-skia`）**：仅在对抗严苛 TLS/H2 帧序网关或彩色 Emoji 光栅对拍时按需开启。

### 6.2 目录结构与行数预算（全仓核心预算 ~5,000 LOC）

```text
phantom-v8/
├── Cargo.toml
├── pyproject.toml
├── Dockerfile                            # 多阶段构建: 非 root(65532) + <180MB 运行镜像
├── DEVELOPMENT_SPEC.md                   # 本规范文档
├── crates/
│   ├── mathk-sys/                        # [预算 ~150 LOC] glibc dbl-64 14 个 C 数学函数静态库 (独立编译缓存，改业务代码永不重编 C)
│   ├── phantom-core/                     # [预算 ~4,500 LOC] 统一核心微内核 (标准 rlib，支持 1 秒纯 Rust 单测，无需链接 Python DLL)
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── limits.rs                 # [~100 LOC] SecurityLimits 资源与安全护栏配置
│   │       ├── profile.rs                # [~300 LOC] Archetype 母本加载、SeededMutator 裂变器、GeoSync
│   │       ├── runtime/                  # [~1,250 LOC] 多槽 OwnedIsolate 调度器、BoundedAllocator、+32MB 逃生舱、分层 Snapshot、4 静态蹦床 + 256B 位图、JSON WebIDL 自动装配器、SubtleCrypto、Watchdog
│   │       ├── dom/                      # [~1,350 LOC] SlotMap Arena DOM、SecondaryMap WrapperCache、html5ever 流式暂停解析、selectors CSS3、Event/Timer/Storage、CompletionPolicy、BehaviorSynthesizer
│   │       ├── net/                      # [~750 LOC] Transport Trait (默认 Cassette + Rustls；可选 boring-tls wreq)、HttpOnly CookieVault、Sec-Fetch/Accept-CH、Anti-SSRF
│   │       └── render/                   # [~750 LOC] OS 隔离 FontRegistry、CanvasBackend (默认 tiny-skia；可选 full-skia)、taffy 按需布局、WebGL 参数表、Audio DSP
│   └── phantom-py/                       # [预算 ~350 LOC] PyO3 同步 + pyo3-async-runtimes 原生 asyncio 零死锁薄壳 -> 产出唯一 _native.pyd / .so
├── python/
│   └── phantom_v8/
│       ├── __init__.py
│       └── _native.pyi
├── tools/
│   └── offline-capture/                  # 离线开发工具 (不打包进 wheel 与生产镜像): capture.py + diff_check.py
├── profiles/
│   ├── schema/webidl_schema_v146.json
│   └── archetypes/
├── fixtures/                             # 离线确定性重放磁带 (*.cassette.json)
├── recipes/                              # 各站点最小环境清单 (*.manifest.json)
└── assets/fonts/{win11,win10,macos}/     # 按 OS 物理隔离私有字库
```

> 注：原规划中的独立 `crates/server` 已砍除——Python 侧已有原生高并发 `AsyncRuntime`，如需暴露 HTTP 微服务，业务方用 15 行 `FastAPI` 包装即可，不在底层引擎仓库堆砌多余组件。

### 6.2 Workspace `Cargo.toml` 规范约束
> 初始化创建 `Cargo.toml` 时，请通过 Cargo 解析确认各依赖当前最新兼容版本号（尤其是 `v8`、`pyo3` + `pyo3-async-runtimes`、`html5ever` + `selectors` + `cssparser` 配套版本组），并强制保留以下全局 Lint 与 Release 优化配置：

```toml
[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "warn"
dbg_macro = "deny"
todo = "warn"

[profile.release]
lto = "thin"
codegen-units = 1
strip = "symbols"
opt-level = 3
```

---

## 7. 五阶段增量编码与强制验收 SOP（M0 -> M4）

**执行纪律**：严禁跨阶段盲写！每阶段必须 100% 通过对应的编译、Clippy 零警告与自动化测试门后，方可进入下一阶段。

### 阶段 M0：宿主机工具链就绪与 V8 预编译连通门
1. 检测宿主机 `rustc` / `cargo` / MSVC `link.exe` & `cl.exe` / Python `maturin`：
   * 若 Windows 尚未安装，引导或通过 `winget` / `rustup-init` 安装 **Visual Studio C++ Build Tools (`Microsoft.VisualStudio.Component.VC.Tools.x86.x64` + Windows SDK)** 与 **`rustup` (`default-host = x86_64-pc-windows-msvc`)**，并在 Python 环境安装 `maturin`、`pytest`、`pytest-asyncio`。
2. 初始化 3-Crate Workspace 骨架（`mathk-sys`、`phantom-core`、`phantom-py`），先跑通 `mathk-sys`（从 `https://github.com/cbdcds0000-code/wretch-env` 以 `git sparse-checkout` 检出 `native/mathk/glibc` 源码，适配 MSVC `/fp:strict` 与 GCC `-ffp-contract=off`）与 `phantom-core` 最小 `v8::Isolate` Snapshot 恢复。
3. **M0 验收门**：`cargo test -p mathk-sys` 与最小 V8 Snapshot 单测全绿。

### 阶段 M1：V8 多槽微内核、WebIDL 自动装配器、安全熔断与 Tier-0 闭环
1. 完成 `phantom-core::limits` 与 `phantom-core::profile`（`SecurityLimits`、`Archetype`、`SeededMutator`）。
2. 完成 `phantom-core::runtime`：
   * 每线程多槽本地 `OwnedIsolate` 异步事件循环调度器（严格遵守异步退栈切槽铁律）；
   * `BoundedArrayBufferAllocator`（64MB 堆外硬限）+ 带 `+32MB` 一次性退栈逃生舱的 `near_heap_limit_callback` + 扣除 I/O 等待的精确 `Watchdog` + 可选 `--jitless` 模式；
   * 4 个静态 `extern "C"` 蹦床（含 `catch_unwind` 与 256 字节 `[u64; 32]` 触达位图）+ 350 行以内的 JSON 驱动 WebIDL 自动装配器（满足 **第 5.2 节五项合规矩阵**）+ 分层 Snapshot 缓存；
   * 基于 `ring` + `RustCrypto` 的异步 `SubtleCrypto` 与编码基础 API（`TextEncoder/Decoder`, `atob/btoa`, `URL`, `structuredClone`）。
3. 完成 `phantom-py`（同步 + `asyncio` 双接口、无锁告警通道、`.pyi` 类型存根）。
4. **M1 验收门**：
   * `cargo clippy --workspace --all-targets -- -D warnings` 零警告；
   * 单测验证 WebIDL 五项合规（`Object.hasOwn(navigator, 'userAgent') === false`、`"get userAgent"`、无 `.prototype`、`Illegal constructor`、`Illegal invocation`、`Window -> WindowProperties -> EventTarget` 继承链）；
   * 故障注入单测：`while(true){}` 3s 精准强杀且同线程相邻槽位零影响；`new ArrayBuffer(512*1024*1024)` 抛 `RangeError` 进程不崩；托管堆无限扩容触发 `+32MB` 逃生舱安全退栈并自动重建槽位；并发不同地区会话 ICU 时区零串扰；
   * Python `asyncio` 压测 Tier-0 会话恢复 **< 1.0 ms**，单核 **> 500 QPS**。

### 阶段 M2：流式暂停 Arena DOM、网络状态机与离线磁带重放（Tier-1 闭环）
1. 完成 `phantom-core::dom`：`SlotMap` Arena DOM、`SecondaryMap` `WrapperCache`（验证 `el === el` 与 Expando 持久化）、基于 `html5ever` `TokenizerResult::Script` 的流式暂停 `<script>` 执行器（验证首段脚本内 `readyState === "loading"`、`currentScript` 准确、后续节点未提前生成、`document.write` 原地插流）、`selectors` + `cssparser` 完整 CSS3 选择器、真 `document.all`、`EventTarget`、`MutationObserver`、`Storage` 配额、`CompletionPolicy` 与双模 `ClockMode`。
2. 完成 `phantom-core::net`：`Transport` Trait（`CassetteTransport` + `RustlsTransport` 默认可用，`boring-tls` `wreq` Feature 化封装）、单会话连接复用与 `Drop` 即时关 Socket、`CookieVault` (`HttpOnly` 物理隔离)、`Sec-Fetch-*` & `Accept-CH` 状态机、`SafeDnsConnector` (Anti-SSRF / DNS Rebinding 阻断)、16MB 流式解压限流、同步 XHR 安全桥接（联动暂停看门狗 + 并发阻塞线程信号量上限）。
3. 完成 `mode="trace"`（`kNonMasking` 缺失属性发现 + 惰性 `console` 防蜜罐 + 探针耗时时钟补偿）与 `export_manifest`。
4. **M2 验收门**：使用离线磁带 `DeterministicVirtual` 模式 `< 10ms` 跑通含 `document.write` + `<meta>` 自删 + 同步/异步 XHR + `location.reload()` 的瑞数风格综合挑战夹具；验证 `HttpOnly` 零泄漏、私网/云元数据 `169.254.169.254` 请求 100% 阻断、16MB 压缩炸弹安全拦截。

### 阶段 M3：OS 隔离字体与双后端动态渲染管线
1. 完成 `phantom-core::render`：禁宿主机字体的 `FontRegistry`、`CanvasBackend`（`tiny-skia` 默认 + `full-skia` Feature，4096px 硬护栏 + alpha `[10,245]` 确定性边缘微扰）、`taffy` 盒模型布局查询、WebGL 150+ 自洽参数表与 `OfflineAudioContext` 数学 DSP。
2. 完成 `tools/offline-capture/capture.py` 与 `diff_check.py`，以及多阶段加固版 `Dockerfile`。
3. **M3 验收门**：同 `seed` 二次绘制逐字节相等、跨 `seed` 哈希自然离散、超限 `65535x65535` 画布安全拦截。

### 阶段 M4：多 Realm `iframe`、受控 `Web Worker (WASM)`、可信行为合成与金丝雀告警（Tier-2 闭环）
1. 完成同 `Isolate` 多 `Context` `iframe`（独立 `Explicit MicrotaskQueue`）、Shadow DOM (`open`/`closed`)、`BlobURLStore` + 动态 `import()`、受 `CancellationToken` 管控的 `Web Worker` (`max=4`, 支持 `WASM`)。
2. 完成 `BehaviorSynthesizer`（Minimum-Jerk 原生 `isTrusted === true` 事件序列）与生产态基于 256B 位图比对的金丝雀漂移告警。
3. **M4 验收门**：跑通多 `iframe` + `Worker` + `WASM` + 交互事件校验的综合重型挑战夹具；Python `asyncio` 100 并发长稳压测内存曲线平坦、FD 句柄零增长、金丝雀新增 API 告警 100% 触发。
