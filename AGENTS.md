# AGENTS.md

本文件是 dsh-launcher 的强制规则与事实基线，与全局 `~/.dsh/AGENTS.md` 同时生效；冲突时执行更严格、更具体的一方。文末「零、取证纪律」约束本文自身：任何数字与结论都以代码和运行结果为准。

## 零、取证纪律

1. 本文所有断言先查代码、配置、依赖与运行结果再采信；文档写「有功能」「支持参数」不算证据，查不到调用点按不存在处理。
2. 取信顺序：运行时行为 → 网络流量 → 对外提供的资源 → 进程配置 → 持久化状态 → 生成的产物 → 受版本管理的源码 → 注释与死代码。
3. **源码定位一律给符号名，不给行号**。行号随每次改动漂移，是过期精确数字的典型来源。
4. 数字类断言必须带取证时间点；环境变化后重新取证，不沿用旧值。
5. 改了行为、命令、路径、依赖、测试覆盖面，同一次改动内同步本文件与相关 `.md`。

## 一、项目概述

dsh-launcher 是 deepseek-harness（`dsh`）的 Windows 桌面启动器与运行环境管理器：安装、版本切换、启停、插件 / 技能 / MCP 管理、日志查看集中在一个窗口。产品标识（名称、包名、版本号）统一用英文 `dsh-launcher`。

平台：Windows 10 / 11 x64，Tauri 2 + WebView2。单机桌面，无服务端、无账户、无多用户权限模型。不改动 deepseek-harness 源码，只用其官方 CLI、npm 包与 GitHub 标签。

| 入口 / 层 | 路径 | 职责 |
|---|---|---|
| 二进制入口 | `src-tauri/src/main.rs` | 判定进命令行模式或图形界面 |
| 应用装配 | `src-tauri/src/lib.rs` | 状态注册、托盘、事件、`invoke_handler`、崩溃处理 |
| 命令行入口 | `src-tauri/src/cli.rs` | 无图形界面的 `plugin` / `skill` / `mcp` 子命令 |
| 核心逻辑 | `src-tauri/src/core/` | 唯一允许接触操作系统与 dsh 的层 |
| IPC 命令 | `src-tauri/src/commands/` | Tauri 命令薄壳，只做后台线程派发与事件广播 |
| 业务面板 | `src/components/` | 状态、版本、工具链、插件、技能、MCP、日志、设置 |
| IPC 封装 | `src/lib/tauri.ts` | 与 Rust 命令一一对应的类型化封装 |
| 前端入口 | `src/main.tsx` 至 `src/App.tsx` | 界面渲染与交互 |

当前规模（2026-12-13 取证）：Rust `src-tauri/src/` 53 文件 29301 行；前端 `src/` 35 文件 8929 行；`src-tauri/tests/` 27 文件 5559 行；Tauri 命令 60 个（`lib.rs` 的 `generate_handler!` 与 `src/lib/tauri.ts` 的 invoke 封装都是 60，实测相等）；事件 7 个：`log://line`（常量定义在 `core/logging.rs::LOG_EVENT`），`install://progress`、`version://changed`、`toolchain://changed`、`plugin://changed`、`skill://changed`、`mcp://changed`（常量在 `core/events.rs`）。

`core/plugin/` 子树分工是强制的：

| 文件 | 职责 |
|---|---|
| `mod.rs` | 服务门面：状态机 + 受管区块 + 官方通道调用 + 幂等/回滚 + 两条启停通道编排 |
| `state.rs` | 生命周期状态机（纯函数，含 `RowState` 与 `is_directly_addressable()`） |
| `spec.rs` | 依赖 spec 分类与解析 |
| `registry.rs` | 插件注册表（`%APPDATA%\dsh-launcher\plugins.json`，缓存，磁盘为事实源） |
| `managed.rs` | 受管区块通用层（marker 家族 + 同文件写锁 + 原子写 + `validate_row_id` / `yaml_quote`） |
| `dump.rs` | `dsh --dump-config` 行级解析（行 id / `disabled` / `group` / 嵌套行）+ MCP 行提取 |
| `reload.rs` | profile 层 HMR 能力判定 + 装卸生效方式决策（只判定、只只读探测） |
| `sync.rs` | upstream 同步计划生成 |

外部服务：npm registry（npm 通道装包）、GitHub（tag 查询 / clone / 发布文件下载）、本机 dsh Web GUI（`http://<host>:3080`，`host` 默认自动检测本机网卡地址）。

数据存储：

