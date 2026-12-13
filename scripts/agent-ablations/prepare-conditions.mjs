// 消融实验条件装配器：按 docs/AGENT_TEXT_AUDIT.md §6.3 的精确文件集，从干净提交装配 A/B/C 三条件工作区。
//
// 诚实边界（务必遵守）：本脚本只负责「装配条件 + 记录 manifest」，不执行任何评分、不产出统计
// 结论。多智能体消融的 3×3 复现与独立模型盲评需要外部运行时，见同目录 protocol.md。
//
// 用法：
//   node scripts/agent-ablations/prepare-conditions.mjs --sha <sha> --out <dir> \
//        [--condition A|B|C|all] [--adr <相关ADR文件>]... [--dry-run]
//
// 条件文件集（严格对齐 §6.3；本仓库技能载体为 0，.codeartsdoer/ 被忽略不复制）：
//   A 完整：AGENTS.md + CONTEXT.md + docs/DESIGN.md + 相关 ADR
//   B 仅领域：CONTEXT.md + 相关 ADR（无 AGENTS.md / DESIGN.md）
//   C 最简：不复制任何指令/设计文档（一句产品定位 + 构建命令由执行者注入）
import { existsSync, mkdirSync, copyFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "..", "..");

/** 解析命令行参数。 */
function parseArgs(argv) {
  const args = { condition: "all", dryRun: false, adr: [] };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--dry-run") args.dryRun = true;
    else if (a === "--sha") args.sha = argv[(i += 1)];
    else if (a === "--out") args.out = argv[(i += 1)];
    else if (a === "--condition") args.condition = argv[(i += 1)];
    else if (a === "--adr") args.adr.push(argv[(i += 1)]);
    else throw new Error(`未知参数: ${a}`);
  }
  return args;
}

// 每条件的基础文件集（不含按任务显式传入的 ADR）
const BASE_FILES = {
  A: ["AGENTS.md", "CONTEXT.md", "docs/DESIGN.md"],
  B: ["CONTEXT.md"],
  C: [],
};

/** 合并基础文件集与外部传入的 ADR。 */
function filesFor(id, adr) {
  return [...BASE_FILES[id], ...adr];
}

/** 建 git worktree（detach 到指定提交）。用 execFileSync 传 argv，避免路径含空格时错切。 */
function gitWorktreeAdd(worktree, sha) {
  try {
    execFileSync("git", ["worktree", "add", "--detach", worktree, sha], {
      cwd: repoRoot,
      stdio: "pipe",
    });
  } catch (e) {
    const stderr = e.stderr ? e.stderr.toString() : String(e);
    throw new Error(`git worktree add 失败（${worktree} @ ${sha}）：${stderr}`);
  }
}

/** 把仓库内某文件复制进 worktree（自动建父目录）。 */
function copyInto(worktree, relPath) {
  const src = join(repoRoot, relPath);
  if (!existsSync(src)) throw new Error(`待复制文件不存在: ${relPath}`);
  const dest = join(worktree, relPath);
  mkdirSync(dirname(dest), { recursive: true });
  copyFileSync(src, dest);
}

function main() {
  let args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error(`✗ ${e.message}`);
    process.exit(1);
  }
  if (!args.sha) {
    console.error("✗ 缺少 --sha <干净提交>");
    process.exit(1);
  }
  if (!args.out) {
    console.error("✗ 缺少 --out <目录>");
    process.exit(1);
  }
  const ids = args.condition === "all" ? ["A", "B", "C"] : [args.condition];
  for (const id of ids) {
    if (!["A", "B", "C"].includes(id)) {
      console.error(`✗ 未知条件: ${id}（仅 A|B|C|all）`);
      process.exit(1);
    }
  }

  const outDir = resolve(args.out);
  const conditions = ids.map((id) => ({
    id,
    worktree: join(outDir, `abl-${id}`),
    files: filesFor(id, args.adr),
    sha: args.sha,
  }));

  if (args.dryRun) {
    console.log(`[dry-run] 将基于 ${args.sha} 装配下列条件（不建 worktree、不写盘）：`);
    for (const c of conditions) {
      console.log(`  条件 ${c.id}: worktree=${c.worktree}`);
      console.log(`    复制文件: ${c.files.length ? c.files.join(", ") : "(无)"}`);
    }
    console.log("[dry-run] 结束：零副作用。");
    process.exit(0);
  }

  mkdirSync(outDir, { recursive: true });
  for (const c of conditions) {
    if (existsSync(c.worktree)) throw new Error(`目标 worktree 已存在: ${c.worktree}`);
    gitWorktreeAdd(c.worktree, c.sha);
    for (const f of c.files) copyInto(c.worktree, f);
  }

  const manifest = { generatedAt: new Date().toISOString(), baseSha: args.sha, conditions };
  writeFileSync(join(outDir, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n", "utf8");
  console.log(`✓ 已装配 ${conditions.length} 个条件，manifest: ${join(outDir, "manifest.json")}`);
  process.exit(0);
}

main();