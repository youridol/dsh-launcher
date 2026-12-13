# CONTEXT — dsh-launcher 词表

> 本文件是**词表（glossary）**：只定义术语与判定口径，不记实现细节。实现决策见 `docs/adr/`，强制规则见 `AGENTS.md`。
> 所有条目以代码与运行结果为准；与实现冲突时按 `AGENTS.md` 的取证纪律订正本文。

## 核心名词

- **dsh（deepseek-harness）**：DeepSeek AI 开源的 agent harness，包名 `@deepseek-ai/dsh`。`dsh web` 启动 Web GUI，默认按自动检测的本机网卡地址监听（本机为 `http://192.168.3.238:3080`，端口默认 `3080`）。
- **dsh-launcher（本产品）**：管理 dsh 及其工具链的 Windows 桌面启动器。不是 dsh 的一部分，不修改 dsh 源码。
- **DSH_HOME**：dsh 自管的数据目录（`profiles/<name>`、`settings.yaml`、`.credentials.yaml` 在其中）。解析顺序：`DSH_HOME` 环境变量非空白时优先（支持 `~` 展开），否则 `%USERPROFILE%\.dsh`。启动器**只读展示、不接管**。
- **agentsHome**：共享 agent 根，`DSH_AGENTS_HOME` 优先，否则 `%USERPROFILE%\.agents`。
- **profile**：dsh 的具名应用组合，如 `web`、`headless`、`sdk`、`acp`。`dsh web` 是 `--profile web` 的别名。启动器主控 `web` profile。
- **运行目录（workspace root）**：启动 dsh 时的 CWD，由 dsh 官方行为决定。启动器**不配置、不干预、不校验**。
- **工具链（toolchain）**：dsh 运行依赖的可执行环境：Node.js、npm、pnpm、Git，可选 Python。**安装位置按工具分**（见下）：

| 工具 | 安装位置 | 是否提权 |
|---|---|---|
| Node（含同目录 npm / pnpm） | `%LOCALAPPDATA%\dsh-launcher\toolchain\node`，并写入**用户 PATH**（HKCU） | 免管理员 |
| Git | 官方安装包，系统级 | 需 UAC |
| Python | 官方安装包，`/InstallAllUsers=0 /PrependPath=1 /Include_pip=1`（当前用户） | 需 UAC |

  版本门槛：Node 22.19+ / 24+、Git 2.26+、Python 3.10+。门槛比较由 `commands/toolchain.rs` 的 `parse_first_mmp` 与三个 `*_meets_requirement` 负责，解析失败按 unknown 处理、不误判 `mismatch`。

- **上游最新版本号（latest）**：各工具官方渠道当前最新稳定版，只读展示；查询失败回退内置默认并标 `fallback`。
- **目标版本（target version）**：版本行输入框指定、本次安装/升级/重装要落地的版本；空 = 内置默认；持久化在 `config.json` 的 `node_version` / `git_version` / `python_version`。
- **统一三态按钮**：同一按钮依「目标版本 vs 已安装版本」显示 **安装**（未装）/ **升级**（目标≠已装）/ **重装**（目标=已装），点击均执行「按目标版本安装」。
- **npm 归属**：npm 随 Node 提供，面板无独立版本项；pnpm 属「其他依赖」，保留安装入口。
- **列（column）/ 列对齐**：版本行六类元素各自的固定轨道；列宽由 `.tc-*` 单源下发，跨行同名列左右边界一致。
- **语义分组**：信息组（标题/上游/已安装）与操作组（目标/卸载/主操作）；换行只换组、不拆组。
- **基准间距**：行内 8px、区块 12px、行高 36px，均落 4px 网格。
- **冗余文案**：可由列头/徽标/图标承载的重复说明；精简时保留操作语义、状态、异常原因与下一步动作。

