# ADR-0004 — 启动器版本号策略：非标准十进一递进

- **状态**：Accepted
- **日期**：2026-08-29（原始决策）／2026-12-07（事实订正，见文末「取证订正」）
- **背景**：用户指定版本策略：**启动器版本独立于 dsh，从 0.1.0 起，0.0.1 递进，0.1.9→0.2.0 十进一递进**。这**不是语义化版本（SemVer）**。

## 决策

- 版本号 `X.Y.Z`：每次发版 `Z` +1；`Z` 到 9 后 `Y` +1、`Z` 归 0（0.1.9 → 0.2.0）；`Y` 到 9 后同理进 `X`。
- **放弃 PATCH/MINOR/MAJOR 判型语义**（该判型针对语义化版本）；判型仅用于决定是否需要发版。
- **五文件六落点同步**：

| 文件 | 位置 |
|---|---|
| `package.json` | `version` |
| `package-lock.json` | 顶层 `version` 与 `packages[""]` 的 `version` |
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `src-tauri/Cargo.lock` | `dsh-launcher` 条目紧随的 `version` |

  唯一入口 `scripts/bump-version.mjs`（带一致性保护）；一致性由 `scripts/check-version-sync.mjs`（CI 门禁，正则解析）与 `src-tauri/tests/version_sync_test.rs`（逐行 / JSON 解析）**两套独立实现**双重守护。
- `CHANGELOG.md` 顶部插中文条目，标题 `## [X.Y.Z] - YYYY-MM-DD`（**不带 `v` 前缀**）。

## 理由

- 用户明确指定；十进一滚动在桌面工具类产品中常见（简单、无预发布复杂度）。
- 与 dsh 版本（alpha/rc）彻底解耦，避免混淆。

## 后果

- 语义化版本工具（`npm version`、cargo-release）的自动递增**不适用**，需自定义脚本。
- 发版时无需判断 PATCH/MINOR/MAJOR 归属，只需决定「本次是否发版」。
- 版本选择器（UI）中 dsh 版本与启动器版本分开展示。

## 取证订正（2026-12-07）

| 原文断言 | 实际 |
|---|---|
| 「本 ADR 原文写『三处』」 | 已归并为上表六落点，不再保留过时表述 |
| 十进一规则是否真被执行 | **未执行**。`bump-version.mjs` 只做整数 `patch+1`，从不进位（`patch` 无上限判断）。实测历史：`0.4.9 → 0.4.12`、`0.5.7 → 0.6.0` 之间的跨越均由人工 `--minor` 决定，不是自动十进一。脚本的 `--minor` / `--major` 语义是 semver 式「Y+1, Z=0」「X+1, Y=0, Z=0」 |
| 「当前版本」 | 本文不写死版本号。以 `package.json` 为准（2026-12-07 为 `0.9.15`），一致性用 `node scripts/check-version-sync.mjs` 现场核对 |
