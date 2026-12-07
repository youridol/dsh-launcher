#!/usr/bin/env python3
"""生成托盘专用图标 src-tauri/icons/tray.png。

托盘图标的可视尺寸由 Windows 系统指标固定（SM_CXSMICON 槽位），程序改不了槽位大小，
能改的只有"图形在画布里的占比"。原 32x32.png 是整张 512 母版等比缩放，圆角方块只占
画布约 78%，四周留白多，托盘上看着偏小。本脚本从 512 高清母版 ico.png 裁出方块本体
（剔除外侧淡阴影），缩到 30px 并留 1px 边距，方块占比从 78% 提到 94%，视觉放大约两号；
重采样用 LANCZOS，边缘抗锯齿来自母版，保证小尺寸仍清晰。

只生成托盘用的 tray.png，不改 bundle 引用的 32x32.png / 128x128.png / icon.png / icon.ico，
应用图标构图保持不变。
"""
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "src-tauri" / "icons"
SRC = ICONS / "ico.png"
DST = ICONS / "tray.png"

SIZE = 32          # 托盘目标尺寸：Win11 200% DPI 的图标槽位即 32px 物理像素
CONTENT_ALPHA = 200  # 方块本体 alpha 阈值，排除外侧淡阴影（阴影 alpha 低）
PADDING_PX = 1     # 画布内边距，32px 下留 1px，方块 30px


def main() -> None:
    img = Image.open(SRC).convert("RGBA")
    mask = img.getchannel("A").point(lambda a: 255 if a >= CONTENT_ALPHA else 0)
    bbox = mask.getbbox()
    if not bbox:
        raise SystemExit("ico.png 找不到不透明内容")

    # 取正方形裁剪，保证缩小后不变形
    x0, y0, x1, y1 = bbox
    side = max(x1 - x0, y1 - y0)
    cx, cy = (x0 + x1) // 2, (y0 + y1) // 2
    half = side // 2
    crop = img.crop((cx - half, cy - half, cx - half + side, cy - half + side))

    inner = SIZE - PADDING_PX * 2
    body = crop.resize((inner, inner), Image.LANCZOS)

    canvas = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    canvas.paste(body, (PADDING_PX, PADDING_PX), body)
    canvas.save(DST, optimize=True)

    print(f"生成 {DST.relative_to(ROOT)} {SIZE}x{SIZE}（内容 {inner}px，源裁 {side}px）")


if __name__ == "__main__":
    main()