| 用途 | 位置 |
|---|---|
| 启动器配置 / 插件注册表 / 技能来源 | `%APPDATA%\dsh-launcher\{config.json, plugins.json, skill-sources.json}` |
| 日志 | `%LOCALAPPDATA%\dsh-launcher\logs\<日期>.log[.N]` |
| 备份 / 工具链 / GitHub 通道安装目录 | `%LOCALAPPDATA%\dsh-launcher\{backups, toolchain, github-dsh\deepseek-harness}` |
| dsh 数据目录 | `DSH_HOME`（默认 `%USERPROFILE%\.dsh`），只读展示、不接管 |

`config.json` 的 18 个落盘字段见 `core/config.rs::AppConfig`：`host`、`port`、三类镜像（`npm_registry` / `github_mirror` / `node_mirror`）、`github_token`、三工具目标版本 `node_version` / `git_version` / `python_version`（工具链面板可填，空值分别由 `AppConfig::effective_node_version` / `effective_git_version` / `effective_python_version` 取默认）、7 个开关（`close_exits` / `minimize_to_tray` / `keep_dsh_on_exit` / `keep_dsh_home_on_uninstall` / `auto_start_dsh` / `auto_open_browser` / `auto_sync_plugins`）、`editor_command` 与 `editor_prompt_seen`；另有不落盘的派生视图字段 `host_auto`（配置视图告诉前端是否处于自动检测，`AppConfig` 共 19 个字段）。

`host` 为 dsh web 监听地址：空值表示自动检测默认路由所在网卡的具体 IPv4（`core::port::detect_primary_ip`，结果缓存），也可由状态卡显式指定本机 IPv4/IPv6。启动参数固定携带 `--host <host>`；dsh 官方拒绝通配地址，启动前由 `core::port::check_bind` 校验地址属于本机且端口可绑定。端口探活、URL 捕获、内嵌窗口主机校验都必须带上该地址，不能写死 127.0.0.1。

工具链面板版面约定：列定义单源在 `src/index.css` 的 `.tc-*` 与 `--tc-*`（行内间距 8px、区块间距 12px、行高 36px，均落 4px 网格）；三档按**容器宽度**（≥640 六列 / 480–639 信息组+操作组 / <480 堆叠），组件内不得写列宽。面板位于 `.app-main` 卡片内，主区最小 320px 减去主区与卡片各 16px 内边距 → 可用宽度极限约 **256px**，即窄档实测下界。

其余目录：`src/components/ui/` shadcn 组件；`src/hooks/`；`src/lib/`；`src-tauri/capabilities/`（`default.json` 授主窗口，`dsh-web-gui.json` 只授内嵌 GUI 窗口 `opener:default` + loopback remote，远程页面无 IPC）；`src-tauri/tests/`（`fixtures/` 存脱敏真实快照）；`src-tauri/icons/`（`tray.png` 为托盘专用、方块占满画布；`32x32.png` 等为 bundle 图标）；`docs/`（`DESIGN.md`、`adr/`、`AUDIT_REPORT_STRICT.md`、`MIGRATION-2026-12-07.md`、`LESSONS-2026-12-07.md`）；`scripts/`（`generate-icons.ps1` 生成 bundle 图标，`generate-tray-icon.py` 生成托盘图标）；`.github/workflows/`（ci / release / nightly）；`png/`（README 配图）；`dist/`、`dist-bundles/`、`src-tauri/target/`、`node_modules/`、`logs/`、`.mnemon/` 全部忽略。

根目录另有 `README.md`、`CONTEXT.md`、`CHANGELOG.md`、`AUDIT_REPORT.md`、`AUDIT_REPORT_TASKBAR_ICON.md`、`FIX_PLAN_ICON.md`、`LICENSE`、`SHA256SUMS.txt`、`components.json`、`index.html`、`tsconfig.json`、`tsconfig.node.json`、`vite.config.ts`。

词表见 `CONTEXT.md`，设计总览见 `docs/DESIGN.md`，架构决策见 `docs/adr/`（ADR-0001 至 ADR-0009）。

## 二、构建命令

命令以本节为唯一真相源。全新检出无 `node_modules`，任何 npm 相关命令前先装依赖。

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
| 工具链面板几何回归 | `python scripts/verify-toolchain-layout.py` |
| CSP 回归 | `python scripts/verify-csp.py` |
| 端到端验收 | `pwsh -File scripts/e2e-adr0006.ps1 -Launcher <启动器路径> -RealDsh <dsh 命令路径> -DshSrc <源码目录>` |

`npm install` 必须带 `--include=dev`：本机 `.npmrc` 可能含 `omit=dev`，漏装会让 `tsc` / `vite` / playwright 全部不可用（实测症状是 `npx tsc` 装成同名的废弃 `tsc@2.0.4` 包并报「This is not the tsc command you are looking for」）。

