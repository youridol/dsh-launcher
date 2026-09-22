# AGENTS.md

本文件记录 dsh-launcher 项目的强制规则，与全局 `AGENTS.md`（`~/.agents/AGENTS.md`）同时生效。两者冲突时执行更严格且更具体的一方。

## 一、项目概述

dsh-launcher 是 deepseek-harness（`dsh`）的 Windows 桌面启动器与运行环境管理器。产品名称、包名称、版本号标识一律使用仓库中的英文 identifier `dsh-launcher`。

项目目标：把 dsh 的安装、版本切换、启动停止、插件管理、技能管理、MCP server 管理、日志查看集中到一个桌面窗口。dsh 的启动与更新原本依赖命令行操作，本产品把这些操作搬进图形界面。

运行平台：Windows 10 与 Windows 11 x64。桌面外壳使用 Tauri 2 与 WebView2。

入口文件：

| 入口 | 路径 | 职责 |
|---|---|---|
| 二进制入口 | `src-tauri/src/main.rs` | 判定是否进入命令行模式，否则进入图形界面 |
| 应用装配 | `src-tauri/src/lib.rs` | 状态注册、系统托盘、事件、`invoke_handler`、崩溃处理 |
| 命令行入口 | `src-tauri/src/cli.rs` | 无图形界面的 `plugin` / `skill` / `mcp` 子命令 |
| 前端入口 | `src/main.tsx` 至 `src/App.tsx` | 界面渲染与交互 |

关键模块：

| 模块 | 路径 | 职责 |
|---|---|---|
| 核心逻辑 | `src-tauri/src/core/` | 唯一允许接触操作系统与 dsh 的层 |
| IPC 命令 | `src-tauri/src/commands/` | Tauri 命令薄壳，只做后台线程派发与事件广播 |
| 业务面板 | `src/components/` | 状态、版本、工具链、插件、技能、MCP、日志、设置 |
| IPC 封装 | `src/lib/tauri.ts` | 与 Rust 命令一一对应的类型化封装 |

插件子树（`core/plugin/`）的分工是强制的：

| 文件 | 职责 |
|---|---|
| `mod.rs` | 服务门面：状态机 + 受管区块 + 官方通道调用 + 幂等/回滚 + 两层启停通道编排 |
| `state.rs` | 生命周期状态机（纯函数，含 `RowState` 与 `is_directly_addressable()`） |
| `spec.rs` | 依赖 spec 分类与解析 |
| `registry.rs` | 插件注册表（`%APPDATA%\dsh-launcher\plugins.json`，缓存） |
| `managed.rs` | 受管区块通用层（marker 家族 + 同文件写锁 + 原子写） |
| `dump.rs` | `dsh --dump-config` 行级解析（含嵌套行与 `group` 识别）+ MCP 行提取 |
| `reload.rs` | profile 层 HMR 能力判定 + 装卸生效方式决策（只做判定与只读探测） |
| `sync.rs` | upstream 同步计划生成 |

外部服务：npm registry（npm 通道装包）、GitHub（版本标签查询、仓库克隆、发布文件下载）、本机 dsh Web GUI（默认 `http://127.0.0.1:3080`）。

数据存储：

