// check-command-parity 自检：用「四类坏样本 + 正向样本 + 漏解析哨兵」锁定反向哨兵行为。
//
// 背景：门禁的价值在于「解析失效 / 集合不等 / 重复」必然失败。若校验核心退化
// （例如解析永远返回空、或对称差比对失效），门禁会静默通过——比没有门禁更危险。
// 本脚本对纯校验核心 `check()` 注入构造样本，断言：
//   · 正向样本（两侧等价）→ ok=true；
//   · 死命令 / 前端多 / 重复 / 空侧 四类坏样本 → 均 ok=false；
//   · 前端改用模板字符串导致漏解析 → 前端侧解析到 0 条 → ok=false。
// 任一断言失败即退出 1。零第三方依赖，仅用 node:assert。
//
// 用法：node scripts/check-command-parity.self-test.mjs   （全部通过退出 0）
import assert from "node:assert/strict";
import { check, rustCommands, tsCommands } from "./check-command-parity.mjs";

/** 构造一个最小可解析的 Rust generate_handler 块。 */
function rustBlock(names) {
  const lines = names.map((n) => `            commands::m::${n},`).join("\n");
  return `tauri::generate_handler![\n${lines}\n        ]`;
}

/** 构造前端字面量 invoke 调用。 */
function tsCalls(names) {
  return names.map((n) => `export const f_${n} = () => invoke("${n}");`).join("\n");
}

let failures = 0;

function expectFail(label, rustSrc, tsSrc) {
  const r = check(rustSrc, tsSrc);
  if (r.ok) {
    console.error(`✗ 坏样本未被拒绝: ${label}`);
    failures++;
  } else {
    console.log(`✓ 坏样本被拒绝: ${label} → ${r.errors.join(" | ")}`);
  }
}

function expectPass(label, rustSrc, tsSrc) {
  const r = check(rustSrc, tsSrc);
  if (!r.ok) {
    console.error(`✗ 正样本被误拒: ${label} → ${r.errors.join(" | ")}`);
    failures++;
  } else {
    console.log(`✓ 正样本通过: ${label}（Rust ${r.rustSize} / 前端 ${r.tsSize}）`);
  }
}

// 正向样本：两侧等价
expectPass("等价两命令", rustBlock(["a", "b"]), tsCalls(["a", "b"]));

// ① 死命令：Rust 注册多一个
expectFail("死命令（Rust 多）", rustBlock(["a", "b", "c"]), tsCalls(["a", "b"]));

// ② 前端多：前端封装了 Rust 未注册的命令
expectFail("前端多（运行期报错）", rustBlock(["a", "b"]), tsCalls(["a", "b", "c"]));

// ③ 重复：Rust 侧出现重复命令
expectFail("Rust 重复", rustBlock(["a", "a", "b"]), tsCalls(["a", "b"]));

// ④ 空侧：任一侧解析到 0 条
expectFail("Rust 空侧", rustBlock([]), tsCalls(["a"]));
expectFail("前端空侧", rustBlock(["a"]), tsCalls([]));

// 漏解析哨兵：前端改用模板字符串 → 正则抽不到 → 前端侧 0 条必失败
const templateTs = "export const f_a = () => invoke(`a`);";
expectFail("前端模板字符串漏解析（前端侧应为 0 条）", rustBlock(["a"]), templateTs);

// 解析函数单测：确认 rustCommands / tsCommands 抽取值精确
assert.deepEqual(rustCommands(rustBlock(["x", "y"])), ["x", "y"]);
assert.deepEqual(tsCommands(tsCalls(["x", "y"])), ["x", "y"]);
console.log("✓ 解析函数单测通过（rustCommands / tsCommands 抽取值正确）");

if (failures > 0) {
  console.error(`\n✗ check-command-parity 自检失败：${failures} 项未通过`);
  process.exit(1);
}
console.log("\n✓ check-command-parity 自检全部通过");