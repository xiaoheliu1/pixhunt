//! 多尺度容错"先测量再决定"的实证工具:生成一张有纹理的模板(按 100% 截取),
//! 再把它按 100%/110%/125%/150% 缩放后贴进 1080p 帧,看 RgbMatcher / CorrMatcher
//! 各自还能否命中、耗时多少。用于判断"值不值得进库做多尺度容错"。
//!
//! 运行:
//!   cargo run --release --example measure_scale
//!   cargo run --release --features match-corr --example measure_scale   # 加上 ZNCC 对比

use pixhunt::{Frame, Matcher, RgbMatcher, Template};
use std::time::Instant;

/// 最近邻放大,避免滤波带来的"颜色对不上"干扰——我们要测的是几何尺度差,
/// 不是插值质量。真实屏幕缩放由系统插值,结论只作量级参考。
fn scale_up_nearest(src: &[u8], sw: usize, sh: usize, factor: f64) -> (Vec<u8>, usize, usize) {
    let dw = (sw as f64 * factor).round() as usize;
    let dh = (sh as f64 * factor).round() as usize;
    let mut out = vec![0u8; dw * dh * 3];
    for y in 0..dh {
        let sy = ((y as f64 / factor) as usize).min(sh - 1);
        for x in 0..dw {
            let sx = ((x as f64 / factor) as usize).min(sw - 1);
            let s = (sy * sw + sx) * 3;
            let d = (y * dw + x) * 3;
            out[d..d + 3].copy_from_slice(&src[s..s + 3]);
        }
    }
    (out, dw, dh)
}

/// 造一张有纹理的模板(棋盘 + 渐变),保证 ZNCC 有对比度、RGB 锚点有鉴别力。
fn textured_template(s: usize) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(s * s * 3);
    for y in 0..s {
        for x in 0..s {
            let checker = if (x / 4 + y / 4) % 2 == 0 { 240 } else { 20 };
            let r = (checker - x as i32).clamp(0, 255) as u8;
            let g = (checker - y as i32).clamp(0, 255) as u8;
            let b = ((x * 7 + y * 11) % 256) as u8;
            rgb.extend_from_slice(&[r, g, b]);
        }
    }
    rgb
}

fn embed(frame: &mut Frame, rgb: &[u8], sw: usize, sh: usize, tx: usize, ty: usize) {
    let fw = frame.width;
    for y in 0..sh {
        for x in 0..sw {
            let i = ((ty + y) * fw + (tx + x)) * 4;
            let s = (y * sw + x) * 3;
            frame.pixels[i] = rgb[s];
            frame.pixels[i + 1] = rgb[s + 1];
            frame.pixels[i + 2] = rgb[s + 2];
            frame.pixels[i + 3] = 255;
        }
    }
}

fn main() {
    let (fw, fh) = (1920usize, 1080usize);
    let base = 64usize;
    let tpl_rgb = textured_template(base);
    let tpl = Template::from_rgb(tpl_rgb.clone(), base, base);
    let rgb = RgbMatcher::new(0);
    #[cfg(feature = "match-corr")]
    let corr = pixhunt::CorrMatcher::new();

    println!("模板 {base}x{base}(100% 截取),帧 {fw}x{fh},目标贴在 (700,400),最近邻放大");
    println!(
        "{:>6} | {:>10} {:>9} | {:>10} {:>9}",
        "scale", "RGB命中", "RGB耗时", "ZNCC命中", "ZNCC耗时"
    );
    println!(
        "{:-<6}-+-{:-<10}-{:-<9}-+-{:-<10}-{:-<9}",
        "", "", "", "", ""
    );

    for &factor in &[1.0f64, 1.1, 1.25, 1.5] {
        let (big, bw, bh) = scale_up_nearest(&tpl_rgb, base, base, factor);
        let mut frame = Frame::rgba8(fw, fh, vec![0u8; fw * fh * 4]);
        embed(&mut frame, &big, bw, bh, 700, 400);

        let t0 = Instant::now();
        let rgb_hit = rgb.find(&frame, &tpl).is_some();
        let rgb_us = t0.elapsed().as_micros();

        #[cfg(feature = "match-corr")]
        let (corr_hit, corr_us) = {
            let t = Instant::now();
            let h = corr.find(&frame, &tpl).is_some();
            (h, t.elapsed().as_micros())
        };
        #[cfg(not(feature = "match-corr"))]
        let (corr_hit, corr_us) = (false, 0u128);

        println!(
            "{:>6} | {:>10} {:>7}us | {:>10} {:>7}us",
            format!("{:.0}%", factor * 100.0),
            if rgb_hit { "YES" } else { "no" },
            rgb_us,
            if corr_hit { "YES" } else { "no" },
            corr_us,
        );
    }
    println!(
        "\n结论口径:RGB 靠精确像素,尺度一变基本必落空;ZNCC 金字塔对轻微缩放可能有一定容错,\n\
         但大跨度仍需实测。是否进库做显式多尺度,看上面命中列的断崖在哪。"
    );
}
