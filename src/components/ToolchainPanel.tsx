// 工具链面板：检测 Node/npm/pnpm/Git/Python 状态 + 安装/卸载/批量操作
// 实时更新：订阅 toolchain://changed（安装完成广播）自动刷新条目状态；
// 安装期间订阅 install://progress（channel=toolchain）显示进度条。
// v0.4.0：
// - 每条工具链支持 卸载（Node 删用户级目录 + 清 PATH；Git/Python 走官方卸载器 UAC）
// - 顶部工具条：批量一键安装缺失 / 一键卸载全部（带确认对话框）
// - 支持 python 安装（Rust 端官方安装包静默安装）
import { useCallback, useEffect, useState } from "react";
import { useTauriEvent, useRefreshOnEvent } from "@/hooks/useTauriEvent";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { CardDescription, CardTitle } from "@/components/ui/card";
import { Progress } from "@/components/ui/progress";
import { Separator } from "@/components/ui/separator";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  batchInstallToolchains,
  batchUninstallToolchains,
  detectToolchain,
  getConfig,
  installToolchain,
  listenToolchainChanged,
  setNodeVersion,
  uninstallToolchain,
  type BatchResult,
  type ToolchainItem,
} from "@/lib/tauri";
import { listenProgress, PHASE_LABELS, type InstallProgress } from "@/lib/install";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { toast } from "sonner";
import { Wrench, RefreshCw, PackageCheck, Trash2, Download } from "lucide-react";

const STATE_META: Record<string, { label: string; variant: "default" | "secondary" | "destructive" | "outline" }> = {
  present: { label: "已就绪", variant: "default" },
  missing: { label: "缺失", variant: "destructive" },
  mismatch: { label: "版本不符", variant: "secondary" },
};

// 可卸载/可安装项元信息
const ITEM_LABEL: Record<string, string> = {
  node: "Node.js",
  npm: "npm",
  pnpm: "pnpm",
  git: "Git",
  python: "Python",
};

// Git/Python 为 UAC 异步安装/卸载（Rust 端 Start-Process 立即返回），需提示用户完成 UAC 后生效
const UAC_HINT = "安装程序已启动：请在 UAC 弹窗中确认，完成后点击“重新检测”刷新状态";

