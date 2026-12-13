# 工具链面板布局几何回归（仅开发验证用）
#
# 目的：把 `spec.md` §7-17~28 的呈现层几何阈值变成可重复的自动断言——
#   列对齐、列宽稳定、右缘锚定、单一左基准、间距阶梯、无溢出/重叠、字号三档、徽标规格、焦点环。
#
# 依赖：先 `npm run build`（产物含 `?tc-fixture` 夹具入口），再 `python scripts/verify-toolchain-layout.py`。
# 脚本自起随机端口静态服务加载 `dist/`，不依赖 Tauri 后端与手工起服务。
#
# 用法：python scripts/verify-toolchain-layout.py
# 依赖：playwright（python）——与 verify-layout.py / verify-csp.py 同一依赖。
import http.server
import pathlib
import socketserver
import threading

ROOT = pathlib.Path(__file__).resolve().parent.parent
DIST = ROOT / "dist"
EXPECTED_WIDTHS = [700, 640, 560, 480, 300, 256]
ALLOWED_FONT_SIZES = {11.0, 12.0, 14.0}


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(DIST), **kwargs)

    def log_message(self, *args):
        pass


# 一次性把所有几何度量取回 Python（避免逐元素往返）。
# 以 data-tc-* 稳定测试钩子定位，不依赖类名细节。
MEASURE_JS = r"""
() => {
  const rect = (el) => {
    const r = el.getBoundingClientRect();
    return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height };
  };
  const fixtures = Array.from(document.querySelectorAll('[data-tc-fixture]'));
  return fixtures.map((fx) => {
    const width = Number(fx.dataset.tcFixture);
    const panel = fx.querySelector('.tc-panel');
    const rowEls = Array.from(panel.querySelectorAll('.tc-row'));
    const rows = rowEls.map((row) => {
      const slots = {};
      row.querySelectorAll('[data-tc-slot]').forEach((el) => {
        slots[el.dataset.tcSlot] = rect(el);
      });
      const badge = row.querySelector('.tc-state-badge');
      return {
        rect: rect(row),
        slots,
        slotCount: row.querySelectorAll('[data-tc-slot]').length,
        badge: badge ? rect(badge) : null,
      };
    });

    const blockOf = (sel) => {
      const el = panel.querySelector(sel);
      return el ? rect(el) : null;
    };
    const blocks = {
      head: blockOf('.tc-head-bar'),
      rows: blockOf('.tc-rows'),
      deps: blockOf('.tc-deps'),
      hint: blockOf('.tc-hint'),
    };

    const brand = rect(panel.querySelector('.tc-brand'));
    const firstRowTitle = rect(rowEls[0].querySelector('.tc-title-text'));
    const depsTitleEl = panel.querySelector('.tc-deps .tc-title-text');
    const depsTitle = depsTitleEl ? rect(depsTitleEl) : null;
    const hintEl = panel.querySelector('.tc-hint');
    const hintTextLeft = hintEl ? rect(hintEl).left + parseFloat(getComputedStyle(hintEl).paddingLeft) : null;
    const batch = rect(panel.querySelector('.tc-batch'));
    const depsBtn = panel.querySelector('.tc-deps-actions button');
    const depsBtnRect = depsBtn ? rect(depsBtn) : null;

    const panelRect = rect(panel);
    const scroll = { scrollWidth: panel.scrollWidth, clientWidth: panel.clientWidth };
    const rowGap = parseFloat(getComputedStyle(rowEls[0]).columnGap);

    // 只统计「直接承载文本节点」的元素，避免父容器继承 16px 被误计
    const fontSizes = [];
    panel.querySelectorAll('*').forEach((el) => {
      if (el.tagName === 'SCRIPT' || el.tagName === 'STYLE') return;
      const hasText = Array.from(el.childNodes).some(
        (n) => n.nodeType === 3 && n.textContent.trim().length > 0,
      );
      if (hasText) fontSizes.push(parseFloat(getComputedStyle(el).fontSize));
    });

    // 交互元素：无重叠 + 按钮不裁切
    const interactive = Array.from(panel.querySelectorAll('button, input'))
      .map(rect)
      .filter((r) => r.width > 0 && r.height > 0);
    let overlaps = 0;
    for (let i = 0; i < interactive.length; i++) {
      for (let j = i + 1; j < interactive.length; j++) {
        const a = interactive[i];
        const b = interactive[j];
        const ix = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const iy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (ix > 0.5 && iy > 0.5) overlaps += 1;
      }
    }
    const clipped = Array.from(panel.querySelectorAll('button, input')).filter(
      (el) => el.scrollWidth > el.clientWidth + 1,
    ).length;

    return {
      width,
      rows,
      blocks,
      brand,
      firstRowTitle,
      depsTitle,
      hintTextLeft,
      batch,
      depsBtnRect,
      panelRect,
      scroll,
      rowGap,
      fontSizes,
      overlaps,
      clipped,
    };
  });
}
"""


