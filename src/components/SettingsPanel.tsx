// 设置面板：镜像源配置 + 滑动开关 + 版本管理入口
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import {
  clearGithubToken,
  getConfig,
  getInstalledVersion,
  setGithubToken,
  setMirrors,
  setSwitches,
} from "@/lib/tauri";
import { toast } from "sonner";

// 常用镜像下拉预设
const PRESETS = {
  npm: [
    { label: "官方源", value: "" },
    { label: "npmmirror（淘宝）", value: "https://registry.npmmirror.com" },
    { label: "华为云", value: "https://repo.huaweicloud.com/repository/npm/" },
  ],
  github: [
    { label: "官方", value: "" },
    { label: "ghproxy 加速", value: "https://ghproxy.com" },
  ],
  node: [
    { label: "官方 nodejs.org", value: "" },
    { label: "npmmirror 镜像", value: "https://npmmirror.com/mirrors/node" },
  ],
};

export default function SettingsPanel() {
  const [installedVersion, setInstalledVersion] = useState<string | null>(null);

  // 表单状态
  const [npmRegistry, setNpmRegistry] = useState("");
  const [githubMirror, setGithubMirror] = useState("");
  const [nodeMirror, setNodeMirror] = useState("");
  // GitHub Token（防限流）
  // v0.4.13（审计修复 2.4）：Rust 不再回传明文 token，只回传是否已设置
  const [githubToken, setGithubTokenState] = useState("");
  const [tokenSet, setTokenSet] = useState(false);
  // Token 形态是否合法（false + tokenSet=true = 配置里躺着一条不能用的脏值）
  const [tokenValid, setTokenValid] = useState(true);
  // 清空 Token 的两步确认（不弹嵌套对话框：本面板本身就在对话框里）
  const [confirmClear, setConfirmClear] = useState(false);
  const confirmClearTimer = useRef<number | null>(null);

  // 滑动开关
  const [switches, setSwitchesState] = useState({
    closeExits: false,
    minimizeToTray: true,
    keepDshOnExit: false,
    keepDshHomeOnUninstall: true,
    autoStartDsh: false,
    autoOpenBrowser: true,
    autoSyncPlugins: true,
  });
  // 最新开关快照（供异步提交与失败回滚使用，避免陈旧闭包）
  const switchesRef = useRef(switches);
  switchesRef.current = switches;

  const refresh = useCallback(async () => {
    try {
      const c = await getConfig();
      setNpmRegistry(c.npmRegistry);
      setGithubMirror(c.githubMirror);
      setNodeMirror(c.nodeMirror);
      setTokenSet(c.githubTokenSet);
      setTokenValid(c.githubTokenValid);
      // 不回显明文 token：输入框恒为空，placeholder 提示是否已设置
      setGithubTokenState("");
      setSwitchesState({
        closeExits: c.closeExits,
        minimizeToTray: c.minimizeToTray,
        keepDshOnExit: c.keepDshOnExit,
        keepDshHomeOnUninstall: c.keepDshHomeOnUninstall,
        autoStartDsh: c.autoStartDsh,
        autoOpenBrowser: c.autoOpenBrowser,
        autoSyncPlugins: c.autoSyncPlugins,
      });
    } catch (e) {
      console.error("读取配置失败", e);
    }
    try {
      setInstalledVersion(await getInstalledVersion());
    } catch {
      setInstalledVersion(null);
    }
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  async function saveMirrors() {
    try {
      await setMirrors({ npmRegistry, githubMirror, nodeMirror });
      toast.success("镜像源已保存（仅影响后续安装/更新）");
    } catch (e) {
      toast.error(`保存失败: ${e}`);
    }
  }

  async function saveToken() {
    const t = githubToken.trim();
    if (!t) {
      // 留空 = 不修改（后端同样语义）；要删请点"清空 Token"
      toast.info(
        tokenSet ? "Token 未修改（要删除请点“清空 Token”）" : "未输入 Token",
      );
      return;
    }
    try {
      await setGithubToken(t);
      setTokenSet(true);
      setTokenValid(true);
      setGithubTokenState("");
      toast.success("GitHub Token 已保存（仅存本机，不再回显）");
    } catch (e) {
      toast.error("保存失败", { description: String(e) });
    }
  }

  /** 清空 Token（BUG：无法清空 github api token）：两步确认，5 秒内不点自动取消 */
  async function clearToken() {
    if (!confirmClear) {
      setConfirmClear(true);
      if (confirmClearTimer.current !== null) {
        window.clearTimeout(confirmClearTimer.current);
      }
      confirmClearTimer.current = window.setTimeout(() => {
        setConfirmClear(false);
        confirmClearTimer.current = null;
      }, 5000);
      return;
    }
    if (confirmClearTimer.current !== null) {
      window.clearTimeout(confirmClearTimer.current);
      confirmClearTimer.current = null;
    }
    setConfirmClear(false);
    try {
      await clearGithubToken();
      setTokenSet(false);
      setTokenValid(true);
      setGithubTokenState("");
      toast.success("Token 已清空（之后 git 按匿名访问）");
      refresh();
    } catch (e) {
      toast.error("清空失败", { description: String(e) });
    }
  }

  // 卸载时清理确认定时器
  useEffect(() => {
    return () => {
      if (confirmClearTimer.current !== null) {
        window.clearTimeout(confirmClearTimer.current);
      }
    };
  }, []);

  async function toggleSwitch(key: keyof typeof switches, value: boolean) {
    // 基于最新快照构造（v0.4.13，审计修复 I11）：避免连续切换时陈旧闭包覆盖
    const next = { ...switchesRef.current, [key]: value };
    setSwitchesState(next);
    try {
      await setSwitches(next);
      toast.success("设置已保存");
    } catch (e) {
      toast.error(`保存失败: ${e}`);
      refresh();
    }
  }

  return (
    <div className="space-y-4">
      {/* v0.4.15（审计修复）：移除 embedded 分支与 CardHeader 外壳——SettingsPanel
          恒以弹出对话框（App.tsx）形态使用，非 embedded 形态无调用方（死代码）。 */}
      {installedVersion && (
        <div className="text-xs text-muted-foreground">
          已安装 dsh <span className="font-medium text-foreground">{installedVersion}</span>
        </div>
      )}

      {/* 镜像源：三行「输入 + 预设」，窄宽度下预设下拉自动换行到下一行 */}
      <div className="space-y-2">
        <h3 className="text-sm font-medium">镜像源</h3>
        <div className="grid gap-2">
          <Label htmlFor="npm" className="text-xs">npm registry</Label>
          <div className="flex flex-wrap gap-1.5">
            <Input
              id="npm"
              value={npmRegistry}
              onChange={(e) => setNpmRegistry(e.target.value)}
              placeholder="https://registry.npmjs.org"
              className="min-w-[12rem] flex-1 text-xs"
            />
            <select
              className="dsh-select w-32 shrink-0"
              onChange={(e) => setNpmRegistry(e.target.value)}
              value={PRESETS.npm.some((p) => p.value === npmRegistry) ? npmRegistry : ""}
              title="npm 镜像预设"
            >
              {PRESETS.npm.map((p) => (
                <option key={p.label} value={p.value}>
                  {p.label}
                </option>
              ))}
            </select>
          </div>

          <Label htmlFor="gh" className="text-xs">GitHub 加速</Label>
          <div className="flex flex-wrap gap-1.5">
            <Input
              id="gh"
              value={githubMirror}
              onChange={(e) => setGithubMirror(e.target.value)}
              placeholder="https://ghproxy.com"
              className="min-w-[12rem] flex-1 text-xs"
            />
            <select
              className="dsh-select w-32 shrink-0"
              onChange={(e) => setGithubMirror(e.target.value)}
              value={PRESETS.github.some((p) => p.value === githubMirror) ? githubMirror : ""}
              title="GitHub 加速预设"
            >
              {PRESETS.github.map((p) => (
                <option key={p.label} value={p.value}>
                  {p.label}
                </option>
              ))}
            </select>
          </div>

          <Label htmlFor="node" className="text-xs">Node 镜像</Label>
          <div className="flex flex-wrap gap-1.5">
            <Input
              id="node"
              value={nodeMirror}
              onChange={(e) => setNodeMirror(e.target.value)}
              placeholder="https://nodejs.org/dist"
              className="min-w-[12rem] flex-1 text-xs"
            />
            <select
              className="dsh-select w-32 shrink-0"
              onChange={(e) => setNodeMirror(e.target.value)}
              value={PRESETS.node.some((p) => p.value === nodeMirror) ? nodeMirror : ""}
              title="Node 镜像预设"
            >
              {PRESETS.node.map((p) => (
                <option key={p.label} value={p.value}>
                  {p.label}
                </option>
              ))}
            </select>
          </div>
          <Button variant="secondary" size="sm" className="mt-1 self-start" onClick={saveMirrors}>
            保存镜像源
          </Button>
        </div>
      </div>

      <Separator />

      {/* GitHub Token：防 API 限流 / git 认证增强 */}
      <div className="space-y-2">
        <h3 className="text-sm font-medium">GitHub Token</h3>
        <div className="grid gap-1.5">
          <Input
            type="password"
            value={githubToken}
            onChange={(e) => setGithubTokenState(e.target.value)}
            placeholder={
              tokenSet && tokenValid
                ? "已保存（输入新值覆盖；留空保持不变）"
                : tokenSet && !tokenValid
                  ? "已保存的值不能用了（格式非法），请清空后重设"
                : "ghp_xxx（Personal Access Token，可选）"
            }
            aria-invalid={tokenSet && !tokenValid}
            className="text-xs"
          />
          <p className="text-[11px] leading-relaxed text-muted-foreground">
            用于 git 认证增强，避免 GitHub API/克隆限流；留空为匿名访问
            {tokenSet && tokenValid && "（已保存，出于安全不回显）"}
          </p>
          {tokenSet && !tokenValid && (
            <p className="text-[11px] leading-relaxed text-destructive">
              已保存的 Token 格式非法（例如旧版本写入的脏值），它会让 GitHub
              通道整条取不到版本。请点“清空 Token”。
            </p>
          )}
          <div className="flex flex-wrap items-center gap-1.5">
            <Button variant="secondary" size="sm" onClick={saveToken}>
              保存 Token
            </Button>
            {tokenSet && (
              <Button
                variant="destructive"
                size="sm"
                onClick={clearToken}
                title="删除已保存的 Token，之后 git 按匿名访问"
              >
                {confirmClear ? "再点一次确认清空" : "清空 Token"}
              </Button>
            )}
          </div>
        </div>
      </div>

      <Separator />

      {/* 滑动开关：宽屏两列 / 窄屏单列，描述简化 */}
      <div className="space-y-2">
        <h3 className="text-sm font-medium">窗口与运行行为</h3>
        <div className="grid grid-cols-1 gap-x-6 gap-y-2 sm:grid-cols-2">
          {(
            [
              ["closeExits", "关闭直接退出"],
              ["minimizeToTray", "最小化到托盘"],
              ["keepDshOnExit", "退出驻留 dsh"],
              ["keepDshHomeOnUninstall", "卸载保留数据"],
              ["autoStartDsh", "启动时自动启动"],
              ["autoOpenBrowser", "启动时打开浏览器"],
              ["autoSyncPlugins", "自动同步上游插件"],
            ] as const
          ).map(([key, label]) => (
            <div
              key={key}
              className="flex items-center justify-between gap-2 rounded-md border border-transparent px-2 py-1.5 transition-colors hover:border-border/60 hover:bg-muted/40"
            >
              <span className="text-xs">{label}</span>
              <Switch
                size="sm"
                checked={switches[key]}
                onCheckedChange={(v) => toggleSwitch(key, v === true)}
              />
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