- **安装通道（install channel）**：dsh 的来源，两个 —— **GitHub 源码通道**（clone + pnpm 构建，只接受 tags 引用，形如 `dsh-v0.1.2-alpha.1`）与 **npm 通道**（registry 上现有版本）。两条通道各自列版本，不做跨通道对齐；全局同时只有一个激活版本，切换 = 先卸载再装（ADR-0003）。
- **版本目录（version dir）**：npm 通道装进 npm 全局 prefix，GitHub 通道构建在 `%LOCALAPPDATA%\dsh-launcher\github-dsh\deepseek-harness`。两者产物不同、各自独立，全局仅激活一个。
- **通道版本标识（channel version id）**：定位安装源的原始串（GitHub release tag 形如 `dsh-v0.3.0-rc.1`，npm 为语义版本）。只用于安装定位，禁止进入比较、查询或对齐。
- **语义版本（semantic version）**：`X.Y.Z[-pre]`，闸门、对齐、校验、日志共用的唯一版本口径；GitHub tag 先剥 `dsh-v` 再使用。
- **运行时版本（runtime version）**：当前生效 dsh 的语义版本（GitHub 取构建产物清单 `version`，npm 取全局包版本）。
- **三方一致（three-way consistency）**：`manifest 声明 == 运行时版本` 且 `已装副本 == 声明`；任一侧不一致即安装失败。
- **启动失败诊断（BootDiagnosis）**：`versionMismatch`（版本不一致，只诊断不隔离）/ `configCorrupt`（配置损坏）/ `pluginDefect`（插件自身缺陷）/ `unknown`。

## 状态

- **dsh 运行状态**：`stopped` | `starting` | `running` | `stopping` | `error`（`DshStatus`）。判定 = 本启动器托管进程事件 + 收养实例的**进程身份匹配**（`cmdline_looks_like_dsh`：端口监听者命令行需形如 dsh，防误杀无关进程）+ 每 5 秒后端对账。
- **就绪（ready）**：端口监听者归属为托管 pid 或命令行形如 dsh 的实例。**无关进程占端口不算就绪**（否则「停止」会误杀它）。
- **启动就绪收敛**：`starting → running` 由启动探活线程（8 秒内快速识别「启动即崩」并归因插件）与 5 秒对账线程**共同**保证；探活超时**不等于失败**，对账持续探测至端口就绪（v0.9.1 修复，此前超时后永久卡 `starting`）。
- **托管实例 / 外部实例**：托管 = 本启动器 `spawn` 的子进程（pid != 0）；外部 = 启动器**收养**的他人启动的 dsh（pid == 0）。dsh 访问 token 是**进程级随机数**，仅从该进程 stdout 打印，故外部实例的 token 启动器**原理上不可得** → 内嵌打开前须询问用户是否**接管**。
- **工具链状态**：`present`（版本满足）| `missing`（不存在）| `mismatch`（存在但低于门槛）。

## 插件（ADR-0005）

- **受管 profile**：启动器唯一管理的 profile，固定 `web`。
- **插件（profile bundle）**：`dsh.profile.bundles` 里的一层，由 `dsh plugin` 官方通道装卸。
- **插件状态**：`uninstalled`（依赖不存在）| `plain`（普通依赖，不声明 `dsh.bundle`，不可启停）| `enabled` | `disabled`。
- **行可寻址性**：`RowState::is_directly_addressable()` 为真 = 该行能按 `id` 被 patch 定向覆盖。`!!js` 表达式行、嵌套行、`group` 行均不可寻址。
- **启停（两条通道）**：存在可寻址行 → 写 profile `cordis.patch.yml` 受管区块（`disabled`），dsh `live` 热重载；全部行不可寻址 → 按官方 `setBundleEnabled` 语义把包名从 `dsh.profile.bundles` 移除（依赖保留）。两条都不适用才拒绝。
- **装卸**：走 `dsh plugin --profile web add/remove`。生效方式按 profile 层 HMR 能力决定 —— `hot-apply`（不停止不重启，操作后 `--dump-config` 校验）| `restart-required`（官方 stop → 变更 → start）| `disk-only`（dsh 未运行，只落盘）。
- **受管区块（managed block）**：启动器在配置文件里拥有的一段（marker 包裹），块外内容逐字节保留。
- **upstream 插件 / 自研插件**：`upstream` 参与自动同步（npm 版本或 git commit）；`in-house`（本地路径 / link / tarball）**永不被同步任务改动**。
- **影子恢复（shadow restore）**：备份 + 失败回滚机制。回滚写入收敛在 `core/plugin/mod.rs::rollback_after_failed_official_op` **一处**，其后**必跟**一次官方通道 `dsh plugin … install` 收敛（ADR-0006 D18）。

