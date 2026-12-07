# ADR-0001 — 双安装通道模型：GitHub 源码通道与 npm 通道

- **状态**：Accepted
- **日期**：2026-08-29（原始决策）／2026-12-07（事实订正，见文末「取证订正」）
- **背景**：需求要求「GitHub 官方在线安装通道 + npm 官方安装通道」，且「基于 v0.1.2-alpha.1 及更新版本」。事实核查：`v0.1.2-alpha.1` 是 GitHub 纯源码 tag，**npm registry 上不存在该版本**。

## 决策

两个通道**互相独立**，各自维护版本列表，版本号不强行统一：

1. **GitHub 源码通道**：从 GitHub tags 拉取源码，clone 后执行 `pnpm install` + `pnpm run build` 构建。适合想要最新 / 定制版的人。只接受 tags 引用；tag 形如 `dsh-v0.1.2-alpha.1`，**不改写 `v` 前缀**（自作主张加 `v` 会变成 `vdsh-v...` → branch not found）。
2. **npm 通道**：读取 registry 现有版本（`@deepseek-ai/dsh`），以 `npm i -g @deepseek-ai/dsh@<version>` 安装（注入 registry 镜像）。

版本选择器 UI 显示**各自通道的真实可用版本**，不做跨通道版本对齐。排序按 semver 数值段比较（含预发布段数值化：`rc.9 < rc.10`），不按字典序。

## 理由

- 两通道产物形态（预装包 vs 源码构建）与依赖（Node only vs Node+pnpm）天然不同，强对齐无意义。
- 用户明确：「GitHub 只认 v0.1.2-alpha.1 及更新；npm 读取当前 npm 仓库现有版本」。

## 后果

- 版本管理数据模型为「通道 × 版本」二维结构，但**全局只激活一个版本**：切换 = 先卸载当前、再安装目标（见 ADR-0003）。
- 切换通道时先清理对侧程序本体，保证全局只有一个通道的 dsh 生效；不触碰 `DSH_HOME`。
- 后续若官方开始出二进制发布，可扩展为第三通道，不影响本决策。

## 取证订正（2026-12-07）

| 原文断言 | 实际 |
|---|---|
| 「npm 最新为 `0.1.1-rc.2`，10 个版本」 | 已过期。本机 `npm view @deepseek-ai/dsh version` 返回 `0.2.2-rc.5`；dsh 版本随时间推进，**不写死具体版本号** |
| 「用 `npx @deepseek-ai/dsh` 或本地安装运行」 | 实现为**全局安装** `npm i -g @deepseek-ai/dsh@<version>`（`commands/version.rs`），不是 npx 临时运行 |
| GitHub 通道「从 GitHub Releases 拉取源码」 | 实际走 `git ls-remote --tags` 查询 + `git clone --depth 1 --branch <tag>`，不是 Release 附件下载；Release 下载仅用于工具链安装包 |