| 用途 | 位置 |
|---|---|
| 启动器配置 | `%APPDATA%\dsh-launcher\config.json` |
| 插件注册表 | `%APPDATA%\dsh-launcher\plugins.json` |
| 技能来源记录 | `%APPDATA%\dsh-launcher\skill-sources.json` |
| 日志 | `%LOCALAPPDATA%\dsh-launcher\logs\<日期>.log` |
| 备份 | `%LOCALAPPDATA%\dsh-launcher\backups\` |
| 工具链 | `%LOCALAPPDATA%\dsh-launcher\toolchain\` |
| GitHub 通道安装目录 | `%LOCALAPPDATA%\dsh-launcher\github-dsh\deepseek-harness` |
| dsh 数据目录 | `DSH_HOME`（默认 `%USERPROFILE%\.dsh`），只读展示、不接管 |

用户角色：单机桌面用户。本产品没有服务端，没有账户体系与多用户权限模型。

本产品不改动 deepseek-harness 源码，只使用其官方命令行、npm 包与 GitHub 标签。

词表见 `CONTEXT.md`，设计总览见 `docs/DESIGN.md`，架构决策见 `docs/adr/`（ADR-0001 至 ADR-0009）。

## 二、构建命令

| 用途 | 命令 |
|---|---|
| 安装依赖 | `npm install --include=dev` |
| 前端开发服务 | `npm run dev` |
| 桌面开发模式 | `npm run tauri dev` |
| 前端类型检查 | `npx tsc --noEmit` |
| 构建脚本类型检查 | `npx tsc -p tsconfig.node.json --noEmit` |
| 前端构建 | `npm run build` |
| 版本一致性门禁 | `node scripts/check-version-sync.mjs` |
| 后端静态检查 | `cargo check --manifest-path src-tauri/Cargo.toml --all-targets` |
| 后端单元测试 | `cargo test --manifest-path src-tauri/Cargo.toml --lib` |
| 后端集成测试 | `cargo test --manifest-path src-tauri/Cargo.toml --test <名称>` |
| 打包 | `npm run tauri build` |
| 布局回归 | `python scripts/verify-layout.py` |
| CSP 回归 | `python scripts/verify-csp.py` |
| 端到端验收 | `pwsh -File scripts/e2e-adr0006.ps1 -Launcher <启动器路径> -RealDsh <dsh 命令路径> -DshSrc <deepseek-harness 源码目录>` |

打包必须使用 `npm run tauri build`。裸 `cargo build --release` 不会启用 `custom-protocol` 特性，产物仍然处于开发模式：它不加载内嵌前端资源，而是连接 `http://localhost:1420`，窗口报 `ERR_CONNECTION_REFUSED`。需要直接调用 cargo 时使用 `cargo build --release --features custom-protocol`。自检方法：查看 `src-tauri/target/release/build/dsh-launcher-*/out/tauri-codegen-assets/` 目录是否存在；存在表示前端已经内嵌。

`scripts/verify-layout.py` 与 `scripts/verify-csp.py` 都需要 Python 的 playwright 包。布局回归脚本访问 `http://localhost:4173`，需要先运行 `npx vite preview --port 4173`。CSP 回归脚本自行在随机端口启动静态服务并加载 `dist/`，只需要先运行 `npm run build`。

本机在 v0.9.14 上的执行结果：`cargo check --all-targets` 零警告；`npx tsc --noEmit` 与 `npx tsc -p tsconfig.node.json --noEmit` 退出码 0；`npm run build` 成功；`node scripts/check-version-sync.mjs` 报告五个文件六处版本号全部为 `0.9.14`；布局回归 33 项断言全部通过；CSP 回归 8 项断言全部通过。

`npm run tauri build` 在 release 配置下会输出一条 `#[warn(linker_messages)]`，内容是链接器报告正在创建 `.dll.lib` 与 `.dll.exp` 文件。该条目来自链接器输出，不是代码质量问题；`cargo check` 保持零警告。

## 三、发布版本规范

版本号采用十进一递进，不是语义化版本（ADR-0004）。规则为：`X.Y.Z` 每次递增时 `Z` 加一；`Z` 到 9 之后 `Y` 加一、`Z` 归零；`Y` 到 9 之后同理进 `X`。当前版本为 `0.9.14`。

版本号必须同步五个文件、六处位置，并且全部保持一致：

| 文件 | 位置 |
|---|---|
| `package.json` | `version` 字段 |
| `package-lock.json` | 顶层 `version` 字段 |
| `package-lock.json` | `packages[""]` 的 `version` 字段 |
| `src-tauri/Cargo.toml` | `version` 字段 |
| `src-tauri/tauri.conf.json` | `version` 字段 |
| `src-tauri/Cargo.lock` | `dsh-launcher` 条目紧随的 `version` 字段 |

版本变更的唯一入口是 `node scripts/bump-version.mjs --patch|--minor|--major`。该脚本自身带一致性保护，六处不一致时以退出码 1 结束。手工修改 `package.json` 会造成漂移，历史上曾经出现 `package-lock.json` 停在 `0.7.1`、其余四处为 `0.9.0` 的情况，直接阻断了发布。一致性由 `scripts/check-version-sync.mjs`（CI 门禁）与 `src-tauri/tests/version_sync_test.rs` 两套独立实现共同守护。