## 技能（ADR-0005 / 0007 / 0008）

- **技能（skill）**：官方 `skill-filesystem` 的发现单元 —— 扫描根**顶层**的 `<name>/SKILL.md` 目录包，或 `<name>.md` 平铺文件。官方**刻意不发现嵌套的 `**/SKILL.md`**（只一层）。技能目录自身即资源基（`resourceBase`），正文可按相对路径引用同目录兄弟文件，故技能是**目录**不是单文件。
- **技能根（skill root）**：官方六个扫描根及优先级 rank —— 项目 `.dsh/skills`(100) / 项目 `.agents/skills`(200) / custom(300) / 用户 `<DSH_HOME>/skills`(400，忽略 `.system`) / 用户 `<agentsHome>/skills`(500) / bundled(600，真实安装下不存在)。项目根取决于 dsh 会话工作区（非进程 CWD），启动器不可知；custom 根由 preset 声明且不出现于合成配置。故启动器**只管理 400 与 500 两个用户级根**。
- **共享真源（canonical store）**：官方 `agentsHome` 根（默认 `~/.agents`）—— 技能 = `~/.agents/skills`（rank 500）；指令 = `~/.agents/AGENTS.md`；词表 = `~/.agents/CONTEXT.md`（dsh 不读）。**不是 `~/.agents/agent`**（ADR-0006 D17 修订）。
- **需要链接判定（`needs_link`）**：由官方事实决定 —— `agents-md` **需要**（官方固定读 `<agentsHome>/AGENTS.md`）；`skills` 与 `context-md` **不需要**（技能走官方 rank 500 原生覆盖；dsh 不读 `CONTEXT.md`）。
- **共享资源状态**：`missing` | `linked` | `config` | `conflict`（真实文件/目录，绝不自动删除）| `broken`（链接指向别处或断裂）| `native`（该资源不需要链接，真源已被官方扫描根覆盖）。判定链顺序为「链接 → 真实文件 → 原生根」，故遗留断链不会被误判成 `native`。
- **链接修复（`skill repair-links`）**：一次性、可幂等重跑 —— 修复需要链接的资源，清理**启动器自己创建的**断链，保留一切含用户内容的真实文件/目录与指向 `agentsHome` 之外的用户自建链接。
- **模型可调用（modelInvocable）**：frontmatter `disable-model-invocation` 的取反。为 false 时技能不进模型可见目录、`skill` 工具不暴露，但**仍可由人 `/名称` 调用**。
- **用户可调用（userInvocable）**：frontmatter `user-invocable`。为 false 时技能不进 `/` 建议菜单。
- **停用（disable）**：本产品的单一开关，语义 = 写 `disable-model-invocation: true`。**停用 ≠ 不可用** —— 用户仍可 `/名称` 手动调用；停用只关闭官方两个调用面中的「模型面」。
- **技能启用状态**：`enabled`（无该键 = 官方默认允许模型调用）| `disabled` | `conflict`（重复键或非规范布尔值，只读、拒绝操作）| `unreadable`（无 frontmatter / 未闭合 / 缺 `name` 或 `description` / 读失败）。
- **生效技能 / 被同名覆盖技能**：同名技能按 rank **数值大者生效**；被覆盖者仍在磁盘上仍被加载，但停用它对该模型调用面无效。
- **技能来源**：`local`（本地创建或来历不明）| `imported`（由 git URL 导入，记有来源 URL 与 commit）。
- **导入（import）**：把任意 git 仓库**浅克隆到临时目录**，**递归收集所有 `SKILL.md`**，逐个校验（`name` / `description` 必需、`name` 满足官方 `isSkillName`）后**扁平化**到 `<agentsHome>/skills/<name>/`。**整目录复制**（含兄弟资源与 `agents/` 子目录）。目标目录名取 frontmatter 的 `name`，不取仓库目录名。
- **文件级覆盖（Q29 A）**：导入/更新时上游提供的文件覆盖，**本地独有文件/目录保留**，**上游已删除的文件不落地删除**。应用前有预览清单需二次确认。
- **检查更新（check updates）**：对来源注册表里的每个 URL 做**纯手动**检查（浅克隆 → 逐文件比内容 → 三类清单：新增 / 覆盖 / 本地独有保留）。**永不自动写盘**、无定时任务。
- **来源记录（skill source record）**：`%APPDATA%\dsh-launcher\skill-sources.json`（schemaVersion 1），记录「哪个技能来自哪个 URL 的哪个 commit」。**不得**命名为 `skills.json` —— 该名字属于已退役的 ADR-0005 共享模块（`core/skill/sharing.rs` 的 `preferred_mode` / `last_applied`，仅 CLI 保留）。缺失/损坏时降级为空注册表，不阻塞主功能。
- **外部打开（open）**：前端只能传**闭集枚举**（`agents-md` / `context-md` / `skills-root`）或某个受管技能路径；路径由 Rust 从 `dshhome` helper 推导或按 ADR-0007 D10 校验归属，前端**结构上无法**打开任意路径。退回链：配置的编辑器 → 系统默认程序 → 报错提示。文件不存在时按模板创建。
- **可配置编辑器**：`AppConfig.editor_command`（空 = 系统默认程序）。自由文本、引号感知切分，支持 `code --wait` 这类命令行。首次点击编辑弹一次性引导（`editor_prompt_seen`）。

