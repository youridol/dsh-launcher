// 单条「版本管理行」：六槽固定 DOM（标题 → 上游最新 → 已安装 → 目标输入 → 卸载 → 主操作）。
// 列宽完全由 `index.css` 的 `.tc-*` 列定义下发，组件内不写任何宽度；三行因此天然同列对齐。
// 卸载不可用时渲染 aria-hidden 空槽，保持列位与主操作右缘恒定。
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Progress } from "@/components/ui/progress";
import {
  ArrowDownToLine,
  Download,
  ExternalLink,
  Monitor,
  RefreshCw,
  Trash2,
} from "lucide-react";
import type { LatestInfo, ToolchainItem } from "@/lib/tauri";
import { PHASE_LABELS, type InstallProgress } from "@/lib/install";
import {
  DEFAULT_VERSION,
  decideInstallAction,
  extractVersion,
  validateVersion,
  type InstallAction,
  type ToolchainName,
} from "@/lib/toolchain-version";

const STATE_META: Record<
  string,
  { label: string; variant: "default" | "secondary" | "destructive" | "outline" }
> = {
  present: { label: "已就绪", variant: "default" },
  missing: { label: "缺失", variant: "destructive" },
  mismatch: { label: "版本不符", variant: "secondary" },
};

const ACTION_LABEL: Record<InstallAction, string> = {
  install: "安装",
  upgrade: "升级",
  reinstall: "重装",
};

const ACTION_BUSY_LABEL: Record<InstallAction, string> = {
  install: "安装中…",
  upgrade: "升级中…",
  reinstall: "重装中…",
};

const ACTION_TITLE: Record<InstallAction, string> = {
  install: "按目标版本安装",
  upgrade: "按目标版本升级",
  reinstall: "按目标版本重装",
};

export interface ToolchainVersionRowProps {
  name: ToolchainName;
  title: string;
  item: ToolchainItem;
  /** 上游最新版本（null = 尚未取到） */
  latest: LatestInfo | null;
  latestLoading: boolean;
  /** 上游查询失败（含回退内置默认） */
  latestFailed: boolean;
  onRetryLatest: () => void;
  /** 本行是否有操作进行中 */
  busy: boolean;
  /** 本行进行中的操作类型 */
  busyOp: "install" | "uninstall" | null;
  /** 本行当前安装进度（busyOp=install 时展示） */
  progress: InstallProgress | null;
  /** 因其它行/batch 忙而互斥禁用 */
  disabled: boolean;
  onInstall: (name: ToolchainName, target: string) => void;
  onUninstall: (name: ToolchainName) => void;
  onCancel: () => void;
}

