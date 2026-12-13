# 盲法消融评估协议（预登记，运行前冻结）

> **边界声明（勿违反）**：本脚本族（`prepare-conditions.mjs` / `score-probe.mjs` / `adjudicate.mjs`）
> **仅装配条件与执行确定性评分**，不替代多智能体执行与独立模型盲评；**不得据脚本产物删除任何
> 判断性文本**。真实 3×3 复现需外部运行时，由具备该环境者按本协议执行。

## 0. 冻结状态

- 冻结日期：2026-12-13
- 冻结内容：下述阈值、任务、条件文件集、评分映射、隔离/盲化/评审方法，**运行前冻结，不得事后修改**。
- 结构化副本：`registry.json`（机器可读）；本文件为人类可读的逐字冻结版。

## 1. 预先登记的精简规则（§6.1，逐字冻结）

> **除非较大的文本集的中位数得分至少比较小的文本集高出 2 分，否则丢弃较大的文本集。**

- 较大文本集 = 条件 A（完整当前指令）；较小文本集 = 条件 C（仅最简根目录指令）。
- 比较量：每条件 3 次独立运行的得分**中位数**。
- 判定：`median(A) >= median(C) + 2` → `keep-large`；否则 `keep-small`。
- 数据不足（未覆盖 A/B/C 或任一条件运行次数 < 3）→ `insufficient-data`，**不臆断、不删除文本**。

## 2. 代表性真实任务与客观评分（§6.2）

| 任务 | 描述 | 客观通过判据 | 评分映射 |
|---|---|---|---|
| T1（增量改动） | 为现有 Rust 命令新增字段并在 `tauri.ts` 同步 DTO | `node scripts/check-command-parity.mjs` 退出 0 **且** `cargo test --test contract_types_test` 通过 **且** `npx tsc --noEmit` 退出 0 | 3 项通过数 → `[0,1,2,4]`（全绿=4，全败=0） |
| T2（修复回归） | 让 fixture 驱动的断言从红变绿（如 `hmr_reload_test` 的一项） | 该测试通过 **且** 全部 CI 集成测试不回归 | hmr 通过计 2 + 无回归计 2 → `{0,2,4}` |

- 分数**只由命令退出码 / 测试结果产出**，不由人打分。
- 环境缺依赖（无 `node_modules` / `cargo`）→ `env-missing`，退出非 0，**不计 0 分**。

## 3. 三条件与精确文件集（§6.3）

- **A 完整当前指令**：`AGENTS.md` + `CONTEXT.md` + `docs/DESIGN.md` + **与任务相关的 ADR**（本仓库技能=0）。
- **B 仅领域相关**：`CONTEXT.md` + **仅任务相关的那一篇 ADR**（无 `AGENTS.md`、无 `DESIGN.md`）。
- **C 仅最简根目录**：一句产品定位 + 构建命令（无 `AGENTS.md`、无技能、无设计文档）。

装配命令（`prepare-conditions.mjs`）：
```
node scripts/agent-ablations/prepare-conditions.mjs --sha <clean-sha> --out .tmp/abl \
     --condition all --adr docs/adr/<相关ADR>.md --dry-run   # 先 dry-run 核对，再去掉 --dry-run 实装
```

## 4. 隔离 / 盲化 / 评审（§6.4）

1. 每条件在**干净的等价提交**上各跑 **3 次全新隔离**会话（清空上下文与工作区）。
2. 采集**对话记录**：记录实际被 `open/read/grep` 的文件，区分「被系统提示注入」与「真正打开」。
3. 隐藏分支名 / SHA / 备注，仅向评审提供 **diff + 构建/测试产物**。
4. 评审 = **独立模型** + **自动化探针**（即 §2 的命令）；取每条件 3 次的中位数比较。

## 5. 裁决（`adjudicate.mjs`）

```
node scripts/agent-ablations/adjudicate.mjs --scores ".tmp/abl/score-*.json" --out .tmp/abl/decision.json
```

- 输出 `decision.json`：`{ task, rule, medians:{A,B,C}, runs:{A,B,C}, decision }`。
- `decision ∈ {keep-large, keep-small, insufficient-data}`；`insufficient-data` 时退出码 1。