## MCP server 管理（ADR-0006）

- **MCP server 条目**：cordis 配置树中的一行，`name: '@deepseek-ai/dsh-mcp-client'`，其 `config.serverName` 是该服务器面向模型的命名空间。一个条目 = 一个 MCP server。仅桥接 Tools（resources / prompts 不支持）。
- **serverName**：条目的面向模型命名空间，工具名形如 `mcp__<serverName>__<tool>`。须匹配 `[A-Za-z0-9_-]{1,32}`，且在同一**注册作用域**内唯一。启动器以它作为管理标识键（而非行 id）。
- **行 id（rowId）**：条目的 cordis 标识；启动器声明的行固定用 `mcp-<serverName>`。
- **受管 MCP 区块**：机器级 `$DSH_HOME/cordis.patch.yml` 中由启动器拥有的一段（marker 包裹），**两段式** —— `insert:` 声明段 + `id` / `disabled:` 定向段。块外内容逐字节保留。
- **受管声明 / 外部声明**：条目的 `- insert:` 行位于受管区块内 = **受管声明**（`remove` 可真删除）；由 bundle、profile patch、home 文件用户区或 `--patch` 给出 = **外部声明**（`remove` 仅撤销定向覆盖，声明仍在）。
- **定向覆盖（id-targeted override）**：`- id: <rowId>` + `disabled:` 形式的独立 patch 条目，用于覆盖既有行的启停；可命中同层后置条目与**全部更早层**（home 层是最后持久层，故机器级定向覆盖对全层有效）。
- **注册作用域（registration scope）**：官方对 `serverName` 唯一性的强制范围；同一作用域内重复时，**后加载的实例在加载期失败，先前实例不受影响**。启动器只管理 root 作用域。
- **MCP 状态**：`missing`（合成树无该 serverName 的行）| `enabled`（有效 `disabled != true`）| `disabled`（有效 `disabled == true`）。行级只读标记：`expression`（`disabled` 为 `!!js`，拒绝覆盖）| `conflict`（serverName 重复）| `dangerous`（`failOnStartupError: true`，可使 harness 启动中止）。
- **MCP 前置（prerequisite）**：`@deepseek-ai/dsh-mcp-client` 在受管 profile 的**可解析性**（非 `dependencies` 成员、非 bundle）。缺失时 MCP 页显示横幅并引导至插件页安装，**MCP 页不重复建设装卸入口**。
- **危险字段 `failOnStartupError`**：官方默认 `false`（失败仅 warn、harness 照常启动）；设为 `true` 时初始连接失败会让该 fiber FAILED，进而使**整个 harness 启动中止**。故 `disabled: true` 是该行唯一安全的隔离手段；启动器结构化通道不暴露该字段。
- **可观测性边界**：官方**不存在**列 MCP 状态或列工具的 CLI；`--dump-config` **不启动插件**、只证明**配置合成层**；`pluginInventory/list` 为 Remote-only 且不含 `serverName` 与 `mcp__*` 工具名。故脚本化证据只有「重新 dump 的目标行 `disabled`」与「dsh stderr 的 logger 行 + 有界窗口」，工具是否出现由人工确认。