export default function ToolchainPanel() {
  const [items, setItems] = useState<ToolchainItem[]>([]);
  // 正在操作的条目（null = 无任务）
  const [busyName, setBusyName] = useState<string | null>(null);
  // 批量操作进行中
  const [batchBusy, setBatchBusy] = useState(false);
  // 安装进度（当前工具链安装任务；channel=toolchain 时显示）
  const [progress, setProgress] = useState<InstallProgress | null>(null);
  // Git/Python UAC 异步提示（安装启动后显示，直到手动刷新）
  const [uacPending, setUacPending] = useState(false);
  // 一键卸载确认弹窗
  const [confirmUninstall, setConfirmUninstall] = useState(false);
  // Node 安装版本（BUG：装不上 0.3.0-alpha.1 —— dsh 的 engines.node 每版会变）
  const [nodeVersion, setNodeVersionState] = useState("");
  const [savedNodeVersion, setSavedNodeVersion] = useState("");
  const [savingNodeVersion, setSavingNodeVersion] = useState(false);

  const refresh = useCallback(async () => {
    try {
      setItems(await detectToolchain());
    } catch (e) {
      console.error("检测工具链失败", e);
      toast.error(`检测工具链失败: ${e}`);
    }
    try {
      const cfg = await getConfig();
      setNodeVersionState(cfg.nodeVersion ?? "");
      setSavedNodeVersion(cfg.nodeVersion ?? "");
    } catch (e) {
      console.error("读取 Node 版本配置失败", e);
    }
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  // 订阅工具链变更事件（Rust 在 install_toolchain 成功后广播 → 自动刷新条目状态）
  // 统一走 useTauriEvent（ADR-0009 D7）
  useRefreshOnEvent(listenToolchainChanged, () => refresh(), [refresh]);

  // 订阅安装进度事件（仅处理 channel=toolchain，避免污染其他面板的进度显示）
  // 统一走 useTauriEvent（ADR-0009 D7）
  useTauriEvent(
    listenProgress,
    (p) => {
      if (p.channel === "toolchain") {
        setProgress(p);
        // 安装完成阶段自动结束 busy 态
        if (p.phase === "done") setBusyName(null);
      }
    },
    [],
  );

  // 汇总批量结果 toast（成功/失败分开提示）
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

  // UAC 提示语义细分（ADR-0009 D9）：
  // - **仅 git 安装**为真异步：`install_git` 用 `Start-Process`（**无 -Wait**）→ UAC 确认后
  //   后台安装，命令立即返回，故需提示「完成后手动重新检测」。
  // - 其余全部为 `-Wait` **同步**：node/pnpm 安装、python 安装、以及 **git 卸载**
  //   （`core/toolchain.rs::uninstall_git` 为 `Start-Process ... -Wait`）→ 返回即已完成。
  //
  // 此前判据只看 `name === "git"`，导致 **git 卸载完成后仍提示「请在 UAC 弹窗中确认后
  // 重新检测」**（自相矛盾的误导）。现按**操作类型**区分。
  function handleSyncDone(operation: "install" | "uninstall", name: string, msg: string) {
    setBusyName(null);
    const asyncUac = operation === "install" && name === "git";
    if (asyncUac) {
      setUacPending(true);
      toast.success(msg, { description: UAC_HINT });
    } else {
      toast.success(msg);
    }
  }

  // 单项安装
  async function handleInstall(name: string) {
    setBusyName(name);
    setUacPending(false);
    setProgress({ channel: "toolchain", phase: "prepare", percent: 0, message: "准备中…" });
    try {
      const msg = await installToolchain(name);
      handleSyncDone("install", name, msg);
      // 同步安装完成（node/pnpm/python）→ 变更事件触发 refresh；这里兜底一次
      refresh();
    } catch (e) {
      setProgress(null);
      toast.error(`安装失败: ${e}`);
      setBusyName(null);
    } finally {
      // 进度条清理：python 同步安装走 done 事件（100%）；这里统一清残留
      setProgress(null);
    }
  }

  // 单项卸载（Node/Git/Python 均为 Rust 端 -Wait 同步完成 → 不再误标 UAC 待确认）
  async function handleUninstall(name: string) {
    setBusyName(name);
    setUacPending(false);
    try {
      const msg = await uninstallToolchain(name);
      handleSyncDone("uninstall", name, msg);
      refresh();
    } catch (e) {
      toast.error(`卸载失败: ${e}`);
      setBusyName(null);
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
      // git 安装为 UAC 异步（无 -Wait）：提示用户完成 UAC 后生效
      if (results.some((r) => r.name === "git" && r.ok)) {
        setUacPending(true);
        toast.success("Git 安装程序已启动", { description: UAC_HINT });
      }
      refresh();
    } catch (e) {
      toast.error(`批量安装失败: ${e}`);
    } finally {
      setBatchBusy(false);
      setProgress(null);
      setBusyName(null);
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
    }
  }

  /** 保存 Node 安装版本（空 = 内置默认）。下一次"一键安装/重新安装 Node"生效。 */
  async function saveNodeVersionConfig() {
    setSavingNodeVersion(true);
    try {
      await setNodeVersion(nodeVersion.trim().replace(/^v/, ""));
      setSavedNodeVersion(nodeVersion.trim().replace(/^v/, ""));
      toast.success(
        nodeVersion.trim()
          ? `Node 安装版本已设为 v${nodeVersion.trim().replace(/^v/, "")}`
          : "Node 安装版本已恢复内置默认",
      );
    } catch (e) {
      toast.error("保存 Node 版本失败", { description: String(e) });
    } finally {
      setSavingNodeVersion(false);
    }
  }

  return (
    <div className="flex flex-col">
      {/* 标题块：窄宽度下批量操作按钮组换行到标题下方 */}
      <div className="flex flex-col gap-1">
        <CardTitle className="flex flex-wrap items-center gap-2">
          <Wrench className="size-4" />
          工具链
          <Button
            variant="ghost"
            size="icon-sm"
            onClick={refresh}
            title="重新检测"
            aria-label="重新检测工具链"
          >
            <RefreshCw />
          </Button>
          {/* 批量操作 */}
          <div className="ml-auto flex flex-wrap gap-1.5">
            <Button
              variant="outline"
              size="xs"
              disabled={batchBusy || busyName !== null}
              onClick={handleBatchInstall}
              title="一键安装全部缺失工具链（Node→pnpm→Git→Python）"
            >
              <PackageCheck className="size-3.5" /> 一键安装缺失
            </Button>
            <Button
              variant="destructive"
              size="xs"
              disabled={batchBusy || busyName !== null}
              onClick={() => setConfirmUninstall(true)}
              title="卸载全部工具链（Node/Git/Python；npm/pnpm 随 Node 目录移除）"
            >
              <Trash2 className="size-3.5" /> 一键卸载
            </Button>
          </div>
        </CardTitle>
        <CardDescription>dsh 运行依赖 · 安装/卸载/批量管理</CardDescription>
      </div>
      <Separator className="my-3" />
      <div className="space-y-2">
        {/* Node 安装版本：dsh 的 engines.node 每版可能变（0.3.0-alpha.1 要 ^24.22.3 || ≥26.13.1），
            写死会让"一键装 Node"装出一个够不着的版本，故做成可配项。 */}
        <div className="flex flex-wrap items-center gap-1.5 rounded-md border border-border/60 bg-muted/30 p-2">
          <Label htmlFor="node-version" className="shrink-0 text-xs">
            Node 版本
          </Label>
          <Input
            id="node-version"
            value={nodeVersion}
            onChange={(e) => setNodeVersionState(e.target.value)}
            placeholder="24.22.3（留空 = 内置默认）"
            className="h-7 min-w-[8rem] flex-1 text-xs"
          />
          {["22.19.0", "24.22.3"].map((preset) => (
            <Button
              key={preset}
              variant="ghost"
              size="xs"
              className="shrink-0"
              onClick={() => setNodeVersionState(preset)}
              title={`填入 ${preset}`}
            >
              {preset}
            </Button>
          ))}
          <Button
            variant="secondary"
            size="xs"
            className="shrink-0"
            disabled={savingNodeVersion || nodeVersion === savedNodeVersion}
            onClick={saveNodeVersionConfig}
          >
            {savingNodeVersion ? "保存中…" : "保存版本"}
          </Button>
        </div>
        <p className="px-1 text-[11px] leading-relaxed text-muted-foreground">
          装 dsh 时报「Node 版本不够」就改这里：填 24.22.3 → 保存 → 重新安装 Node → 再装 dsh。
        </p>
        {/* 安装进度条（channel=toolchain 时显示） */}
        {progress && (
          <div className="rounded-md border border-border/60 bg-muted/30 p-2">
            <div className="mb-1 flex items-center justify-between text-xs">
              <span className="font-medium">{PHASE_LABELS[progress.phase] ?? progress.phase}</span>
              <span className="tabular-nums text-muted-foreground">{progress.percent}%</span>
            </div>
            <Progress value={progress.percent} />
            <p className="mt-1 truncate text-xs text-muted-foreground">{progress.message}</p>
          </div>
        )}
        {/* Git/Python UAC 异步提示 */}
        {uacPending && (
          <p className="rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-1.5 text-xs text-amber-600">
            {UAC_HINT}
          </p>
        )}
        {items.map((item, i) => (
          <div key={item.name}>
            {i > 0 && <Separator className="mb-2" />}
            {/* 行：窄宽度下版本信息与操作按钮自动换行，不挤压 */}
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1.5 py-0.5">
              <span className="flex min-w-0 items-center gap-1.5 font-medium">
                <span className="truncate">{ITEM_LABEL[item.name] ?? item.name}</span>
                <Badge variant={STATE_META[item.state]?.variant ?? "outline"}>
                  {STATE_META[item.state]?.label ?? item.state}
                </Badge>
              </span>
              <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                {item.installedVersion
                  ? `已安装 ${item.installedVersion}`
                  : "未安装"}
                <span className="ml-1.5">要求: {item.required}</span>
                {/* Node 归属：外部安装的那份启动器删不掉、也换不了版本（BUG：无法卸载/升级） */}
                {item.name === "node" && item.path && (
                  <span className="ml-1.5" title={item.path}>
                    · {item.managed ? "启动器安装" : "外部安装"}
                  </span>
                )}
              </span>
              {/* 已安装/版本不符 → 卸载按钮（npm/pnpm 不单独卸载，随 Node 目录删除） */}
              {(item.state === "present" || item.state === "mismatch") &&
                (item.name === "node" || item.name === "git" || item.name === "python") && (
                  <Button
                    variant="outline"
                    size="xs"
                    className="shrink-0"
                    disabled={busyName !== null || batchBusy}
                    onClick={() => handleUninstall(item.name)}
                    title={
                      item.name === "node" && !item.managed
                        ? "这是外部安装的 Node，启动器删不掉；点击会告诉你正确做法"
                        : `卸载 ${ITEM_LABEL[item.name] ?? item.name}`
                    }
                  >
                    <Trash2 className="size-3" />
                    {busyName === item.name ? "卸载中…" : "卸载"}
                  </Button>
                )}
              {/* 未就绪 / 版本不符 / Node 已就绪 → 安装（重装=升级）按钮 */}
              {(item.state !== "present" || item.name === "node") && item.name !== "npm" && (
                <Button
                  variant="secondary"
                  size="xs"
                  className="shrink-0"
                  disabled={busyName !== null || batchBusy}
                  onClick={() => handleInstall(item.name)}
                  title={
                    item.name === "node" && item.state === "present"
                      ? "按上面的「Node 版本」重装一份内置 Node（启动器优先使用它，不动系统里的那份）"
                      : undefined
                  }
                >
                  <Download className="size-3" />
                  {busyName === item.name
                    ? "安装中…"
                    : item.name === "node" && item.state === "present"
                      ? "重装/升级"
                      : "一键安装"}
                </Button>
              )}
              {/* npm 特殊提示：不可独立安装（随 Node） */}
              {item.state !== "present" && item.name === "npm" && (
                <span className="shrink-0 text-[11px] text-muted-foreground">
                  随 Node 提供
                </span>
              )}
            </div>
          </div>
        ))}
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
