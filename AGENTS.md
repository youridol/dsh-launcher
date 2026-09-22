# AGENTS.md

本文件记录 dsh-launcher 项目的强制规则，与全局 `AGENTS.md`（`~/.agents/AGENTS.md`）同时生效。两者冲突时执行更严格且更具体的一方。

## 一、项目概述

dsh-launcher 是 deepseek-harness（`dsh`）的 Windows 桌面启动器与运行环境管理器：把 dsh 的安装、版本切换、启停、插件 / 技能 / MCP 管理、日志查看集中到一个桌面窗口。一切产品标识（名称、包名、版本号）用英文 `dsh-launcher`。

平台：Windows 10 / 11 x64，Tauri 2 + WebView2。单机桌面用户，无服务端、无账户体系、无多用户权限模型。

本产品不改动 deepseek-harness 源码，只使用其官方命令行、npm 包与 GitHub 标签。

入口与分层：

| 入口 / 层 | 路径 | 职责 |
|---|---|---|
| 二进制入口 | `src-tauri/src/main.rs` | 判定进入命令行模式或图形界面 |
| 应用装配 | `src-tauri/src/lib.rs` | 状态注册、系统托盘、事件、`invoke_handler`、崩溃处理 |
| 命令行入口 | `src-tauri/src/cli.rs` | 无图形界面的 `plugin` / `skill` / `mcp` 子命令 |
| 核心逻辑 | `src-tauri/src/core/` | 唯一允许接触操作系统与 dsh 的层 |
| IPC 命令 | `src-tauri/src/commands/` | Tauri 命令薄壳，只做后台线程派发与事件广播 |
| 业务面板 | `src/components/` | 状态、版本、工具链、插件、技能、MCP、日志、设置 |
| IPC 封装 | `src/lib/tauri.ts` | 与 Rust 命令一一对应的类型化封装 |
| 前端入口 | `src/main.tsx` 至 `src/App.tsx` | 界面渲染与交互 |

`core/plugin/` 子树的分工是强制的：

| 文件 | 职责 |
|---|---|
| `mod.rs` | 服务门面：状态机 + 受管区块 + 官方通道调用 + 幂等/回滚 + 两层启停通道编排 |
| `state.rs` | 生命周期状态机（纯函数，含 `RowState` 与 `is_directly_addressable()`） |
| `spec.rs` | 依赖 spec 分类与解析 |
| `registry.rs` | 插件注册表（`%APPDATA%\dsh-launcher\plugins.json`，缓存，磁盘为事实源） |
| `managed.rs` | 受管区块通用层（marker 家族 + 同文件写锁 + 原子写） |
| `dump.rs` | `dsh --dump-config` 行级解析（含嵌套行与 `group` 识别）+ MCP 行提取 |
| `reload.rs` | profile 层 HMR 能力判定 + 装卸生效方式决策（只做判定与只读探测） |
| `sync.rs` | upstream 同步计划生成 |

外部服务：npm registry（npm 通道装包）、GitHub（tag 查询 / clone / 发布文件下载）、本机 dsh Web GUI（默认 `http://127.0.0.1:3080`）。

数据存储：

| 用途 | 位置 |
|---|---|
| 启动器配置 / 插件注册表 / 技能来源 | `%APPDATA%\dsh-launcher\{config.json, plugins.json, skill-sources.json}` |
| 日志 | `%LOCALAPPDATA%\dsh-launcher\logs\<日期>.log` |
| 备份 / 工具链 / GitHub 通道安装目录 | `%LOCALAPPDATA%\dsh-launcher\{backups, toolchain, github-dsh\deepseek-harness}` |
| dsh 数据目录 | `DSH_HOME`（默认 `%USERPROFILE%\.dsh`），只读展示、不接管 |