def main() -> int:
    if not DIST.is_dir():
        raise SystemExit("✗ 缺少 dist/ —— 请先 npm run build")

    failures = {i: [] for i in range(1, 16)}

    def chk(idx: int, ok: bool, msg: str) -> None:
        if not ok:
            failures[idx].append(msg)

    with socketserver.TCPServer(("127.0.0.1", 0), Handler) as httpd:
        port = httpd.server_address[1]
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{port}"

        from playwright.sync_api import sync_playwright

        with sync_playwright() as p:
            browser = p.chromium.launch()
            page = browser.new_page(viewport={"width": 900, "height": 5200})
            page.goto(f"{base}/?tc-fixture", wait_until="networkidle")
            page.wait_for_timeout(500)
            data = page.evaluate(MEASURE_JS)

            # 第 15 组：键盘 Tab 后焦点环可见（非 none）
            page.keyboard.press("Tab")
            focus_shadow = page.evaluate(
                "() => { const el = document.activeElement; return el ? getComputedStyle(el).boxShadow : 'none'; }"
            )
            browser.close()
        httpd.shutdown()

    if len(data) != len(EXPECTED_WIDTHS):
        print(f"FAIL  夹具数量 {len(data)} ≠ 期望 {len(EXPECTED_WIDTHS)}")
        return 1

    slot_names = ["title", "latest", "installed", "target", "uninstall", "action"]

    for m in data:
        w = m["width"]
        rows = m["rows"]
        tag = f"[{w}px]"

        # 1 同名列跨行对齐
        if len(rows) != 3:
            chk(1, False, f"{tag} 行数 {len(rows)} ≠ 3")
        for slot in slot_names:
            if any(slot not in r["slots"] for r in rows):
                chk(1, False, f"{tag} 缺槽 {slot}")
                continue
            lefts = [r["slots"][slot]["left"] for r in rows]
            if max(lefts) - min(lefts) > 2:
                chk(1, False, f"{tag} {slot} 左边界差 {max(lefts) - min(lefts):.1f}px")

        # 2 列宽不随内容变化
        for slot in slot_names:
            if any(slot not in r["slots"] for r in rows):
                continue
            widths = [r["slots"][slot]["width"] for r in rows]
            if max(widths) - min(widths) > 1:
                chk(2, False, f"{tag} {slot} 列宽差 {max(widths) - min(widths):.1f}px")

        # 3 主操作右缘锚定（按钮/槽右缘 = 行右缘）
        for r in rows:
            action = r["slots"].get("action")
            if action and abs(action["right"] - r["rect"]["right"]) > 2:
                chk(3, False, f"{tag} 主操作右缘差 {abs(action['right'] - r['rect']['right']):.1f}px")

        # 4 缺卸载按钮（骨架行）主操作右缘一致
        rights = [r["slots"]["action"]["right"] for r in rows if "action" in r["slots"]]
        if rights and max(rights) - min(rights) > 2:
            chk(4, False, f"{tag} 主操作右缘极差 {max(rights) - min(rights):.1f}px")

        # 5 单一左基准
        lefts = [m["brand"]["left"], m["firstRowTitle"]["left"]]
        if m["depsTitle"] is not None:
            lefts.append(m["depsTitle"]["left"])
        if m["hintTextLeft"] is not None:
            lefts.append(m["hintTextLeft"])
        if max(lefts) - min(lefts) > 1:
            chk(5, False, f"{tag} 左基准差 {max(lefts) - min(lefts):.1f}px")
        if abs(min(lefts) - (m["panelRect"]["left"] + 8)) > 1:
            chk(5, False, f"{tag} 左基准未落在面板 +8px（{min(lefts) - m['panelRect']['left']:.1f}px）")

        # 6 右缘一致
        rights = [m["batch"]["right"], rows[0]["slots"]["action"]["right"]]
        if m["depsBtnRect"] is not None:
            rights.append(m["depsBtnRect"]["right"])
        if max(rights) - min(rights) > 2:
            chk(6, False, f"{tag} 右缘极差 {max(rights) - min(rights):.1f}px")
        if abs(max(rights) - (m["panelRect"]["right"] - 8)) > 2:
            chk(6, False, f"{tag} 右缘未落在面板 -8px（{max(rights) - m['panelRect']['right']:.1f}px）")

        # 7 行高一致
        heights = [r["rect"]["height"] for r in rows]
        if max(heights) - min(heights) > 2:
            chk(7, False, f"{tag} 行高极差 {max(heights) - min(heights):.1f}px {heights}")

        # 8 区块间距（12px 阶梯）
        order = [m["blocks"][k] for k in ("head", "rows", "deps", "hint") if m["blocks"][k]]
        gaps = [order[i + 1]["top"] - order[i]["bottom"] for i in range(len(order) - 1)]
        if len(gaps) != 3:
            chk(8, False, f"{tag} 区块数 {len(order)} ≠ 4")
        for g in gaps:
            if abs(g - 12) > 2:
                chk(8, False, f"{tag} 区块间距 {g:.1f}px ≠ 12")
        if gaps and max(gaps) - min(gaps) > 2:
            chk(8, False, f"{tag} 区块间距极差 {max(gaps) - min(gaps):.1f}px")

        # 9 行内间距 < 区块间距
        if not (m["rowGap"] < 12):
            chk(9, False, f"{tag} 行内间距 {m['rowGap']} ≥ 区块 12")

        # 10 无横向滚动
        if m["scroll"]["scrollWidth"] > m["scroll"]["clientWidth"] + 1:
            chk(10, False, f"{tag} 横向溢出 {m['scroll']}")

        # 11 无重叠
        if m["overlaps"] != 0:
            chk(11, False, f"{tag} 交互元素重叠 {m['overlaps']} 处")

        # 12 按钮/输入不裁切
        if m["clipped"] != 0:
            chk(12, False, f"{tag} 裁切元素 {m['clipped']} 个")

        # 13 字号三档
        bad_fonts = sorted({f for f in m["fontSizes"] if f not in ALLOWED_FONT_SIZES})
        if bad_fonts:
            chk(13, False, f"{tag} 越界字号 {bad_fonts}")

        # 14 徽标规格（三行高度/左边界一致）
        badges = [r["badge"] for r in rows if r["badge"]]
        if len(badges) != 3:
            chk(14, False, f"{tag} 状态徽标数 {len(badges)} ≠ 3")
        else:
            hs = [b["height"] for b in badges]
            ls = [b["left"] for b in badges]
            if max(hs) - min(hs) > 1:
                chk(14, False, f"{tag} 徽标高度极差 {max(hs) - min(hs):.1f}px")
            if max(ls) - min(ls) > 1:
                chk(14, False, f"{tag} 徽标左边界极差 {max(ls) - min(ls):.1f}px")

    # 15 焦点环
    chk(15, focus_shadow not in ("none", ""), f"焦点 box-shadow = {focus_shadow}")

    names = {
        1: "同名列跨行对齐（≤2px）",
        2: "列宽不随内容变化（≤1px）",
        3: "主操作右缘锚定（≤2px）",
        4: "缺卸载按钮右缘一致（≤2px）",
        5: "单一左基准（≤1px）",
        6: "右缘一致（≤2px）",
        7: "三行等高（≤2px）",
        8: "区块间距 12px（≤2px）",
        9: "行内间距 < 区块间距",
        10: "无横向滚动",
        11: "交互元素无重叠",
        12: "按钮/输入不裁切",
        13: "字号仅 14/12/11",
        14: "状态徽标规格一致",
        15: "焦点环可见",
    }
    bad = []
    for i in range(1, 16):
        ok = not failures[i]
        detail = "" if ok else "；".join(failures[i][:3])
        print(("PASS" if ok else "FAIL") + f"  {i:2d}. {names[i]}" + (f"  -> {detail}" if detail else ""))
        if not ok:
            bad.append(i)

    print(f"\n===== {15 - len(bad)}/15 通过 =====")
    if bad:
        print("失败组：" + "、".join(str(i) for i in bad))
    return 1 if bad else 0


if __name__ == "__main__":
    raise SystemExit(main())