`CHANGELOG.md` 顶部插入中文条目，标题格式为 `## [vX.Y.Z] - YYYY-MM-DD`，其下写 `### 变更` 与条目列表。

发布之前依次完成：版本递增 → `node scripts/check-version-sync.mjs` → `npx tsc --noEmit` → `npm run build` → `cargo check` 零警告 → 全部测试 → `npm run tauri build`。

发布产物：

| 产物 | 路径 |
|---|---|
| 安装包 | `src-tauri/target/release/bundle/nsis/dsh-launcher_<版本>_x64-setup.exe` |
| 便携包 | `src-tauri/target/release/dsh-launcher.exe` 压缩得到的 `dsh-launcher_<版本>_x64_portable.zip` |
| 校验和 | `SHA256SUMS.txt` |

发布完成必须报告安装包与便携包的绝对路径。本产品不做代码签名，用户侧以 `SHA256SUMS.txt` 核对文件。

提交与发布之前排除全部非源码产物。`dist/`、`dist-bundles/`、`src-tauri/target/`、`node_modules/`、`*.tsbuildinfo`、`logs/` 已经被 `.gitignore` 忽略，禁止入库。

只有文档、注释、`AGENTS.md` 变更可以跳过版本递增，编译验证仍然必须通过。

## 四、代码风格

后端使用 Rust（edition 2021、Tauri 2），前端使用 TypeScript、React 19、Tailwind CSS 4、shadcn/ui（base-nova 风格，界面基元来自 `@base-ui/react`）。

命名规则：identifier 一律保留英文原名，禁止翻译。Rust 使用下划线小写，TypeScript 使用小驼峰，组件使用大驼峰。`src-tauri/tests/` 下的 Rust 测试函数名可以使用中文，仓库现有写法即如此。

注释一律使用中文，术语保留英文。注释说明设计原因与官方约束，例如 `src-tauri/Cargo.toml` 中对 `custom-protocol` 特性的说明，以及 `src-tauri/src/lib.rs` 中对启动就绪等待时间的说明。

模块划分与分层纪律，违反视为架构缺陷：

| 约束 | 位置 |
|---|---|
| `core/profile.rs` 是唯一调用 `dsh` 与 `pnpm`、唯一读写 profile 文件的适配器 | `src-tauri/src/core/profile.rs` |
| `core/dshhome.rs` 是唯一解析 `DSH_HOME` 与 agentsHome 的实现 | `src-tauri/src/core/dshhome.rs` |
| 写 profile 文件只有两类入口：`plugin/managed.rs::apply_block`（受管区块，失败回滚）与 `profile.rs::set_bundle_selected`（层成员）。其他模块不得直接写 profile 文件 | `src-tauri/src/core/plugin/managed.rs`、`src-tauri/src/core/profile.rs` |
| GitHub 通道安装后必须无条件跟随一次 `dsh plugin install` 收敛（`github.rs`）；插件安装时若包声明了 `dsh.bundle` 但未被对账进 `dsh.profile.bundles`，必须重试一次收敛，仍不生效则回滚 | `src-tauri/src/core/github.rs`、`src-tauri/src/core/plugin/mod.rs` |
| `commands/` 下只做后台线程派发与事件广播，业务逻辑全部位于 `core/` | `src-tauri/src/commands/*.rs` |
| 前端不得传递任意路径，只能传递闭集枚举或者受管根内的路径 | `src-tauri/src/core/skill/editor.rs` |
| `core/plugin/dump.rs` 是唯一解析 `dsh --dump-config` 的实现（行 id / `disabled` / `group` / 嵌套） | `src-tauri/src/core/plugin/dump.rs` |
| `core/plugin/reload.rs` 只做判定与只读探测，不碰进程也不改文件 | `src-tauri/src/core/plugin/reload.rs` |

插件启停有**两条通道**，必须按行可寻址性选择（ADR-0005 D3 / D3b）：