打包必须用 `npm run tauri build`。裸 `cargo build --release` 不启用 `custom-protocol`，产物停在开发模式（不加载内嵌前端资源，改连 `http://localhost:1420`，窗口报 `ERR_CONNECTION_REFUSED`）；直接调 cargo 时加 `--features custom-protocol`。自检：`src-tauri/target/release/build/dsh-launcher/<hash>/out/tauri-codegen-assets/` 存在（内含 `.html` / `.js` / `.css` / 字体）即已内嵌前端。2026-12-07 实测路径为 `build/dsh-launcher/c29e94c9cf17369e/out/tauri-codegen-assets/`。

两个回归脚本都需要 Python playwright：

- `verify-layout.py` 访问 `http://localhost:4173`，先 `npx vite preview --port 4173`；
- `verify-toolchain-layout.py` 自起随机端口加载 `dist/?tc-fixture`，只需先 `npm run build`，输出 15 项几何断言；
- `verify-csp.py` 自起随机端口静态服务加载 `dist/`，只需先 `npm run build`。

两条分别输出 33 项 / 8 项断言，输出 UTF-8 中文；Windows 控制台乱码时设 `$env:PYTHONIOENCODING='utf-8'`。

`npm run tauri build` 在 release 下输出一条 `#[warn(linker_messages)]`（链接器报 `.dll.lib` / `.dll.exp`）：来自链接器，不是代码质量问题，`cargo check` 保持零警告。

## 三、发布版本规范

版本号采用十进一递进，不是语义化版本（ADR-0004）：`X.Y.Z` 递增时 `Z` 加一，`Z` 过 9 则 `Y` 加一、`Z` 归零，`Y` 过 9 进 `X`。当前版本 `0.9.24`（2026-12-13 取证）。

版本号必须同步五个文件、六处位置且全部一致：

| 文件 | 位置 |
|---|---|
| `package.json` | `version` |
| `package-lock.json` | 顶层 `version`；`packages[""]` 的 `version` |
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `src-tauri/Cargo.lock` | `dsh-launcher` 条目紧随的 `version` |

唯一入口是 `node scripts/bump-version.mjs --patch|--minor|--major`（默认 `--patch`）；六处不一致时它以退出码 1 结束。手工改 `package.json` 会造成漂移（历史事故：`package-lock.json` 停在 `0.7.1`、其余 `0.9.0`，直接阻断发布）。一致性由 `scripts/check-version-sync.mjs`（CI 门禁）与 `src-tauri/tests/version_sync_test.rs` 两套独立实现共同守护：脚本用正则，测试用逐行/JSON 解析，任一侧写错另一侧仍能发现。

`CHANGELOG.md` 顶部插入中文条目，标题 `## [X.Y.Z] - YYYY-MM-DD`（不带 `v` 前缀），其下 `### 变更` 与条目列表。

发布顺序：版本递增 → 版本一致性门禁 → 两个 tsc 检查 → 前端构建 → `cargo check` 零警告 → 全部测试 → `npm run tauri build`。

| 产物 | 路径 |
|---|---|
| 安装包 | `src-tauri/target/release/bundle/nsis/dsh-launcher_<版本>_x64-setup.exe` |
| 便携包 | `src-tauri/target/release/dsh-launcher.exe` 压缩得到的 `dsh-launcher_<版本>_x64_portable.zip` |
| 校验和 | `SHA256SUMS.txt` |

发布完成必须报告两个产物的绝对路径。本产品不做代码签名（产品决策，ADR-0009 ENG-05），用户侧以 `SHA256SUMS.txt` 核对。

提交与发布前排除全部非源码产物：`dist/`、`dist-bundles/`、`src-tauri/target/`、`node_modules/`、`*.tsbuildinfo`、`logs/`、`.mnemon/` 已被 `.gitignore` 忽略，禁止入库。

只有文档、注释、`AGENTS.md` 变更可跳过版本递增，编译验证仍必须通过。

## 四、代码风格

技术栈：Rust（edition 2021、Tauri 2）；TypeScript、React 19、Tailwind CSS 4、shadcn/ui（base-nova，界面基元来自 `@base-ui/react`）。`Cargo.toml` 未声明 `rust-version`；本机实测 `rustc 1.100.1`。

命名：identifier 一律保留英文原名，禁止翻译。Rust 下划线小写，TypeScript 小驼峰，组件大驼峰。`src-tauri/tests/` 下的 Rust 测试函数名可以用中文。

注释一律中文，术语保留英文，说明设计原因与官方约束。仓库未配置 Prettier、ESLint、Biome、rustfmt，格式以现有代码为准。禁止 TODO 与占位符。

分层纪律，违反视为架构缺陷：