其余目录：`src/` 前端源码（`components/` 面板、`components/ui/` shadcn 组件、`hooks/`、`lib/`）；`src-tauri/capabilities/` Tauri 2 权限声明（按窗口最小授权）；`src-tauri/tests/` 集成测试与测试数据（`fixtures/` 存脱敏真实快照）；`src-tauri/icons/` 应用图标；`docs/`（`DESIGN.md`、`adr/`、`AUDIT_REPORT_STRICT.md`）；`scripts/`（版本递增、版本门禁、图标生成、布局回归、CSP 回归、端到端验收）；`.github/workflows/`（CI、Release、Nightly）；`png/` README 配图；`dist/`、`dist-bundles/`、`src-tauri/target/`、`node_modules/`、`logs/`、`.mnemon/`（构建产物、依赖、日志与本地记忆工具状态，全部忽略）。

根目录另有 `README.md`、`CONTEXT.md`、`CHANGELOG.md`、`AUDIT_REPORT.md`、`AUDIT_REPORT_TASKBAR_ICON.md`、`FIX_PLAN_ICON.md`、`package.json`、`tsconfig.json`、`vite.config.ts`。

词表见 `CONTEXT.md`，设计总览见 `docs/DESIGN.md`，架构决策见 `docs/adr/`（ADR-0001 至 ADR-0009）。

## 二、构建命令

命令以本节为唯一真相源。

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
| 端到端验收 | `pwsh -File scripts/e2e-adr0006.ps1 -Launcher <启动器路径> -RealDsh <dsh 命令路径> -DshSrc <源码目录>` |

打包必须用 `npm run tauri build`。裸 `cargo build --release` 不启用 `custom-protocol`，产物停在开发模式（不加载内嵌前端资源，改连 `http://localhost:1420`，窗口报 `ERR_CONNECTION_REFUSED`）；直接调 cargo 时加 `--features custom-protocol`。自检：`src-tauri/target/release/build/dsh-launcher-*/out/tauri-codegen-assets/` 存在即已内嵌前端。

`verify-layout.py` 与 `verify-csp.py` 都需要 Python playwright。布局回归访问 `http://localhost:4173`，需先 `npx vite preview --port 4173`；CSP 回归自起随机端口静态服务加载 `dist/`，只需先 `npm run build`。

`npm run tauri build` 在 release 下会输出一条 `#[warn(linker_messages)]`（链接器报告生成 `.dll.lib` / `.dll.exp`）：来自链接器，不是代码质量问题，`cargo check` 保持零警告。

## 三、发布版本规范

版本号采用十进一递进，不是语义化版本（ADR-0004）：`X.Y.Z` 递增时 `Z` 加一，`Z` 过 9 则 `Y` 加一、`Z` 归零，`Y` 过 9 同理进 `X`。当前版本 `0.9.14`。

版本号必须同步五个文件、六处位置且全部一致：

| 文件 | 位置 |
|---|---|
| `package.json` | `version` |
| `package-lock.json` | 顶层 `version`；`packages[""]` 的 `version` |
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `src-tauri/Cargo.lock` | `dsh-launcher` 条目紧随的 `version` |

版本变更唯一入口是 `node scripts/bump-version.mjs --patch|--minor|--major`；六处不一致时它以退出码 1 结束。手工改 `package.json` 会造成漂移（历史上 `package-lock.json` 曾停在 `0.7.1`、其余为 `0.9.0`，直接阻断发布）。一致性由 `scripts/check-version-sync.mjs`（CI 门禁）与 `src-tauri/tests/version_sync_test.rs` 两套独立实现共同守护。

`CHANGELOG.md` 顶部插入中文条目，标题 `## [vX.Y.Z] - YYYY-MM-DD`，其下 `### 变更` 与条目列表。

发布顺序：版本递增 → 版本一致性门禁 → 类型检查 → 前端构建 → `cargo check` 零警告 → 全部测试 → `npm run tauri build`。

发布产物：

| 产物 | 路径 |
|---|---|
| 安装包 | `src-tauri/target/release/bundle/nsis/dsh-launcher_<版本>_x64-setup.exe` |
| 便携包 | `src-tauri/target/release/dsh-launcher.exe` 压缩得到的 `dsh-launcher_<版本>_x64_portable.zip` |
| 校验和 | `SHA256SUMS.txt` |

