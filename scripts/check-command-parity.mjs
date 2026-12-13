// 命令一致性门禁：断言「Rust Tauri 命令」与「前端 invoke 封装」是同一集合。
//
// 背景：`src-tauri/src/lib.rs` 的 `generate_handler![...]` 注册了所有可从前端调用的
// 命令；`src/lib/tauri.ts` 为每个命令写一个 `invoke("<name>")` 封装。两者必须一一对应：
//   · Rust 注册了但前端没封装 → 前端永远调不到该命令（死命令）；
//   · 前端封装了但 Rust 没注册 → 运行期 `invoke` 报 command not found。
// 此前这条不变量只写在 AGENTS.md 的散文里、且带着会腐烂的具体数字，没有任何自动检查。
// 本脚本把它变成可执行门禁：不写死数量，只断言两个集合相等、且各自无重复。
//
// 设计：解析函数与校验核心（check）导出为纯函数，供 `check-command-parity.self-test.mjs`
// 注入坏样本单测；仅在作为主模块直接运行时才读真实文件并执行（被 import 时零副作用）。
//
// 用法：node scripts/check-command-parity.mjs   （不一致时退出码 1）
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, join } from "node:path";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..");

/** 从 lib.rs 的 generate_handler! 块抽取命令函数名（去注释、取 `commands::mod::fn` 的 fn）。 */
export function rustCommands(src) {
  const block = src.match(/generate_handler!\[([\s\S]*?)\]/);
  if (!block) throw new Error("lib.rs 中未找到 generate_handler![ ... ] 块");
  return block[1]
    .split("\n")
    .map((line) => line.replace(/\/\/.*$/, "").trim()) // 去行内注释
    .filter((line) => line.startsWith("commands::"))
    .map((line) => line.replace(/,$/, "").split("::").pop().trim());
}

/** 从 tauri.ts 抽取 invoke 的目标命令名（仅字面量 `invoke("name"`）。 */
export function tsCommands(src) {
  return [...src.matchAll(/invoke\(\s*"([a-zA-Z0-9_]+)"/g)].map((m) => m[1]);
}

/** 找出重复项（出现次数 > 1 的值）。 */
export function duplicates(list) {
  const seen = new Map();
  for (const x of list) seen.set(x, (seen.get(x) || 0) + 1);
  return [...seen.entries()].filter(([, n]) => n > 1).map(([x, n]) => `${x}×${n}`);
}

/**
 * 校验核心：接受 Rust 与前端源码字符串，返回 { ok, errors, rustSize, tsSize }。
 * 三层反向哨兵：①任一侧解析到 0 条失败；②各自重复失败；③集合对称差失败。
 */
export function check(rustSrc, tsSrc) {
  const rust = rustCommands(rustSrc);
  const ts = tsCommands(tsSrc);
  const rustSet = new Set(rust);
  const tsSet = new Set(ts);

  const errors = [];
  // 反向哨兵：解析失效（如源码格式变化导致抽到 0 条）必须失败，绝不静默通过。
  if (rustSet.size === 0) errors.push("Rust 侧解析到 0 个命令，疑似解析失效");
  if (tsSet.size === 0) errors.push("前端侧解析到 0 个 invoke，疑似解析失效");
  if (rust.length !== rustSet.size) errors.push(`Rust 侧存在重复命令: ${duplicates(rust).join(", ")}`);
  if (ts.length !== tsSet.size) errors.push(`前端侧存在重复 invoke: ${duplicates(ts).join(", ")}`);
  const onlyRust = [...rustSet].filter((x) => !tsSet.has(x));
  const onlyTs = [...tsSet].filter((x) => !rustSet.has(x));
  if (onlyRust.length) errors.push(`Rust 已注册但前端无封装（死命令）: ${onlyRust.join(", ")}`);
  if (onlyTs.length) errors.push(`前端有封装但 Rust 未注册（运行期报错）: ${onlyTs.join(", ")}`);

  return { ok: errors.length === 0, errors, rustSize: rustSet.size, tsSize: tsSet.size };
}

/** 从默认路径读取两份源码。 */
export function loadDefaultSources() {
  return {
    rustSrc: readFileSync(join(repoRoot, "src-tauri/src/lib.rs"), "utf8"),
    tsSrc: readFileSync(join(repoRoot, "src/lib/tauri.ts"), "utf8"),
  };
}

/** 主模块入口：读真实文件并校验，输出结果与退出码（格式与零参行为保持不变）。 */
function main() {
  const { rustSrc, tsSrc } = loadDefaultSources();
  const result = check(rustSrc, tsSrc);
  if (!result.ok) {
    console.error("✗ 命令一致性门禁失败：");
    for (const e of result.errors) console.error("  - " + e);
    process.exit(1);
  }
  console.log(
    `✓ 命令一致性通过：Rust 注册 ${result.rustSize} 个命令，前端封装 ${result.tsSize} 个，集合相等且无重复。`,
  );
}

// 仅当作为主模块直接运行时才执行（被 import 时不触发 I/O 与退出）。
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}