export default function ToolchainVersionRow({
  name,
  title,
  item,
  latest,
  latestLoading,
  latestFailed,
  onRetryLatest,
  busy,
  busyOp,
  progress,
  disabled,
  onInstall,
  onUninstall,
  onCancel,
}: ToolchainVersionRowProps) {
  // 版本号输入框：已安装预填已安装版本，未安装留空（空 = 内置默认）
  const [target, setTarget] = useState<string>("");

  useEffect(() => {
    setTarget(item.installedVersion ? extractVersion(item.installedVersion) : "");
  }, [item.installedVersion, item.state]);

  const validation = validateVersion(name, target);
  const invalid = !validation.ok;
  const action = decideInstallAction(name, item.state, item.installedVersion, target);
  const canUninstall = item.state === "present" || item.state === "mismatch";
  const installedShown = item.installedVersion
    ? extractVersion(item.installedVersion)
    : "未安装";

  // 上游最新版本展示（「最新」语义由列头承担，行内只留值）
  const latestText = latestLoading
    ? "查询中…"
    : latestFailed
      ? latest
        ? `默认 ${latest.version}`
        : "获取失败"
      : (latest?.version ?? "—");
  const showRetry = (latestFailed || !latest) && !latestLoading;
  const showFill = !!latest && !latestFailed && !latestLoading;
  const latestTitle = latest
    ? latestFailed
      ? `上游查询失败，暂用内置默认 ${latest.version}`
      : `上游最新版本 ${latest.version}`
    : undefined;

  return (
    <div className="tc-row">
      {/* 信息组：标题 / 上游最新 / 已安装 */}
      <div className="tc-info">
        <div className="tc-slot tc-title" data-tc-slot="title">
          <span className="tc-title-text" title={title}>
            {title}
          </span>
          <Badge
            variant={STATE_META[item.state]?.variant ?? "outline"}
            className="tc-state-badge"
          >
            {STATE_META[item.state]?.label ?? item.state}
          </Badge>
        </div>

        <div className="tc-slot tc-latest" data-tc-slot="latest">
          <span
            className={`tc-val${latestFailed ? " text-amber-600 dark:text-amber-300" : ""}`}
            title={latestTitle ?? latestText}
          >
            {latestText}
          </span>
          {showRetry && (
            <Button
              variant="ghost"
              size="icon-xs"
              onClick={onRetryLatest}
              title="重试获取最新版本"
              aria-label="重试获取最新版本"
            >
              <RefreshCw className="size-3" />
            </Button>
          )}
          {showFill && (
            <Button
              variant="ghost"
              size="icon-xs"
              onClick={() => setTarget(latest.version)}
              title={`填入最新版本 ${latest.version}`}
              aria-label={`填入最新版本 ${latest.version}`}
            >
              <ArrowDownToLine className="size-3" />
            </Button>
          )}
        </div>

        <div className="tc-slot tc-installed" data-tc-slot="installed">
          <span
            className={`tc-val${item.installedVersion ? "" : " text-muted-foreground"}`}
            title={item.installedVersion ?? undefined}
          >
            {installedShown}
          </span>
          {/* Node 归属：外部安装的那份启动器删不掉、也换不了（会用内置副本替换） */}
          {name === "node" && item.path && (
            <Badge
              variant="outline"
              className="tc-owner-badge"
              title={item.managed ? "内置（启动器安装）" : "外部安装"}
            >
              {item.managed ? (
                <Monitor className="size-3" />
              ) : (
                <ExternalLink className="size-3" />
              )}
            </Badge>
          )}
        </div>
      </div>

      {/* 操作组：目标输入 / 卸载槽 / 主操作 */}
      <div className="tc-actions">
        <div className="tc-slot tc-target" data-tc-slot="target">
          <Input
            value={target}
            onChange={(e) => setTarget(e.target.value)}
            placeholder={DEFAULT_VERSION[name]}
            aria-label={`${title} 目标版本`}
            aria-invalid={invalid || undefined}
            className="tc-input"
          />
        </div>

        {canUninstall ? (
          <div className="tc-slot tc-uninstall" data-tc-slot="uninstall">
            <Button
              variant="outline"
              size="xs"
              className="tc-btn-full"
              disabled={busy || disabled}
              onClick={() => onUninstall(name)}
              title={
                name === "node" && !item.managed
                  ? "外部安装，启动器不可卸载"
                  : `卸载 ${title}`
              }
            >
              <Trash2 className="size-3" />
              {busy && busyOp === "uninstall" ? "卸载中…" : "卸载"}
            </Button>
          </div>
        ) : (
          <span
            className="tc-slot tc-uninstall"
            data-tc-slot="uninstall"
            aria-hidden="true"
          />
        )}

        <div className="tc-slot tc-action" data-tc-slot="action">
          <Button
            variant="default"
            size="xs"
            className="tc-btn-full"
            disabled={busy || disabled || invalid}
            onClick={() => onInstall(name, target)}
            title={ACTION_TITLE[action]}
          >
            <Download className="size-3" />
            {busy && busyOp === "install"
              ? ACTION_BUSY_LABEL[action]
              : ACTION_LABEL[action]}
          </Button>
        </div>
      </div>

      {/* 格式错误提示：仅增高当前行，不推挤其他列 */}
      {invalid && (
        <p className="tc-note" role="alert">
          {validation.reason}
        </p>
      )}

      {/* 安装进度（仅本行安装进行中），附「中断」 */}
      {busy && busyOp === "install" && progress && (
        <div className="tc-progress" data-tc-block="progress">
          <div className="tc-progress-line">
            <span className="text-[11px] text-muted-foreground">
              {PHASE_LABELS[progress.phase] ?? progress.phase}
            </span>
            <div className="tc-progress-line">
              <span className="tc-val">{progress.percent}%</span>
              <Button variant="ghost" size="xs" onClick={onCancel}>
                中断
              </Button>
            </div>
          </div>
          <Progress value={progress.percent} />
          <p className="mt-1 truncate text-xs text-muted-foreground" title={progress.message}>
            {progress.message}
          </p>
        </div>
      )}
    </div>
  );
}