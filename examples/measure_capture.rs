//! 截图后端耗时测量(公开 API,无侵入):回答"端到端大头是不是截图"以及
//! "DXGI 静态帧跳过到底省多少"。脏矩形优化是否值得,看这里的数字再决定。
//!
//! 运行(需 Windows + 桌面会话):
//!   cargo run --release --features capture-dxgi,capture-gdi --example measure_capture

// 只有 Windows 且至少开启一个被测后端时 measure 才会被调用;一并门控函数与 import,
// 避免默认 feature / 非 Windows 下 clippy --all-targets -D warnings 报 dead_code。
#[cfg(all(windows, any(feature = "capture-dxgi", feature = "capture-gdi")))]
use pixhunt::{CaptureKind, Finder, Template};
#[cfg(all(windows, any(feature = "capture-dxgi", feature = "capture-gdi")))]
use std::time::Instant;

#[cfg(all(windows, any(feature = "capture-dxgi", feature = "capture-gdi")))]
fn measure(kind: CaptureKind, name: &str) {
    let tpl = Template::from_rgb(vec![0u8; 8 * 8 * 3], 8, 8);
    let mut finder = match Finder::builder().capture(kind).build() {
        Ok(f) => f,
        Err(e) => {
            println!("{name}: 不可用({e}) —— 跳过");
            return;
        }
    };

    // 预热:让后端完成首帧/复制对象建立,排除冷启动。
    let _ = finder.find_on_screen(&tpl);

    const N: usize = 60;
    let mut find_us = 0u128;
    let t0 = Instant::now();
    for _ in 0..N {
        let t = Instant::now();
        let _ = finder.find_on_screen(&tpl); // 8x8 全零模板,匹配极快,耗时≈截图
        find_us += t.elapsed().as_micros();
    }
    let wall = t0.elapsed();
    println!(
        "{name:>6}: find_on_screen 平均 {:>6}us, {N} 次墙钟 {:>8?} (~{:.1} fps)",
        find_us / N as u128,
        wall,
        N as f64 / wall.as_secs_f64()
    );
}

fn main() {
    #[cfg(windows)]
    {
        // 注意:这些变体由 feature 门控,未开启时上面 measure 调用会被 cfg 掉。
        #[cfg(feature = "capture-dxgi")]
        measure(CaptureKind::Dxgi, "DXGI");
        #[cfg(feature = "capture-gdi")]
        measure(CaptureKind::Gdi, "GDI");
    }
    #[cfg(not(windows))]
    println!("截图后端测量示例仅支持 Windows;其他平台请用 find_on_screen 自行计时。");

    println!(
        "\n判读:若 DXGI 平均耗时显著低于 GDI 且静态桌面下更低,说明无新帧跳过生效;\n\
         脏矩形优化只省行拷贝一段,需在该段占比大(可临时在 grab_into 里插桩计时)时才值得做。"
    );
}