| 约束 | 位置 |
|---|---|
| 唯一调用 `dsh` 与 `pnpm`、唯一读写 profile 文件的适配器 | `core/profile.rs` |
| 唯一解析 `DSH_HOME` / agentsHome 与官方扫描根常量的实现 | `core/dshhome.rs` |
| 唯一解析 `dsh --dump-config` 的实现 | `core/plugin/dump.rs` |
| 唯一解析与渲染受管 MCP 区块的实现 | `core/mcp/block.rs` |
| 唯一改写 SKILL.md frontmatter 的实现（纯函数、零 IO） | `core/skill/frontmatter.rs` |
| profile 写入只有两类入口：`managed.rs::apply_block`（受管区块，失败回滚）与 `profile.rs::set_bundle_selected`（层成员）。其他模块不得直接写 profile 文件 | `core/plugin/managed.rs`、`core/profile.rs` |
| `reload.rs` 只做判定与只读探测，不碰进程也不改文件 | `core/plugin/reload.rs` |
| `commands/` 只做后台线程派发与事件广播，业务逻辑全在 `core/` | `commands/*.rs` |
| 前端不得传递任意路径，只能传闭集枚举或受管根内的路径 | `core/skill/editor.rs` |
| GitHub 通道安装后必须无条件跟随一次 `dsh plugin install` 收敛；插件声明了 `dsh.bundle` 却未被对账进 `dsh.profile.bundles` 时必须重试收敛，仍不生效则回滚 | `core/github.rs`、`core/plugin/mod.rs` |
| 安装取消只有一套原语：全局单槽位 + 取消令牌 + RAII 释放；任何长任务（npm/pnpm/git/dsh）都必须接受令牌，置位后 200ms 内杀进程树并返回 `cancelled`，不得只在界面置灰 | `core/install_task.rs`、`core/stream.rs`、`core/command.rs` |
| git 认证头的唯一实现（`basic` + `x-access-token` base64），且认证被拒必须自动匿名重试一次；Token 形态判定只有一份 | `core/github.rs::git_auth_header_for`、`core/config.rs::looks_like_github_token` |
| 版本口径与运行时对齐只有一份实现：通道标识归一化（`dsh-v…`→语义版本）、Node 三态闸门、官方包对齐、收敛、三方校验（manifest 声明==运行时 && 已装==声明）全部落此处；任何通道安装后必须走完且任一步失败即停；启动失败诊断分类唯一实现在 `core/process.rs::diagnose_boot_failure` | `core/runtime_install.rs`、`core/process.rs` |
| 安装顺序固定：**先 Node 闸门，后停 dsh**。装不了的版本不得先把用户正在用的 dsh 停掉 | `commands/version.rs::run_install` |
| Node 归属与「用哪一份 node」只有一份判定（内置副本优先）；**外部安装的 Node 一律不得删除**，拒绝必须发生在停 dsh 之前 | `core/toolchain.rs::{NodeOwner,node_owner,plan_uninstall_node,choose_node_exe,effective_node_exe}` |

**插件启停必须实现两条通道**，按行可寻址性选择（ADR-0005 D3 / D3b）：

1. **补丁层**：存在 `RowState::is_directly_addressable()` 为真的行时，写 profile `cordis.patch.yml` 受管区块（`disabled`），dsh 热重载。
2. **层成员**：全部行不可按 id 寻址时（`!!js` 表达式行 / 嵌套行 / `group` 行），按官方语义把包名从 `dsh.profile.bundles` 移除（依赖保留）。官方依据 `dsh-plugin-manager::setBundleEnabled`：其注释明确「补丁编辑」与「插件开关」是两条独立通道。

只实现通道 1 会让「group 行 + 成员全嵌套」的插件（实测 `dsh-mnemon`：1 group + 8 nested）永久无法停用，并报出误导性的「全部行由 `!!js` 表达式控制」。

**装卸生效方式必须按官方 HMR 能力决定**（ADR-0005 D7 修订）：

| 条件 | 计划 | 行为 |
|---|---|---|
| dsh 未运行 | `DiskOnly` | 不停止、不启动 |
| dsh 存活（`Running` 或 `Starting`）且 profile 层 HMR 可用 | `HotApply` | 不停止、不重启；操作后用 `dsh --dump-config` 摘要校验，未生效才回退重启 |
| dsh 存活但 HMR 不可用 | `RestartTransaction` | 官方 stop → 变更 → start |

`Starting` 必须与 `Running` 同等视为存活态。`OpResult.reload` 是生效方式（`hot-apply` / `disk-only` / `restart-required`），与 `restarted`（是否重启过）不是一回事，禁止混用。

**安装进度反馈不得依赖子进程逐行输出**：`npm` / `pnpm` 的进度条是 TTY-only 的 stderr gauge，管道重定向下不输出（实测 npm 11 装 dsh 耗时 73 秒，非 warn 行只有 3 行）。必须用心跳估时曲线（`commands/version.rs::npm_heartbeat_percent`），满足四条硬契约：第 1 秒离开 0、单调不减、永不触及 100（完成由 `Done/100` 收尾）、真实安装窗口内无长平台期；改曲线必须同步更新 `process.rs` 的曲线契约测试。