1. **补丁层**：存在 `RowState::is_directly_addressable()` 为真的行时，写 profile `cordis.patch.yml` 的受管区块（`disabled`），dsh 热重载。
2. **层成员**：全部行不可按 id 寻址时（`!!js` 表达式行 / 嵌套行 / `group` 行），按官方语义把包名从 `dsh.profile.bundles` 移除（依赖保留）。官方依据：`dsh-plugin-manager::setBundleEnabled`，其注释明确「补丁编辑」与「插件开关」是两条独立通道。

禁止只实现通道 1。那会让「一个 group 行 + 成员全嵌套」的插件（实测 `dsh-mnemon`：1 group + 8 nested）永久无法停用，并报出误导性的「全部行由 `!!js` 表达式控制」错误。

插件装卸的生效方式必须按官方 HMR 能力决定（ADR-0005 D7 修订）：

| 条件 | 计划 | 行为 |
|---|---|---|
| dsh 未运行 | `DiskOnly` | 不停止、不启动 |
| dsh 存活（`Running` 或 `Starting`）且 profile 层 HMR 可用 | `HotApply` | 不停止、不重启；操作后用 `dsh --dump-config` 摘要校验，未生效才回退重启 |
| dsh 存活但 HMR 不可用 | `RestartTransaction` | 官方 stop → 变更 → start |

`Starting` 必须与 `Running` 同等视为存活态：旧实现按 `Running | Starting` 停止，会把用户正在冷启动的实例杀掉。

禁止把 `OpResult.reload` 与 `restarted` 混为一谈：前者是生效方式（`hot-apply` / `disk-only` / `restart-required`），后者只是「是否重启过」。

异步并发：所有耗时操作必须异步并发，禁止串行阻塞。子进程一律无窗口启动（`CREATE_NO_WINDOW`）。输入输出、网络访问、大量计算放入后台线程。界面使用独立线程。

安装进度反馈不得依赖子进程的逐行输出：`npm` / `pnpm` 的进度条是 **TTY-only** 的 stderr gauge，管道重定向下**一行也不输出**（实测：npm 11 安装 dsh 耗时 73 秒，非 warn 行只有 3 行）。必须用心跳估时曲线（`commands/version.rs::npm_heartbeat_percent`），并满足四条硬契约：第 1 秒即离开 0、单调不减、永不触及 100（完成由 `Done/100` 收尾）、真实安装窗口内无长平台期。修改曲线时必须同步更新 `process.rs` 的曲线契约测试。

错误处理：立即失败。出错位置直接结束并报告原因，禁止捕获错误之后继续执行，禁止回退到替代路径。GitHub Token 加密失败时取消保存，防止明文写入磁盘。