## 镜像源

- **npm registry**：npm 通道装包 + pnpm 依赖安装的 registry（注入 `--registry`）。
- **GitHub 加速**：源码 clone（git 镜像）与 GitHub Release 下载（代理）共用。
- **Node 二进制源**：`node-<版本>-win-x64.zip` 的下载源。

## 生命周期

- **监听地址（host）**：dsh web 绑定的本机具体网卡地址。配置为空时自动检测默认路由所在网卡的 IPv4 并缓存；状态卡可显式指定。dsh 官方拒绝通配地址，启动前校验地址属于本机且端口可绑定。
- **启动**：npm 通道 spawn `dsh web --host <host> --port <p> --no-open`；GitHub 通道直接 `node --import tsx/esm apps/cli/src/bin.ts web --host <host> --port <p> --no-open`（cwd = 安装目录）。两种都注入工具链 PATH。
- **停止**：Windows 用 `taskkill /PID /T` 模拟优雅停止，**等 10 秒**（`GRACEFUL_STOP_SECS`），未退出即 `/F` 强杀，随后按端口兜底清剿（清剿前校验监听进程确为 dsh，防误杀）。**无官方 stop 命令**。
- **托盘**：关闭窗口→托盘；托盘菜单 = 打开主窗口 / 启动 / 停止 / 重启 / 退出。
- **设置开关（共 7 项）**：`closeExits` 关闭直接退出 / `minimizeToTray` 最小化到托盘 / `keepDshOnExit` 退出驻留 dsh / `keepDshHomeOnUninstall` 卸载保留 DSH_HOME（默认开）/ `autoStartDsh` 启动时自动启动 dsh / `autoOpenBrowser` 启动时自动打开 Web GUI / `autoSyncPlugins` 启动后自动同步 upstream 插件（自研插件永不受影响）。
- **退出**：托盘「退出」先优雅停止 dsh 再退出启动器；`keepDshOnExit` 开则驻留直接退出。
- **重启**：停止 → 用相同配置（监听地址 + 端口）重新启动；端点被占则提示手动改。
- **接管（take over）**：对外部实例的显式动作 —— 停止该实例并由启动器重新拉起，使 token 可被 stdout 捕获。会中断该实例上的会话，故**必须用户确认**。
- **日志**：`%LOCALAPPDATA%\dsh-launcher\logs\<日期>.log`，按天轮转、单文件 10MB 切割（保留 5 份切割档）、保留 30 天。dsh web 访问地址（含 token）在日志正文**保持明文**（产品决策，ADR-0009 D5）。