发布完成必须报告两个产物的绝对路径。本产品不做代码签名，用户侧以 `SHA256SUMS.txt` 核对。

提交与发布之前排除全部非源码产物：`dist/`、`dist-bundles/`、`src-tauri/target/`、`node_modules/`、`*.tsbuildinfo`、`logs/`、`.mnemon/` 已被 `.gitignore` 忽略，禁止入库。

只有文档、注释、`AGENTS.md` 变更可以跳过版本递增，编译验证仍然必须通过。

## 四、代码风格

技术栈：Rust（edition 2021、Tauri 2）；TypeScript、React 19、Tailwind CSS 4、shadcn/ui（base-nova，界面基元来自 `@base-ui/react`）。

命名：identifier 一律保留英文原名，禁止翻译。Rust 下划线小写，TypeScript 小驼峰，组件大驼峰。`src-tauri/tests/` 下的 Rust 测试函数名可以用中文（仓库现有写法即如此）。

注释一律中文，术语保留英文，说明设计原因与官方约束。仓库未配置 Prettier、ESLint、Biome、rustfmt，格式以现有代码为准。禁止 TODO 与占位符。

分层纪律，违反视为架构缺陷：

| 约束 | 位置 |
|---|---|
| 唯一调用 `dsh` 与 `pnpm`、唯一读写 profile 文件的适配器 | `core/profile.rs` |
| 唯一解析 `DSH_HOME` 与 agentsHome 的实现 | `core/dshhome.rs` |
| 唯一解析 `dsh --dump-config` 的实现（行 id / `disabled` / `group` / 嵌套） | `core/plugin/dump.rs` |
| profile 写入只有两类入口：`managed.rs::apply_block`（受管区块，失败回滚）与 `profile.rs::set_bundle_selected`（层成员）。其他模块不得直接写 profile 文件 | `core/plugin/managed.rs`、`core/profile.rs` |
| `reload.rs` 只做判定与只读探测，不碰进程也不改文件 | `core/plugin/reload.rs` |
| `commands/` 只做后台线程派发与事件广播，业务逻辑全部在 `core/` | `commands/*.rs` |
| 前端不得传递任意路径，只能传递闭集枚举或受管根内的路径 | `core/skill/editor.rs` |
| GitHub 通道安装后必须无条件跟随一次 `dsh plugin install` 收敛；插件安装时若包声明了 `dsh.bundle` 但未被对账进 `dsh.profile.bundles`，必须重试收敛，仍不生效则回滚 | `core/github.rs`、`core/plugin/mod.rs` |

**插件启停必须实现两条通道**，按行可寻址性选择（ADR-0005 D3 / D3b）：

1. **补丁层**：存在 `RowState::is_directly_addressable()` 为真的行时，写 profile `cordis.patch.yml` 的受管区块（`disabled`），dsh 热重载。
2. **层成员**：全部行不可按 id 寻址时（`!!js` 表达式行 / 嵌套行 / `group` 行），按官方语义把包名从 `dsh.profile.bundles` 移除（依赖保留）。官方依据 `dsh-plugin-manager::setBundleEnabled`：其注释明确「补丁编辑」与「插件开关」是两条独立通道。

只实现通道 1 会让「group 行 + 成员全嵌套」的插件（实测 `dsh-mnemon`：1 group + 8 nested）永久无法停用，并报出误导性的「全部行由 `!!js` 表达式控制」。

**装卸生效方式必须按官方 HMR 能力决定**（ADR-0005 D7 修订）：

| 条件 | 计划 | 行为 |
|---|---|---|
| dsh 未运行 | `DiskOnly` | 不停止、不启动 |
| dsh 存活（`Running` 或 `Starting`）且 profile 层 HMR 可用 | `HotApply` | 不停止、不重启；操作后用 `dsh --dump-config` 摘要校验，未生效才回退重启 |
| dsh 存活但 HMR 不可用 | `RestartTransaction` | 官方 stop → 变更 → start |