日志：统一写入 `%LOCALAPPDATA%\dsh-launcher\logs\`，按天轮转、单文件 10MB 分割、保留 30 天。dsh 的 stdout 与 stderr 重定向到文件之后按尾部读取，用于解决 Windows 下管道缓冲导致 token 延迟出现的问题。

禁止 TODO 与占位符。

仓库未配置 Prettier、ESLint、Biome、rustfmt 配置文件，格式要求以现有代码为准。

## 五、安全注意事项

- `DSH_HOME`（默认 `%USERPROFILE%\.dsh`）只读展示，不接管。卸载时默认保留，`keep_dsh_home_on_uninstall` 默认开启。仅在用户关闭该开关之后才可以删除，删除之前必须校验目录特征（包含 `profiles/` 或者 `settings.yaml`），不像 dsh 数据就拒绝删除。
- GitHub Token 写入磁盘之前使用 Windows DPAPI 加密，密文带 `dpapi1:` 前缀。解密失败时置空并标记状态，禁止静默回退为明文。Token 不写入日志。
- dsh 配置文件只允许修改 marker 包裹的受管区块，区块之外的内容逐字节保留。
- 写 profile `package.json` 的 `dsh.profile.bundles`（层成员通道）只允许**局部原子编辑**：只替换该数组的字节区间，`dependencies`、`patchReload`、未知字段与缩进风格逐字节保留，禁止整体重写（会丢掉用户手工字段）。定位失败或结构异常时必须立即失败并且**不写盘**，禁止猜位置写入。实现见 `core/profile.rs::set_bundle_selected`。
- 停止与端口清理之前必须校验监听进程的命令行形如 dsh（包含 `deepseek-harness`、`bin.ts`、`@deepseek-ai` 这类特征）。无法判定时保留进程并且写入警告日志，禁止按照端口直接结束进程。
- 前端在结构上无法打开任意路径：只能传递闭集枚举（`agents-md` / `context-md` / `skills-root`）或者受管技能的路径。
- 技能导入与更新采用文件级覆盖：上游提供的文件覆盖，本地独有文件保留，上游已删除的文件不删除。检查更新只读，永不自动写盘。
- MCP 危险字段 `failOnStartupError` 的结构化通道不暴露；表达式（`!!js`）行只读。
- 插件面板不得静默改动用户配置：`attribute_inactive_entries` / `record_activation_error` 只归因、只写 `lastError`，**不改启停状态**；禁用与否是用户的决定。启动崩溃路径的自动隔离（`handle_boot_failure`）仅限「端口未就绪且进程已退出」这一症状。
- 禁止修改 `https://github.com/deepseek-ai/deepseek-harness` 的任何代码。
- 禁止读写 `/tmp` 目录。需要中间结果时写入当前目录下已经被 `.gitignore` 忽略的目录。
- 禁止在代码、测试、日志、提交信息中写入密钥、令牌、证书与用户数据。
- `src-tauri/tests/fixtures/` 下的真实快照（`dsh --dump-config` 输出、dsh stderr）**入库之前必须脱敏**：用户名替换为 `<user>`，并确认只含环境变量名（如 `apiKeyEnv: CODEBUDDY_API_KEY`）而不含密钥值。入库前用 `grep` 复核 `Administrator` 出现次数为 0。
- 依赖来源限定为官方 npm registry、GitHub 与官方发布地址。禁止引入陈旧版本或者不稳定版本，版本升级必须先通过兼容验证。

## 六、测试要求

单元测试命令为 `cargo test --manifest-path src-tauri/Cargo.toml --lib`，当前 249 项通过。

离线集成测试属于 CI 门禁，共 16 个测试文件：`config_default_test`、`tray_icon_test`、`concurrency_test`、`icon_window_test`、`path_inject_test`、`github_channel_state_test`、`version_sync_test`、`part_b_compliance_test`、`plugin_pipeline_test`、`mcp_pipeline_test`、`skill_write_pipeline_test`、`skill_import_pipeline_test`、`contract_types_test`、`startup_inactive_entries_test`、`hmr_reload_test`、`plugin_unaddressable_disable_test`。

其中三个文件是「用真实快照锁行为」的回归，修改对应逻辑时必须同步看：

| 测试 | 锁定什么 |
|---|---|
| `startup_inactive_entries_test` | 未激活条目解析（明细含堆栈）、真因提取、跨启动签名稳定、同因即停 |
| `hmr_reload_test` | profile 层 HMR 能力判定（**按行的 `name` 而非段 `owner`**）、装卸生效方式决策 |
| `plugin_unaddressable_disable_test` | 不可按 id 寻址的插件（group + 嵌套）必须放行停用，并走层成员通道 |

网络与环境集成测试带 `#[ignore]` 标记，由夜间流水线执行，失败不阻断 master：`github_tag_test`、`npm_versions_test`、`direct_node_capture_test`、`starting_convergence_e2e`。本地执行时追加 `-- --ignored --nocapture --test-threads=1`。

另有五个真实环境测试不在任何流水线中：`heal_e2e`、`shadow_restore_e2e`、`stale_error_e2e`、`hmr_live_probe`、`plugin_disable_real_profile_probe`。它们读取环境变量 `DSH_LAUNCHER_E2E`，未设置时直接跳过并且返回成功，需要真实 dsh 与真实 profile 环境时手工设置该变量并单独运行。其中两个探针是**只读**的（不写用户 profile、不启停进程），修改 HMR 判定或行可寻址性逻辑后必须在本机跑一遍：

```
$env:DSH_LAUNCHER_E2E=1; cargo test --manifest-path src-tauri/Cargo.toml --test hmr_live_probe -- --nocapture
$env:DSH_LAUNCHER_E2E=1; cargo test --manifest-path src-tauri/Cargo.toml --test plugin_disable_real_profile_probe -- --nocapture
```