**停止必须给足优雅窗口**：`taskkill /PID /T` 后等 `GRACEFUL_STOP_SECS = 10` 秒，超时才 `/F` 强杀，再按端口兜底清剿。1 秒强杀会留下 task-board ledger 锁与半写 storage KV（实测连续 4 次 `entries did not activate` 的成因）。

异步并发：耗时操作异步并发，禁止串行阻塞。子进程一律无窗口启动（`CREATE_NO_WINDOW`）。输入输出、网络访问、大量计算放后台线程，界面用独立线程。

错误处理：立即失败。出错位置直接结束并报告原因，禁止捕获后继续执行，禁止回退到替代路径。

日志：统一写 `%LOCALAPPDATA%\dsh-launcher\logs\`，按天轮转、单文件 10MB 切割（`MAX_ROTATED = 5`）、保留 30 天。dsh 的 stdout / stderr 重定向到文件后按尾读取（解决 Windows 管道缓冲导致 token 延迟）。

## 五、安全注意事项

- `DSH_HOME`（默认 `%USERPROFILE%\.dsh`）只读展示、不接管。卸载默认保留（`keep_dsh_home_on_uninstall` 默认开）。仅在用户关闭该开关后才可删除，删除前校验目录特征（含 `profiles/` 或 `settings.yaml`），不像 dsh 数据就拒绝删除。
- GitHub Token 落盘前用 Windows DPAPI 加密，密文带 `dpapi1:` 前缀：**加密失败时取消保存**（防明文写盘），**解密失败时置空并标记状态**（禁静默回退明文）。Token 不写入日志，`get_config` 只返回 `github_token_set` / `github_token_valid` 不返回明文。读取时若遇到**没有前缀的裸 DPAPI 十六进制**（历史/异常形态）必须先尝试解密（`core/config.rs::diagnose_token` / `looks_like_legacy_dpapi_hex`）；解不开或不是 Token 形态一律置空并落日志——**绝不允许把怪异值当明文塞进 git 认证头**（实测 30284 字符脏值 → GitHub `invalid credentials` / `431`）。清空走独立 IPC `clear_github_token`，`set_github_token("")` 保持「不修改」语义。
- dsh 配置文件只允许修改 marker 包裹的受管区块，区块之外逐字节保留。
- 写 `dsh.profile.bundles`（层成员通道）只允许**局部原子编辑**：只替换该数组的字节区间，`dependencies`、`patchReload`、未知字段与缩进风格逐字节保留，禁止整体重写（会丢用户手工字段）。定位失败或结构异常必须立即失败且**不写盘**，禁止猜位置写入（`core/profile.rs::set_bundle_selected`）。
- 停止与端口清剿前必须校验监听进程命令行形如 dsh（`core/process.rs::cmdline_looks_like_dsh`，含 `deepseek-harness`、`bin.ts`、`@deepseek-ai` 这类特征）。无法判定时保留进程并写警告日志，禁止按端口直接结束进程。
- 前端在结构上无法打开任意路径：只能传闭集枚举（`agents-md` / `context-md` / `skills-root`）或受管技能路径；`capabilities/` 因此无需授予 `opener:allow-open-path`。
- 技能导入与更新采用文件级覆盖：上游提供的文件覆盖，本地独有文件保留，上游已删除的文件不删除。检查更新只读，永不自动写盘。
- MCP 危险字段 `failOnStartupError` 的结构化通道不暴露；表达式（`!!js`）行只读。
- 插件面板不得静默改动用户配置：`attribute_inactive_entries` / `record_activation_error` 只归因、只写 `lastError`，**不改启停状态**。启动崩溃路径的自动隔离（`handle_boot_failure`）仅限「端口未就绪且进程已退出」。
- 禁止修改 `https://github.com/deepseek-ai/deepseek-harness` 的任何代码。
- 禁止读写 `/tmp`。中间结果写入当前目录下已被 `.gitignore` 忽略的目录。
- 禁止在代码、测试、日志、提交信息中写入密钥、令牌、证书与用户数据。日志正文保留 dsh web token 明文是已裁定的产品决策（ADR-0009 D5：用户需从日志面板复制完整带 token 地址在外部浏览器打开），与 GitHub PAT 的口径不同。**日志导出提供打码版**（`LogPanel.tsx::redactWebTokens`，把 `token=` 值替换为 `***`），供外发/上报使用；打码只作用于导出产物，不改屏幕展示与落盘。
- `src-tauri/tests/fixtures/` 下的真实快照**入库前必须脱敏**：用户名替换为 `<user>`，确认只含环境变量名（如 `apiKeyEnv: CODEBUDDY_API_KEY`）不含密钥值，并用 `grep` 复核用户名出现次数为 0。
- 依赖来源限定为官方 npm registry、GitHub 与官方发布地址。版本升级必须先通过兼容验证。2026-12-07 取证：`npm audit --omit=dev` 为 0 条，全量 19 条（8 moderate / 9 high / 2 critical）全在 devDependencies（vite / undici / zod 的传递依赖），不在发布产物内；升级须先过构建与回归。