`Starting` 必须与 `Running` 同等视为存活态（按 `Running | Starting` 停止会杀掉正在冷启动的实例）。`OpResult.reload` 是生效方式（`hot-apply` / `disk-only` / `restart-required`），与 `restarted`（是否重启过）不是一回事，禁止混用。

**安装进度反馈不得依赖子进程逐行输出**：`npm` / `pnpm` 的进度条是 TTY-only 的 stderr gauge，管道重定向下不输出（实测 npm 11 安装 dsh 耗时 73 秒，非 warn 行只有 3 行）。必须用心跳估时曲线（`commands/version.rs::npm_heartbeat_percent`），满足四条硬契约：第 1 秒离开 0、单调不减、永不触及 100（完成由 `Done/100` 收尾）、真实安装窗口内无长平台期；改曲线必须同步更新 `process.rs` 的曲线契约测试。

异步并发：所有耗时操作异步并发，禁止串行阻塞。子进程一律无窗口启动（`CREATE_NO_WINDOW`）。输入输出、网络访问、大量计算放后台线程，界面用独立线程。

错误处理：立即失败。出错位置直接结束并报告原因，禁止捕获后继续执行，禁止回退到替代路径。

日志：统一写入 `%LOCALAPPDATA%\dsh-launcher\logs\`，按天轮转、单文件 10MB 分割、保留 30 天。dsh 的 stdout / stderr 重定向到文件后按尾读取（解决 Windows 管道缓冲导致 token 延迟）。

## 五、安全注意事项

- `DSH_HOME`（默认 `%USERPROFILE%\.dsh`）只读展示、不接管。卸载默认保留（`keep_dsh_home_on_uninstall` 默认开）。仅在用户关闭该开关后才可删除，删除前校验目录特征（含 `profiles/` 或 `settings.yaml`），不像 dsh 数据就拒绝删除。
- GitHub Token 落盘前用 Windows DPAPI 加密，密文带 `dpapi1:` 前缀：**加密失败时取消保存**（防明文写盘），**解密失败时置空并标记状态**（禁静默回退明文）。Token 不写入日志。
- dsh 配置文件只允许修改 marker 包裹的受管区块，区块之外逐字节保留。
- 写 `dsh.profile.bundles`（层成员通道）只允许**局部原子编辑**：只替换该数组的字节区间，`dependencies`、`patchReload`、未知字段与缩进风格逐字节保留，禁止整体重写（会丢用户手工字段）。定位失败或结构异常必须立即失败且**不写盘**，禁止猜位置写入（`core/profile.rs::set_bundle_selected`）。
- 停止与端口清理前必须校验监听进程命令行形如 dsh（含 `deepseek-harness`、`bin.ts`、`@deepseek-ai` 这类特征）。无法判定时保留进程并写警告日志，禁止按端口直接结束进程。
- 前端在结构上无法打开任意路径：只能传递闭集枚举（`agents-md` / `context-md` / `skills-root`）或受管技能的路径。
- 技能导入与更新采用文件级覆盖：上游提供的文件覆盖，本地独有文件保留，上游已删除的文件不删除。检查更新只读，永不自动写盘。
- MCP 危险字段 `failOnStartupError` 的结构化通道不暴露；表达式（`!!js`）行只读。
- 插件面板不得静默改动用户配置：`attribute_inactive_entries` / `record_activation_error` 只归因、只写 `lastError`，**不改启停状态**。启动崩溃路径的自动隔离（`handle_boot_failure`）仅限「端口未就绪且进程已退出」。
- 禁止修改 `https://github.com/deepseek-ai/deepseek-harness` 的任何代码。
- 禁止读写 `/tmp`。需要中间结果时写入当前目录下已被 `.gitignore` 忽略的目录。
- 禁止在代码、测试、日志、提交信息中写入密钥、令牌、证书与用户数据。
- `src-tauri/tests/fixtures/` 下的真实快照**入库前必须脱敏**：用户名替换为 `<user>`，确认只含环境变量名（如 `apiKeyEnv: CODEBUDDY_API_KEY`）不含密钥值，并用 `grep` 复核用户名出现次数为 0。
- 依赖来源限定为官方 npm registry、GitHub 与官方发布地址。禁止陈旧或不稳定版本，版本升级必须先通过兼容验证。