`src-tauri/tests/fixtures/` 存放脱敏后的真实快照（`dsh-live-dump-config.sanitized.txt` 为 `--dump-config` 全量输出，`dsh-inactive-entries-stderr.txt` 为 dsh stderr）。它们存在的理由是：某些判定无法靠自造样本发现（自造样本容易两侧一起写错）—— 例如 HMR 行由 `dsh-base` 段**声明**而 `@deepseek-ai/dsh-hmr` 是行的 `name`，初稿按段 `owner` 匹配在真实 dump 上恒判不可用，正是被真机探针抓到的。

前端检查命令为 `npx tsc --noEmit`、`npx tsc -p tsconfig.node.json --noEmit`、`npm run build`。

界面回归命令为 `python scripts/verify-layout.py`（33 项断言）与 `python scripts/verify-csp.py`（8 项断言）。

端到端验收命令为 `pwsh -File scripts/e2e-adr0006.ps1`，三处路径通过参数或者环境变量传入：`-Launcher`（启动器可执行文件，默认 `src-tauri\target\debug\dsh-launcher.exe`）、`-RealDsh`（真实 dsh 命令）、`-DshSrc`（deepseek-harness 源码检出目录，用于只读复用其中的 `dsh-mcp-client`）。缺少任一参数时脚本给出用法说明并以退出码 1 结束。脚本把 `DSH_HOME`、`DSH_AGENTS_HOME`、`LOCALAPPDATA` 指向临时目录，不触碰真实 `~/.dsh` 与 `~/.agents`。

本机没有 deepseek-harness 源码检出目录，因此该端到端脚本未能执行，只验证了缺少参数时的用法提示行为。

`src-tauri/tests/contract_types_test.rs` 对账 Rust DTO 与 TypeScript interface 的字段集合，改动其中一侧而不改动另一侧会导致该测试失败。

测试失败处理：先复现并且定位根因，没有证据不允许修改代码。修复之前按照 `[问题定位]`、`[关键日志证据]`、`[解决方案设计]` 三段编写预案。修复之后按照复现步骤回归验证，回复中附上验证结果。

禁止使用 mock、伪造数据或者仅仅为了让测试通过的处理方式。

本机在 v0.9.14 上的验证结果：249 项单元测试通过，16 个离线集成测试文件全部通过，`version_sync_test` 与 `contract_types_test` 通过，布局回归 33 项全部通过，CSP 回归 8 项全部通过。

## 七、目录说明

| 目录 | 说明 |
|---|---|
| `src/` | 前端源码：`components/` 业务面板、`components/ui/` shadcn/ui 组件、`hooks/` 自定义钩子、`lib/` IPC 封装与工具函数 |
| `src-tauri/src/core/` | 后端核心逻辑：进程、端口、命令执行、配置、日志、工具链、GitHub、托盘，以及 `plugin/`、`mcp/`、`skill/` 三棵子树 |
| `src-tauri/src/commands/` | Tauri IPC 命令薄壳 |
| `src-tauri/src/cli.rs` | 无图形界面的命令行入口 |
| `src-tauri/capabilities/` | Tauri 2 权限声明，按照窗口最小授权 |
| `src-tauri/tests/` | Rust 集成测试与测试数据（`fixtures/` 存放脱敏后的真实快照） |
| `src-tauri/icons/` | 应用图标 |
| `docs/` | `DESIGN.md` 设计总览、`adr/` 架构决策记录、`AUDIT_REPORT_STRICT.md` 审计报告 |
| `scripts/` | 版本递增、版本一致性门禁、图标生成、布局回归、CSP 回归、端到端验收 |
| `.github/workflows/` | CI、Release、Nightly 三条流水线 |
| `png/` | README 界面配图 |
| `dist/` | 前端构建产物（忽略） |
| `dist-bundles/` | 本地打包产物（忽略） |
| `src-tauri/target/` | Rust 构建产物（忽略） |
| `node_modules/` | 前端依赖（忽略） |
| `logs/` | 运行日志（忽略） |
| `.mnemon/` | 记忆工具目录（已被 `.gitignore` 忽略） |

