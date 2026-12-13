// 布局回归夹具（仅 `npm run build` 后以 `?tc-fixture` 打开，用户路径不可达）。
// 用固定宽度包裹真实 ToolchainPanel + staticData，浏览器内即可度量三档几何，无需 Tauri 后端。
import ToolchainPanel, { type ToolchainStaticData } from "@/components/ToolchainPanel";
import type { ToolchainItem } from "@/lib/tauri";

const ITEMS: ToolchainItem[] = [
  {
    name: "node",
    installedVersion: "v22.19.0",
    required: "22.19+",
    state: "present",
    managed: true,
    path: "C:\\Users\\<user>\\AppData\\Local\\dsh-launcher\\toolchain\\node\\node.exe",
  },
  {
    name: "git",
    installedVersion: "git version 2.47.1.windows.1",
    required: "2.26+",
    state: "present",
    managed: false,
    path: "C:\\Program Files\\Git\\cmd\\git.exe",
  },
  {
    name: "pnpm",
    installedVersion: null,
    required: "任意",
    state: "missing",
    managed: false,
    path: "",
  },
  // 故意缺 Python：验证缺项时渲染同列同高的骨架行
];

const STATIC: ToolchainStaticData = {
  items: ITEMS,
  latest: [
    { name: "node", version: "22.20.0", source: "live" },
    { name: "git", version: "2.48.1", source: "live" },
    { name: "python", version: "3.13.10", source: "live" },
  ],
  uacPending: true,
};

// 覆盖宽/中/窄档与临界值（640 归宽档、480 归中档）。
const WIDTHS = [700, 640, 560, 480, 300, 256];

export default function LayoutFixture() {
  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        gap: 24,
        padding: 12,
        background: "var(--background)",
        color: "var(--foreground)",
      }}
    >
      {WIDTHS.map((width) => (
        <div
          key={width}
          data-tc-fixture={String(width)}
          style={{ width, outline: "1px solid var(--border)" }}
        >
          <ToolchainPanel staticData={STATIC} />
        </div>
      ))}
    </div>
  );
}