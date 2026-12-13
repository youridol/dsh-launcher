// 消融裁决器：读多份 score.json，按预登记规则比较条件中位数，输出 keep-large / keep-small。
//
// 预登记规则（逐字冻结于 protocol.md 与 registry.json）：
//   除非较大的文本集的中位数得分至少比较小的文本集高出 2 分，否则丢弃较大的文本集。
//   本仓库映射：较大文本集=条件 A（完整），较小文本集=条件 C（最简）。
//
// 数据不足（未覆盖 A/B/C 或每条件 <3 次）→ decision="insufficient-data"，退出 1，不臆断。
//
// 用法：node scripts/agent-ablations/adjudicate.mjs --scores "<glob|目录|文件列表>" [--out <file>]
import { readFileSync, readdirSync, writeFileSync, existsSync, statSync } from "node:fs";
import { dirname, basename, join, resolve } from "node:path";

const MIN_RUNS = 3;
const MIN_ADVANTAGE = 2;

/** 解析命令行参数。 */
function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--scores") args.scores = argv[(i += 1)];
    else if (a === "--out") args.out = argv[(i += 1)];
    else throw new Error(`未知参数: ${a}`);
  }
  return args;
}

/** 把 --scores 参数展开成文件列表：支持通配符 / 目录 / 逗号分隔。 */
function expandFiles(spec) {
  if (spec.includes("*")) {
    const dir = dirname(spec) || ".";
    if (!existsSync(dir)) return [];
    const base = basename(spec);
    const re = new RegExp("^" + base.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".") + "$");
    return readdirSync(dir).filter((f) => re.test(f)).map((f) => join(dir, f));
  }
  if (existsSync(spec) && statSync(spec).isDirectory()) {
    return readdirSync(spec).filter((f) => f.endsWith(".json")).map((f) => join(spec, f));
  }
  return spec.split(",").map((s) => s.trim()).filter(Boolean);
}

/** 中位数（偶数取中间两数均值）。 */
function median(nums) {
  if (nums.length === 0) return null;
  const s = [...nums].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
}

function main() {
  let args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error(`✗ ${e.message}`);
    process.exit(1);
  }
  if (!args.scores) {
    console.error("✗ 缺少 --scores");
    process.exit(1);
  }

  const files = expandFiles(args.scores).filter((f) => {
    try {
      return existsSync(f) && statSync(f).isFile();
    } catch {
      return false;
    }
  });

  const byCondition = { A: [], B: [], C: [] };
  const records = files
    .map((f) => {
      try {
        return JSON.parse(readFileSync(f, "utf8"));
      } catch {
        return null;
      }
    })
    .filter((r) => r && typeof r.score === "number" && ["A", "B", "C"].includes(r.condition));

  for (const r of records) byCondition[r.condition].push(r.score);

  const medians = {
    A: median(byCondition.A),
    B: median(byCondition.B),
    C: median(byCondition.C),
  };

  const coverageOk = ["A", "B", "C"].every((c) => byCondition[c].length >= MIN_RUNS);
  const task = records.length && records[0].task ? records[0].task : "unknown";
  const rule = `median(A) >= median(C) + ${MIN_ADVANTAGE} → keep-large，否则 keep-small`;

  let decision;
  let exitCode = 0;
  if (!coverageOk) {
    decision = "insufficient-data";
    exitCode = 1;
  } else if (medians.A >= medians.C + MIN_ADVANTAGE) {
    decision = "keep-large";
  } else {
    decision = "keep-small";
  }

  const result = { task, rule, medians, runs: { A: byCondition.A.length, B: byCondition.B.length, C: byCondition.C.length }, decision };
  if (args.out) writeFileSync(resolve(args.out), JSON.stringify(result, null, 2) + "\n", "utf8");
  console.log(JSON.stringify(result, null, 2));
  process.exit(exitCode);
}

main();