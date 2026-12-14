# dsh-launcher 设计总览

> 决策依据见 `CONTEXT.md`（词表）与 `docs/adr/`（ADR-0001~0009）；强制规则与验证基线见 `AGENTS.md`。
> 本文只写结构与流程，不写行号 —— 行号随改动漂移，源码定位请用符号名。
> 2026-12-07 的 3080 实例迁移记录见 `docs/MIGRATION-2026-12-07.md`；全部轮次经验见 `docs/LESSONS-2026-12-07.md`。

## 1. 产品定位

**dsh-launcher** 是 deepseek-harness（`dsh`）的 Windows 桌面启动器与管理器：

- **不改 dsh 源码**，只复用官方 CLI / 接口（`dsh web`、`dsh plugin`、`dsh --dump-config`、npm 包、GitHub tag）。
- **全局单版本模型**：dsh 全局安装、单一激活版本；切换版本 = 先卸载再装（ADR-0003）。
- **职责收敛**：安装/卸载/更新、工具链检测与一键补齐、生命周期控制、日志全域、Web GUI 内嵌、插件管理（ADR-0005）、MCP server 管理（ADR-0006）、技能管理（ADR-0007/0008）。

## 2. 技术栈

| 层 | 选型 | 职责 |
|---|---|---|
| 后端 | Rust（edition 2021，Tauri 2） | 进程生命周期、端口探测、工具链检测/安装、日志落盘、配置持久化、版本/通道管理、事件推送、插件/MCP/技能管理 |
| 前端 | TypeScript + React 19 + shadcn/ui（base-nova，基元基于 `@base-ui/react`）+ Tailwind CSS 4 + Vite | UI 渲染、配置表单、版本列表、日志流、管理面板、WebView 内嵌 |
| 桌面 | Tauri 2（WebView2） | 窗口、托盘、系统集成 |
| 分发 | NSIS 安装包 + 便携 zip | Windows 两种形态 |

规模不在此硬编码（数字会腐烂）：Tauri 命令的 Rust 注册与前端封装必须同集合（`scripts/check-command-parity.mjs` 守护）；文件与行数现查 `git ls-files` 与 `wc -l`。事件常量单源在 `core/events.rs` 与 `core/logging.rs::LOG_EVENT`。

## 3. 模块划分（与 `src-tauri/src/` 实际结构一致）