## 六、测试要求

单元测试：`cargo test --lib`，当前 **301 项**通过（2026-12-13 实测）。

集成测试共 **27 个文件 113 项**，其中 7 项带 `#[ignore]`（夜间跑），本地 `cargo test --tests` 实测 **106 项通过、0 失败**（2026-12-13 实测）。其中 **14 个文件在 CI 门禁内**：`config_default_test`、`tray_icon_test`、`concurrency_test`、`icon_window_test`、`path_inject_test`、`github_channel_state_test`、`version_sync_test`、`part_b_compliance_test`、`plugin_pipeline_test`、`mcp_pipeline_test`、`skill_write_pipeline_test`、`skill_import_pipeline_test`、`contract_types_test`、`install_cancel_test`（v0.9.20 新接入）。

两条锁关键路径的测试：`install_cancel_test`（3 项）用**真实进程**锁住「置位后进程树被杀、返回 cancelled」；`path_inject_test`（6 项）锁住「内置 Node 副本必须注入子进程 PATH 并排在最前」与反向哨兵「没内置副本不得改写 PATH」。

**4 个未接入任何流水线（已知缺口）**：`startup_inactive_entries_test`、`hmr_reload_test`、`plugin_unaddressable_disable_test`、`runtime_align_test`。`ci.yml` 与 `nightly.yml` 均无引用，只在本地手工跑。这 4 个恰是锁最近几版行为的关键测试，接线属待办。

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

`e2e-adr0006.ps1` 三处路径可传参或用环境变量：`-Launcher`（默认 `src-tauri\target\debug\dsh-launcher.exe`）、`-RealDsh`、`-DshSrc`（只读复用其中的 `dsh-mcp-client`）。缺任一参数时给出用法并以退出码 1 结束。脚本把 `DSH_HOME`、`DSH_AGENTS_HOME`、`LOCALAPPDATA` 指向临时目录，不碰真实 `~/.dsh` 与 `~/.agents`。2026-12-07 本机通过 GitHub 通道构建了 `%LOCALAPPDATA%\dsh-launcher\github-dsh\deepseek-harness`（0.2.3-alpha.4），该脚本本轮**未执行**，只验证了缺参时的用法提示。

测试失败处理：先复现并定位根因，没有证据不允许改代码。修复前按 `[问题定位]`、`[关键日志证据]`、`[解决方案设计]` 三段写预案；修复后按复现步骤回归验证，回复附验证结果。禁止 mock、伪造数据或仅为让测试通过的处理方式。

**验证基线（v0.9.24，2026-12-13 实测）**：两个 tsc 检查退出码 0；`npm run build` 成功；版本一致性六处 `0.9.24`；`cargo check --all-targets` 零错误（仅 `mcp_pipeline_test` 一条既有命名警告）；301 项单元测试 + 27 个集成测试文件（执行 106 项）全部通过；新增 `runtime_align_test` 12 项（含「双边一致但运行时不一致必失败」反向哨兵）；工具链面板几何回归 15/15、CSP 回归 8/8（本轮重跑通过）；布局回归本轮未重跑；`npm run tauri build` 产出 `dsh-launcher_0.9.24_x64-setup.exe`。

## 七、常见任务

命令见第二节，此处只写流程。

**新增功能**：读 `CONTEXT.md` 与相关 ADR 确认术语与既有决策 → 后端业务逻辑写 `core/`（守第四节分层纪律）→ IPC 命令写 `commands/`（只派发与广播）→ 在 `src/lib/tauri.ts` 加类型化封装与 interface → 同步 `docs/DESIGN.md` 模块划分 → 补单元与集成测试并跑第二节全部检查。

**修复问题**：

