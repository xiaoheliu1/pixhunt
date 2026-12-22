# pixhunt

[![CI](https://github.com/xiaoheliu1/pixhunt/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaoheliu1/pixhunt/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/pixhunt.svg)](https://crates.io/crates/pixhunt)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#许可)

> 快速的**屏幕找图**库:截一帧屏幕,在其中定位一张小图(模板)的坐标。
> 纯 Rust,无需 OpenCV。适合自动化测试、脚本辅助、UI 定位等。

## 它做什么
给一张小图 `template.png`,`pixhunt` 告诉你在当前屏幕的哪个位置(用 `Corr` 时还给一个
相似度分数):

```rust
use pixhunt::{Finder, CaptureKind, MatchKind, Template};

let tpl = Template::load("template.png")?;
let mut finder = Finder::builder()
    .capture(CaptureKind::Monitor)             // 截图后端
    .matcher(MatchKind::Rgb { tolerance: 25 }) // 找法
    .build()?;

if let Some(m) = finder.find_on_screen(&tpl)? {
    // 注意:`Rgb` 是"容差内逐像素全对才算命中"的判定,它的 m.score 恒为 1.0;
    // 想要真正的相似度分数(0.0..=1.0)请用 MatchKind::Corr。
    // 另:`Some` 只说明"至少有一处"。命中不止一处时它给的是最上、最左的那个,
    // 不告诉你还有第二个 —— 要判唯一用 finder.find_all_on_screen(&tpl, 2)。
    let (cx, cy) = m.center(&tpl); // 要点击的是中心,不是左上角
    println!("命中 @ ({}, {}),中心 ({}, {})", m.x, m.y, cx, cy);
}
```

## 1.0 稳定性承诺

自 1.0 起,本库遵循 [SemVer 2.0](https://semver.org/spec/v2.0.0.html)。在 `1.x` 系列内:

- **公开 API 不破坏**:`Finder` / `Template` / `Frame` / `RgbMatcher` / `CorrMatcher` /
  `ColorSpec` 等类型的公开方法签名、字段语义,以及 `Capture` / `Matcher` trait 的契约不变;
  命中结果的 `(y, x)` 顺序、`Match::score` 口径、`tolerance` 语义、坐标一律物理像素——
  这些都已固化,跨 1.x 升级不需要改调用代码。
- **feature 名不删不改**:现有 `capture-xcap` / `capture-gdi` / `capture-dxgi` /
  `capture-window` / `capture-windows` / `match-corr` / `parallel` / `tracing` 保持可用;
  新能力要么加新 feature、要么加新方法,不会让旧配置失效。
- **MSRV 提升只发生在大版本**:1.x 内不会抬高 `rust-version`(当前 **1.89**)。若上游依赖
  强制抬升,会留到 2.0 并在 [CHANGELOG.md](CHANGELOG.md) 写明。
- **错误链可保留**:`Error::Capture { message, source }` 的命名字段结构不变,可继续用
  `source()` 取回底层错误。但**错误文案不算稳定契约**(会随排错需要润色),不要按文本分支;
  要判断错误类别请 `match` 变体(记得带 `_` 通配分支,见下条)。
- **公开枚举是 `#[non_exhaustive]`**:`Error` / `CaptureKind` / `MatchKind` / `PollOutcome` /
  `PixelFormat` 在 1.x 内**可能新增变体**(新增不算破坏)。跨 crate 对它们写穷尽 `match`
  需要带 `_ => ...` 通配分支;构造变体与 `if let` 不受影响。

不承诺的部分:性能数字(依机器而异,只当量级参考)、`tracing` 事件的字段名、示例与文档
的措辞、内部实现——这些可以在 1.x 内调整。

0.x 时期的破坏性变更(0.6→0.11)按当时版本号原样留在 [CHANGELOG.md](CHANGELOG.md),供升级老代码时查阅。

## 文档
- **[使用说明书(从零开始)](docs/GUIDE.md)** —— 面向没写过 Rust 的读者:环境准备、最小语法课、
  核心概念、**全部对外 API 逐个详解**(真实签名 + 参数 + 返回 + 坑)、任务配方、性能调参、
  报错排查、API 速查表。
- `cargo doc --no-deps --open` —— 本地生成的 API 参考(以源码注释为准)。
- `examples/` 七个可运行示例的用法见说明书 12.6。

## 设计:两个可插拔"插座"
- **`Capture`** 负责"怎么拿到画面"。
- **`Matcher`** 负责"怎么找模板"。

上层只跟"插座"打交道,新增后端/算法不改上层代码。

## 功能开关 (Cargo features)
| feature | 提供 | 平台 |
| --- | --- | --- |
| `capture-xcap` **默认开** | `XCapCapture`、`CaptureKind::Monitor`(基于 xcap) | 跨平台 |
| (不开任何后端) | 只剩匹配核心:`Frame` / `Template` / `RgbMatcher` / 颜色搜索 —— 画面由宿主自己抓、用 `Frame::rgba8` 注入,xcap 不进依赖树 | 跨平台 |
| `capture-gdi` | `GdiCapture`(复用 DC + BitBlt,输出 BGRA) | 仅 Windows |
| `capture-dxgi` | `DxgiCapture`(桌面复制,GPU 取帧) | 仅 Windows |
| `capture-window` | `WindowCapture`(PrintWindow 截单个窗口客户区,遮挡也可截)+ `CaptureKind::WindowByTitle` | 仅 Windows |
| `capture-windows` | 便捷元 feature = 上面三个 Windows 后端一次开齐(`capture-gdi` + `capture-dxgi` + `capture-window`) | 仅 Windows |
| `match-corr` | `CorrMatcher`(corrmatch 的 ZNCC,灰度;调参见 `CorrConfig`) | 跨平台 |
| `parallel` | `RgbMatcher` 按行并行(find / find_all,rayon);`CorrMatcher` 分层搜索。**例外**:平坦画面的 `find_all` 里并行帮不上忙,库里会自己退回串行流式(见 v0.8.2 变更) | 跨平台 |
| `tracing` | trace 级诊断事件(截图耗时、缓存跳过、命中与否、长轮询每 5 秒一条进度);关闭零开销 | 跨平台 |

```toml
[dependencies]
pixhunt = { version = "1.0", features = ["capture-dxgi", "capture-gdi", "match-corr", "parallel"] }
```

### 没有截屏后端?用匹配核心(Android / iOS / 自定义画面源)

`default-features = false` 时 xcap 不进依赖树,也不链接任何系统库,只剩匹配核心:

```toml
[dependencies]
pixhunt = { version = "1.0", default-features = false }
```

画面由**宿主**抓取(Android MediaProjection、iOS AVFoundation、帧缓冲、解码后的图片……),
构造成 `Frame` 后直接调 `Matcher`,返回的坐标是**注入帧内的像素坐标**:

```rust,ignore
use pixhunt::{Frame, Matcher, RgbMatcher, Template};

let tpl = Template::load("tmpl.png")?;          // 每像素 3 字节 RGB
let matcher = RgbMatcher::new(25);

// 宿主抓一帧:RGBA 用 rgba8,BGRA 用 bgra8(匹配器按 format 自动映射通道)
let frame = Frame::rgba8(w, h, host_pixels);    // 每像素 4 字节,stride = w*4
if let Some(m) = matcher.find(&frame, &tpl) {
    // m.x / m.y 是帧内坐标;要换算到屏幕/视图坐标由调用方按自己的倍率处理
}
```

完整可运行示例见 `examples/core_only.rs`(用合成帧演示,任何机器直接跑):
`cargo run --release --no-default-features --example core_only`。CI 也对 Android
(aarch64 / x86_64)做交叉 check,保证这条路径不依赖桌面系统库。

启用后 `CaptureKind` 多出 `Gdi` / `Dxgi` / `Auto`(`Auto` 依次试 DXGI → GDI → xcap;
v0.11 起 GDI 构造也可能失败,所以三档每档都能下抛回退,只是显示会话正常时通常仍停在
GDI),`MatchKind` 多出 `Corr`:

```rust
let mut finder = Finder::builder()
    .capture(CaptureKind::Auto)     // 自动选最快可用的截图后端
    .matcher(MatchKind::Rgb { tolerance: 25 })
    .build()?;
```

## 后端与算法怎么选
| 截图后端 | 特点 | 成本(1920x1200 实测) |
| --- | --- | --- |
| `Monitor`(xcap) | 跨平台保底;支持**区域直抓**(显示器原点为 (0,0) 时) | 全屏 ~34ms / 400x300 区域 ~16.5ms |
| `Gdi` | 复用 DC + BitBlt + 免翻转;支持**区域直抓**(主屏原点 (0,0)) | 全屏 ~32ms / 区域更小 |
| `Dxgi` | 桌面复制,GPU 取帧 + 静态帧跳过 | 全屏 ~16ms(无新帧时更低) |

(以上为同一台 1920x1200 桌面、`--release`、连续取帧的中位数;`xcap` / `Gdi` 走 GDI
路径,量级接近,`xcap` 的价值在于跨平台。`Monitor` 与 `Gdi` 都支持区域直抓,小区域找图
能省掉整屏拷贝 —— 实测 400x300 从 ~47ms 端到端降到 ~20ms。)

| 匹配算法 | 适合 | 特点 |
| --- | --- | --- |
| `Rgb` | 屏幕内容与模板几乎一致、追求速度 | 不转灰度、锚点 + 逐像素早失败,通道序自适应(RGBA/BGRA) |
| `Corr` | 有光照/轻微缩放变化、追求稳 | 灰度 ZNCC + 金字塔,只做平移(不搜旋转),较慢但鲁棒 |

## 更多用法 (v0.2)
```rust
use pixhunt::{Finder, CaptureKind, MatchKind, Template, Rect};

// 1) 限定区域:只在该矩形内找,返回的仍是屏幕绝对坐标
let mut finder = Finder::builder()
    .capture(CaptureKind::Auto)
    .matcher(MatchKind::Rgb { tolerance: 25 })
    .region(Rect::new(100, 80, 640, 480))
    .build()?;

// 2) 多结果:找全部不重叠匹配(重叠自动去重),按 (y, x) 升序;max=0 表示不限。
//    ⚠️ 平坦画面(纯色背景 + 纯色小模板)上"每个位置都是命中",别随手写 0:
//    1920x1200 纯色帧 + 8x8 纯色模板实测返回 36000 个。给个真实上限(比如 20)能提前停止扫描。
let all = finder.find_all_on_screen(&tpl, 20)?;
for m in &all {
    let (cx, cy) = m.center(&tpl); // 多结果要点中心时用它,不用自己折算
    println!("命中 @ ({}, {}) → 点击 ({cx}, {cy})", m.x, m.y);
}

// 3) 批量:只截一屏,一次匹配多张模板(省掉重复截图)
let hits = finder.find_many_on_screen(&[&tpl_a, &tpl_b, &tpl_c])?;
```

匹配器层面也可直接调用 trait 方法:
[`Matcher::find`] 整帧单个、[`Matcher::find_in`] 区域内单个、
[`Matcher::find_all`] 区域内多个。开启 `parallel` 后,`RgbMatcher` 用 rayon 把
扫描按行分到多核,全屏 `find` / `find_all` 在大分辨率下更快(结果与串行完全一致)。
⚠️ 唯一例外:**平坦**(到处都匹配)画面上的 `find_all` —— 重叠抑制必须按 `(y, x)` 顺序
流式进行,并行反而会慢几个数量级,库里会自己退回串行(见 v0.8.2 变更)。

## 等待与窗口 (v0.3)
```rust
use std::time::Duration;
use pixhunt::{Finder, CaptureKind, MatchKind, Template, WindowCapture};

// 4) 轮询等待:等按钮出现(命中即返回,超时返回 None);等遮罩消失同理。
//    timeout 没有上限,写多久就等多久(传 Duration::MAX = 永不超时,不会 panic);
//    静态画面会被跳过搜索:DXGI 后端自己上报,或设了 region 时由库里逐字节比对区域帧。
let m = finder.find_until(&tpl, Duration::from_secs(10), Duration::from_millis(50))?;
let gone = finder.wait_gone(&loading_tpl, Duration::from_secs(30), Duration::from_millis(100))?;

// 4b) 可取消轮询(v0.11+):传一个 cancel 闭包,随时叫停,不会被"卡"在长等待里。
//     每轮搜索前问一次 cancel,返回 true 即以 PollOutcome::Cancelled 收手。
use pixhunt::PollOutcome;
use std::sync::atomic::{AtomicBool, Ordering};
let stop = AtomicBool::new(false);
match finder.find_until_with(&tpl, Duration::from_secs(30), Duration::from_millis(50),
                             || stop.load(Ordering::Relaxed))? {
    PollOutcome::Done(m)    => println!("命中 ({}, {})", m.x, m.y),
    PollOutcome::TimedOut   => println!("超时未出现"),
    PollOutcome::Cancelled  => println!("用户叫停"),
    _ => {} // PollOutcome 是 #[non_exhaustive](1.0 起),跨 crate 匹配要留通配分支
}
// wait_gone_with 同理:PollOutcome<()>,Done(()) = 目标已消失。

// 5) 窗口级截图(Windows, feature `capture-window`):PrintWindow 渲染客户区,
//    窗口被遮挡也能截;返回坐标为窗口相对。也可用 CaptureKind::Window(hwnd)。
let cap = WindowCapture::from_title("无标题 - 记事本")?;
let mut finder = Finder::new(Box::new(cap), Box::new(pixhunt::RgbMatcher::new(25)));
let m = finder.find_on_screen(&tpl)?; // 相对该窗口客户区的坐标
```

## 增强能力一览
- **`Template::load_from_memory(&[u8])`**:`include_bytes!` 把模板编进二进制时用,语义与
  `load(path)` 完全一致(alpha→掩码、尺寸/字节预算照旧施加)。
- **`CorrMatcher::try_find` / `try_find_all`**:返回 `Result` 的明确错误入口。此前带掩码
  模板在 `CorrMatcher` 下只有 `debug_assert!`,release 会静默把被掩像素算进 ZNCC 给出
  错误坐标;现在 `try_*` 明确报错,trait 的 `find`/`find_all` 则退化为未命中/空并打 warn。
- **`CorrMatcher` 实现 `find_all`**:此前它只返回 1 个,导致 `find_on_screen` 的"唯一性
  守卫"(`find_all_on_screen(&tpl, 2)`)在 Corr 下恒判唯一;现在借 corrmatch 的 topk +
  模板尺寸非重叠抑制给出多个结果,按 (y,x) 升序。**上限 2 个**:corrmatch 的
  `match_image_topk(k)` 在 k>2 时粗筛参数被拉大、精修质量显著下降(实测 k=64 时两处
  满分目标全漏、返回的是低分假峰),因此 k 钉在 2。判唯一(`max=2`)不受影响;
  要"找很多个"请用 `RgbMatcher`。
- **颜色搜索缓存**:`find_color_on_screen` 现在和 `find_on_screen` 一样,画面未变且 spec /
  `min_area` / region / 帧几何不变时复用上次结果,轮询状态灯/血条省掉重复扫描。
- **GDI 区域直抓**:`GdiCapture` 也实现了 `grab_region`(此前只有 xcap),主屏原点 (0,0)
  时只搬 w×h,小区域找图省一次整屏拷贝。
- **`capture-windows` 元 feature**:一行开启 GDI + DXGI + Window 三个 Windows 后端。
- **`diff_since_last_detail(rect)`**:`diff_since_last` 的详细版,同一趟扫描额外返回变化
  区域的包围盒 `DiffResult.bbox`(屏幕绝对坐标;没变是 `None`)。把 bbox 传给
  `set_region` 即可只搜变化部分。注意它是包围盒不是掩码——相距很远的变化会共用一个
  大矩形。

```rust
use pixhunt::{Template, CorrMatcher, Matcher, Frame};
let bytes = include_bytes!("assets/button.png");
let tpl = Template::load_from_memory(bytes)?;
let finder_frame = Frame::rgba8(1, 1, vec![0u8; 4]); // 示意,实际用真帧
let corr = CorrMatcher::new();
// 带掩码模板用 try_find 拿到明确错误,而不是静默算错:
if let Err(e) = corr.try_find(&finder_frame, &tpl) {
    eprintln!("Corr 拒绝该模板: {e}");
}
```

### 测量入口与"先测量再决定"的两件事
- `examples/measure_capture.rs`:公开 API 计时各截图后端(需 Windows 桌面会话),回答
  "端到端大头是不是截图"。本机实测 GDI `find_on_screen` ~36ms —— 截图确是大头。
- `examples/measure_scale.rs`:模板按 100% 截取、目标按 110%/125%/150% 放大后贴进帧,
  看 Rgb / ZNCC 还能否命中。本机实测 **100% 命中,110%/125%/150% 全部落空(RGB 与 ZNCC
  都是)** —— 印证"模板必须与运行时同缩放倍率截取"。多尺度容错暂不进库:做之前要先解决
  插值质量/误判/耗时,且 ZNCC 金字塔并未带来宣传中的"抗轻微缩放"能力(10% 就断了)。
- **DXGI 脏矩形更新**:暂不实施。理由:16ms 的大头是 `AcquireNextFrame` 等待 + `Map`
  的 GPU 同步,脏矩形只省"整帧行拷贝"一段;且本机是 RDP/无桌面会话,DXGI 复制对象
  不可用,无法在本地验证收益。`measure_capture.rs` 可在有 GPU 的机器上跑出对比数字,
  再决定是否值得引入 MoveRects / 模式切换回退整帧的复杂度。
  为把"行拷贝到底占多少"量化,开 feature `tracing` 后 `DxgiCapture::grab_into` 每帧会
  发一条 `target="pixhunt"`、`op="dxgi_stages"` 的 trace,字段:`acq_us`(等新帧)、
  `copy_us`(CopyResource+ReleaseFrame)、`map_us`(Map 的 GPU 同步)、`rows_us`(行拷贝)、
  `total_us`。判读:若 `rows_us` 在 `total_us` 里占比很小(<10%),脏矩形就省不出东西,
  不必做。埋点关闭时零开销(连时间戳都不取)。

## 与键鼠操作的关系(生态分工)
pixhunt 专注做**眼睛**(截图 + 定位),不做"手"——点击/输入交给
[enigo](https://crates.io/crates/enigo)、[rdev](https://crates.io/crates/rdev)
等成熟跨平台库,坐标就是两者的接口:

```rust,ignore
let m = finder.find_until(&button, Duration::from_secs(10), Duration::from_millis(80))?.unwrap();
let (cx, cy) = m.center(&button); // 匹配坐标是左上角,center() 折算成点击的中心
enigo.move_mouse(cx, cy, Coordinate::Abs)?;
enigo.button(Button::Left, Direction::Click)?;
```

完整可运行示例见 `examples/wait_and_click.rs`(Windows,`--features capture-gdi`)。

## 颜色搜索与诊断 (v0.4)
```rust
use pixhunt::{ColorSpec, Finder, CaptureKind, MatchKind};

// 6) 颜色范围搜索:没有模板、只有"大概这个颜色"的场景(血条/状态灯/高亮区)。
//    返回 8-连通色块(包围盒+面积),按 (y,x) 排序,min_area 过滤碎点。
let red_lights = finder.find_color_on_screen(&ColorSpec::new(255, 0, 0, 40), 50)?;
for b in red_lights {
    println!("色块 {:?} 面积 {} 中心 {:?}", b.bounds, b.area, b.center());
}
// 也可离线对任意帧用:pixhunt::color::find_blobs(&frame, &spec, region, min_area)
```

**`find` 落空时想知道"最接近哪里、差多少"**:`RgbMatcher::nearest(&frame, &tpl)`
(及区域版 `nearest_in`)即使一处都不命中,也返回最接近位置、`diff_ratio`(差异像素
占比)与 `mean_abs_diff`(平均通道色差)。`diff_ratio` 很小 → 调大 `tolerance` 多半能
命中;很大且色差也大 → 优先怀疑 DPI 缩放或模板截错内容。它用锚点粗筛 + 精算前 32
个候选,是诊断用的近似最近、比 `find` 慢,别放进每帧轮询。详见 GUIDE 11.1。

开 `tracing` feature 后,pixhunt 在 `pixhunt` target 下输出 trace 级事件:
后端名、截图耗时、静态帧缓存是否命中、扫描结果等——"为什么找不到"先看日志:

```rust,ignore
// 用户侧接一个 subscriber 即可看到
tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).init();
finder.find_on_screen(&tpl)?; // trace: op="find_on_screen" backend="dxgi" changed=false cache_hit=true ...
```

## 性能(参考)

> ⚠️ **下面所有数字都是 `--release` 构建实测。** debug 构建(`cargo run` / `cargo build`
> 默认)慢一个数量级:同一台机器、同一份 1920x1080 合成场景,全屏扫一遍
> debug ~60ms / release ~4ms。别拿 debug 的耗时评价这个库。
>
> 另:`Cargo.toml` 里的 `[profile.release]`(`lto`、`codegen-units = 1`)**只对在本仓库里
> 跑示例/基准生效**。你依赖 pixhunt 时,优化级别由你自己项目的 `[profile.release]` 决定
> ——想吃到同样性能,请在你项目根 `Cargo.toml` 里也写上这三行(见 `docs/GUIDE.md` 10.4)。

同一台 8 逻辑核机器、`--release` 实测。截图为 1920x1200 真实桌面的连续取帧中位数,
纯匹配为 `cargo bench --bench match`(1920x1080 合成帧;单目标用 64px 模板,`find_all`
用 48px):

| 组合 | 纯匹配 | 截图 | 端到端(截图+匹配) |
| --- | --- | --- | --- |
| RGB + `Monitor`(xcap) | 串行 ~2.8ms / `parallel` ~1.8ms | ~34ms | ~36ms |
| RGB + `Gdi` | 同上 | ~32ms | ~34ms |
| RGB + `Dxgi` | 同上 | ~16ms(静态桌面更低) | ~18ms |

要点:找图瓶颈主要在**截图**,换更快的后端收益最大;`RgbMatcher` 本身已是毫秒级。
限定区域 + `Monitor` 会走**区域直抓**(400x300 实测截图 ~16.5ms,与"截全屏再裁剪"
逐字节一致),同一模板端到端从 ~47ms 降到 ~20ms。

掩码与差分另有两个实测数:`rgb_find_masked_1080p`(64px 模板掩掉 6% 像素)~2.9ms,与同尺寸
无掩码的 ~2.8ms 只在抖动内 —— 掩码买的是正确性、不是速度(旧文档写的"慢 18%"本机复现
不出来,已删);`diff_since_last_400x300_on_1080p` ~3.4ms
(基线缓冲复用之后;复用前 ~5.6ms)。

`Corr`(ZNCC)不受截图后端制约,成本在搜索本身(同样 `cargo bench --features
match-corr[,parallel] --bench match`):

| 组合 | 热路径(模板已缓存) | 冷启动(含模板编译) |
| --- | --- | --- |
| `Corr` | ~13.4ms | ~13.7ms |
| `Corr` + `parallel`(8 逻辑核) | ~6.4ms | ~6.5ms |

模板只做平移匹配(`compile_unrotated`),不建角度模板库,因此冷启动≈热路径;
开 `parallel` 后 ZNCC 分层并行,约 2x(结果仍确定性)。

## ZNCC 调参 (v0.5)
`match-corr` 下用 `MatchKind::CorrWith(CorrConfig { .. })` 调搜索参数(只想用默认值
就继续写 `MatchKind::Corr`):

```rust,ignore
use pixhunt::{CorrConfig, Finder, CaptureKind, MatchKind, Template};

// 已知目标只在附近小范围移动:砍深层金字塔 + 缩小精修 ROI 换低延迟,
// 并用 min_score 把"长得像但不够像"的结果当未命中。
let mut finder = Finder::builder()
    .capture(CaptureKind::Auto)
    .matcher(MatchKind::CorrWith(CorrConfig {
        max_image_levels: 3,
        roi_radius: 4,
        min_score: 0.7,
        ..CorrConfig::default()
    }))
    .build()?;
let m = finder.find_on_screen(&Template::load("btn.png")?)?;
```

| 字段 | 默认 | 调小的收益 / 调大的收益 |
| --- | --- | --- |
| `max_image_levels` | 6 | 粗筛更便宜 / 大位移、轻微缩放更稳 |
| `beam_width` | 8 | 每层候选更少更快 / 遮挡、伪峰多时更稳 |
| `roi_radius` | 8 | 精修扫描范围更小更快 / 容忍层间位移误差更大 |
| `min_score` | 0.5(v0.11 起) | 误命中更少(注意会漏判);要旧版"不过滤"写 `f32::NEG_INFINITY` |
| `parallel` | 跟随 `parallel` feature | — |

要点:
- 非法值(0、NaN、±inf)会被**夹到安全下限**而不是报错,不会出现"配错就永远找不到"。
- `parallel: true` 只在开了 pixhunt `parallel` feature 时生效——该 feature 会把 `rayon`
  传导给 corrmatch;否则会被归一为 `false`(否则 corrmatch 会在 `validate()` 直接报错,
  表现为静默找不到)。
- `min_score` 是**最终结果**的阈值,在 pixhunt 侧把关,不传给 corrmatch。corrmatch 自己的
  同名字段是**逐金字塔层**的候选门槛,而粗筛层分数天然偏低,拿它当最终阈值会把真命中
  整条链路削空。

## 变更历史

各版本的完整变更、破坏性升级指南与当时的设计取舍见 [CHANGELOG.md](CHANGELOG.md)。


## 运行示例
```bash
# 默认(xcap / Monitor 后端)
cargo run --release --example find_on_screen -- path/to/template.png
# 用 Windows 快后端 + 自动选择
cargo run --release --features capture-dxgi,capture-gdi --example find_on_screen -- path/to/template.png
```

## 注意
- **分辨率 / DPI**:所有帧尺寸与命中坐标一律是**物理像素**,库不做 DPI 感知与换算。
  模板必须与运行时**同后端、同缩放倍率**截取(浏览器 150% 缩放里存的素材对不上 100%
  物理像素的屏幕帧);命中坐标要交给 `SetCursorPos` 等逻辑坐标 API 时,调用方自行按
  目标显示器的倍率换算。混合 DPI 多屏下各后端绑定的显示器与原点也不一致,见下面
  "多显示器"一节。
- **文档**:`cargo doc --no-deps --open` 看完整 API 注释。docs.rs 的构建配置已修正:
  `[package.metadata.docs.rs]` 从 `all-features = true` 改为 `default-features = false`
  + 核心 feature(`match-corr` / `parallel` / `tracing`),不再拉入需要系统库的 `xcap`
  (0.8.0 起 docs.rs 一直因 `xcap` 的 `libpipewire` 依赖构建失败、在线文档 404)。核心
  API 文档现在能在线构建。**注意**:`CaptureKind::Gdi` / `Dxgi` / `Window` / `Auto` 这些
  Windows 专有变体受 `cfg(windows)` 门控,docs.rs 在 Linux 上构建,它们仍不会出现在线
  文档里 —— 想查这些请直接看本地文档或源码。
- **截图 ≠ 匹配**:两者是分开计时/分开的步骤,别把截图耗时算进算法。
- **DXGI 限制**:RDP / 锁屏 / 无 GPU 时不可用,`CaptureKind::Auto` 会自动回退。
- **Linux 系统依赖**:默认后端 xcap 在 X11 走 xcb、Wayland 走 PipeWire/Wayland,
  编译需要:`pkg-config libclang-dev libxcb1-dev libxrandr-dev libdbus-1-dev
  libpipewire-0.3-dev libwayland-dev libegl-dev libgbm-dev`(本仓库 CI 已按此配置)。
  缺失时报的是链接错误(如 `unable to find library -lgbm`),不是编译错误。
- **多显示器**:`Gdi` 经 `CreateDC("DISPLAY")` 只覆盖主显示器(v0.11 起显式绑定;此前用
  `GetDC(NULL)`,其在 Windows 10 2004+ 的覆盖范围存在版本争议);`Dxgi` 取的是
  `EnumAdapters(0)` + `EnumOutputs(0)`,
  单显卡时那就是主屏,多显卡(核显 + 独显)时**不保证**;`Monitor`(xcap)默认也取主屏。
  要抓副屏,用 `XCapCapture::from_point(x, y)`(按屏幕坐标落在哪块屏来选显示器),再交给
  `Finder::new(Box::new(cap), ...)`;或者用 `WindowCapture` 直接盯那个窗口。
- 帧字节序:GDI / DXGI / PrintWindow(`WindowCapture`)产出 **BGRA**,xcap 产出 **RGBA**;
  `RgbMatcher` 按帧的 `PixelFormat` 自动映射通道,无需你手动转换。自己拿像素做后续
  (存盘、送 OCR、转 `RgbaImage`)时这一步要看清,BGRA 当成 RGBA 用就是 R/B 整体互换。
- **多线程**:`Finder` 既不是 `Send` 也不是 `Sync`(它的字段是 `Box<dyn Capture>` /
  `Box<dyn Matcher>`,trait object 不会自动继承这两个标记),而且默认后端 `XCapCapture`
  本身也不是 `Send`(xcap 内部持有裸指针)。所以别想着把一个 `Finder` 传给线程或塞进
  `Arc`:要并发就在**每个线程里各自 `build()` 一个**(`Template` 是 `Send + Sync`,
  clone 进去即可),这种写法本机实测可编译。
- **平坦内容会让 `Rgb` 退化**:当模板与搜索区域**都**近乎单色(相邻像素几乎没有差异)
  时,锚点与逐像素早失败全部失效,扫描退化为暴力全量。1080p + 64px 实测:有纹理
  ~3ms,零方差模板放在纯色背景上 ~1.9s(慢 600 倍),且平坦区里会有多个"等价"命中点。
  `find_all` 在这种画面上还会返回**海量命中**(1920x1200 纯色帧 + 8x8 模板实测 36000 个,
  扫描本身现在只要 ~9ms,但这几万个 `Match` 既没意义又占内存),所以 `max` 请给真实上限,
  别习惯性写 0;只想确认"是不是只有一处"的话 `max = 2` 就够。
  同样,`find_on_screen` 在这种画面上给的 `Some` 只是**最上最左**的那个,不代表唯一。
  裁模板请选**有边缘、有纹理**的区域,别从纯色背景上切一块。

## 说明:内容由 AI 生成
本仓库的**代码、注释、测试与文档(含本 README)由 AI 编码助手生成或改写**,并经
`cargo test` / `cargo clippy -D warnings` / GitHub Actions 验证。仓库内的性能数字均为
特定机器上的测量值,只能当量级参考。内容**不保证逐行经过人工细读**,请按对待任何
第三方 crate 的方式自行评审后再用于生产。

## 许可
Licensed under either of **MIT** or **Apache License, Version 2.0** at your option.
See `LICENSE-MIT` and `LICENSE-APACHE`.
