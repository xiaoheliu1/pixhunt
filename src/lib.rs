//! # pixhunt
//!
//! 快速的**屏幕找图**库:截一帧屏幕,在其中定位一张小图(模板)的坐标。
//!
//! 两个"可插拔插座":
//! - [`Capture`] —— 怎么拿到画面:跨平台的 `XCapCapture`(feature `capture-xcap`,
//!   默认开启;无截屏后端的平台可关掉,改用 [`Frame::rgba8`] 由宿主注入像素),
//!   以及 Windows 上更快的 `GdiCapture` / `DxgiCapture` 与截单个窗口的
//!   `WindowCapture`(feature 门控)。
//! - [`Matcher`] —— 怎么找模板:内置极速 [`RgbMatcher`]
//!   (支持容差),以及基于 corrmatch 的高鲁棒 ZNCC `CorrMatcher`(feature `match-corr`,
//!   调参见 `CorrConfig`)。
//!
//! 常用能力:整屏查找 [`Finder::find_on_screen`]、中心坐标 [`Finder::find_center_on_screen`]、
//! 限定区域查找 [`Matcher::find_in`]、多结果 [`Matcher::find_all`]、一次截图匹配多模板
//! [`Finder::find_many_on_screen`]、轮询等待出现/消失 [`Finder::find_until`] /
//! [`Finder::wait_gone`]、颜色范围搜索 [`Finder::find_color_on_screen`]、
//! 变化检测 [`Finder::diff_since_last`]。
//! 模板支持透明掩码 `Template::mask`(跳过指定像素不比较)。
//! 开 feature `parallel` 可用 rayon 加速(`RgbMatcher` 按行并行、ZNCC 分层并行);
//! 开 `tracing` 输出 trace 级诊断事件(截图耗时、缓存跳过、命中与否、长轮询每 5 秒一条
//! 进度),排查"为什么找不到"。
//!
//! ```no_run
//! # #[cfg(feature = "capture-xcap")] { // CaptureKind::Monitor 需要 xcap 后端;关掉时整段编成空 main。
//! use pixhunt::{Finder, CaptureKind, MatchKind, Template};
//! let tpl = Template::load("template.png").unwrap();
//! let mut finder = Finder::builder()
//!     .capture(CaptureKind::Monitor)
//!     .matcher(MatchKind::Rgb { tolerance: 25 })
//!     .build()
//!     .unwrap();
//! if let Some(m) = finder.find_on_screen(&tpl).unwrap() {
//!     println!("found at ({}, {})", m.x, m.y);
//! }
//! # }
//! ```
//!
//! ## 坐标口径:一律**物理像素**
//! 三个截屏后端(GDI / DXGI / xcap)交回的帧尺寸、[`Match`] 坐标、[`Rect`] 区域
//! 全部是**物理像素**,本 crate 不做任何 DPI 感知与换算。因此:
//! - 模板必须与运行时**同后端、同缩放倍率**截取——浏览器 150% 缩放里保存的
//!   "逻辑像素"素材直接对不上 100% 物理像素的屏幕帧;
//! - 命中坐标要交给 `SetCursorPos` 等**逻辑坐标** API 时,需调用方自行按目标
//!   显示器的缩放倍率换算(混合 DPI 的多屏尤其要注意,三后端各自绑定的显示器
//!   原点也不同,见各后端文档)。
//!
//! ## 说明
//! 本 crate 的代码、注释、测试与文档由 **AI 编码助手**生成或改写,并经 `cargo test`
//! / `cargo clippy -D warnings` / CI 验证;不保证逐行经过人工细读,请按对待任何第三方
//! 依赖的方式自行评审后用于生产。

/// 内部埋点宏:feature `tracing` 关闭时展开为空(连参数求值都不发生,零开销)。
#[cfg(feature = "tracing")]
macro_rules! px_trace {
    ($($t:tt)*) => { ::tracing::trace!(target: "pixhunt", $($t)*) };
}
#[cfg(not(feature = "tracing"))]
macro_rules! px_trace {
    ($($t:tt)*) => {};
}

/// 与 [`px_trace!`] 配套的诊断计时器:关闭时不取时间戳。
#[cfg(feature = "tracing")]
macro_rules! px_timer {
    () => {
        Some(std::time::Instant::now())
    };
}
#[cfg(not(feature = "tracing"))]
macro_rules! px_timer {
    () => {
        None::<std::time::Instant>
    };
}

/// 用法层面的告警(坐标写错、配置明显落空等)。与 [`px_trace!`] 同样受 feature
/// `tracing` 门控:关闭时展开为空,连参数求值都不发生。
///
/// 单独分一级是因为这类提示"值得用户在 warn 上看",而逐帧的性能埋点只该在 trace 上。
#[cfg(feature = "tracing")]
macro_rules! px_warn {
    ($($t:tt)*) => { ::tracing::warn!(target: "pixhunt", $($t)*) };
}
#[cfg(not(feature = "tracing"))]
macro_rules! px_warn {
    ($($t:tt)*) => {};
}

pub mod capture;
pub mod color;
pub mod error;
pub mod finder;
pub mod frame;
pub mod matcher;
pub mod template;

#[cfg(all(windows, feature = "capture-gdi"))]
mod capture_gdi;
#[cfg(all(windows, feature = "capture-gdi"))]
pub use capture_gdi::GdiCapture;

#[cfg(all(windows, feature = "capture-dxgi"))]
mod capture_dxgi;
#[cfg(all(windows, feature = "capture-dxgi"))]
pub use capture_dxgi::DxgiCapture;

#[cfg(all(windows, feature = "capture-window"))]
mod capture_window;
#[cfg(all(windows, feature = "capture-window"))]
pub use capture_window::{WindowCapture, WindowHandle};

#[cfg(feature = "match-corr")]
mod matcher_corr;
#[cfg(feature = "match-corr")]
pub use matcher_corr::{CorrConfig, CorrMatcher};

pub use capture::Capture;
#[cfg(feature = "capture-xcap")]
pub use capture::XCapCapture;
pub use color::{ColorBlob, ColorSpec, FindColor};
pub use error::{Error, Result};
pub use finder::{CaptureKind, DiffResult, Finder, MatchKind, PollOutcome};
pub use frame::{Frame, PixelFormat, Rect};
pub use matcher::{Match, Matcher, NearestMatch, RgbMatcher};
pub use template::Template;
