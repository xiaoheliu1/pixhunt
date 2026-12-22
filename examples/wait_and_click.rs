//! "眼睛 + 手"集成示范:pixhunt 只负责**看**(截图+找图),键鼠点击交给生态库
//! [`enigo`](https://crates.io/crates/enigo)。本示例等一个按钮出现,然后点它中心。
//!
//! 仅 Windows 演示(点击的是屏幕绝对坐标);其他平台本示例只打印说明。
//!
//! ⚠️ **DPI 缩放**:pixhunt 返回的是**物理像素**坐标。Windows 显示缩放为
//! 125%/150% 时,若进程未声明 DPI 感知,系统会对坐标做虚拟化,直接拿物理坐标
//! 点击可能点偏。本示例假设 100% 缩放;缩放场景请在程序清单里声明
//! Per-Monitor DPI Aware(或自行按缩放因子换算坐标)后再点。
//!
//! ```text
//! cargo run --release --features capture-gdi --example wait_and_click -- path/to/button.png
//! ```

/// 从模板尺寸推算点击点:匹配坐标是模板左上角,加半个模板即中心。
#[cfg(all(windows, feature = "capture-gdi"))]
fn main() -> pixhunt::Result<()> {
    use enigo::{Button, Coordinate, Direction, Enigo, Mouse, Settings};
    use pixhunt::{CaptureKind, Finder, MatchKind, Template};
    use std::time::Duration;

    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "button.png".to_string());
    let tpl = Template::load(&path)?;

    // 1) 眼睛:GDI 后端轮询等目标出现,10 秒超时(找全屏坐标,便于屏幕点击)。
    let mut finder = Finder::builder()
        .capture(CaptureKind::Gdi)
        .matcher(MatchKind::Rgb { tolerance: 25 })
        .build()?;
    let Some(m) = finder.find_until(&tpl, Duration::from_secs(10), Duration::from_millis(80))?
    else {
        println!("超时未找到 {path}");
        return Ok(());
    };

    // 2) 手:enigo 移动 + 左键点击模板中心。pixhunt 与键鼠解耦,坐标即接口。
    //    键鼠库自己的错误用 `capture_from` 挂在 source 上,别只留一句字符串。
    //    ⚠️ 显示缩放非 100% 时物理坐标直接点击可能点偏,见文件头部的 DPI 说明。
    let (cx, cy) = m.center(&tpl);
    println!("命中 @ ({}, {}),点击中心 ({cx}, {cy})", m.x, m.y);
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| pixhunt::Error::capture_from("enigo init failed", e))?;
    enigo
        .move_mouse(cx, cy, Coordinate::Abs)
        .map_err(|e| pixhunt::Error::capture_from("move_mouse failed", e))?;
    enigo
        .button(Button::Left, Direction::Click)
        .map_err(|e| pixhunt::Error::capture_from("click failed", e))?;
    Ok(())
}

#[cfg(not(all(windows, feature = "capture-gdi")))]
fn main() {
    println!(
        "此演示需要 Windows + --features capture-gdi。\n\
         跨平台做法相同:Finder::find_until 拿到坐标后,交给 enigo/rdev 等键鼠库点击。"
    );
}
