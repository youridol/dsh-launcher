// 消融评分探针：在指定工作区执行 §6.2 的客观命令，仅按退出码 / 测试结果计 0–4 分。
//
// 严格区分「env-missing」与「得分 0」：依赖缺失 / 命令不可执行 → 退出非 0 且标 env-missing，
// 绝不记为 0 分（避免环境问题被误判为低分）。本脚本不修改被评目录源码，不产生任何主观打分。
//
// 用法：
//   node scripts/agent-ablations/score-probe.mjs --task T1|T2 --cwd <dir> \
//        [--json] [--out <file>] [--condition A|B|C] [--run <n>]
//
// 评分映射（固定闭集 score ∈ {0,1,2,3,4}）：
//   T1：3 项检查（parity / contract-types / tsc），通过项数 → [0,1,2,4]（全绿=4，全败=0）。
//   T2：hmr_reload_test 通过计 2，CI 集成测试无回归计 2（合计 0/2/4）。
import { existsSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { join, resolve } from "node:path";

// CI 离线集成测试清单（与 .github/workflows/ci.yml 集成测试步骤保持一致）。
const CI_INTEGRATION_TESTS = [
  "config_default_test",
  "tray_icon_test",
  "concurrency_test",
  "icon_window_test",
  "path_inject_test",
  "github_channel_state_test",
  "version_sync_test",
  "part_b_compliance_test",
  "plugin_pipeline_test",
  "mcp_pipeline_test",
  "skill_write_pipeline_test",
  "skill_import_pipeline_test",
  "install_cancel_test",
  "contract_types_test",
  "startup_inactive_entries_test",
  "hmr_reload_test",
  "plugin_unaddressable_disable_test",
  "runtime_align_test",
];

/** 解析命令行参数。 */
function parseArgs(argv) {
  const args = { cwd: ".", json: false };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--json") args.json = true;
    else if (a === "--task") args.task = argv[(i += 1)];
    else if (a === "--cwd") args.cwd = argv[(i += 1)];
    else if (a === "--out") args.out = argv[(i += 1)];
    else if (a === "--condition") args.condition = argv[(i += 1)];
    else if (a === "--run") args.run = Number(argv[(i += 1)]);
    else throw new Error(`未知参数: ${a}`);
  }
  return args;
}

/** 执行一条命令，返回 { exit, stdout, stderr }。命令串无空格路径，用 shell 兼容 npx.cmd。 */
function run(cmd, cwd) {
  const r = spawnSync(cmd, { cwd, encoding: "utf8", shell: true, maxBuffer: 16 * 1024 * 1024 });
  return { exit: r.status === null ? 124 : r.status, stdout: r.stdout || "", stderr: r.stderr || "" };
}

/** 依赖环境检测；返回缺失项列表（空数组=环境就绪）。 */
function detectEnv(cwd) {
  const missing = [];
  if (!existsSync(join(cwd, "node_modules"))) missing.push("no node_modules");
  if (!existsSync(join(cwd, "src-tauri"))) missing.push("no src-tauri");
  const cargo = spawnSync("cargo --version", { cwd, shell: true, encoding: "utf8" });
  if (cargo.status !== 0) missing.push("no cargo");
  const node = spawnSync("node --version", { cwd, shell: true, encoding: "utf8" });
  if (node.status !== 0) missing.push("no node");
  return missing;
}

/** 把一条检查命令结果转成 check 记录。 */
function toCheck(name, cmd, cwd) {
  const r = run(cmd, cwd);
  const ok = r.exit === 0;
  const tail = (ok ? r.stdout : r.stderr || r.stdout).split(/\r?\n/).filter(Boolean).slice(-1)[0] || "";
  return { name, ok, exit: r.exit, detail: tail };
}

/** T1：3 项客观检查。 */
function checksT1(cwd) {
  return [
    toCheck("command-parity", "node scripts/check-command-parity.mjs", cwd),
    toCheck("contract-types", "cargo test --manifest-path src-tauri/Cargo.toml --test contract_types_test", cwd),
    toCheck("tsc", "npx tsc --noEmit", cwd),
  ];
}

/** T2：hmr_reload_test 通过 + CI 集成测试不回归。 */
function checksT2(cwd) {
  const hmr = toCheck(
    "hmr_reload_test",
    "cargo test --manifest-path src-tauri/Cargo.toml --test hmr_reload_test",
    cwd,
  );
  const failed = [];
  for (const t of CI_INTEGRATION_TESTS) {
    const r = run(`cargo test --manifest-path src-tauri/Cargo.toml --test ${t}`, cwd);
    if (r.exit !== 0) failed.push(t);
  }
  const noRegression = { name: "integration-no-regression", ok: failed.length === 0, exit: failed.length === 0 ? 0 : 1, detail: failed.length ? `失败: ${failed.join(", ")}` : "全部通过" };
  return [hmr, noRegression];
}

/** 依据通过项计算 T1 分数：通过数 → [0,1,2,4]。 */
function scoreT1(checks) {
  const passed = checks.filter((c) => c.ok).length;
  return [0, 1, 2, 4][passed] ?? 0;
}

/** 依据两项维度计算 T2 分数：hmr 2 分 + 无回归 2 分。 */
function scoreT2(checks) {
  const hmrOk = Boolean(checks[0] && checks[0].ok);
  const noRegress = Boolean(checks[1] && checks[1].ok);
  return (hmrOk ? 2 : 0) + (noRegress ? 2 : 0);
}

/** 主流程。 */
function main() {
  let args;
  try {
    args = parseArgs(process.argv.slice(2));
  } catch (e) {
    console.error(`✗ ${e.message}`);
    process.exit(1);
  }
  if (!["T1", "T2"].includes(args.task)) {
    console.error("✗ --task 必须为 T1 或 T2");
    process.exit(1);
  }
  const cwd = resolve(args.cwd);

  const missing = detectEnv(cwd);
  if (missing.length) {
    const payload = { task: args.task, envMissing: true, reason: missing.join("; "), checks: [] };
    if (args.json) console.log(JSON.stringify(payload, null, 2));
    else console.error(`✗ env-missing（环境问题，非 0 分）: ${payload.reason}`);
    process.exit(2);
  }

  const checks = args.task === "T1" ? checksT1(cwd) : checksT2(cwd);
  const score = args.task === "T1" ? scoreT1(checks) : scoreT2(checks);
  if (![0, 1, 2, 3, 4].includes(score)) {
    console.error(`✗ 非法得分: ${score}`);
    process.exit(1);
  }

  const payload = {
    task: args.task,
    condition: args.condition,
    run: args.run,
    score,
    checks,
  };
  if (args.out) writeFileSync(resolve(args.out), JSON.stringify(payload, null, 2) + "\n", "utf8");

  if (args.json) {
    console.log(JSON.stringify(payload, null, 2));
  } else {
    console.log(`任务 ${args.task} 得分: ${score}`);
    for (const c of checks) console.log(`  [${c.ok ? "✓" : "✗"}] ${c.name} (exit ${c.exit}) ${c.detail}`);
  }
  process.exit(0);
}

main();