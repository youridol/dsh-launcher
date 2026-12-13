// 工具链版本行纯逻辑：归一化、校验、三态判定。
//
// 规则必须与 Rust 端 `core::toolchain::{normalize_version, validate_version}`
// 保持同构（前端即时校验、后端二次校验），否则同一输入会前后表现不一致。

export type ToolchainName = "node" | "git" | "python";

/** 统一按钮三态 */
export type InstallAction = "install" | "upgrade" | "reinstall";

/** 各工具内置默认版本（与 Rust 常量 NODE_VERSION / GIT_VERSION / PYTHON_VERSION 一致，均去 v） */
export const DEFAULT_VERSION: Record<ToolchainName, string> = {
  node: "22.19.0",
  git: "2.47.1",
  python: "3.13.9",
};

/** 去首尾空白与前导 `v`（大小写不敏感）。空串保持不变。 */
export function normalizeVersion(raw: string): string {
  return raw.trim().replace(/^[vV]/, "");
}

/**
 * 从「已安装版本」原始输出中提取 `major.minor[.patch]`。
 * Node：`v22.19.0`；Git：`git version 2.47.1.windows.1`；Python：`Python 3.13.9`。
 */
export function extractVersion(raw: string): string {
  const m = raw.match(/(\d+)\.(\d+)(?:\.(\d+))?/);
  if (!m) return normalizeVersion(raw);
  return `${m[1]}.${m[2]}.${m[3] ?? "0"}`;
}

/**
 * 校验版本号。空串合法（表示使用内置默认）。
 * Node：必须三段 `X.Y.Z`；Git/Python：至少两段点分纯数字。
 */
export function validateVersion(
  name: ToolchainName,
  raw: string,
): { ok: boolean; reason?: string } {
  const v = normalizeVersion(raw);
  if (v === "") return { ok: true };
  const parts = v.split(".");
  if (!parts.every((p) => p.length > 0 && /^\d+$/.test(p))) {
    return { ok: false, reason: "版本号只能包含数字和点" };
  }
  if (name === "node" && parts.length !== 3) {
    return { ok: false, reason: "Node 版本需三段，如 24.22.3" };
  }
  if ((name === "git" || name === "python") && parts.length < 2) {
    return { ok: false, reason: "版本至少两段，如 2.47" };
  }
  return { ok: true };
}

/**
 * 判定统一按钮三态：
 * - 未安装（missing 或读不到已装版本）→ 安装
 * - 已安装且目标版本 ≠ 已安装版本 → 升级
 * - 已安装且目标版本 = 已安装版本 → 重装
 * 目标留空时用该工具内置默认版本参与比较。
 */
export function decideInstallAction(
  name: ToolchainName,
  state: string,
  installedVersion: string | null,
  target: string,
): InstallAction {
  const installed = installedVersion ? extractVersion(installedVersion) : "";
  if (state === "missing" || !installed) return "install";
  const desired = normalizeVersion(target) || DEFAULT_VERSION[name];
  return desired === installed ? "reinstall" : "upgrade";
}