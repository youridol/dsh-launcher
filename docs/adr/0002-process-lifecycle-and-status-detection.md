# ADR-0002 — 进程生命周期与运行状态检测：信号驱动 + 端口探活

- **状态**：Accepted
- **日期**：2026-08-29（原始决策）／2026-12-07（事实订正，见文末「取证订正」）
- **背景**：需求要求 dsh 生命周期控制（启动/停止/重启）与自动状态检测，并注明「用 dsh 官方提供接口」。事实核查：**dsh 没有官方 health/status/stop 命令或 HTTP 状态接口**。官方 CLI reference 说明：收到 `SIGINT`/`SIGTERM` 时挂载根节点先 dispose 再退出，第二次信号立即强退。

## 决策

- **启动**：npm 通道 spawn `dsh web --port <p> --no-open`；GitHub 通道直接 `node --import tsx/esm apps/cli/src/bin.ts web --port <p> --no-open`（cwd = 安装目录）。均注入工具链 PATH，CWD 由 dsh 官方行为决定（启动器不干预）。
- **停止**：`taskkill /PID <pid> /T` 模拟 SIGTERM，等优雅窗口，超时才 `/F` 强杀，随后按端口兜底清剿。**不发明 stop 命令**。
- **重启**：停止后重新启动（同一配置端口）。
- **运行状态检测**：托管进程事件 + `port probe`（TCP 连通即认为在服务）+ `process match`（监听进程命令行形如 dsh）。三者配合，端口探测是主判据，PID 记录区分「我管的」与「别人起的」；另有 5 秒周期对账线程兜底收敛。
- **DSH_HOME**：只读展示，不接管。

## 理由

- 用户要求「官方接口」，但官方接口是**信号协议**而非查询接口；必须如实告知偏差。
- 端口探活能覆盖「用户手动启动的 dsh」。
- 优雅排空保证插件 / 会话数据安全，优于直接 kill。

## 后果

- Rust 后端持有进程句柄与 PID 映射。
- 端口可能被非 dsh 进程占用：**必须校验监听进程命令行**（`cmdline_looks_like_dsh`），无法判定时保留进程并写警告日志，禁止按端口直接结束。无关进程占端口不判定为「就绪」。

## 取证订正（2026-12-07）

| 原文断言 | 实际 |
|---|---|
| 「等待 ≤ 5 秒优雅退出」 | 实现为 `GRACEFUL_STOP_SECS = 10` 秒（`core/process.rs`）。1 秒强杀会留下 task-board ledger 锁与半写 storage KV，实测导致连续 4 次 `entries did not activate`；10 秒是实测得出的下限 |
| 「超时再发一次强杀」 | 超时后直接 `taskkill /T /F`，再按端口兜底清剿（5 轮、每轮 200ms），不是「再发一次 SIGTERM」 |
| 「process match：命令行含 `dsh web` / `@deepseek-ai/dsh`」 | 判定函数为 `cmdline_looks_like_dsh`，特征含 `deepseek-harness`、`bin.ts`、`@deepseek-ai`、`--no-open` 等，比原文更严格（避免把任意含 `dsh` 子串的进程判成 dsh） |
| 「端口探测是主判据，二者任一命中即 running」 | 实际是「端口监听者归属」判定：`Managed`（本托管 pid）或 `Adopted`（命令行形如 dsh）才算就绪，`Foreign`（无关进程）绝不算 |
| 未提及状态收敛 | 已补：启动探活线程 8 秒快速识别「启动即崩」+ 5 秒对账线程无上限探测，二者共同保证 `Starting → Running` |