## 六、测试要求

单元测试：`cargo test --lib`，当前 249 项通过。

离线集成测试属 CI 门禁，共 16 个文件：`config_default_test`、`tray_icon_test`、`concurrency_test`、`icon_window_test`、`path_inject_test`、`github_channel_state_test`、`version_sync_test`、`part_b_compliance_test`、`plugin_pipeline_test`、`mcp_pipeline_test`、`skill_write_pipeline_test`、`skill_import_pipeline_test`、`contract_types_test`、`startup_inactive_entries_test`、`hmr_reload_test`、`plugin_unaddressable_disable_test`。

其中三个用**真实快照锁行为**，改对应逻辑时必须同步看：

| 测试 | 锁定什么 |
|---|---|
| `startup_inactive_entries_test` | 未激活条目解析（明细含堆栈）、真因提取、跨启动签名稳定、同因即停 |
| `hmr_reload_test` | profile 层 HMR 能力判定（**按行的 `name` 而非段 `owner`**）、装卸生效方式决策 |
| `plugin_unaddressable_disable_test` | 不可按 id 寻址的插件（group + 嵌套）必须放行停用并走层成员通道 |

网络与环境集成测试带 `#[ignore]`，由夜间流水线执行，失败不阻断 master：`github_tag_test`、`npm_versions_test`、`direct_node_capture_test`、`starting_convergence_e2e`。本地跑时追加 `-- --ignored --nocapture --test-threads=1`。

另有五个真实环境测试不在任何流水线中：`heal_e2e`、`shadow_restore_e2e`、`stale_error_e2e`、`hmr_live_probe`、`plugin_disable_real_profile_probe`。它们读 `DSH_LAUNCHER_E2E`，未设置时跳过并返回成功，需要真实 dsh 与真实 profile 时手工设置后单独运行。其中两个探针**只读**（不写用户 profile、不启停进程），改 HMR 判定或行可寻址性逻辑后必须在本机跑一遍：

```powershell
$env:DSH_LAUNCHER_E2E=1; cargo test --manifest-path src-tauri/Cargo.toml --test hmr_live_probe -- --nocapture
$env:DSH_LAUNCHER_E2E=1; cargo test --manifest-path src-tauri/Cargo.toml --test plugin_disable_real_profile_probe -- --nocapture
```

`fixtures/` 存放脱敏真实快照（`dsh-live-dump-config.sanitized.txt` 为 `--dump-config` 全量输出，`dsh-inactive-entries-stderr.txt` 为 dsh stderr）。理由：某些判定无法靠自造样本发现（自造样本容易两侧一起写错）—— HMR 行由 `dsh-base` 段**声明**、`@deepseek-ai/dsh-hmr` 是行的 `name`，按段 `owner` 匹配会在真实 dump 上恒判不可用。

`contract_types_test.rs` 对账 Rust DTO 与 TypeScript interface 的字段集合，只改一侧会导致失败。

`e2e-adr0006.ps1` 三处路径可传参或用环境变量：`-Launcher`（默认 `src-tauri\target\debug\dsh-launcher.exe`）、`-RealDsh`、`-DshSrc`（只读复用其中的 `dsh-mcp-client`）。缺任一参数时给出用法并以退出码 1 结束。脚本把 `DSH_HOME`、`DSH_AGENTS_HOME`、`LOCALAPPDATA` 指向临时目录，不碰真实 `~/.dsh` 与 `~/.agents`。本机没有 deepseek-harness 源码检出目录，该脚本未能执行，只验证了缺参时的用法提示。