```
src-tauri/src/
├── main.rs               # 二进制入口：判定 CLI 模式，否则进 GUI
├── lib.rs                # 应用装配：状态注册、托盘、事件、invoke_handler、panic hook
├── cli.rs                # 无 GUI CLI（plugin / skill / mcp），与 GUI 共用同一 core
├── commands/             # Tauri IPC 薄壳（只做 spawn_blocking + 事件广播）；命令数由 check-command-parity 守护，不写死
│   ├── dsh.rs            #   get_status / is_dsh_managed / get_web_url / probe_web_ready /
│   │                     #   create_desktop_shortcut / create_web_gui_window / start|stop|restart|take_over
│   ├── config.rs         #   监听地址 / 端口 / 镜像源 / 开关 / GitHub Token / 外部编辑器
│   ├── toolchain.rs      #   detect / install(version?) / uninstall / batch_* / toolchain_latest / set_toolchain_version
│   ├── version.rs        #   list_versions / get_installed_version / install_version /
│   │                     #   get_install_paths / uninstall
│   ├── logs.rs           #   list_logs / read_log（含路径穿越防护）
│   ├── plugin.rs         #   list / install / set_state / uninstall / sync / repair / heal_config
│   ├── skill.rs          #   list / set_enabled / delete / import_url / import_batch /
│   │                     #   check_updates / apply_update / sources / forget_source / open
│   └── mcp.rs            #   list / add / remove / set_state
└── core/                 # 核心逻辑（唯一允许触碰系统与 dsh 的层）
    ├── process.rs        #   spawn dsh、PID 跟踪、优雅停止/强杀、启动探活、状态对账、崩溃归因与失败诊断分类
    ├── port.rs           #   地址校验/自动检测 + 端口探测（TCP 探活 + HTTP 就绪探测）
    ├── command.rs        #   统一子进程创建（CREATE_NO_WINDOW / cmd 包装 / 带超时执行 / 杀进程树）
    ├── stream.rs         #   流式命令执行：逐行读 stdout/stderr → 日志 + 进度回调
    ├── pathutil.rs       #   PATH 注入与用户 PATH 持久化（HKCU\Environment）、Python 安装目录枚举
    ├── text.rs           #   子进程输出解码（UTF-8 优先 + 代码页回退，修中文乱码）
    ├── logging.rs        #   全域日志：落盘/轮转/保留、前端事件推送、web URL 缓存
    ├── events.rs         #   Tauri 事件名与进度载荷定义
    ├── config.rs         #   启动器配置持久化（%APPDATA%，含 DPAPI Token 加密与原子写）
    ├── profile.rs        #   **唯一**调用 dsh/pnpm 与读写 profile 文件的适配器
    ├── dshhome.rs        #   **唯一** DSH_HOME / agentsHome 解析实现 + 官方扫描根常量集中处
    ├── github.rs         #   GitHub 通道：tag 查询、clone/build、全局 shim、dsh 归属探测
    ├── install_task.rs   #   安装取消原语：全局单槽位 + 取消令牌（置位即杀进程树）+ RAII 释放
    ├── runtime_install.rs #  版本口径唯一实现：归一化 / Node 三态闸门 / 可安装性前置校验 / 官方包对齐 / 收敛 / 三方校验 / 幂等重装
    ├── semver.rs         #   语义版本唯一实现：严格解析 / 多层通道前缀剥离（dsh-v）/ 预发布数值比较 / 降序容错入口
    ├── toolchain.rs      #   工具链下载/解压/安装/卸载（Node/Git/Python，版本参数化 + normalize/validate 校验）
    ├── toolchain_latest.rs #  Node/Git/Python 上游最新版本查询（并行 + 10 分钟缓存 + 失败回退常量）
    ├── tray.rs           #   系统托盘与窗口关闭/最小化行为
    ├── plugin/           #   插件管理（ADR-0005）
    │   ├── mod.rs        #     服务门面：状态机 + 受管区块 + 官方通道调用 + 幂等/回滚 + 两条启停通道
    │   ├── state.rs      #     生命周期状态机（纯函数）
    │   ├── spec.rs       #     依赖 spec 分类与解析
    │   ├── registry.rs   #     插件注册表（%APPDATA%\plugins.json，缓存）
    │   ├── managed.rs    #     受管区块通用层（marker 家族 + 同文件写锁 + 原子写）
    │   ├── dump.rs       #     dsh --dump-config 行级解析 + MCP 行提取
    │   ├── reload.rs     #     profile 层 HMR 能力判定 + 装卸生效方式决策
    │   └── sync.rs       #     upstream 同步计划生成
    ├── mcp/              #   MCP server 管理（ADR-0006）
    │   ├── mod.rs        #     服务门面 + 写后校验与回滚
    │   ├── entry.rs      #     条目模型（声明/定向/区块）
    │   ├── block.rs      #     受管 MCP 区块两段式语法（解析 + 渲染）
    │   ├── state.rs      #     三态 / origin / 行级标记 / 非法转换校验（纯函数）
    │   ├── validate.rs   #     官方两条校验（serverName 形态 + 唯一性）
    │   └── prereq.rs     #     前置可解析性探测
    └── skill/            #   技能管理（ADR-0007/0008）
        ├── mod.rs
        ├── frontmatter.rs#     SKILL.md frontmatter 逐行外科手术（纯函数，零 IO）
        ├── scan.rs       #     只读扫描 + rank 标注 + 受管根归属判定
        ├── manage.rs     #     启停/删除：身份校验 → 备份 → 原子写 → 复验 → 回滚
        ├── import.rs     #     从 URL 导入：递归扁平化 + 文件级覆盖
        ├── source.rs     #     来源注册表（skill-sources.json）
        ├── update.rs     #     手动检查更新（纯只读，永不自动写盘）
        ├── editor.rs     #     外部打开（闭集目标 + 可配置编辑器 + ShellExecuteW）
        └── sharing.rs    #     共享真源管理（前端入口已退役，保留供 CLI）
```

### 3.1 分层纪律（违反即视为架构缺陷）