1. 复现并定位根因，收集日志证据。插件面板报错先看 `%LOCALAPPDATA%\dsh-launcher\logs\` 与 `dsh-web-stderr.log` 的 `did not activate` 明细。
2. 按 `[问题定位]`、`[关键日志证据]`、`[解决方案设计]` 写预案。
3. **先判定问题归属**：对比 dsh 官方实现（`%APPDATA%\npm\node_modules\@deepseek-ai\dsh`）与启动器代码，分清上游行为与启动器缺陷。上游行为变化时改注释与文档，不改上游。
4. 按预案改代码，回归验证，回复附验证结果。
5. 改插件管理、HMR 判定、行可寻址性或启动健康审查时，额外跑：lib 单测 → 全部集成测试文件 → 上面两个只读真机探针（确认 fixture 与当前环境未脱节）。
6. 新增判定逻辑必须同时补**反向哨兵**测试（如抹掉行 `name` 后必须判不可用，证明判定真的依赖该字段），不得只写正例。

**升级依赖**：确认上游最新稳定版本与兼容范围 → 改 `package.json` 或 `src-tauri/Cargo.toml` 并 `npm install` / `cargo update` → 跑第二节全部检查 → 出现兼容问题、构建失败或运行不稳定时回退到先前确定的版本。

**发布版本**：版本递增 → `CHANGELOG.md` 顶部加中文条目 → 版本一致性门禁 → 第二节的构建与测试 → `npm run tauri build` → 报告安装包与便携包绝对路径。

**排查故障**：

1. 看 `%LOCALAPPDATA%\dsh-launcher\logs\` 或界面日志面板。
2. 状态停在启动中：检查端口占用与插件报错。就绪收敛由启动探活线程（8 秒快速识别启动即崩）与 5 秒对账线程共同保证，冷启动慢时不放弃。
3. 日志出现 `did not activate`：看启动健康审查输出（明细、未激活条目的直接错误即真因、归因到的插件名）。同一成因第二次出现即判**持久性故障**并停止自动重启（重启无法修复），不要加重启次数。
4. 内嵌窗口打不开：确认端口监听者归属。外部进程的访问 token 原理上不可得，需用户确认接管。
5. 打包后窗口报 `ERR_CONNECTION_REFUSED`：确认构建启用了 `custom-protocol`。
6. 前端命令报 `npx tsc` 找不到编译器：见第二节「必须带 `--include=dev`」。
7. 布局异常跑 `verify-layout.py`，样式或脚本失效跑 `verify-csp.py`。

启动健康审查（`core/process.rs`）的硬约束：

- 单轮启动只允许置一次重启请求位；每轮启动写结束后重新扫描。
- 同因判定靠「未激活条目的稳定签名」（条目集合 + 描述，**忽略行序与堆栈路径**）；签名变化即认为换了成因，允许再试一次。
- 禁止把计数当唯一防线：旧实现的「终身累计 3 次」会让同一持久性故障白跑满 3 次，且满额后任何**无关的**单条 pending 也永不重启。
- 未能读取 stderr 明细时不得重启（避免无依据地反复重启），只记警告。

## 八、本轮总结（2026-12-07）

- 本轮目标：状态卡增加监听 IP 输入框（默认 `192.168.3.238:3080`），并以 GitHub 通道接管本机 3080 实例。
- 已完成：`AppConfig.host` + `host_auto`、全链路 `--host`、按地址探活、URL 捕获、内嵌窗口白名单、`set_endpoint` IPC、状态卡 UI；upstream 同步防降级；GitHub 通道 `dsh-v0.2.3-alpha.4` 源码构建完成；0.9.15 安装包/便携包生成并视觉验收；3080 实例已迁移到 dsh-launcher 托管的 GitHub 通道（PID 3352，父进程 dsh-launcher.exe，HTTP 303）。
- 决策与理由：默认 host 留空并自动检测，避免分发到其他机器或换网络后绑定失效；dsh 官方只接受具体本机 IP，因此前端/后端双层校验；同步只升不降，避免 registry 旧 latest 覆盖预发布 profile。
- 踩坑与纠正：首次启动新启动器时自动同步把 profile 四个包降级，已恢复并关闭本机 `auto_sync_plugins`；`is_port_in_use` 在 Windows 上不能只靠 `0.0.0.0` bind 判断，已改为先探回环与主地址；GitHub `github_installed` 原只看 `package.json + apps/`，已加 `node_modules + bin.ts`。
- 遗留：迁移详情见 `docs/MIGRATION-2026-12-07.md`；dsh 启动仍报告 3 个既有 profile 未激活条目（`dsh-superagent` 的 `//?/` stateDir EISDIR、缺失 `Y:\rea\scripts\rea.mjs`），不属于 launcher 迁移链路；布局/CSP 回归本轮未重跑，端到端脚本未执行。
- 全部轮次的现象、根因、纠正与防复发规则：`docs/LESSONS-2026-12-07.md`。

### 本轮总结（2026-12-07，托盘图标放大两号）

