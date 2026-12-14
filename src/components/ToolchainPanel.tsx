// 工具链面板：Node.js / Git / Python 三条六槽版本行 + pnpm 依赖区。
// 版面由 `index.css` 的 `.tc-*` 列定义单源驱动：单一左基准、单一右缘、12px 区块阶梯。
// v0.9.23：网格列对齐、容器查询三档、文案精简；功能语义（三态/校验/卸载/取消/异常）不变。
import { forwardRef, useCallback, useEffect, useImperativeHandle, useState, type ForwardedRef } from "react";
import { useTauriEvent, useRefreshOnEvent } from "@/hooks/useTauriEvent";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import ToolchainVersionRow from "@/components/ToolchainVersionRow";
import {
  batchInstallToolchains,
  batchUninstallToolchains,
  cancelInstall,
  detectToolchain,
  installToolchain,
  listenToolchainChanged,
  setToolchainVersion,
  toolchainLatest,
  uninstallToolchain,
  type BatchResult,
  type LatestInfo,
  type ToolchainItem,
} from "@/lib/tauri";
import { listenProgress, type InstallProgress } from "@/lib/install";
import type { ToolchainName } from "@/lib/toolchain-version";
import { toast } from "sonner";
import { PackageCheck, Trash2, Download } from "lucide-react";

// 版本行顺序与标题（npm 已移除：随 Node 提供）
const VERSION_ROWS: { name: ToolchainName; title: string }[] = [
  { name: "node", title: "Node.js" },
  { name: "git", title: "Git" },
  { name: "python", title: "Python" },
];

const ITEM_LABEL: Record<string, string> = {
  node: "Node.js",
  pnpm: "pnpm",
  git: "Git",
  python: "Python",
};

const DEP_STATE_META: Record<
  string,
  { label: string; variant: "default" | "secondary" | "destructive" | "outline" }
> = {
  present: { label: "已就绪", variant: "default" },
  missing: { label: "缺失", variant: "destructive" },
  mismatch: { label: "版本不符", variant: "secondary" },
};

// Git/Python 为 UAC 异步安装（Rust 端 Start-Process 立即返回），需提示用户完成 UAC 后生效
const UAC_HINT = "安装程序已启动：请在 UAC 弹窗中确认，完成后点击右上角刷新按钮重新检测状态";

/** 布局回归夹具数据（仅 `?tc-fixture` 使用；生产不传，行为零变化） */
export interface ToolchainStaticData {
  items: ToolchainItem[];
  latest: LatestInfo[];
  uacPending?: boolean;
}

/** 检测数据缺失时的同列同高占位行（无任何可聚焦元素） */
function ToolchainRowSkeleton({ title }: { title: string }) {
  return (
    <div className="tc-row" aria-hidden="true">
      <div className="tc-info">
        <div className="tc-slot tc-title" data-tc-slot="title">
          <span className="tc-title-text">{title}</span>
          <Badge variant="outline" className="tc-state-badge">
            —
          </Badge>
        </div>
        <div className="tc-slot tc-latest" data-tc-slot="latest">
          <span className="tc-val text-muted-foreground">—</span>
          <span className="tc-skeleton-icon" />
        </div>
        <div className="tc-slot tc-installed" data-tc-slot="installed">
          <span className="tc-val text-muted-foreground">—</span>
        </div>
      </div>
      <div className="tc-actions">
        <div className="tc-slot tc-target" data-tc-slot="target">
          <div className="tc-input tc-input-skeleton" />
        </div>
        <span className="tc-slot tc-uninstall" data-tc-slot="uninstall">
          <span className="tc-skeleton-btn" />
        </span>
        <div className="tc-slot tc-action" data-tc-slot="action">
          <span className="tc-skeleton-btn" />
        </div>
      </div>
    </div>
  );
}

export interface ToolchainPanelHandle {
  /** 父级统一刷新入口：重新检测工具链并强制拉取上游最新版本 */
  refreshAll: () => Promise<void>;
}

