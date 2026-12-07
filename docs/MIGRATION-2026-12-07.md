# 2026-12-07 实例迁移：dsh-manager → dsh-launcher（GitHub 通道）

## 目标

把本机 `192.168.3.238:3080` 上由 `dsh-manager` 拉起的 npx 实例，迁移为 dsh-launcher
通过 GitHub 通道安装、启动与管理的实例。迁移后：

- dsh 二进制来自 `%LOCALAPPDATA%\dsh-launcher\github-dsh\deepseek-harness`（tag `dsh-v0.2.3-alpha.4`，源码构建）。
- 启动器状态卡显示 `运行中`，监听 IP `192.168.3.238`、端口 `3080`。
- 端口 3080 的监听进程命令行包含 `github-dsh\deepseek-harness`、`--host 192.168.3.238 --port 3080 --no-open`。
- `dsh-manager` 进程与 `DshManagerTray` 登录计划任务不再接管该实例。

## 前置验证（2026-12-07 已完成）

- GitHub 通道源码构建：`pnpm install`、`pnpm build` 成功，`dsh --version` 输出 `0.2.3-alpha.4`。
- 用独立 `DSH_HOME` 启动构建产物：`web --host 127.0.0.1 --port 3081 --no-open` 成功，stdout 输出带 token URL。
- 用完整 profile 副本（含 core 包链接）启动：端口与 token 均就绪；清空 stale superagent 锁后无 `did not activate`。
- 启动器 0.9.15 视觉验证：状态卡出现「监听 IP」输入框，值 `192.168.3.238`，端口 `3080`，Web GUI 徽标 `192.168.3.238:3080`，状态 `运行中`。

## 迁移执行

迁移脚本：`Y:\dsh-launcher\.tmp\migrate-to-launcher.ps1`（通过 WMI 独立进程运行，避免 dsh 退出时被进程树回收）。

步骤：

1. 停止 `dsh-manager` 进程，删除 `DshManagerTray` 登录计划任务。
2. 优雅停止 3080 上的旧 dsh，等待端口释放；超时才强杀。
3. 清理旧实例留下的空 `superagent.lock` 与 task-board ledger 锁。
4. `npm uninstall -g @deepseek-ai/dsh`，删除旧 npm 通道。
5. 写入 GitHub 通道 `dsh.cmd` shim（指向 GitHub 源码目录）。
6. 启动器配置：`host=192.168.3.238`、`port=3080`、`auto_start_dsh=true`、
   `auto_sync_plugins=false`（防止 registry 旧版本降级 profile）。
7. 重启 dsh-launcher，由其自动拉起 GitHub 通道 dsh。
8. 校验端口、进程命令行、HTTP 状态（带 token URL 返回 200/303）并截图。

## 执行结果

<!-- MIGRATION-RESULT:START -->
- 结果：**成功**（2026-12-07T04:07:52+08:00 复核）
- 监听：`192.168.3.238:3080`，PID `3352`；父进程 `dsh-launcher.exe`（PID 25396）
- 命令行：`"D:\Program Files\nodejs\node.exe" --import tsx/esm apps/cli/src/bin.ts web --host 192.168.3.238 --port 3080 --no-open`
- 访问：`http://192.168.3.238:3080/?token=…` HTTP `303`
- GitHub 通道：`%LOCALAPPDATA%\dsh-launcher\github-dsh\deepseek-harness`，版本 `0.2.3-alpha.4`
- 启动器配置：`host=192.168.3.238`、`port=3080`、`auto_start_dsh=true`、`auto_sync_plugins=false`
- 截图：`Y:\dsh-launcher\.tmp\migration-after.png`
- 说明：dsh 启动报告 3 个未激活条目，来自既有 profile 的 `dsh-superagent`（`stateDir` 的 `//?/` 路径触发 EISDIR）与缺失的 `Y:\rea\scripts\rea.mjs`（rea-mcp），不属于 launcher 迁移链路。
<!-- MIGRATION-RESULT:END -->

## 回滚

- 旧 npm 包由 `npm install -g @deepseek-ai/dsh@0.2.3-alpha.4` 可恢复；旧 dsh-manager 配置文件未被修改。
- 迁移脚本只删除进程与 dsh 包，不删除 `DSH_HOME` 用户数据（sessions/plugins/skills 全部保留）。