| 约束 | 理由 | 落点 |
|---|---|---|
| `core/profile.rs` 是**唯一**调用 `dsh`/`pnpm` 与读写 profile 文件的适配器 | 状态机/幂等/回滚语义只有一处 | 模块头注释 |
| `core/dshhome.rs` 是**唯一** DSH_HOME / agentsHome 与官方扫描根常量来源 | 避免各处拼路径导致「改错目录」 | 模块头注释的官方出处表 |
| profile 写入只有两类入口：`managed.rs::apply_block`（受管区块，失败回滚）与 `profile.rs::set_bundle_selected`（层成员）；其他模块不得直接写 profile | 块外逐字节保留 + 失败可回滚 | `core/plugin/managed.rs`、`core/profile.rs` |
| 失败回滚写入收敛为**唯一一处** `rollback_after_failed_official_op`，其后必跟官方 `dsh plugin … install` 收敛 | 官方无「回退到任意历史 lock 状态」的能力（ADR-0006 D18） | `core/plugin/mod.rs` |
| `commands/*` 只做 `spawn_blocking` 与事件广播 | IPC 薄壳，业务全在 core | 各文件头注释 |
| 前端不得传任意路径 | 结构上消除路径穿越（闭集枚举 + 受管根校验） | `core/skill/editor.rs` |

## 4. 核心流程

### 4.1 工具链检测与补齐

1. 检测清单：Node.js(22.19+/24+)、npm（随 Node）、pnpm、Git(2.26+)、Python(3.10+，可选)。
2. 状态：`present` / `missing` / `mismatch`。门槛按数值段比较（`parse_first_mmp` + `node_meets_requirement` / `git_meets_requirement` / `python_meets_requirement`）；解析失败按 unknown，不误判。
3. Node 走用户级 zip 解压到 `%LOCALAPPDATA%\dsh-launcher\toolchain\node` 并写入**用户 PATH**（免管理员）；Git 与 Python 走官方安装包（需 UAC，Python 为 currentUser）。
4. 网络问题由镜像源解决（npm registry / GitHub 加速 / Node 二进制独立配置）。
5. 版本管理界面为 Node.js / Git / Python 各呈现一条版本行：标题 → 上游最新 → 已安装 → 目标版本输入 → 卸载 → 统一按钮；npm 随 Node、无独立版本项，pnpm 作为「其他依赖」保留安装入口。
6. 上游最新由 `core/toolchain_latest.rs::latest_all` 并行查询（失败回退内置常量并标 `fallback`）；统一按钮依「目标 vs 已装」显示安装/升级/重装，点击均按目标版本安装；目标版本持久化于 `config.json` 的 `node_version` / `git_version` / `python_version`。
7. 版面约定：列定义单源在 `src/index.css` 的 `.tc-*` / `--tc-*`（行内 8px、区块 12px、行高 36px，均落 4px 网格）；三档按**容器宽度**（≥640 六列 / 480–639 信息组 + 操作组 / <480 堆叠），面板极限可用宽度约 256px；组件内不写列宽。

### 4.2 dsh 安装（双通道，ADR-0001/0003）

- **npm 通道**：`npm i -g @deepseek-ai/dsh@<version>`（注入 registry 镜像）。
- **GitHub 通道**：`git clone --depth 1 --branch <tag>` → `pnpm install` → `pnpm build` → 建全局 `dsh.cmd` shim。只接受 tags 引用；tag 形如 `dsh-v0.1.2-alpha.1`，不做 `v` 前缀改写。
- **切换通道时先清理对侧**，保证全局只有一个通道的 dsh 生效。
- 启动器自建 shim 指向损坏目录时**静态短路**，绝不执行 `dsh`（否则 pnpm 递归进程爆炸）。
- 安装进度用心跳估时曲线（`npm_heartbeat_percent`），不依赖子进程输出（npm 进度条是 TTY-only）。

### 4.3 生命周期（ADR-0002）