function ToolchainPanelImpl(
  { staticData }: { staticData?: ToolchainStaticData },
  ref: ForwardedRef<ToolchainPanelHandle>,
) {
  const [items, setItems] = useState<ToolchainItem[]>(staticData?.items ?? []);
  const [latestMap, setLatestMap] = useState<Record<string, LatestInfo>>(() => {
    const map: Record<string, LatestInfo> = {};
    (staticData?.latest ?? []).forEach((info) => {
      map[info.name] = info;
    });
    return map;
  });
  const [latestLoading, setLatestLoading] = useState(false);
  const [latestFailed, setLatestFailed] = useState(false);
  // 正在操作的条目（null = 无任务）
  const [busyName, setBusyName] = useState<string | null>(null);
  const [busyOp, setBusyOp] = useState<"install" | "uninstall" | null>(null);
  // 批量操作进行中
  const [batchBusy, setBatchBusy] = useState(false);
  // 安装进度（channel=toolchain）
  const [progress, setProgress] = useState<InstallProgress | null>(null);
  // Git/Python UAC 异步提示
  const [uacPending, setUacPending] = useState(staticData?.uacPending ?? false);
  // 一键卸载确认弹窗
  const [confirmUninstall, setConfirmUninstall] = useState(false);

  const refresh = useCallback(async () => {
    try {
      setItems(await detectToolchain());
    } catch (e) {
      console.error("检测工具链失败", e);
      toast.error(`检测工具链失败: ${e}`);
    }
  }, []);

  // 查询上游最新版本（force=true 绕过缓存，供「重试」）
  const loadLatest = useCallback(async (force: boolean) => {
    setLatestLoading(true);
    setLatestFailed(false);
    try {
      const infos = await toolchainLatest(force);
      const map: Record<string, LatestInfo> = {};
      infos.forEach((info) => {
        map[info.name] = info;
      });
      setLatestMap(map);
    } catch (e) {
      console.error("查询上游最新版本失败", e);
      setLatestFailed(true);
    } finally {
      setLatestLoading(false);
    }
  }, []);

  useEffect(() => {
    if (staticData) return; // 夹具：不发起 IPC
    refresh();
    loadLatest(false);
  }, [staticData, refresh, loadLatest]);

  // 订阅工具链变更（夹具下为空订阅，避免非 Tauri 宿主 invoke）
  const subscribeToolchainChanged = useCallback(
    (onFire: () => void) =>
      staticData ? Promise.resolve(() => {}) : listenToolchainChanged(onFire),
    [staticData],
  );
  const subscribeProgress = useCallback(
    (onPayload: (p: InstallProgress) => void) =>
      staticData ? Promise.resolve(() => {}) : listenProgress(onPayload),
    [staticData],
  );

  useRefreshOnEvent(subscribeToolchainChanged, () => refresh(), [
    subscribeToolchainChanged,
    refresh,
  ]);
  useTauriEvent(
    subscribeProgress,
    (p) => {
      if (p.channel === "toolchain") setProgress(p);
    },
    [subscribeProgress],
  );

  function showBatchResults(results: BatchResult[], action: string) {
    const ok = results.filter((r) => r.ok);
    const fail = results.filter((r) => !r.ok);
    if (ok.length > 0) {
      toast.success(`${action}完成：${ok.map((r) => ITEM_LABEL[r.name] ?? r.name).join("、")}`);
    }
    fail.forEach((r) => {
      toast.error(`${ITEM_LABEL[r.name] ?? r.name} ${action}失败: ${r.message}`);
    });
  }

  // 单项安装/升级/重装：先保存目标版本（失败则中止、不改配置），再按目标版本安装
  async function handleInstall(name: ToolchainName, target: string) {
    const trimmed = target.trim();
    try {
      await setToolchainVersion(name, trimmed);
    } catch (e) {
      toast.error("保存目标版本失败", { description: String(e) });
      return; // 保存失败：保留输入框原值、不发起安装
    }
    setBusyName(name);
    setBusyOp("install");
    setUacPending(false);
    setProgress({ channel: "toolchain", phase: "prepare", percent: 0, message: "准备中…" });
    try {
      const msg = await installToolchain(name, trimmed ? trimmed : undefined);
      // 仅 git 安装为 UAC 异步（无 -Wait）：完整说明只留内联提示条
      if (name === "git") {
        setUacPending(true);
        toast.success(msg);
      } else {
        toast.success(msg);
      }
      refresh();
    } catch (e) {
      const text = String(e);
      if (text.includes("中断") || text.includes("取消")) {
        toast.message("安装已中断（未完成）");
      } else {
        toast.error(`安装失败: ${text}`);
      }
    } finally {
      setBusyName(null);
      setBusyOp(null);
      setProgress(null);
    }
  }

  // 单项卸载
  async function handleUninstall(name: ToolchainName) {
    setBusyName(name);
    setBusyOp("uninstall");
    setUacPending(false);
    try {
      const msg = await uninstallToolchain(name);
      if (name === "git" || name === "python") {
        setUacPending(true);
        toast.success(msg);
      } else {
        toast.success(msg);
      }
      refresh();
    } catch (e) {
      toast.error(`卸载失败: ${e}`);
    } finally {
      setBusyName(null);
      setBusyOp(null);
    }
  }

  async function handleCancel() {
    try {
      await cancelInstall();
    } catch (e) {
      toast.error(`取消失败: ${e}`);
    }
  }

  // 批量一键安装缺失
  async function handleBatchInstall() {
    setBatchBusy(true);
    setUacPending(false);
    setProgress({ channel: "toolchain", phase: "prepare", percent: 0, message: "批量安装中…" });
    try {
      const results = await batchInstallToolchains();
      showBatchResults(results, "批量安装");
      if (results.some((r) => r.name === "git" && r.ok)) {
        setUacPending(true);
        toast.success("Git 安装程序已启动");
      }
      refresh();
    } catch (e) {
      toast.error(`批量安装失败: ${e}`);
    } finally {
      setBatchBusy(false);
      setProgress(null);
      setBusyName(null);
      setBusyOp(null);
    }
  }

  // 一键卸载全部（确认后）
  async function handleBatchUninstall() {
    setConfirmUninstall(false);
    setBatchBusy(true);
    setUacPending(false);
    try {
      const results = await batchUninstallToolchains();
      showBatchResults(results, "批量卸载");
      refresh();
    } catch (e) {
      toast.error(`批量卸载失败: ${e}`);
    } finally {
      setBatchBusy(false);
      setBusyName(null);
      setBusyOp(null);
    }
  }

  const pnpmItem = items.find((it) => it.name === "pnpm");
  const pnpmState = pnpmItem ? (DEP_STATE_META[pnpmItem.state] ?? DEP_STATE_META.missing) : null;

  // 统一刷新入口：暴露给父级（VersionPanel 顶部按钮同时刷新安装状态与工具链）
  useImperativeHandle(
    ref,
    () => ({
      refreshAll: async () => {
        await Promise.allSettled([refresh(), loadLatest(true)]);
      },
    }),
    [refresh, loadLatest],
  );

  return (
    <div className="tc-panel">
      <div className="tc-shell">
        {/* 标题区：单一左基准，批量按钮组右缘锚定 */}
        <div className="tc-head-bar" data-tc-block="head">
          <div className="tc-brand">
            <span className="tc-title-text">工具链</span>
          </div>
          <div className="tc-batch">
            <Button
              variant="outline"
              size="xs"
              disabled={batchBusy || busyName !== null}
              onClick={handleBatchInstall}
              title="安装全部缺失工具链"
            >
              <PackageCheck className="size-3" /> 一键安装
            </Button>
            <Button
              variant="destructive"
              size="xs"
              disabled={batchBusy || busyName !== null}
              onClick={() => setConfirmUninstall(true)}
              title="卸载 Node.js / Git / Python"
            >
              <Trash2 className="size-3" /> 一键卸载
            </Button>
          </div>
        </div>

        {/* 版本行区：单层容器，宽档显示列头 */}
        <div className="tc-rows" data-tc-block="rows">
          <div className="tc-head" aria-hidden="true">
            <span />
            <span>最新</span>
            <span>已安装</span>
            <span>目标版本</span>
            <span />
            <span />
          </div>
          {VERSION_ROWS.map(({ name, title }) => {
            const item = items.find((it) => it.name === name);
            if (!item) {
              return <ToolchainRowSkeleton key={name} title={title} />;
            }
            const info = latestMap[name];
            return (
              <ToolchainVersionRow
                key={name}
                name={name}
                title={title}
                item={item}
                latest={info ?? null}
                latestLoading={latestLoading}
                latestFailed={latestFailed || info?.source === "fallback"}
                onRetryLatest={() => loadLatest(true)}
                busy={busyName === name}
                busyOp={busyName === name ? busyOp : null}
                progress={busyName === name ? progress : null}
                disabled={batchBusy || (busyName !== null && busyName !== name)}
                onInstall={handleInstall}
                onUninstall={handleUninstall}
                onCancel={handleCancel}
              />
            );
          })}
        </div>

        {/* 依赖区：pnpm 保留安装入口，无该项时整块不渲染 */}
        {pnpmItem && pnpmState && (
          <div className="tc-deps" data-tc-block="deps">
            <span className="tc-title-text">pnpm</span>
            <span className="tc-deps-state">
              <Badge variant={pnpmState.variant} className="tc-state-badge">
                {pnpmState.label}
              </Badge>
              {pnpmItem.installedVersion && (
                <span className="tc-val" title={pnpmItem.installedVersion}>
                  {pnpmItem.installedVersion}
                </span>
              )}
            </span>
            <div className="tc-deps-actions">
              {pnpmItem.state !== "present" && (
                <Button
                  variant="outline"
                  size="xs"
                  disabled={batchBusy || busyName !== null}
                  onClick={async () => {
                    setBusyName("pnpm");
                    setBusyOp("install");
                    setProgress({
                      channel: "toolchain",
                      phase: "prepare",
                      percent: 0,
                      message: "安装 pnpm…",
                    });
                    try {
                      toast.success(await installToolchain("pnpm"));
                      refresh();
                    } catch (e) {
                      toast.error(`pnpm 安装失败: ${e}`);
                    } finally {
                      setBusyName(null);
                      setBusyOp(null);
                      setProgress(null);
                    }
                  }}
                >
                  <Download className="size-3" />
                  {busyName === "pnpm" ? "安装中…" : "安装"}
                </Button>
              )}
            </div>
          </div>
        )}

        {/* 提示区：整幅宽度，位于依赖区之后 */}
        {uacPending && (
          <div className="tc-hint" data-tc-block="hint">
            {UAC_HINT}
          </div>
        )}
      </div>

      {/* 一键卸载全部确认对话框 */}
      <Dialog open={confirmUninstall} onOpenChange={setConfirmUninstall}>
        <DialogContent className="w-[calc(100vw-2rem)] max-w-md">
          <DialogHeader>
            <DialogTitle>一键卸载全部工具链？</DialogTitle>
            <DialogDescription>
              将卸载：Node.js（含 npm/pnpm 用户级安装）、Git、Python。
              <br />
              Git/Python 会启动官方卸载器（需 UAC 确认）；卸载后 dsh 源码构建将不可用，
              如需继续使用请重新安装。
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" size="sm" onClick={() => setConfirmUninstall(false)}>
              取消
            </Button>
            <Button
              variant="destructive"
              size="sm"
              disabled={batchBusy}
              onClick={handleBatchUninstall}
            >
              确认卸载
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

const ToolchainPanel = forwardRef(ToolchainPanelImpl);
export default ToolchainPanel;
