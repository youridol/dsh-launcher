// 测试：托盘图标能被 tauri Image::from_bytes 解析（运行时托盘图标可加载）
// 托盘专用图标为 icons/tray.png（由 scripts/generate-tray-icon.py 从 ico.png 生成）
#[test]
fn test_tray_icon_png_valid() {
    // 与 core/tray.rs 相同的嵌入路径
    let bytes = include_bytes!("../icons/tray.png");
    assert!(!bytes.is_empty(), "图标字节为空");
    // PNG 魔数校验
    assert_eq!(&bytes[0..8], &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A], "不是合法 PNG");
    // 尺寸：IHDR 宽高
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    assert_eq!(w, 32, "宽度应为 32");
    assert_eq!(h, 32, "高度应为 32");
    println!("✅ 托盘图标 PNG 有效: {w}x{h}");
}

#[test]
fn test_tray_icon_parsable_by_tauri_image() {
    // 用 tauri 的 Image::from_bytes 验证运行时解析（image-png feature 已启用）
    let bytes = include_bytes!("../icons/tray.png");
    let img = tauri::image::Image::from_bytes(bytes);
    assert!(img.is_ok(), "tauri Image 解析失败: {:?}", img.err());
    let img = img.unwrap();
    assert_eq!(img.width(), 32);
    assert_eq!(img.height(), 32);
    println!("✅ tauri Image 解析成功: {}x{}", img.width(), img.height());
}

// 反向哨兵：托盘图标放大靠"图形占满画布"。若有人把生成脚本改回整幅等比缩放
// （方块只占 ~78%），本断言失败，防止托盘图标又变小。
#[test]
fn test_tray_icon_fills_canvas() {
    let bytes = include_bytes!("../icons/tray.png");
    let img = tauri::image::Image::from_bytes(bytes).expect("解析失败");
    let (w, h) = (img.width(), img.height());
    let rgba = img.rgba();
    let mut min_x = w;
    let mut max_x = 0u32;
    for y in 0..h {
        for x in 0..w {
            let a = rgba[((y * w + x) * 4 + 3) as usize];
            if a > 16 {
                if x < min_x {
                    min_x = x;
                }
                if x > max_x {
                    max_x = x;
                }
            }
        }
    }
    let span = max_x - min_x + 1;
    assert!(
        span * 100 >= w * 90,
        "图形横向占比应 ≥90%（当前 {span}/{w}），否则托盘图标偏小"
    );
    println!("✅ 托盘图形占画布 {span}/{w} px");
}
