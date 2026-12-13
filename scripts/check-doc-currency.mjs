// 文档「数字腐烂」守卫（P2 可选）：仅用高置信黑名单正则，命中文档中的必然腐烂模式即失败。
//
// 方案权衡（design §2.1.3-C）：全量数字对账（把所有数字映射回代码）误报高、维护贵，已否决；
// 纯写作规则是默认基线；本脚本是「方案 2（高置信黑名单）」的轻量补充，仅覆盖少数必然腐烂模式。
// 若实际使用中出现误报，应回退为纯写作规则（删除本脚本），而不是不断加白名单。
//
// 关键：允许「留带取证时点」的版本号（如「当前版本 x.y.z（YYYY-MM-DD 取证）」）——凡同行为
// 取证记录（含「取证」字样）的版本断言不视为腐烂，这是对 §2.1.3-C「留带时点」规则的机械化。
//
// 用法：node scripts/check-doc-currency.mjs [--paths <glob|目录|文件,文件>]
//   默认扫描 AGENTS.md 与 docs/DESIGN.md。
// 退出码：0 无命中且扫描文件数>0；1 命中违规 / 扫描到 0 个文件（反向哨兵，防路径配错静默通过）。
import { readFileSync, readdirSync, existsSync, statSync } from "node:fs";
import { dirname, basename, join } from "node:path";

const DEFAULT_PATHS = ["AGENTS.md", "docs/DESIGN.md"];

// 高置信黑名单：每条 { name, re, skipLine }。skipLine 命中则跳过该行（用于放过带取证时点的版本）。
const BLACKLIST = [
  { name: "命令计数", re: /Tauri 命令\s*\d+\s*个/g },
  { name: "当场版本号(无取证)", re: /当前[^\n]*?\d+\.\d+\.\d+/g, skipLine: /取证/ },
  { name: "项数快照", re: /\d+\s*项(?:断言|几何断言|测试|用例)/g },
  { name: "产物体积", re: /\d+\.\d+\s*kB/g },
];

/** 解析命令行参数。 */
function parseArgs(argv) {
  const args = { paths: null };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--paths") args.paths = argv[(i += 1)];
    else throw new Error(`未知参数: ${a}`);
  }
  return args;
}

/** 把路径参数展开成文件列表：支持通配符 / 目录（扫描 .md）/ 逗号分隔文件。 */
function expand(spec) {
  if (spec.includes("*")) {
    const dir = dirname(spec) || ".";
    if (!existsSync(dir)) return [];
    const base = basename(spec);
    const re = new RegExp("^" + base.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*") + "$");
    return readdirSync(dir).filter((f) => re.test(f)).map((f) => join(dir, f));
  }
  if (existsSync(spec) && statSync(spec).isDirectory()) {
    return readdirSync(spec).filter((f) => f.endsWith(".md")).map((f) => join(spec, f));
  }
  return [spec];
}

/** 扫描单个文件，返回违规列表。 */
function scanFile(file) {
  const lines = readFileSync(file, "utf8").split(/\r?\n/);
  const violations = [];
  lines.forEach((line, idx) => {
    for (const rule of BLACKLIST) {
      if (rule.skipLine && rule.skipLine.test(line)) continue;
      rule.re.lastIndex = 0;
      if (rule.re.test(line)) {
        violations.push({ file, line: idx + 1, rule: rule.name, content: line.trim() });
      }
    }
  });
  return violations;
}

function main() {
  let args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error(`✗ ${e.message}`);
    process.exit(1);
  }

  const specs = args.paths ? args.paths.split(",").map((s) => s.trim()).filter(Boolean) : DEFAULT_PATHS;
  const files = specs.flatMap(expand).filter((f) => {
    try {
      return existsSync(f) && statSync(f).isFile();
    } catch {
      return false;
    }
  });

  // 反向哨兵：扫描到 0 个文件同样失败（路径配置错误不得静默通过）。
  if (files.length === 0) {
    console.error("✗ 未扫描到任何文件（--paths 配置错误？），拒绝静默通过。");
    process.exit(1);
  }

  const violations = files.flatMap(scanFile);
  if (violations.length) {
    console.error(`✗ 检出 ${violations.length} 处「数字腐烂」模式：`);
    for (const v of violations) console.error(`  ${v.file}:${v.line} [${v.rule}] ${v.content}`);
    console.error("  处置：删数字、改为「以 <命令/文件> 为准，现查」，或为版本号补「（YYYY-MM-DD 取证）」。");
    process.exit(1);
  }
  console.log(`✓ 文档数字守卫通过：扫描 ${files.length} 个文件，无腐烂模式命中。`);
  process.exit(0);
}

main();