- **监听端点**：配置 `host` 为空时自动检测默认路由网卡的具体 IPv4（`detect_primary_ip`，结果缓存）；显式值必须是本机具体 IPv4/IPv6，dsh 官方拒绝通配地址。启动前 `check_bind` 校验地址属于本机且端口可绑定。
- **启动**：npm 通道 `dsh web --host <host> --port <p> --no-open`；GitHub 通道 `node --import tsx/esm apps/cli/src/bin.ts web --host <host> --port <p> --no-open`（cwd = 安装目录）。均注入工具链 PATH。
- **停止**：`taskkill /PID /T` → 等 **10 秒**（`GRACEFUL_STOP_SECS`）→ 未退即 `/F` → 端口级兜底清剿（**清剿前校验监听进程确为 dsh**，防误杀）。1 秒强杀会留 ledger 锁与半写 KV。
- **状态**：事件驱动（监视线程）+ 端口探活 + **5 秒状态对账**（收养/收敛）。
- **启动就绪收敛（v0.9.1 修复）**：`Starting → Running` 由两条路径共同保证 —— 启动探活线程（8 秒内快速判定「启动即崩」并归因不兼容插件，ADR-0005 D12）与 5 秒对账线程的 `Starting` 分支（无上限持续探测，直到端口就绪或进程退出）。收敛判据 = 端口监听者归属为 `Managed`（本托管 pid）或 `Adopted`（命令行形如 dsh）；`Foreign`（无关进程占端口）绝不判定就绪。**禁止**「超时后放弃、状态永久停留 Starting」的实现。
- **收养**：启动时若配置端点已被 dsh 监听，恢复 Running（先做进程身份校验）。收养时缓存的访问地址**必须经 HTTP 探测确认对当前监听者仍有效**才沿用（dsh 的 token 是进程级随机数，仅从该进程 stdout 打印）：失效即清除并交由前端询问是否**接管**。
- **托管 / 外部实例的区分**：`is_dsh_managed`（pid != 0）暴露给前端 —— 决定「继续等待 token」（托管，只是尚未打印）还是「询问接管」（外部实例，token 原理上不可得，需 `take_over_dsh` 停止后由启动器重新拉起以捕获 token）。

### 4.4 日志

- 采集：dsh stdout/stderr（落盘后 tail）与启动器自身日志，统一格式。
- 落盘：按天轮转 + 单文件 10MB 切割（`MAX_ROTATED = 5` 份切割档），保留 30 天（`RETAIN_DAYS`）。
- 前端：`log://line` 事件实时流 + 文件视图 + 导出。
- Token：**日志正文保留明文**（产品决策，ADR-0009 D5）：用户需从日志面板复制完整带 token 地址在外部浏览器打开（裸 URL 会被 dsh 401 拒绝）。日志仅本机用户可读（LOCALAPPDATA）。GitHub PAT 口径不同 —— 经 DPAPI 加密落盘且不写日志。

### 4.5 窗口与托盘

- 无边框主窗口 + 自绘标题栏（侧栏开关 / 最小化 / 最大化 / 关闭 / 日志开关），三栏布局（侧栏 | 主内容 | 日志）。
- 布局常量集中在 `src/lib/panel-layout.ts`：侧栏 340 / 200~480，右栏 340 / 280~1200，主内容最小 420（紧凑 320）；断点 ≥960 三栏、641~959 两栏（右栏 fixed overlay）、≤640 移动端。
- 内嵌 WebView2 渲染 dsh Web UI（`create_web_gui_window`，含高清任务栏图标与回环链接放行）。该窗口走 `capabilities/dsh-web-gui.json`，只授 `opener:default` + loopback remote，远程页面无 IPC。
- 托盘菜单：打开主窗口 / 启动 / 停止 / 重启 / 退出。
- 托盘图标嵌入 `src-tauri/icons/tray.png`（32×32，由 `scripts/generate-tray-icon.py` 从 `ico.png` 生成）：托盘槽位由系统固定，放大只能靠提高图形占画布比例——方块占 94%、留 1px 边距，视觉比原整幅缩放的 `32x32.png` 大约两号且保持清晰。
- 设置开关 7 项：关闭直接退出 / 最小化到托盘 / 退出驻留 dsh / 卸载保留 DSH_HOME / 启动自动启动 dsh / 启动自动打开 Web GUI / 启动自动同步插件。

### 4.6 管理能力（ADR-0005~0008）

- **插件**：按包名启停走**两条通道**（v0.9.14，ADR-0005 D3/D3b）—— 存在可按 id 寻址的行时写 profile 受管区块（`disabled`，dsh 热重载）；全部行不可寻址（`!!js` 表达式 / 嵌套 / `group`）时按官方语义把包名从 `dsh.profile.bundles` 移除（依赖保留）。装卸走官方通道，生效方式按 HMR 能力决定（`hot-apply` / `restart-required` / `disk-only`），upstream 同步用 git 钉 sha。
- **MCP**：按 `serverName` 增删启停（写机器级受管区块，**不重启** dsh；`config` 不透明保真）。
- **技能**：列出 / 启停（改写 frontmatter `disable-model-invocation`）/ 可恢复删除（移入 `<root>/.trash/`）/ 从 URL 导入 / 手动检查更新 / 外部编辑。

