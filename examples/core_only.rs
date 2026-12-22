//! 无截屏后端用法:宿主自己拿像素,喂给匹配核心。
//!
//! 运行(注意 **--no-default-features**,不拉入 xcap / 系统库):
//!   cargo run --release --no-default-features --example core_only
//!
//! 这是给**没有截屏 API 的平台**(Android / iOS / 嵌入式 / 桌面里的自定义画面源)
//! 准备的通路:像素从哪来由你决定(MediaProjection、AVFoundation、帧缓冲、解码后的
//! 一张图……),pixhunt 只负责"在像素里找模板"。本示例用一张**合成帧**代替真实
//! 画面源,好让它在任何机器上都能直接跑通、不需要外接屏幕或图片文件。
//!
//! 关键三点,换成你的真实画面源时照着改:
//!   1. 字节序:每像素 4 字节,行无填充(stride = width*4)。RGBA 用 [`Frame::rgba8`],
//!      BGRA 用 [`Frame::bgra8`];匹配器按 `Frame::format` 自动映射通道,不必先转成 RGB。
//!   2. 模板:每像素 3 字节、固定 RGB 顺序,走 [`Template::from_rgb`] / `from_rgba` /
//!      `load`(load 会从 PNG/JPEG/WebP 解码)。
//!   3. 坐标:返回的是**注入帧内的像素坐标**,不是屏幕坐标——宿主按需换算到自己的
//!      坐标系(例如 MediaProjection 的物理像素 → View 的 dp)。

use pixhunt::{Frame, Match, Matcher, Rect, RgbMatcher, Template};

/// 造一张 W×H 的 RGBA 帧:整片是背景色,在 (ox, oy) 处贴一块 w×h 的图案。
fn synth_frame(w: usize, h: usize, ox: usize, oy: usize, tpl_w: usize, tpl_h: usize) -> Frame {
    const BG: [u8; 4] = [20, 20, 20, 255];
    let mut px = vec![0u8; w * h * 4];
    for chunk in px.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&BG);
    }
    // 在目标位置贴一块亮色方块,作为模板内容(边缘刻意做出色差,便于锚点预筛)。
    for y in oy..oy + tpl_h {
        for x in ox..ox + tpl_w {
            let i = (y * w + x) * 4;
            px[i] = 240;
            px[i + 1] = 60;
            px[i + 2] = 60;
            px[i + 3] = 255;
        }
    }
    Frame::rgba8(w, h, px)
}

/// 造对应的模板:与上面贴进去的方块同内容(每像素 3 字节 RGB)。
fn synth_template(tpl_w: usize, tpl_h: usize) -> Template {
    let mut rgb = vec![0u8; tpl_w * tpl_h * 3];
    for chunk in rgb.as_chunks_mut::<3>().0 {
        chunk.copy_from_slice(&[240, 60, 60]);
    }
    Template::from_rgb(rgb, tpl_w, tpl_h)
}

fn main() {
    let (fw, fh) = (320, 200);
    let (tw, th) = (24, 16);
    let (ox, oy) = (137, 88); // 目标在帧内的位置

    let frame = synth_frame(fw, fh, ox, oy, tw, th);
    let tpl = synth_template(tw, th);
    let matcher = RgbMatcher::new(12);

    // 整帧找
    let hit: Option<Match> = matcher.find(&frame, &tpl);
    match hit {
        Some(m) => println!(
            "整帧命中: 左上角=({}, {}), 中心={:?}",
            m.x,
            m.y,
            m.center(&tpl)
        ),
        None => println!("整帧未命中"),
    }

    // 限定区域找:只搜索 (100,60)-(100+160,60+100),返回的仍是帧内绝对坐标。
    let region = Rect::new(100, 60, 160, 100);
    let hit_in = matcher.find_in(&frame, &tpl, region);
    match hit_in {
        Some(m) => println!("区域 {:?} 内命中: 左上角=({}, {})", region, m.x, m.y),
        None => println!("区域内未命中"),
    }

    // 换成你的真实画面源时,把 synth_frame 换成宿主注入的那一帧即可,
    // 例如:let frame = Frame::bgra8(capture_w, capture_h, host_pixels);
    println!("提示: 本示例用合成帧演示通路;真实用法把 frame 换成宿主抓到的像素。");
}