根目录另有 `README.md`、`CONTEXT.md`、`CHANGELOG.md`、`AUDIT_REPORT.md`、`AUDIT_REPORT_TASKBAR_ICON.md`、`FIX_PLAN_ICON.md`、`package.json`、`tsconfig.json`、`vite.config.ts`。

## 八、常见任务

新增功能：

1. 阅读 `CONTEXT.md` 与相关 ADR，确认术语与既有决策。
2. 后端业务逻辑写入 `src-tauri/src/core/`，遵守第四节的分层纪律。
3. IPC 命令写入 `src-tauri/src/commands/`，只能做派发与广播。
4. 在 `src/lib/tauri.ts` 添加对应的类型化封装与 interface。
5. 同步更新 `docs/DESIGN.md` 的模块划分。
6. 补充单元测试与集成测试，运行第二节的全部检查命令。

修复问题：

1. 复现问题并且定位根因，收集日志证据。涉及插件面板报错时，先看 `%LOCALAPPDATA%\dsh-launcher\logs\` 与 `dsh-web-stderr.log` 的 `did not activate` 明细。
2. 按照 `[问题定位]`、`[关键日志证据]`、`[解决方案设计]` 编写预案。
3. **先判定问题归属**：对比 dsh 官方实现（`%APPDATA%\npm\node_modules\@deepseek-ai\dsh`）与启动器代码，分清是上游行为还是启动器缺陷，再决定是否修复。上游行为变化时改注释与文档，不改上游。
4. 按照预案修改代码，回归验证，并且在回复中附上验证结果。

修改插件管理、HMR 判定、行可寻址性或启动健康审查时，必须额外跑：

1. `cargo test --manifest-path src-tauri/Cargo.toml --lib`（纯函数与解析回归）。
2. 第二节的 16 个离线集成测试文件（用真实快照锁行为）。
3. 第五节的两个只读真机探针（确认 fixture 与当前环境未脱节）。

新增判定逻辑时必须同时补「反向哨兵」测试（例如：抹掉行 `name` 后必须判不可用，证明判定真的依赖该字段），不得只写正例。

升级依赖：

1. 确认上游最新稳定版本与本项目的兼容范围。
2. 修改 `package.json` 或者 `src-tauri/Cargo.toml`，运行 `npm install` 或者 `cargo update`。
3. 依次运行类型检查、前端构建、后端静态检查、全部测试。
4. 出现兼容问题、构建失败、运行不稳定时回退到先前确定的版本。

发布版本：

1. 运行 `node scripts/bump-version.mjs --patch|--minor|--major`。
2. 在 `CHANGELOG.md` 顶部插入中文条目。
3. 运行 `node scripts/check-version-sync.mjs` 确认六处一致。
4. 运行第二节的构建与测试命令。
5. 运行 `npm run tauri build`，报告安装包与便携包的绝对路径。

排查故障：

1. 查看 `%LOCALAPPDATA%\dsh-launcher\logs\` 下的日志文件，或者使用界面日志面板。
2. 状态停留在启动中时，检查端口占用与插件报错。
3. 日志出现 `did not activate` 时，看启动健康审查的输出：它会给出明细、未激活条目的直接错误（真因）与归因到的插件名。同一成因第二次出现即判为**持久性故障**并停止自动重启（重启无法修复），不要再加重启次数。
4. 内嵌窗口无法打开时，确认端口监听者的归属。外部进程的访问 token 原理上不可得，需要用户确认接管。
5. 打包之后窗口报 `ERR_CONNECTION_REFUSED` 时，确认构建是否启用 `custom-protocol` 特性。
6. 界面布局异常时运行 `python scripts/verify-layout.py`；样式或者脚本失效时运行 `python scripts/verify-csp.py`。

启动健康审查（`process.rs`）的硬约束：

- 单轮启动只允许置一次重启请求位；每轮启动写结束后重新扫描。
- 同因判定靠「未激活条目的稳定签名」（条目集合 + 描述，**忽略行序与堆栈路径**），签名变化即认为换了成因，允许再试一次。
- 禁止把计数用作唯一防线：旧实现的「终身累计 3 次」会让同一持久性故障白跑满 3 次重启，且满额后任何**无关的**单条 pending 也永不重启。
- 未能读取 stderr 明细时不得重启（避免无依据地反复重启），只记警告。