测试失败处理：先复现并定位根因，没有证据不允许改代码。修复前按 `[问题定位]`、`[关键日志证据]`、`[解决方案设计]` 三段写预案；修复后按复现步骤回归验证，回复附验证结果。禁止 mock、伪造数据或仅为让测试通过的处理方式。

**验证基线（v0.9.14）**：`cargo check --all-targets` 零警告；两个 tsc 检查退出码 0；`npm run build` 成功；版本一致性六处为 `0.9.14`；249 项单元测试通过；16 个离线集成测试文件全通过；布局回归 33 项、CSP 回归 8 项全通过。

## 七、常见任务

命令见第二节，此处只写流程。

**新增功能**：读 `CONTEXT.md` 与相关 ADR 确认术语与既有决策 → 后端业务逻辑写 `core/`（遵守第四节分层纪律）→ IPC 命令写 `commands/`（只派发与广播）→ 在 `src/lib/tauri.ts` 加类型化封装与 interface → 同步 `docs/DESIGN.md` 模块划分 → 补单元与集成测试并跑第二节全部检查。

**修复问题**：

1. 复现并定位根因，收集日志证据。插件面板报错先看 `%LOCALAPPDATA%\dsh-launcher\logs\` 与 `dsh-web-stderr.log` 的 `did not activate` 明细。
2. 按 `[问题定位]`、`[关键日志证据]`、`[解决方案设计]` 写预案。
3. **先判定问题归属**：对比 dsh 官方实现（`%APPDATA%\npm\node_modules\@deepseek-ai\dsh`）与启动器代码，分清上游行为与启动器缺陷。上游行为变化时改注释与文档，不改上游。
4. 按预案改代码，回归验证，回复附验证结果。
5. 改插件管理、HMR 判定、行可寻址性或启动健康审查时，额外跑：lib 单测 → 16 个离线集成测试文件 → 上面两个只读真机探针（确认 fixture 与当前环境未脱节）。
6. 新增判定逻辑必须同时补**反向哨兵**测试（如抹掉行 `name` 后必须判不可用，证明判定真的依赖该字段），不得只写正例。

**升级依赖**：确认上游最新稳定版本与兼容范围 → 改 `package.json` 或 `src-tauri/Cargo.toml` 并 `npm install` / `cargo update` → 跑第二节全部检查 → 出现兼容问题、构建失败或运行不稳定时回退到先前确定的版本。

**发布版本**：版本递增 → `CHANGELOG.md` 顶部加中文条目 → 版本一致性门禁 → 第二节的构建与测试 → `npm run tauri build` → 报告安装包与便携包绝对路径。

**排查故障**：

1. 看 `%LOCALAPPDATA%\dsh-launcher\logs\` 或界面日志面板。
2. 状态停在启动中：检查端口占用与插件报错。
3. 日志出现 `did not activate`：看启动健康审查输出（明细、未激活条目的直接错误即真因、归因到的插件名）。同一成因第二次出现即判**持久性故障**并停止自动重启（重启无法修复），不要加重启次数。
4. 内嵌窗口打不开：确认端口监听者归属。外部进程的访问 token 原理上不可得，需用户确认接管。
5. 打包后窗口报 `ERR_CONNECTION_REFUSED`：确认构建启用了 `custom-protocol`。
6. 布局异常跑 `verify-layout.py`，样式或脚本失效跑 `verify-csp.py`。

启动健康审查（`process.rs`）的硬约束：

- 单轮启动只允许置一次重启请求位；每轮启动写结束后重新扫描。
- 同因判定靠「未激活条目的稳定签名」（条目集合 + 描述，**忽略行序与堆栈路径**）；签名变化即认为换了成因，允许再试一次。
- 禁止把计数当唯一防线：旧实现的「终身累计 3 次」会让同一持久性故障白跑满 3 次，且满额后任何**无关的**单条 pending 也永不重启。
- 未能读取 stderr 明细时不得重启（避免无依据地反复重启），只记警告。