## 5. 数据与配置

| 用途 | 位置 |
|---|---|
| 启动器配置 | `%APPDATA%\dsh-launcher\config.json`（GitHub Token 经 DPAPI 加密落盘） |
| 插件注册表 | `%APPDATA%\dsh-launcher\plugins.json`（缓存，磁盘为事实源） |
| 技能来源注册表 | `%APPDATA%\dsh-launcher\skill-sources.json` |
| 技能共享偏好（仅 CLI） | `%APPDATA%\dsh-launcher\skills.json` —— 前端入口已退役，`core/skill/sharing.rs` 仅保留给 `skill status/apply/migrate/repair-links` |
| 日志 | `%LOCALAPPDATA%\dsh-launcher\logs\<date>.log[.N]` |
| 备份 | `%LOCALAPPDATA%\dsh-launcher\backups\{plugins,mcp,skills}\...` |
| GitHub 通道安装目录 | `%LOCALAPPDATA%\dsh-launcher\github-dsh\deepseek-harness` |
| 工具链 | `%LOCALAPPDATA%\dsh-launcher\toolchain\{node,...}` |
| DSH_HOME | **只读展示、不接管**（默认 `%USERPROFILE%\.dsh`，卸载时默认保留、可开关） |

## 6. 版本策略（ADR-0004）

- 启动器版本独立于 dsh，从 `0.1.0` 起，**0.0.1 递进、0.1.9→0.2.0 十进一**（非语义化版本）。当前版本以 `package.json` 与版本一致性门禁为准（现查）。
- **五文件六落点**：`package.json` + `package-lock.json`（顶层与 `packages[""]`）+ `src-tauri/Cargo.toml` + `src-tauri/tauri.conf.json` + `src-tauri/Cargo.lock`。唯一入口 `scripts/bump-version.mjs`；一致性由 `scripts/check-version-sync.mjs`（CI 门禁）与 `tests/version_sync_test.rs` 双重守护（两套独立实现）。
- `CHANGELOG.md` 顶部插中文条目，标题 `## [X.Y.Z] - YYYY-MM-DD`（不带 `v`）。

## 7. 分发

- **NSIS 安装包**（简体中文、currentUser、免管理员）+ **便携 zip**。
- DoD：全流程冒烟（检测 → 装工具链 → 装 dsh → 启动 → 内嵌 web UI 可交互 → 停止 → 卸载）在干净 Windows 跑通；日志导出含 dsh + 启动器全量；NSIS 与便携版均可安装/运行。

## 8. 质量门禁（ADR-0009）

| 门禁 | 命令 / 位置 | 判据 |
|---|---|---|
| 版本一致性（五文件六落点） | `node scripts/check-version-sync.mjs` | 六落点一致（版本现查） |
| 命令一致性 | `node scripts/check-command-parity.mjs`（自检 `check-command-parity.self-test.mjs`） | 已接入 `ci.yml` 门禁（Rust 注册与前端封装同集合、无重复） |
| 前端类型检查 | `npx tsc --noEmit` 与 `npx tsc -p tsconfig.node.json --noEmit` | 均退出码 0 |
| 前端构建 | `npm run build` | 成功（体积以本次构建输出为准） |
| 前端布局回归 | `python scripts/verify-layout.py` | `nightly.yml` 运行（固定 4173 preview，`continue-on-error`） |
| CSP 回归 | `python scripts/verify-csp.py` | 已接入 `ci.yml` 门禁（自起随机端口） |
| Rust 静态检查 | `cargo check --all-targets` | 零警告 |
| Rust 单元测试 | `cargo test --lib` | 全通过（项数以本次运行输出为准） |
| 离线集成测试 | `ci.yml` 集成测试步骤 | 以 `ci.yml` 为准 |
| 历史离线回归 | `startup_inactive_entries_test`、`hmr_reload_test`、`plugin_unaddressable_disable_test`、`runtime_align_test` | 已接入 `ci.yml` 门禁 |
| 网络/环境集成 | `.github/workflows/nightly.yml`（`--ignored`，每日，不阻断 master） | 未在本机跑 |
| 端到端验收 | `scripts/e2e-adr0006.ps1`（真实 dsh + 隔离 DSH_HOME，参数化路径） | 本机缺源码检出，**未执行** |