- 目标：把系统托盘图标视觉放大两号，且保持清晰。
- 结论：托盘槽位由 Windows 系统指标固定，改不了槽位大小，只能提高图形在画布里的占比。
- 变更：新增 `scripts/generate-tray-icon.py`（从 `ico.png` 裁出方块本体、剔除外侧淡阴影、LANCZOS 缩到 30px、留 1px 边距）生成 `src-tauri/icons/tray.png`；`core/tray.rs` 托盘图标改嵌入 `tray.png`；`tests/tray_icon_test.rs` 改测新文件并新增反向哨兵 `test_tray_icon_fills_canvas`（图形横向占比须 ≥90%）。bundle 图标构图不变。
- 决策与理由：不覆盖 `32x32.png`，避免安装包图标构图跟着变；托盘单独一份图，职责清晰。
- 验证：`tray_icon_test` 3 项通过；`cargo test --tests` 全绿（253 单元 + 16 文件 82 项离线）；两个 tsc 退出码 0；`npm run tauri build` 成功。实机启动 `target/release/dsh-launcher.exe` 截图对比：托盘白方块直径约 13px→18px，鲸鱼同步变大，边缘仍锐利；主窗口与内嵌窗口图标未受影响。
- 踩坑与纠正：新 exe 路径默认落在托盘溢出区，需在「显示隐藏的图标」里查看，不是图标没生成。
- 遗留：无。`CHANGELOG.md` 的 `0.9.16` 条目由远端自动版本迭代提交补齐，`0.9.17` 条目已就位。

### 本轮总结（2026-12-12，修四个 BUG → v0.9.20）

- 目标：GitHub 通道取不到版本、安装无法中断、无法清空 GitHub Token、装不上 0.3.0-alpha.1。
- 根因（实测）：① `config.json` 的 `github_token` 是 30284 字符、无 `dpapi1:` 前缀的裸 DPAPI 十六进制，旧实现当明文塞进 git 认证头 → `invalid credentials` / `431`；② 安装流程没有取消令牌，界面按钮只在内存里「假停」；③ 设置面板用 `set_github_token("")` 表达删除，语义与「不修改」冲突，没有独立清空入口；④ 0.3.0-alpha.1 要求 Node `^24.22.3 || >=26.13.1`，本机 24.12.0 只得到 `EBADENGINE` 警告，且 npm 通道装完不收敛 profile。
- 变更：`core::config::diagnose_token` / `looks_like_legacy_dpapi_hex`（裸密文先解密，解不开置空）；`core::github::git_auth_header_for` 改 GitHub 只认的 `basic` + `x-access-token` base64，认证被拒自动匿名重试一次；新增 `core::install_task`（全局单槽位 + 取消令牌 + RAII）与 `core::stream` / `core::command` 取消通道，新增 IPC `cancel_install`、进度阶段 `cancelled`、版本面板「中断安装」按钮；新增 IPC `clear_github_token` 与设置面板两步确认；新增 `core::runtime_install`（Node 引擎闸门 / 官方包对齐 / 收敛 / 校验）与 `AppConfig.node_version` + `set_node_version`。
- 验证：见下方 v0.9.21 验证基线（两版改动一起回归）。
- 遗留：中断 npm 安装会留半装全局包（npm 自身限制，已在 CHANGELOG 记为已知限制）；工具链下载本身不支持取消（只有 dsh 安装与 npm/git 长任务接了令牌）。

### 本轮总结（2026-12-13，修「无法卸载 Node / 无法升级 Node 版本」→ v0.9.21）

- 现象：工具链里点「卸载」没反应；把 Node 版本改成 24.22.3 也没有升级入口。
- 根因（实测日志 `卸载 Node 前… / 用户 PATH 中无该 Node 目录 / Node 目录不存在，跳过删除`）：① 真实 Node 在 `D:\Program Files\nodejs`（外部安装），启动器目录 `%LOCALAPPDATA%\dsh-launcher\toolchain\node` 不存在，旧实现无条件删空目录并报成功；② 前端只在 `state !== "present"` 时给安装按钮，Node 已就绪就没有升级入口；③ `pathutil::node_dir_injection` 在「系统 PATH 已有 node」时不注入，装了内置副本也永远解析到旧版本。
- 变更：`core::toolchain` 增 `NodeOwner` / `node_owner` / `plan_uninstall_node` / `choose_node_exe` / `effective_node_exe` / `effective_node_version`（内置副本优先）；`uninstall_node` 对外部安装**明确拒绝**并给两条做法，拒绝发生在停 dsh 之前；`node_dir_injection` 有内置副本即前缀注入；引擎闸门改用 `effective_node_version`；`ToolchainItem` 增 `managed` / `path`，前端显示「启动器安装 / 外部安装」且已就绪也提供「重装/升级」。
- 验证：`cargo test --lib` 288 项；`cargo test --tests` 26 个集成文件全部通过；路径注入回归改为双向锁（必须注入 + 没内置副本不得改写 PATH）。
- 遗留：**未视觉验证**——点「卸载」看到拒绝文案、点「重装/升级」真的下载并让内置 Node 生效；理由与本机限制见下方交付说明。
