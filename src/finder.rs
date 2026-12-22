//! 高层封装:把"截图"和"匹配"拼成一步到位的 [`Finder`]。

use crate::capture::Capture;
#[cfg(feature = "capture-xcap")]
use crate::capture::XCapCapture;
use crate::color::{self, ColorBlob, ColorSpec};
use crate::frame::{Frame, PixelFormat, Rect};
use crate::matcher::{Match, Matcher, RgbMatcher};
use crate::template::Template;
use crate::Result;

use std::time::{Duration, Instant};

/// 长轮询的进度播报节奏:每等满这么久打一条 `op = "poll_progress"` 的 trace
/// (要 feature `tracing`)。定 5 秒的理由:短到"它还在转"这件事不用等太久才能确认,
/// 长到一次正常等待(几百毫秒到几秒)不会被刷屏。
///
/// 没拿 `#[cfg(feature = "tracing")]` 括住是因为两个公开入口**无条件**把它传给
/// [`Finder::poll`] —— 那个参数长什么样见它自己的注释;括上它就得在调用点再套一层 cfg。
/// 关掉 feature 时它只是个没人看的常量,不占也不花什么。
const POLL_PROGRESS: Duration = Duration::from_secs(5);

use crate::Error;

#[cfg(feature = "match-corr")]
use crate::matcher_corr::{CorrConfig, CorrMatcher};

/// [`Finder::diff_since_last_detail`] 的返回结果:变化像素数 + 变化区域的包围盒。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffResult {
    /// 颜色有差异的像素数;语义与 [`Finder::diff_since_last`] 的返回值完全一致。
    pub changed_pixels: u32,
    /// 变化像素的最小包围盒,**屏幕绝对坐标**,可直接喂给 [`Finder::set_region`]
    /// 或 `find_*` 的 region 参数做"只搜变化部分"。完全没有变化时是 `None`;
    /// 无基线 / 布局变化时保守为整个受检区域。
    pub bbox: Option<Rect>,
}

/// 可选的截图后端。
///
/// `#[non_exhaustive]`:1.x 内可能新增变体,跨 crate 的穷尽 `match` 需带 `_` 分支。
#[non_exhaustive]
pub enum CaptureKind {
    /// 跨平台保底(基于 `xcap` 库,输出 RGBA;只绑主显示器)。需 feature `capture-xcap`。
    #[cfg(feature = "capture-xcap")]
    Monitor,
    /// 复用型 GDI BitBlt(仅 Windows,输出 BGRA)。需 feature `capture-gdi`。
    #[cfg(all(windows, feature = "capture-gdi"))]
    Gdi,
    /// DXGI 桌面复制(仅 Windows,最快,输出 BGRA)。需 feature `capture-dxgi`。
    #[cfg(all(windows, feature = "capture-dxgi"))]
    Dxgi,
    /// PrintWindow 截指定窗口客户区(仅 Windows,遮挡也可截;坐标为窗口相对)。
    /// 需 feature `capture-window`。
    #[cfg(all(windows, feature = "capture-window"))]
    Window(crate::capture_window::WindowHandle),
    /// 按窗口标题(**精确匹配**)截单个窗口客户区(仅 Windows,坐标为窗口相对)。
    /// 需 feature `capture-window`。
    #[cfg(all(windows, feature = "capture-window"))]
    WindowByTitle(String),
    /// 自动选最快可用:DXGI → GDI → xcap。需至少一个 Windows 后端 feature。
    #[cfg(all(windows, any(feature = "capture-gdi", feature = "capture-dxgi")))]
    Auto,
}

/// 可选的匹配算法。
///
/// `#[non_exhaustive]`:1.x 内可能新增变体,跨 crate 的穷尽 `match` 需带 `_` 分支。
#[non_exhaustive]
pub enum MatchKind {
    /// 极速 RGB 比对。`tolerance` 为每通道最大绝对差(0=精确,~25≈容差 0.1;
    /// 负数按 0 处理)。
    ///
    /// 命中结果的 `score` 恒为 `1.0`(通过/不通过判定),要相似度分数请用
    /// `MatchKind::Corr`(需 feature `match-corr`)。
    Rgb { tolerance: i32 },
    /// 基于 corrmatch 的 ZNCC(灰度,抗光照/轻微缩放变化)。需 feature `match-corr`。
    ///
    /// ⚠️ ZNCC 走的是 [`Template::to_gray`],那条路径**没有掩码接口**:`Template::load`
    /// 从 PNG alpha 自动做出来的掩码在这里不生效,透明区会连同其 RGB(灰度下通常是黑)
    /// 一起当成目标内容参与打分。同一张 PNG 可能 `Rgb` 命中而 `Corr` 落空——带透明的
    /// 模板请继续用 [`MatchKind::Rgb`]。
    #[cfg(feature = "match-corr")]
    Corr,
    /// 同上,但自定义搜索参数(金字塔层数/ROI/阈值/并行)。需 feature `match-corr`。
    ///
    /// 同样**不使用掩码**,见 [`MatchKind::Corr`] 的说明。
    #[cfg(feature = "match-corr")]
    CorrWith(CorrConfig),
}

/// [`Finder::find_until_with`] / [`Finder::wait_gone_with`] 的退出原因。
///
/// 可取消轮询比不可取消的多一个出口:调用方传进来的 `cancel` 闭包返回 `true` 时
/// [立即停止](PollOutcome::Cancelled),与"命中""超时"区分开,脚本能据此决定是
/// 继续、报错还是走别的分支。
///
/// `#[non_exhaustive]`:1.x 内可能新增变体,跨 crate 的穷尽 `match` 需带 `_` 分支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PollOutcome<T> {
    /// 等待的目标状态达成:`find_until_with` 里是命中(带坐标),`wait_gone_with`
    /// 里是目标消失(带 `()`,仅表示"达成")。
    Done(T),
    /// 超时,目标状态未达成。
    TimedOut,
    /// `cancel` 闭包返回 `true`,中途叫停。
    Cancelled,
}

/// `poll` 内部的退出结果,比公开 [`PollOutcome`] 多带一层"最后一次命中",供
/// 不可取消的 `find_until` / `wait_gone` 还原旧的返回口径。
enum PollEnd {
    /// 等待的目标状态达成(命中 / 消失)。
    Satisfied(Option<Match>),
    /// 超时,附带最后一次结果(旧 API 要把它照常返回)。
    TimedOut(Option<Match>),
    /// 取消回调叫停。
    Cancelled,
}

/// 组装好的找图器。内部**复用一个 [`Frame`]**,逐帧查找不再重复分配像素缓冲。
///
/// **线程安全:`Finder` 既不是 `Send` 也不是 `Sync`**(本机 rustc 实测)。原因在它
/// 的两个 trait object 字段:`Box<dyn Capture>` / `Box<dyn Matcher>` 不会自动继承
/// `Send`/`Sync`;而默认后端 `XCapCapture`(feature `capture-xcap`)自身也不是
/// `Send`(xcap 内部持有裸指针),所以光给 trait object 加 `+ Send` 也解决不了。
/// 要并发就在**每个线程里各自 [`FinderBuilder::build`] 一个**:[`Frame`] 与 [`Template`]
/// 都是 `Send + Sync`,`Template` clone 进线程即可(这种写法实测可编译)。
/// 注:Windows 的三个后端(`GdiCapture` / `DxgiCapture` / `WindowCapture`)单独都是
/// `Send`,只有 xcap 不是。
pub struct Finder {
    capture: Box<dyn Capture>,
    matcher: Box<dyn Matcher>,
    region: Option<Rect>,
    frame: Frame,
    prev_frame: Option<Frame>,
    cache_key: Option<u64>,
    cache_result: Option<Option<Match>>,
    /// 颜色搜索缓存:键含 spec / min_area / region / 帧几何,只在画面未变时复用。
    color_cache_key: Option<u64>,
    color_cache_result: Option<Vec<ColorBlob>>,
    /// region 与画面不相交是否已经 warn 过(避免轮询刷屏)。
    region_offscreen_warned: bool,
}

impl Finder {
    pub fn builder() -> FinderBuilder {
        FinderBuilder {
            capture: None,
            matcher: None,
            region: None,
        }
    }

    /// 用现成的后端 + 匹配器组装(region 默认整屏)。
    pub fn new(capture: Box<dyn Capture>, matcher: Box<dyn Matcher>) -> Self {
        Finder {
            capture,
            matcher,
            region: None,
            frame: Frame::bgra8(0, 0, Vec::new()),
            prev_frame: None,
            cache_key: None,
            cache_result: None,
            color_cache_key: None,
            color_cache_result: None,
            region_offscreen_warned: false,
        }
    }

    /// 截一屏并查找模板(若设了 `region` 则只在该区域内找)。
    ///
    /// 当后端报告画面自上次以来**未变化**、且模板与区域都和上次相同,则直接复用
    /// 上次结果、跳过搜索(静态桌面轮询的常见加速;结果与重新搜一遍完全一致)。
    /// 未变化有两种来源:后端自己报(DXGI 的 `WAIT_TIMEOUT`),以及设了 `region` 且
    /// 区域直抓([`Capture::grab_region`])到的帧与上一帧逐字节相同。
    ///
    /// 命中时 `Match::score` 的口径随匹配器不同:`MatchKind::Rgb` 恒为 `1.0`,只有
    /// `Corr`(ZNCC,需 feature `match-corr`)的分数才表示"有多像"。
    ///
    /// ⚠️ **屏幕上命中不止一处时,这里不告诉你"还有第二个"**。返回的一定是扫描序
    /// `(y, x)` 里的第一个(最靠上;同样靠上时最靠左)——确定性强,串行/并行、换后端都
    /// 一致,但它是"最上最左的那个",不是"唯一的那个"。同款按钮出现两次、或模板是从
    /// 大片纯色区域裁出来的时候,`Some` 照样会给你坐标。
    ///
    /// 在意唯一性就用 [`Finder::find_all_on_screen`] 取 2 个来判:
    ///
    /// ```no_run
    /// # use pixhunt::{Error, Finder, Template};
    /// # fn demo() -> Result<(), Error> {
    /// let tpl = Template::load("btn.png")?;
    /// let mut finder = Finder::builder().build()?;
    /// match finder.find_all_on_screen(&tpl, 2)?.len() {
    ///     0 => println!("没找到"),
    ///     1 => println!("唯一,可以放心点"),
    ///     _ => println!("不止一处,这个坐标不可信,考虑缩小 region"),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// 这个守卫不额外贵:它扫到第二个命中就停,代价与再搜一遍同量级(1920x1200 有纹理
    /// 帧 + 48x48 模板、`--release` 纯匹配 15 次取中位:命中两处时 ~3.3ms 串行 / ~2.2ms
    /// 开 `parallel`;而"确实唯一"时必须扫完整帧才敢下结论,~4.7ms / ~3.1ms)。如果模板
    /// 是从大片纯色里裁的、屏幕上**到处**都匹配,它扫到第 2 行就收工,比上面还便宜三个
    /// 数量级(同尺寸纯色帧实测 ~1µs)。内置的两个匹配器(`RgbMatcher` 与 feature
    /// `match-corr` 下的 `CorrMatcher`)都已覆写 [`Matcher::find_all`],这个守卫在它们下
    /// 都能真正数出多个命中;自己实现 `Matcher` 且没覆写 `find_all` 的才会恒判"唯一"。
    /// 注意 `CorrMatcher` 的 `find_all` 最多返回 2 个(corrmatch 的 topk 精度约束),
    /// 判唯一够用,但找更多目标请用 `RgbMatcher`。
    pub fn find_on_screen(&mut self, tpl: &Template) -> Result<Option<Match>> {
        let _t0 = px_timer!();
        let (changed, origin) = self.grab_scoped()?;
        let key = self.key_of(tpl);
        if !changed && self.cache_key == Some(key) {
            if let Some(prev) = self.cache_result {
                px_trace!(
                    op = "find_on_screen",
                    backend = self.capture.backend(),
                    cache_hit = true,
                    hit = prev.is_some(),
                    elapsed_us = _t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0),
                );
                return Ok(prev);
            }
        }
        let m = self.search(tpl, origin);
        self.cache_key = Some(key);
        self.cache_result = Some(m);
        px_trace!(
            op = "find_on_screen",
            backend = self.capture.backend(),
            cache_hit = false,
            changed,
            frame = format!("{}x{}", self.frame.width, self.frame.height),
            tpl_key = format!("{:016x}", key),
            hit = m.is_some(),
            elapsed_us = _t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0),
        );
        Ok(m)
    }

    /// 截一屏并按**颜色范围**找连通色块(不需要模板):`spec.tolerance` 为每
    /// 通道最大绝对差,`min_area` 过滤碎点;返回按 (y, x) 排序的 [`ColorBlob`]。
    /// 血条 / 状态灯 / 高亮区这类"只有颜色、没有模板"的场景用它。
    ///
    /// 和 [`Finder::find_on_screen`] 一样:后端报告画面未变、且颜色 spec / `min_area` /
    /// 区域 / 帧几何都与上次相同,就直接复用上次结果、跳过整屏扫描。轮询状态灯 / 血条
    /// 时省掉重复扫描。
    pub fn find_color_on_screen(
        &mut self,
        spec: &ColorSpec,
        min_area: usize,
    ) -> Result<Vec<ColorBlob>> {
        let _t0 = px_timer!();
        let (changed, origin) = self.grab_scoped()?;
        let key = self.color_key_of(spec, min_area);
        if !changed && self.color_cache_key == Some(key) {
            if let Some(prev) = &self.color_cache_result {
                px_trace!(
                    op = "find_color_on_screen",
                    cache_hit = true,
                    blobs = prev.len(),
                    elapsed_us = _t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0),
                );
                return Ok(prev.clone());
            }
        }
        let region = self.search_rect(origin);
        let mut blobs = color::find_blobs(&self.frame, spec, region, min_area);
        if origin != (0, 0) {
            // 区域帧里的坐标是相对区域左上角的,换回屏幕绝对坐标
            for b in &mut blobs {
                b.bounds.x += origin.0 as usize;
                b.bounds.y += origin.1 as usize;
            }
        }
        self.color_cache_key = Some(key);
        self.color_cache_result = Some(blobs.clone());
        px_trace!(
            op = "find_color_on_screen",
            backend = self.capture.backend(),
            color = format!("{:?}±{}", spec.rgb, spec.tolerance),
            region = format!(
                "({},{},{}x{})",
                region.x, region.y, region.width, region.height
            ),
            blobs = blobs.len(),
            elapsed_us = _t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0),
        );
        Ok(blobs)
    }

    /// 轮询等待模板**出现**:每 `interval` 查一次,命中立即返回;超过 `timeout`
    /// 仍未出现返回 `Ok(None)`。自动化脚本"等按钮出现"的标准姿势,配合后端的
    /// 静态帧跳过(以及区域直抓时的帧比对),等待期间开销极小。
    ///
    /// `timeout` **没有任何上限**,你写多久就等多久:
    /// - 大到加不进当前时刻的值(典型入参 [`Duration::MAX`])视为**永不超时**,不会 panic;
    /// - [`Duration::ZERO`] 是**只看一眼**——仍会截一帧、找一次,没命中就立刻返回 `None`。
    ///
    /// `interval` 必须是**非零**间隔:传 [`Duration::ZERO`] 会得到 [`Error::Capture`]
    /// (v0.11 起;此前它是"圈间不额外睡"的全速自旋,能把单核打满)。
    /// 确实要"截到屏幕刷不动为止"的极限节奏,按文档自己拿
    /// [`Finder::find_on_screen`] 组循环,节流责任回到调用方。
    ///
    /// ⚠️ 一旦进来就**没有中途叫停的通道**:只有"命中""到点""截图报错"三个出口,期间
    /// 既没有回调也读不到任何外部标志(想按个键就收手、想让取消生效,这里做不到)。
    /// 要能随时停就传一个取消回调,用 [`Finder::find_until_with`]。
    ///
    /// 等待过程的可见性:开 feature `tracing` 时,每等满 5 秒会多一条
    /// `op = "poll_progress"` 的 trace(已等了多久、拍了几次)。进度在每轮搜索结束后
    /// 检查,所以 `interval` 大于 5 秒时实际是每轮一条;不开 feature 一条也不输出。
    pub fn find_until(
        &mut self,
        tpl: &Template,
        timeout: Duration,
        interval: Duration,
    ) -> Result<Option<Match>> {
        let end = self.poll(tpl, timeout, interval, true, POLL_PROGRESS, || false)?;
        let m = match end {
            PollEnd::Satisfied(m) | PollEnd::TimedOut(m) => m,
            PollEnd::Cancelled => unreachable!("find_until 的 cancel 恒 false"),
        };
        px_trace!(
            op = "find_until",
            result = if m.is_some() { "hit" } else { "timeout" },
            timeout = ?timeout,
        );
        Ok(m)
    }

    /// [`Finder::find_until`] 的**可取消**版本:每轮开始前问一次 `cancel`,它返回 `true`
    /// 就立刻以 [`PollOutcome::Cancelled`] 收手,不再截图/找图。
    ///
    /// 回调在**每轮搜索之前**检查,所以取消延迟 ≈ 一个 `interval`(正在睡的那一段
    /// 会睡完;想更灵敏就把 `interval` 调小)。回调里做任何事都可以,库只借它读一个
    /// bool;不要在里面做耗时操作,那会直接拖慢轮询。
    ///
    /// 其余语义(超长 timeout 视为永不超时、`Duration::ZERO` 只看一眼、
    /// `interval == ZERO` 报错)与 [`Finder::find_until`] 完全一致。
    ///
    /// ```no_run
    /// # use pixhunt::{Finder, Template, PollOutcome};
    /// # use std::sync::atomic::{AtomicBool, Ordering};
    /// # fn demo(f: &mut Finder, tpl: &Template, stop: &AtomicBool) {
    /// match f.find_until_with(tpl, std::time::Duration::from_secs(30),
    ///                         std::time::Duration::from_millis(100),
    ///                         || stop.load(Ordering::Relaxed)).unwrap() {
    ///     PollOutcome::Done(m) => println!("在 ({}, {}) 命中", m.x, m.y),
    ///     PollOutcome::TimedOut => println!("30 秒没等到"),
    ///     PollOutcome::Cancelled => println!("用户按了停止"),
    ///     _ => {} // PollOutcome 是 #[non_exhaustive],跨 crate 匹配要留通配分支
    /// }
    /// # }
    /// ```
    pub fn find_until_with(
        &mut self,
        tpl: &Template,
        timeout: Duration,
        interval: Duration,
        cancel: impl FnMut() -> bool,
    ) -> Result<PollOutcome<Match>> {
        let end = self.poll(tpl, timeout, interval, true, POLL_PROGRESS, cancel)?;
        Ok(match end {
            PollEnd::Satisfied(Some(m)) => PollOutcome::Done(m),
            PollEnd::Satisfied(None) | PollEnd::TimedOut(_) => PollOutcome::TimedOut,
            PollEnd::Cancelled => PollOutcome::Cancelled,
        })
    }

    /// 轮询等待模板**消失**:在 `timeout` 内找不到即返回 `Ok(true)`,超时仍能找到
    /// 返回 `Ok(false)`(如等加载遮罩消失、等按钮置灰图标下屏)。
    ///
    /// 同 [`Finder::find_until`]:超大的 `timeout`(如 `Duration::MAX`)视为永不超时,
    /// `Duration::ZERO` 是只看一眼(仍会拍一次,还在 = `false`,不见了 = `true`);
    /// `interval` 传 [`Duration::ZERO`] 直接返回 [`Error::Capture`](与 `find_until` 同);
    /// 同样**没有中途叫停的通道**,要能停就用 [`Finder::wait_gone_with`];开 `tracing`
    /// 时同样是每 5 秒检查一次进度(`interval` 大于 5 秒时每轮一条)。
    pub fn wait_gone(
        &mut self,
        tpl: &Template,
        timeout: Duration,
        interval: Duration,
    ) -> Result<bool> {
        let end = self.poll(tpl, timeout, interval, false, POLL_PROGRESS, || false)?;
        let gone = match end {
            PollEnd::Satisfied(m) | PollEnd::TimedOut(m) => m.is_none(),
            PollEnd::Cancelled => unreachable!("wait_gone 的 cancel 恒 false"),
        };
        px_trace!(
            op = "wait_gone",
            result = if gone { "gone" } else { "still_present" },
            timeout = ?timeout,
        );
        Ok(gone)
    }

    /// [`Finder::wait_gone`] 的**可取消**版本:每轮搜索前问一次 `cancel`,返回 `true`
    /// 就以 [`PollOutcome::Cancelled`] 收手。
    ///
    /// [`PollOutcome::Done`] 表示目标确已消失(带 `()`),[`PollOutcome::TimedOut`]
    /// 表示到点仍能看到目标。其余语义(超长 timeout、`Duration::ZERO`、interval 非零)
    /// 与 [`Finder::wait_gone`] 一致;取消检查节奏见 [`Finder::find_until_with`]。
    pub fn wait_gone_with(
        &mut self,
        tpl: &Template,
        timeout: Duration,
        interval: Duration,
        cancel: impl FnMut() -> bool,
    ) -> Result<PollOutcome<()>> {
        let end = self.poll(tpl, timeout, interval, false, POLL_PROGRESS, cancel)?;
        Ok(match end {
            PollEnd::Satisfied(None) => PollOutcome::Done(()),
            PollEnd::Satisfied(Some(_)) | PollEnd::TimedOut(_) => PollOutcome::TimedOut,
            PollEnd::Cancelled => PollOutcome::Cancelled,
        })
    }

    /// 轮询到"是否命中"符合 `want_hit` 为止:满足立即返回,`timeout` 到点返回最后一次结果。
    /// `cancel` 在每轮搜索前被调用一次,返回 `true` 立即以 [`PollEnd::Cancelled`] 收手。
    ///
    /// 溢出**不当成错误也不截断成 0**,而是当成"不设截止点"——"我就一直等"是合法写法,
    /// 库不该用一个合法的 `Duration` 把调用方当场炸掉(`Instant + Duration` 溢出会 panic)。
    ///
    /// `interval == Duration::ZERO` 在入口就被拒掉:曾经它是"圈间不额外睡",
    /// 配合不超时的 `timeout` 就是永不退出、100% 打满单核的自旋(合法的 `Duration`
    /// 入参不该有这种后果)。v0.11 起返回 [`Error::Capture`],极限节奏请自己组
    /// [`Finder::find_on_screen`] 循环。
    ///
    /// 阈值是个入参而不是直接读常量,为的是能【当场验】那条 trace 真发得出来:
    /// 留在常量里就得让测试真跑满 5 秒。
    fn poll(
        &mut self,
        tpl: &Template,
        timeout: Duration,
        interval: Duration,
        want_hit: bool,
        progress_every: Duration,
        mut cancel: impl FnMut() -> bool,
    ) -> Result<PollEnd> {
        if interval.is_zero() {
            return Err(Error::capture(
                "poll interval must be non-zero; for max-rate polling loop find_on_screen yourself",
            ));
        }
        // 不开 tracing 时这个参数没人看,拿一下免得报"参数未使用"。
        #[cfg(not(feature = "tracing"))]
        let _ = progress_every;
        let started = Instant::now();
        let deadline = started.checked_add(timeout);
        // 下面这两只是给"每 progress_every 一条进度"记账的:不开 tracing 时整块不参与编译,
        // 连轮次计数和时间比较都不存在,最常见的路径上是真零成本。
        #[cfg(feature = "tracing")]
        let (mut tries, mut last_progress) = (0u64, started);
        loop {
            // 每轮搜索之前问一次取消:即使第一轮也不搜就直接停(例如调用方进来前已决定退出)。
            if cancel() {
                return Ok(PollEnd::Cancelled);
            }
            let m = self.find_on_screen(tpl)?;
            if m.is_some() == want_hit {
                return Ok(PollEnd::Satisfied(m));
            }
            let now = Instant::now();
            #[cfg(feature = "tracing")]
            {
                tries += 1;
                // 等待可以很长,但不能让人分不清"还在转"和"已经卡死"。
                if now.duration_since(last_progress) >= progress_every {
                    px_trace!(
                        op = "poll_progress",
                        want_hit = want_hit,
                        waited_ms = now.duration_since(started).as_millis() as u64,
                        tries = tries,
                    );
                    last_progress = now;
                }
            }
            if let Some(deadline) = deadline {
                if now >= deadline {
                    return Ok(PollEnd::TimedOut(m));
                }
                std::thread::sleep(interval.min(deadline - now));
            } else {
                std::thread::sleep(interval);
            }
        }
    }

    /// 截一屏并找全部不重叠匹配(至多 `max` 个,`max=0` 不限),按 `(y, x)` 升序
    /// 返回**屏幕绝对坐标**。
    ///
    /// 顺序与去重口径见 [`Matcher::find_all`];中心点可用 [`Match::center`] 折算。
    ///
    /// `max` 是**真上限**,攒够就停止扫描(不会先把整屏扫完再截断),所以拿它当
    /// "命中是否唯一"的守卫(`max = 2`)很便宜,见 [`Finder::find_on_screen`]。
    pub fn find_all_on_screen(&mut self, tpl: &Template, max: usize) -> Result<Vec<Match>> {
        let (_, origin) = self.grab_scoped()?;
        let region = self.search_rect(origin);
        let mut ms = self.matcher.find_all(&self.frame, tpl, region, max);
        if origin != (0, 0) {
            for m in &mut ms {
                m.x += origin.0;
                m.y += origin.1;
            }
        }
        Ok(ms)
    }

    /// 只截一屏,依次匹配多个模板(省掉重复截图)。
    pub fn find_many_on_screen(&mut self, tpls: &[&Template]) -> Result<Vec<Option<Match>>> {
        let (_, origin) = self.grab_scoped()?;
        Ok(tpls.iter().map(|t| self.search(t, origin)).collect())
    }

    /// 在给定帧里查找模板(不涉及截图,便于测试/离线;遵循已设 region)。
    pub fn find_in_frame(&self, frame: &Frame, tpl: &Template) -> Option<Match> {
        match self.region {
            Some(r) => self.matcher.find_in(frame, tpl, r),
            None => self.matcher.find(frame, tpl),
        }
    }

    /// 截一屏找模板,返回**模板中心**的屏幕坐标(省去手动加半尺寸)。
    ///
    /// 命中时 `Match.x`/`Match.y` = 左上角 + 宽高的一半(整数除法)。
    /// 适合"找到后直接点击中心"的场景。多结果要用中心点,请对 [`find_all_on_screen`]
    /// 的每个命中调用 [`Match::center`]。
    ///
    /// "命中不止一处时不告知"这一点与 [`Finder::find_on_screen`] 完全一致(它就是
    /// 在后者结果上折算坐标)。
    ///
    /// [`find_all_on_screen`]: Finder::find_all_on_screen
    pub fn find_center_on_screen(&mut self, tpl: &Template) -> Result<Option<Match>> {
        let m = self.find_on_screen(tpl)?;
        Ok(m.map(|m| {
            let (x, y) = m.center(tpl);
            Match {
                x,
                y,
                score: m.score,
            }
        }))
    }

    /// 截一屏,与上一次截图的帧在指定区域内逐像素对比,
    /// 返回**颜色有差异的像素数**。首次调用(无参考帧)返回区域内全部像素数。
    ///
    /// 用途:"这块区域变了吗?""动画是否还在跑?""有没有新消息图标闪了一下"。
    /// 比较时使用 R/G/B 三通道(忽略 Alpha),任一通道差值 !=0 即计为不同。
    ///
    /// 坐路口径:`rect` 是**屏幕绝对坐标**,与当前 `region` 无关(和其他 `*_on_screen`
    /// 方法一致)。区域直抓时库拿到的是一张以 `region` 左上角为原点的局部帧,这里会
    /// 先把 `rect` 换算到帧内再比。`rect` 落在**本帧覆盖范围之外**的部分不参与统计
    /// (完全在帧外时返回 0,不是错误)。
    ///
    /// 注意:两次截图之间**帧布局发生变化**(切换过 `region`、显示器分辨率改变、
    /// 换了后端)时,像素不再一一对应,此时保守返回区域内全部像素数(=整片都变),
    /// 并把当前帧立为新基线;下一次调用起恢复正常计数。
    ///
    /// 成本:为供下次对比,这里会保留**当前整帧**的一份副本(1080p 约 8 MB),
    /// 属于"每调用一次拷一份"的量级,不适合 60 fps 级高频轮询。
    pub fn diff_since_last(&mut self, rect: Rect) -> Result<u32> {
        Ok(self.diff_since_last_detail(rect)?.changed_pixels)
    }

    /// 上面 [`Finder::diff_since_last`] 的详细版:在同一趟扫描里除了变化像素数,
    /// 还给出**变化区域的包围盒**([`DiffResult::bbox`],屏幕绝对坐标)。
    ///
    /// 用途:"哪里变了?"——把返回的 `bbox` 直接传给 [`Finder::set_region`],下一次
    /// `find_*` 就只搜变化部分(比如只在变化的那块区域找图标)。完全没有变化时
    /// `bbox` 是 `None`,可直接当作"无需重搜"的信号。
    ///
    /// 与 [`Finder::diff_since_last`] 完全共用抓帧、坐标换算、布局变化判定与基线
    /// 更新逻辑,只是多记录 4 个 min/max 下标(常数开销),**不会抓两次帧**。两者
    /// 会互相更新同一份基线,交替调用也安全。
    ///
    /// `rect` 的坐路口径、布局变化时的保守行为、成本都与 [`Finder::diff_since_last`]
    /// 一致。
    pub fn diff_since_last_detail(&mut self, rect: Rect) -> Result<DiffResult> {
        let (_, origin) = self.grab_scoped()?;
        // `rect` 是屏幕绝对坐标,而区域直抓产出的帧以 `region` 左上角为原点(见
        // [`Capture::grab_region`] 的契约)。不先减掉帧原点就 `clamp`,任何 x/y 非 0 的
        // `rect` 都会被夹成 0 宽,于是这个方法永远回答"区域从未变化"。
        let hit = rect_intersect(self.frame_rect(origin), rect);
        // 交集已经整到帧内了,不需要再 clamp。
        let r = Rect::new(
            hit.x - origin.0.max(0) as usize,
            hit.y - origin.1.max(0) as usize,
            hit.width,
            hit.height,
        );
        // 帧内坐标 → 屏幕绝对坐标的偏移。注意与 r 的计算同一口径(origin 负值按 0)。
        let (ox, oy) = (origin.0.max(0) as usize, origin.1.max(0) as usize);
        let (count, bbox) = match self.prev_frame.as_ref() {
            // 两帧布局一致(尺寸 + 像素格式)时,下标才对应同一个屏幕位置,可逐像素比。
            Some(prev)
                if prev.width == self.frame.width
                    && prev.height == self.frame.height
                    && prev.format == self.frame.format =>
            {
                let (ro, go, bo) = self.frame.rgb_offsets();
                let (pro, pgo, pbo) = prev.rgb_offsets();
                let sw4 = self.frame.width * 4;
                let pw4 = prev.width * 4;
                let mut diff = 0u32;
                // 变化像素的帧内 min/max 包围盒。diff>0 时必被写入过,初值安全。
                let (mut min_x, mut min_y) = (usize::MAX, usize::MAX);
                let (mut max_x, mut max_y) = (0usize, 0usize);
                for y in r.y..r.y + r.height {
                    for x in r.x..r.x + r.width {
                        let ci = y * sw4 + x * 4;
                        let pi = y * pw4 + x * 4;
                        if self.frame.pixels[ci + ro] != prev.pixels[pi + pro]
                            || self.frame.pixels[ci + go] != prev.pixels[pi + pgo]
                            || self.frame.pixels[ci + bo] != prev.pixels[pi + pbo]
                        {
                            diff += 1;
                            min_x = min_x.min(x);
                            min_y = min_y.min(y);
                            max_x = max_x.max(x);
                            max_y = max_y.max(y);
                        }
                    }
                }
                let bbox = if diff == 0 {
                    None
                } else {
                    Some(Rect::new(
                        min_x + ox,
                        min_y + oy,
                        max_x - min_x + 1,
                        max_y - min_y + 1,
                    ))
                };
                (diff, bbox)
            }
            // 无基线,或布局变了(切换过 region、分辨率改变、换了后端):`r` 是按
            // 当前帧裁剪的,拿它去索引更小的上一帧会越界 panic,同下标也不再指向
            // 同一屏幕位置。保守视为"区域内全部像素都变化",并把当前帧立为新基线。
            _ => {
                let count = (r.width * r.height) as u32;
                // 整片都变:bbox 就是受检的屏幕绝对区域本身(即 hit)。
                let bbox = if count == 0 { None } else { Some(hit) };
                (count, bbox)
            }
        };
        // 当前帧变为下次比较的基线
        // 基线就地更新:缓冲等长时复用上一帧那个 Vec,避免每帧重新分配整帧
        // (1080p BGRA 约 8 MB;实测这次分配+拷贝占了 diff_since_last 的大部分时间)。
        match self.prev_frame.as_mut() {
            Some(prev) if prev.pixels.len() == self.frame.pixels.len() => {
                prev.pixels.copy_from_slice(&self.frame.pixels);
                prev.width = self.frame.width;
                prev.height = self.frame.height;
                prev.format = self.frame.format;
            }
            _ => self.prev_frame = Some(self.frame.clone()),
        }
        Ok(DiffResult {
            changed_pixels: count,
            bbox,
        })
    }

    /// 当前限定区域(若有)。
    pub fn region(&self) -> Option<Rect> {
        self.region
    }

    /// 抓一帧供本次查找使用,返回(画面相对上次是否变化, 该帧左上角的屏幕坐标)。
    ///
    /// 设了 region 且后端支持直接区域抓取([`Capture::grab_region`] 返回
    /// `Some`)时只截该区域——省掉一次整屏拷贝与后续裁剪。此时帧内坐标是**区域
    /// 相对**的,第二个返回值就是需要加回的偏移;不支持则为 `(changed, (0, 0))`,
    /// 行为与旧版"截全屏再按 region 裁剪"完全一致。
    ///
    /// 区域直抓拿的是新缓冲,后端无从报告"这屏和上次一样",所以这里**就地逐字节
    /// 比对补齐**:布局(尺寸 + 通道序)一致且像素全同就回报未变化 —— 否则
    /// "盯着一小块区域反复轮询"这条最该吃到静态帧跳过的路径会让缓存 100% 失效
    /// (实测:连续 3 次查找从 1 次搜索退化成 3 次)。内容相同时留用旧帧,省一次
    /// 整帧写回;代价是这一帧新缓冲白 allocate 一次,由 `grab_region` 的 API 形状决定。
    fn grab_scoped(&mut self) -> Result<(bool, (i32, i32))> {
        if let Some(r) = self.region {
            if let Some(f) = self.capture.grab_region(r)? {
                let changed = frame_differs(&self.frame, &f);
                if changed {
                    self.frame = f;
                    // 帧换了,find_on_screen 上次缓存的命中属于旧帧,必须作废。
                    // 其他入口(find_all / find_color / find_many / diff)不写缓存,
                    // 却都会经由这里换掉 self.frame;不在这一步清,下次 find_on_screen
                    // 会因 changed=false 命中旧缓存,拿上上帧的坐标回答当前画面。
                    self.cache_key = None;
                    self.cache_result = None;
                    // 颜色缓存同理:帧换了,上次的色块坐标属于旧帧。
                    self.color_cache_key = None;
                    self.color_cache_result = None;
                }
                self.warn_if_region_offscreen((r.x as i32, r.y as i32));
                return Ok((changed, (r.x as i32, r.y as i32)));
            }
        }
        let changed = self.capture.grab_into(&mut self.frame)?;
        if changed {
            // 同上:缓存只在"帧确实没变"时可复用,而帧是否变化由后端回报。
            self.cache_key = None;
            self.cache_result = None;
            self.color_cache_key = None;
            self.color_cache_result = None;
        }
        self.warn_if_region_offscreen((0, 0));
        Ok((changed, (0, 0)))
    }

    /// 当前帧在**屏幕绝对坐标**下覆盖的矩形。全屏抓取时原点 (0,0);
    /// 区域直抓时帧就是那张局部图,原点就是 `region` 左上角。
    fn frame_rect(&self, origin: (i32, i32)) -> Rect {
        Rect::new(
            origin.0.max(0) as usize,
            origin.1.max(0) as usize,
            self.frame.width,
            self.frame.height,
        )
    }

    /// region 与刚抓到的画面**完全不相交**时提示一次(开 feature `tracing` 才有输出)。
    ///
    /// 这是"region 坐标写错了"最典型的表现:结果只是安静的 `None`,与"屏幕上确实
    /// 没有该模板"无从区分。这里**不返回 `Err`**:`None` 本来就是合法结果,而副屏 /
    /// 窗口后端的坐标原点未必从 (0,0) 开始,把"暂时不相交"判成错误会打断合法的轮询脚本。
    fn warn_if_region_offscreen(&mut self, origin: (i32, i32)) {
        let Some(r) = self.region else {
            return;
        };
        if self.frame.width == 0 || self.frame.height == 0 {
            return; // 还没抓到有效帧,谈不上"不相交"
        }
        // 两边必须在同一个坐标空间里比:帧可能是区域相对的(见 `frame_rect`)。
        let c = rect_intersect(self.frame_rect(origin), r);
        if (c.width != 0 && c.height != 0) || self.region_offscreen_warned {
            return;
        }
        self.region_offscreen_warned = true;
        px_warn!(
            region = format!("({},{},{}x{})", r.x, r.y, r.width, r.height),
            frame = format!("{}x{}", self.frame.width, self.frame.height),
            backend = self.capture.backend(),
            "region 与抓到的画面完全不相交,该区域不会有任何命中:检查坐标是否写错,或目标是否在另一块显示器上",
        );
    }

    /// 本次搜索应在帧内哪个矩形上进行。
    fn search_rect(&self, origin: (i32, i32)) -> Rect {
        if origin == (0, 0) {
            self.region.unwrap_or_else(|| self.frame.full_rect())
        } else {
            // 帧本身就是 region,整帧搜索即等价于旧的"全屏 + region 裁剪"
            self.frame.full_rect()
        }
    }

    /// 在 [`grab_scoped`](Self::grab_scoped) 产出的帧上查模板,结果换算为屏幕绝对坐标。
    ///
    /// 能走 [`Matcher::find`] 就走:`find_in` 的**默认实现**是"裁剪子帧 + 拷贝",
    /// 没覆写它的匹配器(如 `CorrMatcher`)在整屏帧上会白拷一帧(1080p 约 8MB)。
    /// 只有"全屏帧 + 限定区域"才真的需要 `find_in` 收窄范围。
    fn search(&self, tpl: &Template, origin: (i32, i32)) -> Option<Match> {
        let mut m = if origin != (0, 0) {
            // 帧本身就是 region,整帧搜即等价于旧的"全屏 + region 裁剪"
            self.matcher.find(&self.frame, tpl)?
        } else {
            match self.region {
                Some(r) => self.matcher.find_in(&self.frame, tpl, r)?,
                None => self.matcher.find(&self.frame, tpl)?,
            }
        };
        m.x += origin.0;
        m.y += origin.1;
        Some(m)
    }

    /// 设置/清除限定区域(`None`=整屏)。会作废内部结果缓存。
    pub fn set_region(&mut self, region: Option<Rect>) {
        self.region = region;
        self.cache_key = None;
        self.cache_result = None;
        self.color_cache_key = None;
        self.color_cache_result = None;
        // `diff_since_last` 的基线也要一起作废:它的布局判定只看尺寸与通道序,
        // **不含帧原点**。同尺寸平移 region 时(如 (0,0,24,24) → (100,100,24,24)),
        // 旧基线与新帧尺寸一致,逐像素比的就是两块**不同的屏幕区域** —— 明明整片
        // 都换了,却按"内容相同"回报 0(实测)。置空后下一次调用走"无基线"分支,
        // 返回区域内全部像素数,正是文档承诺的"切换过 region 时保守视为全变";
        // 代价只是切换后第一次多报一次全变,此后照常计数。
        self.prev_frame = None;
        // 新区域重新给一次不相交提示的机会(见 `warn_if_region_offscreen`)。
        self.region_offscreen_warned = false;
    }

    /// 缓存键 = 模板内容指纹 ^ 区域指纹 ^ **帧几何(尺寸 + 通道序)**。
    ///
    /// 几何必须进键:分辨率变了而键不变时,会直接返回上一个布局下算出的坐标。唯一
    /// 能走到这一步的是 DXGI:重建复制对象后、系统还没推新帧的那一帧,后端会改写
    /// `dst` 却回报"画面未变"(`capture_dxgi::grab_into` 已经同时把这个回报修成"已变",
    /// 这里是兜同一类问题的第二道防线)。
    fn key_of(&self, tpl: &Template) -> u64 {
        tpl.content_key() ^ self.layout_key()
    }

    /// 颜色搜索缓存键 = spec(rgb+tolerance) ^ min_area ^ 布局键(region + 帧几何)。
    fn color_key_of(&self, spec: &ColorSpec, min_area: usize) -> u64 {
        let c = (spec.rgb[0] as u64)
            ^ (spec.rgb[1] as u64).rotate_left(8)
            ^ (spec.rgb[2] as u64).rotate_left(16)
            ^ (spec.tolerance as u64).rotate_left(24)
            ^ (min_area as u64).rotate_left(32);
        c ^ self.layout_key()
    }

    /// region 指纹 ^ 帧几何(尺寸 + 通道序),模板键与颜色键共用这一半。
    fn layout_key(&self) -> u64 {
        let rk = match self.region {
            None => 0u64,
            Some(r) => {
                (r.x as u64).wrapping_mul(1000003)
                    ^ (r.y as u64).wrapping_mul(7349287)
                    ^ (r.width as u64).wrapping_mul(911)
                    ^ (r.height as u64)
            }
        };
        let g = (self.frame.width as u64).wrapping_mul(2654435761)
            ^ (self.frame.height as u64).wrapping_mul(40503)
            ^ match self.frame.format {
                PixelFormat::Rgba8 => 1,
                PixelFormat::Bgra8 => 2,
            };
        rk.rotate_left(32) ^ g.rotate_left(16)
    }
}

/// 两个**绝对坐标**矩形的交集;不相交时 `width`/`height` 为 0。
///
/// 减法和加法全用 `saturating_*`:`Rect` 字段是 `usize`,写歪一个 `(usize::MAX, ..)`
/// 也不该在 release 下静默回绕成"相交"。另外 `x1` 并不保证 `>= x0`(例如
/// 一个宽为 0 的矩形完全落在另一个之外),所以相减必须饱和。
fn rect_intersect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.x.saturating_add(a.width).min(b.x.saturating_add(b.width));
    let y1 =
        a.y.saturating_add(a.height)
            .min(b.y.saturating_add(b.height));
    Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

/// 两帧内容是否不同。
///
/// 布局(尺寸 + 通道序)不一致时**必然算不同**:下标不再一一对应,没有可比性
/// (与 [`Finder::diff_since_last`] 遇到布局变化时"保守视为全变"同一口径)。
fn frame_differs(prev: &Frame, next: &Frame) -> bool {
    prev.width != next.width
        || prev.height != next.height
        || prev.format != next.format
        || prev.pixels != next.pixels
}

/// [`Finder`] 的构建器。
pub struct FinderBuilder {
    capture: Option<CaptureKind>,
    matcher: Option<MatchKind>,
    region: Option<Rect>,
}

impl FinderBuilder {
    pub fn capture(mut self, k: CaptureKind) -> Self {
        self.capture = Some(k);
        self
    }
    pub fn matcher(mut self, k: MatchKind) -> Self {
        self.matcher = Some(k);
        self
    }
    /// 限定查找区域(绝对像素坐标),之后的 `find_*` 只在此范围内搜索。
    /// 接受 [`Rect`] 或 `(x, y, width, height)` 元组。
    pub fn region(mut self, r: impl Into<Rect>) -> Self {
        self.region = Some(r.into());
        self
    }
    // 零后端组合(非 Windows 且未开 capture-xcap)下 CaptureKind 退化为空枚举,
    // 下面的 match 永不可达是类型系统的正确结论,不是缺陷:压掉对应告警。
    #[cfg_attr(
        not(feature = "capture-xcap"),
        allow(unreachable_code, unused_variables)
    )]
    pub fn build(self) -> Result<Finder> {
        // 无 capture-xcap 时必须显式指定后端,否则下面的 match 无默认值可退。
        #[cfg(feature = "capture-xcap")]
        let kind = self.capture.unwrap_or(CaptureKind::Monitor);
        #[cfg(not(feature = "capture-xcap"))]
        let kind = self.capture.ok_or_else(|| {
            crate::Error::capture("no capture backend: enable a capture-* feature")
        })?;
        let capture: Box<dyn Capture> = match kind {
            #[cfg(feature = "capture-xcap")]
            CaptureKind::Monitor => Box::new(XCapCapture::primary()?),
            #[cfg(all(windows, feature = "capture-gdi"))]
            CaptureKind::Gdi => Box::new(crate::capture_gdi::GdiCapture::new_primary()?),
            #[cfg(all(windows, feature = "capture-dxgi"))]
            CaptureKind::Dxgi => Box::new(
                crate::capture_dxgi::DxgiCapture::new_primary()
                    .ok_or_else(|| Error::capture("DXGI desktop duplication unavailable"))?,
            ),
            #[cfg(all(windows, feature = "capture-window"))]
            CaptureKind::Window(h) => Box::new(crate::capture_window::WindowCapture::new(h)?),
            #[cfg(all(windows, feature = "capture-window"))]
            CaptureKind::WindowByTitle(ref title) => {
                Box::new(crate::capture_window::WindowCapture::from_title(title)?)
            }
            #[cfg(all(windows, any(feature = "capture-gdi", feature = "capture-dxgi")))]
            CaptureKind::Auto => auto_capture()?,
        };
        let matcher: Box<dyn Matcher> =
            match self.matcher.unwrap_or(MatchKind::Rgb { tolerance: 25 }) {
                MatchKind::Rgb { tolerance } => Box::new(RgbMatcher::new(tolerance)),
                #[cfg(feature = "match-corr")]
                MatchKind::Corr => Box::new(CorrMatcher::new()),
                #[cfg(feature = "match-corr")]
                MatchKind::CorrWith(cfg) => Box::new(CorrMatcher::with_config(cfg)),
            };
        let mut f = Finder::new(capture, matcher);
        f.region = self.region;
        Ok(f)
    }
}

/// 依次尝试 DXGI → GDI → xcap,返回第一个可用的。
///
/// 三档现在都可能失败:`build()` 会把失败上抛(不会悄悄留下一个抓不到画面的
/// 残废实例),下一档因此真的可达。注:默认 feature 组合下只要 `capture-gdi`
/// 编进来且显示会话正常,通常仍走不到 xcap 那一档。
#[cfg(all(windows, any(feature = "capture-gdi", feature = "capture-dxgi")))]
fn auto_capture() -> Result<Box<dyn Capture>> {
    #[cfg(feature = "capture-dxgi")]
    if let Some(c) = crate::capture_dxgi::DxgiCapture::new_primary() {
        return Ok(Box::new(c));
    }
    // gdi + xcap 同编:GDI 成功就早返回,失败则往下落到 xcap。
    #[cfg(all(feature = "capture-gdi", feature = "capture-xcap"))]
    if let Ok(c) = crate::capture_gdi::GdiCapture::new_primary() {
        return Ok(Box::new(c));
    }
    // 下面三个块互斥,编译期恰好剩一个当尾表达式(不用 return,免得 needless_return;
    // 也不能全都编,否则后两个会 unreachable)。
    #[cfg(feature = "capture-xcap")]
    {
        Ok(Box::new(XCapCapture::primary()?))
    }
    // 有 gdi 但没 xcap:GDI 是最后一档,失败原因(如 CreateDC)直接用 map/? 上抛,
    // 而不是谎报"没有后端"。
    #[cfg(all(feature = "capture-gdi", not(feature = "capture-xcap")))]
    {
        crate::capture_gdi::GdiCapture::new_primary().map(|c| Box::new(c) as Box<dyn Capture>)
    }
    // 只剩 DXGI 一档(既没 gdi 也没 xcap)时才会走到这里。
    #[cfg(not(any(feature = "capture-gdi", feature = "capture-xcap")))]
    {
        Err(crate::Error::capture(
            "no capture backend available (only DXGI was compiled and it found no adapter)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::Cell;
    use std::rc::Rc;
    #[cfg(feature = "tracing")]
    use std::sync::{Arc, Mutex};

    const W: usize = 32;
    const H: usize = 32;

    /// 造一帧:可选在 (10,10) 贴一块 8x8 纯红(全部平台可跑,不碰真屏幕)。
    fn frame(with_target: bool) -> Frame {
        let mut px = vec![0u8; W * H * 4];
        if with_target {
            for y in 10..18 {
                for x in 10..18 {
                    let i = (y * W + x) * 4;
                    px[i] = 255;
                    px[i + 1] = 0;
                    px[i + 2] = 0;
                    px[i + 3] = 255;
                }
            }
        }
        Frame::rgba8(W, H, px)
    }

    /// 按脚本序列出帧的 mock 后端:第 i 次 grab 用 `present[i]` 决定有无目标,
    /// 序列耗尽后重复最后一项;同时统计被调用了多少次。
    struct SeqCapture {
        present: Vec<bool>,
        grabs: usize,
    }

    impl Capture for SeqCapture {
        fn grab(&mut self) -> Result<Frame> {
            let i = self.grabs.min(self.present.len() - 1);
            self.grabs += 1;
            Ok(frame(self.present[i]))
        }

        fn backend(&self) -> &'static str {
            "mock"
        }
    }

    fn target_tpl() -> Template {
        Template::from_rgb([255, 0, 0].repeat(8 * 8), 8, 8)
    }

    /// 只关心"被拍了多少次"的 mock。用它钉【次数】而不是结果:
    /// "只看一眼"写进文档了,那循环三圈再返回 None 就是违约,而光看返回值看不出来。
    struct CountCap {
        target: bool,
        grabs: Rc<Cell<usize>>,
    }

    impl Capture for CountCap {
        fn grab(&mut self) -> Result<Frame> {
            self.grabs.set(self.grabs.get() + 1);
            Ok(frame(self.target))
        }

        fn backend(&self) -> &'static str {
            "mock"
        }
    }

    fn counter_cap(target: bool) -> (Box<dyn Capture>, Rc<Cell<usize>>) {
        let n = Rc::new(Cell::new(0));
        (
            Box::new(CountCap {
                target,
                grabs: n.clone(),
            }),
            n,
        )
    }

    /// 只把事件里的 `op` 字段记下来的假订阅器。它**不多一个依赖**(库里本来就带着
    /// `tracing`),为的是把"进度日志真发得出来"这件事从推断变成看过。
    #[cfg(feature = "tracing")]
    struct EventLog(Arc<Mutex<Vec<String>>>);

    #[cfg(feature = "tracing")]
    impl tracing::Subscriber for EventLog {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            // 本测试不开 span,给个占位号就行。
            tracing::span::Id::from_u64(1)
        }

        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

        fn event(&self, event: &tracing::Event<'_>) {
            struct Pick(Option<String>);
            impl tracing::field::Visit for Pick {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "op" {
                        self.0 = Some(format!("{value:?}"));
                    }
                }
            }
            let mut pick = Pick(None);
            event.record(&mut pick);
            if let Some(op) = pick.0 {
                self.0.lock().unwrap().push(op);
            }
        }

        fn enter(&self, _span: &tracing::span::Id) {}

        fn exit(&self, _span: &tracing::span::Id) {}
    }

    fn finder_with(present: Vec<bool>) -> Finder {
        Finder::new(
            Box::new(SeqCapture { present, grabs: 0 }),
            Box::new(RgbMatcher::new(0)),
        )
    }

    #[test]
    fn find_until_hits_after_a_few_misses() {
        let mut f = finder_with(vec![false, false, true]);
        let m = f
            .find_until(
                &target_tpl(),
                Duration::from_secs(5),
                Duration::from_millis(2),
            )
            .expect("mock 不会出错")
            .expect("第 3 帧应命中");
        assert_eq!((m.x, m.y), (10, 10));
    }

    #[test]
    fn find_until_times_out() {
        let mut f = finder_with(vec![false]);
        let m = f
            .find_until(
                &target_tpl(),
                Duration::from_millis(30),
                Duration::from_millis(5),
            )
            .expect("mock 不会出错");
        assert!(m.is_none(), "一直找不到应在超时后返回 None");
    }

    /// cancel 在第 3 次被问时返回 true:应立刻收手,报 Cancelled,而不是继续等到
    /// 命中/超时。同时钉住"每轮搜索前问一次"——命中序列里第 3 帧本会命中,但取消
    /// 发生在那一轮搜索之前,优先级更高。
    #[test]
    fn find_until_with_cancel_stops_promptly() {
        let mut f = finder_with(vec![false, false, true]);
        let asks = Rc::new(Cell::new(0usize));
        let asks2 = asks.clone();
        let outcome = f
            .find_until_with(
                &target_tpl(),
                Duration::from_secs(10),
                Duration::from_millis(1),
                || {
                    asks2.set(asks2.get() + 1);
                    asks2.get() >= 3
                },
            )
            .expect("mock 不会出错");
        assert_eq!(outcome, PollOutcome::Cancelled);
        assert_eq!(asks.get(), 3, "取消应在第 3 次询问时生效");
    }

    /// 取消在命中之后才触发:应正常报 Done,取消不抢已经达成的命中。
    #[test]
    fn find_until_with_prefers_hit_over_late_cancel() {
        let mut f = finder_with(vec![true]);
        let outcome = f
            .find_until_with(
                &target_tpl(),
                Duration::from_secs(5),
                Duration::from_millis(1),
                || false,
            )
            .expect("mock 不会出错");
        assert!(matches!(outcome, PollOutcome::Done(_)));
    }

    /// wait_gone_with:目标消失走 Done,取消走 Cancelled。
    #[test]
    fn wait_gone_with_done_and_cancel() {
        let mut f = finder_with(vec![false]); // 第一帧就不见
        let outcome = f
            .wait_gone_with(
                &target_tpl(),
                Duration::from_secs(5),
                Duration::from_millis(1),
                || false,
            )
            .expect("mock 不会出错");
        assert_eq!(outcome, PollOutcome::Done(()));

        let mut f2 = finder_with(vec![true]);
        let outcome2 = f2
            .wait_gone_with(
                &target_tpl(),
                Duration::from_secs(10),
                Duration::from_millis(1),
                || true, // 立刻取消
            )
            .expect("mock 不会出错");
        assert_eq!(outcome2, PollOutcome::Cancelled);
    }

    /// 文档承诺 `Duration::ZERO` 是"只看一眼"。数的是【截了几次屏】:一眼与三眼都
    /// 返回 None,不看次数就钉不住这条。间隔给的是 5 毫秒,循环多转一圈就会多一拍。
    #[test]
    fn zero_timeout_looks_exactly_once() {
        let (cap, n) = counter_cap(false);
        let mut f = Finder::new(cap, Box::new(RgbMatcher::new(0)));
        let m = f
            .find_until(&target_tpl(), Duration::ZERO, Duration::from_millis(5))
            .expect("mock 不会出错");
        assert!(m.is_none(), "屏幕上没目标,看一眼就该是 None");
        assert_eq!(
            n.get(),
            1,
            "timeout=ZERO 只能拍一帧;多拍的那几帧就是把\"看一眼\"悄悄变成了\"等一会儿\""
        );
    }

    /// 同一件事在等消失那一侧:目标就在屏上,看一眼就该答"还在"(false),
    /// 而不是去睡下一个 interval 再看第二眼。
    #[test]
    fn zero_timeout_wait_gone_asks_once() {
        let (cap, n) = counter_cap(true);
        let mut f = Finder::new(cap, Box::new(RgbMatcher::new(0)));
        let gone = f
            .wait_gone(&target_tpl(), Duration::ZERO, Duration::from_millis(5))
            .expect("mock 不会出错");
        assert!(!gone, "目标就在屏上,\"不见了\"只能是假");
        assert_eq!(n.get(), 1, "同理:只看一眼");
    }

    /// 回归:`interval = ZERO` 曾经是"圈间不额外睡"的全速自旋(合法入参打出 100%
    /// 单核)。v0.11 起必须是显式 `Err`,且**一帧都不拍**——拍次数为 0 才证明它真的
    /// 在入口就返回,而不是"进循环转了几圈才报错"。两条公开入口都要钉住。
    #[test]
    fn zero_interval_errors_without_grabbing() {
        let (cap, n) = counter_cap(false);
        let mut f = Finder::new(cap, Box::new(RgbMatcher::new(0)));
        let err = f
            .find_until(&target_tpl(), Duration::from_millis(30), Duration::ZERO)
            .expect_err("ZERO interval 应报错");
        assert!(
            n.get() == 0,
            "应在入口就返回,不该拍任何一帧,grabs={}",
            n.get()
        );
        let text = err.to_string();
        assert!(text.contains("interval"), "错误信息要指向 interval: {text}");

        let (cap2, n2) = counter_cap(true);
        let mut f2 = Finder::new(cap2, Box::new(RgbMatcher::new(0)));
        assert!(
            f2.wait_gone(&target_tpl(), Duration::from_millis(30), Duration::ZERO)
                .is_err(),
            "wait_gone 同口径"
        );
        assert_eq!(n2.get(), 0, "同理一帧都不拍");
    }

    /// 上一轮只能证明"开了 feature 能编译",这条证明**真收得到**:阈值压到 2 毫秒、
    /// 预算 30 毫秒,当场就该看到 `poll_progress`。装的是本文件那个假订阅器,没加依赖。
    #[cfg(feature = "tracing")]
    #[test]
    fn poll_progress_really_emits() {
        let ops = Arc::new(Mutex::new(Vec::new()));
        let (cap, _n) = counter_cap(false);
        let mut f = Finder::new(cap, Box::new(RgbMatcher::new(0)));
        tracing::subscriber::with_default(EventLog(ops.clone()), || {
            f.poll(
                &target_tpl(),
                Duration::from_millis(30),
                Duration::from_millis(1),
                true,
                Duration::from_millis(2),
                || false, // 这条测的是进度日志,不取消
            )
            .expect("mock 不会出错");
        });
        let got = ops.lock().unwrap().clone();
        // 比的是【全等】而不是包含:"poll_progress_x" 也算 contains,那样这条测试
        // 对名字完全不敏感(实测把 op 改坏也照样绿),就退化成"发了点东西"而不是"发了这条"。
        assert!(
            got.iter().any(|o| o.trim_matches('"') == "poll_progress"),
            "等了 30 毫秒、进度阈值 2 毫秒,却一条 poll_progress 也没收到(实际收到: {got:?})"
        );
    }

    #[test]
    fn wait_gone_returns_true_and_false() {
        // 目标先出现后消失 -> 等消失成功
        let mut f = finder_with(vec![true, true, false]);
        assert!(f
            .wait_gone(
                &target_tpl(),
                Duration::from_secs(5),
                Duration::from_millis(2)
            )
            .unwrap());
        // 目标一直在 -> 超时失败
        let mut f2 = finder_with(vec![true]);
        assert!(!f2
            .wait_gone(
                &target_tpl(),
                Duration::from_millis(30),
                Duration::from_millis(5)
            )
            .unwrap());
    }

    #[test]
    fn find_color_on_screen_high_level_entry() {
        let mut f = finder_with(vec![true]);
        let blobs = f
            .find_color_on_screen(&ColorSpec::new(255, 0, 0, 10), 32)
            .unwrap();
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].bounds, Rect::new(10, 10, 8, 8));
        assert_eq!(blobs[0].area, 64);
        // region 限定时,区域外的色块不可见
        f.set_region(Some(Rect::new(0, 20, 32, 12)));
        assert!(f
            .find_color_on_screen(&ColorSpec::new(255, 0, 0, 10), 1)
            .unwrap()
            .is_empty());
    }

    /// 区域帧:24x24,一块 8x8 纯红贴在帧内 (4,5)。
    fn region_frame() -> Frame {
        let (w, h) = (24usize, 24usize);
        let mut px = vec![0u8; w * h * 4];
        for y in 5..13 {
            for x in 4..12 {
                let i = (y * w + x) * 4;
                px[i] = 255;
                px[i + 3] = 255;
            }
        }
        Frame::rgba8(w, h, px)
    }

    /// 支持区域截取的后端:全屏帧里故意没有目标,只有区域帧里有。
    struct RegionCap {
        region_grabs: Rc<Cell<usize>>,
        full_grabs: Rc<Cell<usize>>,
    }

    impl Capture for RegionCap {
        fn grab(&mut self) -> Result<Frame> {
            self.full_grabs.set(self.full_grabs.get() + 1);
            Ok(frame(false))
        }

        fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
            assert_eq!(
                (r.x, r.y, r.width, r.height),
                (20, 16, 24, 24),
                "应收到屏幕绝对坐标区域"
            );
            self.region_grabs.set(self.region_grabs.get() + 1);
            Ok(Some(region_frame()))
        }

        fn backend(&self) -> &'static str {
            "mock-region"
        }
    }

    fn region_finder() -> (Finder, Rc<Cell<usize>>, Rc<Cell<usize>>) {
        let (rg, fg) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let mut f = Finder::new(
            Box::new(RegionCap {
                region_grabs: rg.clone(),
                full_grabs: fg.clone(),
            }),
            Box::new(RgbMatcher::new(0)),
        );
        f.set_region(Some(Rect::new(20, 16, 24, 24)));
        (f, rg, fg)
    }

    /// region + 支持区域截取的后端:只截区域,且结果换算回屏幕绝对坐标。
    #[test]
    fn region_prefers_backend_region_grab() {
        let (mut f, rg, fg) = region_finder();
        let m = f
            .find_on_screen(&target_tpl())
            .unwrap()
            .expect("区域内应命中");
        // 帧内 (4,5) + 区域原点 (20,16)
        assert_eq!((m.x, m.y), (24, 21), "应返回屏幕绝对坐标");
        assert_eq!(rg.get(), 1);
        assert_eq!(fg.get(), 0, "能只截区域时不应再截全屏");
    }

    /// find_all / find_color 两条入口在区域截图下也必须给出绝对坐标。
    #[test]
    fn region_grab_shifts_all_and_color_results() {
        let (mut f, rg, _) = region_finder();

        let all = f.find_all_on_screen(&target_tpl(), 0).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].x, all[0].y), (24, 21));

        let blobs = f
            .find_color_on_screen(&ColorSpec::new(255, 0, 0, 10), 32)
            .unwrap();
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].bounds, Rect::new(24, 21, 8, 8));
        assert_eq!(blobs[0].area, 64);
        assert_eq!(rg.get(), 2, "两次入口都应走区域路径");
    }

    /// 只记录走了哪个入口的匹配器(没覆写 `find_in` 的匹配器走它会整帧拷贝)。
    struct SpyMatcher {
        finds: Rc<Cell<usize>>,
        find_ins: Rc<Cell<usize>>,
    }

    impl Matcher for SpyMatcher {
        fn find(&self, _frame: &Frame, _tpl: &Template) -> Option<Match> {
            self.finds.set(self.finds.get() + 1);
            Some(Match {
                x: 1,
                y: 2,
                score: 1.0,
            })
        }

        fn find_in(&self, _frame: &Frame, _tpl: &Template, _region: Rect) -> Option<Match> {
            self.find_ins.set(self.find_ins.get() + 1);
            Some(Match {
                x: 1,
                y: 2,
                score: 1.0,
            })
        }
    }

    fn spy() -> (SpyMatcher, Rc<Cell<usize>>, Rc<Cell<usize>>) {
        let (f, i) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        (
            SpyMatcher {
                finds: f.clone(),
                find_ins: i.clone(),
            },
            f,
            i,
        )
    }

    /// 未设 region 时必须走 `find`:走 `find_in` 会让没覆写它的匹配器(如
    /// `CorrMatcher`)白拷一整帧。
    #[test]
    fn no_region_uses_find_not_find_in() {
        let (m, finds, find_ins) = spy();
        let mut f = Finder::new(
            Box::new(SeqCapture {
                present: vec![true],
                grabs: 0,
            }),
            Box::new(m),
        );
        assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());
        assert_eq!((finds.get(), find_ins.get()), (1, 0));
    }

    /// 全屏帧 + 限定区域(后端不支持区域直抓):必须用 `find_in` 收窄范围。
    #[test]
    fn region_without_backend_support_uses_find_in() {
        let (m, finds, find_ins) = spy();
        let mut f = Finder::new(
            Box::new(SeqCapture {
                present: vec![true],
                grabs: 0,
            }),
            Box::new(m),
        );
        f.set_region(Some(Rect::new(2, 3, 8, 8)));
        assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());
        assert_eq!((finds.get(), find_ins.get()), (0, 1));
    }

    /// 区域直抓时帧本身就是 region,再走 `find_in(整帧)` 就是多余的一次拷贝;
    /// 同时坐标仍要换算回屏幕绝对位置。
    #[test]
    fn region_grab_searches_whole_frame_with_find() {
        let (m, finds, find_ins) = spy();
        let mut f = Finder::new(
            Box::new(RegionCap {
                region_grabs: Rc::new(Cell::new(0)),
                full_grabs: Rc::new(Cell::new(0)),
            }),
            Box::new(m),
        );
        f.set_region(Some(Rect::new(20, 16, 24, 24)));
        let hit = f.find_on_screen(&target_tpl()).unwrap().unwrap();
        // 帧内 (1,2) + 区域原点 (20,16)
        assert_eq!((hit.x, hit.y), (21, 18));
        assert_eq!((finds.get(), find_ins.get()), (1, 0));
    }

    /// 区域直抓、内容恒定不变的后端(模拟"盯着一小块静态区域轮询")。
    struct StaticRegion;
    impl Capture for StaticRegion {
        fn grab(&mut self) -> Result<Frame> {
            Ok(Frame::bgra8(32, 32, vec![9u8; 32 * 32 * 4]))
        }
        fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
            Ok(Some(Frame::bgra8(
                r.width,
                r.height,
                vec![9u8; r.width * r.height * 4],
            )))
        }
        fn backend(&self) -> &'static str {
            "mock-static-region"
        }
    }

    /// 回归:region 直抓时后端报不出"没新帧",缓存不能因此 100% 失效。
    #[test]
    fn region_grab_still_uses_static_frame_cache() {
        let (m, finds, find_ins) = spy();
        let mut f = Finder::new(Box::new(StaticRegion), Box::new(m));
        f.set_region(Some(Rect::new(4, 4, 24, 24)));
        assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());
        assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());
        assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());
        assert_eq!(
            (finds.get(), find_ins.get()),
            (1, 0),
            "画面逐字节未变,后两次应复用缓存"
        );
    }

    /// 反过来:帧内容真的变了,绝不能因为"尺寸一样"就当成没变。
    #[test]
    fn region_grab_researches_when_pixels_change() {
        struct TogglingRegion {
            n: usize,
        }
        impl Capture for TogglingRegion {
            fn grab(&mut self) -> Result<Frame> {
                Ok(Frame::bgra8(24, 24, vec![9u8; 24 * 24 * 4]))
            }
            fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
                self.n += 1;
                let v = if self.n.is_multiple_of(2) { 8 } else { 9 };
                Ok(Some(Frame::bgra8(
                    r.width,
                    r.height,
                    vec![v; r.width * r.height * 4],
                )))
            }
        }
        let (m, finds, _) = spy();
        let mut f = Finder::new(Box::new(TogglingRegion { n: 0 }), Box::new(m));
        f.set_region(Some(Rect::new(4, 4, 24, 24)));
        for _ in 0..3 {
            assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());
        }
        assert_eq!(finds.get(), 3, "帧内容交替变化,每次都该重搜");
    }

    /// region 完全落在画面外:语义仍是"没有命中",不是错误(提示走 tracing warn)。
    #[test]
    fn region_fully_offscreen_is_none_not_error() {
        let mut f = finder_with(vec![true]);
        f.set_region(Some(Rect::new(5000, 5000, 64, 64)));
        assert!(
            f.find_on_screen(&target_tpl()).unwrap().is_none(),
            "越界区域应报告无命中,而不是 panic 或 Err"
        );
    }

    /// 回归:`Duration::MAX` 这类加不进当前时刻的超时不该 panic,而是"一直等"。
    /// 目标在第 3 帧出现,所以两条轮询都能自己结束。
    #[test]
    fn oversized_timeout_means_wait_forever_not_panic() {
        let mut f = finder_with(vec![false, false, true]);
        let m = f
            .find_until(&target_tpl(), Duration::MAX, Duration::from_millis(2))
            .expect("mock 不会出错")
            .expect("超时的语义是不限,等到就该返回命中");
        assert_eq!((m.x, m.y), (10, 10));

        let mut f2 = finder_with(vec![true, false]);
        assert!(
            f2.wait_gone(&target_tpl(), Duration::MAX, Duration::from_millis(2))
                .unwrap(),
            "目标消失即返回 true,不应被超大 timeout 炸掉"
        );
    }

    #[test]
    fn find_center_returns_center_coords() {
        // 目标 8x8 贴在 (10,10),中心 = (14, 14)
        let mut f = finder_with(vec![true]);
        let m = f
            .find_center_on_screen(&target_tpl())
            .unwrap()
            .expect("应命中");
        assert_eq!((m.x, m.y), (10 + 8 / 2, 10 + 8 / 2));
    }

    #[test]
    fn diff_since_last_first_call_returns_area() {
        // 首次无基线,应返回全部像素数
        let mut f = finder_with(vec![true]);
        let d = f.diff_since_last(Rect::new(0, 0, 10, 10)).unwrap();
        assert_eq!(d, 100);
    }

    #[test]
    fn diff_since_last_same_frame_returns_zero() {
        // 同一帧连续两次 diff:无变化应为 0
        let mut f = finder_with(vec![true]);
        let _ = f.diff_since_last(Rect::new(0, 0, 32, 32)).unwrap();
        let d = f.diff_since_last(Rect::new(0, 0, 32, 32)).unwrap();
        assert_eq!(d, 0);
    }

    #[test]
    fn diff_since_last_detects_change() {
        // 第一帧无目标(全黑),第二帧有目标(红色块)→ diff > 0
        let mut f = finder_with(vec![false, true]);
        let _ = f.diff_since_last(Rect::new(0, 0, 32, 32)).unwrap();
        let d = f.diff_since_last(Rect::new(0, 0, 32, 32)).unwrap();
        assert!(d > 0, "两帧不同应检出变化,got {}", d);
    }

    /// 每次 grab 输出一帧:在 `blocks` 指定的每块矩形里填 value,其余为背景。
    /// 序列耗尽后重复最后一帧,便于构造"基线 + 变化"两帧场景。
    struct BlockScript {
        frames: Vec<(u8, Vec<Rect>)>,
        n: usize,
    }
    impl Capture for BlockScript {
        fn grab(&mut self) -> Result<Frame> {
            let (value, blocks) = &self.frames[self.n.min(self.frames.len() - 1)];
            self.n += 1;
            let mut px = vec![0u8; W * H * 4];
            for b in blocks {
                for y in b.y..b.y + b.height {
                    for x in b.x..b.x + b.width {
                        let i = (y * W + x) * 4;
                        px[i] = *value;
                        px[i + 3] = 255;
                    }
                }
            }
            Ok(Frame::bgra8(W, H, px))
        }
    }

    #[test]
    fn diff_detail_bbox_matches_changed_block() {
        // 基线全黑;第二帧只在 (5,6) 放 3x2 的块 → bbox 应精确等于该块。
        let mut f = Finder::new(
            Box::new(BlockScript {
                frames: vec![(1, vec![]), (9, vec![Rect::new(5, 6, 3, 2)])],
                n: 0,
            }),
            Box::new(RgbMatcher::new(0)),
        );
        let first = f.diff_since_last_detail(Rect::new(0, 0, W, H)).unwrap();
        assert_eq!(first.changed_pixels, (W * H) as u32);
        assert_eq!(
            first.bbox,
            Some(Rect::new(0, 0, W, H)),
            "无基线应保守报整片"
        );

        let second = f.diff_since_last_detail(Rect::new(0, 0, W, H)).unwrap();
        assert_eq!(second.changed_pixels, 6);
        assert_eq!(second.bbox, Some(Rect::new(5, 6, 3, 2)));
    }

    #[test]
    fn diff_detail_no_change_gives_none_bbox() {
        let mut f = Finder::new(
            Box::new(BlockScript {
                frames: vec![(7, vec![Rect::new(4, 4, 5, 5)])],
                n: 0,
            }),
            Box::new(RgbMatcher::new(0)),
        );
        let _ = f.diff_since_last_detail(Rect::new(0, 0, W, H)).unwrap();
        let d = f.diff_since_last_detail(Rect::new(0, 0, W, H)).unwrap();
        assert_eq!(d.changed_pixels, 0);
        assert_eq!(d.bbox, None, "无变化时 bbox 必须是 None");
    }

    #[test]
    fn diff_detail_bbox_is_union_of_separate_blocks() {
        // 两处相距很远的块都变了 → bbox 是能包住两者的最小矩形。
        let mut f = Finder::new(
            Box::new(BlockScript {
                frames: vec![
                    (1, vec![]),
                    (9, vec![Rect::new(2, 3, 2, 2), Rect::new(20, 25, 3, 4)]),
                ],
                n: 0,
            }),
            Box::new(RgbMatcher::new(0)),
        );
        let _ = f.diff_since_last_detail(Rect::new(0, 0, W, H)).unwrap();
        let d = f.diff_since_last_detail(Rect::new(0, 0, W, H)).unwrap();
        assert_eq!(d.changed_pixels, 16);
        assert_eq!(d.bbox, Some(Rect::new(2, 3, 21, 26)));
    }

    #[test]
    fn diff_detail_bbox_is_clipped_and_offset_under_region_grab() {
        // 区域直抓:帧以 region 左上角为原点,bbox 必须换算回屏幕绝对坐标,
        // 且只统计落在受检 rect 内的变化像素。
        struct OffsetRegion {
            n: usize,
        }
        impl Capture for OffsetRegion {
            fn grab(&mut self) -> Result<Frame> {
                Ok(Frame::bgra8(40, 30, vec![0u8; 40 * 30 * 4]))
            }
            fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
                self.n += 1;
                let mut px = vec![0u8; r.width * r.height * 4];
                if self.n == 2 {
                    // 帧内 (3,4) 起 2x2 的块 → 屏幕 (1003, 404)
                    for y in 4..6 {
                        for x in 3..5 {
                            let i = (y * r.width + x) * 4;
                            px[i] = 9;
                            px[i + 3] = 255;
                        }
                    }
                }
                Ok(Some(Frame::bgra8(r.width, r.height, px)))
            }
        }
        let mut f = Finder::new(
            Box::new(OffsetRegion { n: 0 }),
            Box::new(RgbMatcher::new(0)),
        );
        let reg = Rect::new(1000, 400, 40, 30);
        f.set_region(Some(reg));
        let _ = f.diff_since_last_detail(reg).unwrap();
        let d = f.diff_since_last_detail(reg).unwrap();
        assert_eq!(d.changed_pixels, 4);
        assert_eq!(d.bbox, Some(Rect::new(1003, 404, 2, 2)));
    }

    /// 支持 `grab_region`、按请求尺寸给帧的 mock(真实后端切换区域时帧尺寸会变)。
    struct RegionCapture;
    impl Capture for RegionCapture {
        fn grab(&mut self) -> Result<Frame> {
            Ok(Frame::bgra8(64, 64, vec![9u8; 64 * 64 * 4]))
        }
        fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
            Ok(Some(Frame::bgra8(
                r.width,
                r.height,
                vec![9u8; r.width * r.height * 4],
            )))
        }
    }

    #[test]
    fn diff_since_last_survives_region_resize() {
        // 回归:先在 8x8 小区域建基线(上一帧仅 256 像素),再切到 64x64 大区域,
        // 用大帧的下标去索引小帧缓冲会越界 panic。
        let mut f = Finder::new(Box::new(RegionCapture), Box::new(RgbMatcher::new(0)));
        f.set_region(Some(Rect::new(0, 0, 8, 8)));
        let _ = f.diff_since_last(Rect::new(0, 0, 8, 8)).unwrap();

        f.set_region(Some(Rect::new(0, 0, 64, 64)));
        let d = f.diff_since_last(Rect::new(0, 0, 16, 16)).unwrap();
        assert_eq!(d, 16 * 16, "两帧布局不同应保守报告整片变化");

        // 基线已重建为同一布局,内容未变时应回到 0
        let d2 = f.diff_since_last(Rect::new(0, 0, 16, 16)).unwrap();
        assert_eq!(d2, 0);
    }

    #[test]
    fn diff_since_last_rebaselines_on_same_size_region_shift() {
        // 回归:region 只**平移**、尺寸不变时,旧基线里的像素属于另一块屏幕区域。
        // 若布局判定只看 width/height/format 就逐像素比,会把"整片都换了"错报成 0。
        // 用"对任意 region 都返回同样内容"的后端最能暴露这点:内容真的完全一致,
        // 唯一能证明"换了区域"的线索就是原点。
        struct AnyRegion;
        impl Capture for AnyRegion {
            fn grab(&mut self) -> Result<Frame> {
                Ok(Frame::bgra8(24, 24, vec![7u8; 24 * 24 * 4]))
            }
            fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
                Ok(Some(Frame::bgra8(
                    r.width,
                    r.height,
                    vec![7u8; r.width * r.height * 4],
                )))
            }
        }
        let mut f = Finder::new(Box::new(AnyRegion), Box::new(RgbMatcher::new(0)));
        f.set_region(Some(Rect::new(0, 0, 24, 24)));
        assert_eq!(f.diff_since_last(Rect::new(0, 0, 24, 24)).unwrap(), 576);

        // 同尺寸平移到 (100,100):旧基线必须作废,保守报告整片变化。
        f.set_region(Some(Rect::new(100, 100, 24, 24)));
        assert_eq!(
            f.diff_since_last(Rect::new(100, 100, 24, 24)).unwrap(),
            576,
            "同尺寸平移 region 后不得拿旧区域的像素当基线"
        );

        // 新基线已按新原点重建,内容未变时回到正常计数。
        assert_eq!(f.diff_since_last(Rect::new(100, 100, 24, 24)).unwrap(), 0);
    }

    /// 区域直抓、且**帧内容会随调用次数改变**的后端。区域原点非 0,专门用来踩
    /// "局部帧 vs 绝对 rect"这个坐标空间坑。
    struct ShiftedRegion {
        n: Cell<usize>,
    }
    impl Capture for ShiftedRegion {
        fn grab(&mut self) -> Result<Frame> {
            Ok(Frame::bgra8(32, 32, vec![9u8; 32 * 32 * 4]))
        }
        fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
            let mut px = vec![9u8; r.width * r.height * 4];
            // 从第二次抓取起,把**帧内**(2,3) 起 6x4 一小块改掉,模拟"区域里有东西动了"。
            if self.n.get() >= 1 {
                for y in 3..3 + 4 {
                    for x in 2..2 + 6 {
                        px[(y * r.width + x) * 4] = 1;
                    }
                }
            }
            self.n.set(self.n.get() + 1);
            Ok(Some(Frame::bgra8(r.width, r.height, px)))
        }
    }

    /// 回归:`rect` 是**屏幕绝对坐标**,而区域直抓产出的帧以 region 左上角为原点。
    /// 不先减掉帧原点就 clamp,任何 x/y 非 0 的 rect 都会被夹成 0 宽,于是
    /// `diff_since_last` 永远回答"这片区域从未变化"。
    #[test]
    fn diff_since_last_takes_absolute_rect_under_region_grab() {
        let mut f = Finder::new(
            Box::new(ShiftedRegion { n: Cell::new(0) }),
            Box::new(RgbMatcher::new(0)),
        );
        let reg = Rect::new(1000, 400, 40, 30);
        f.set_region(Some(reg));
        // 首次无基线:保守报告整片变化,面积取请求的 rect。
        assert_eq!(f.diff_since_last(reg).unwrap(), 40 * 30);
        // 第二次帧里 (2,3) 起 6x4 变了 —— 应数出 24 个像素,而不是 0。
        assert_eq!(f.diff_since_last(reg).unwrap(), 24);
        // 只问没动的那一小块(绝对坐标),应为 0。
        assert_eq!(f.diff_since_last(Rect::new(1000, 410, 8, 8)).unwrap(), 0);
    }

    /// 同一个坐标空间问题的另一面:区域直抓时拿绝对 region 去 clamp 局部帧,
    /// 会得出"完全不相交",于是每次轮询都打一条误导性的 tracing 警告。
    #[test]
    fn region_grab_with_offset_does_not_flag_offscreen() {
        let mut f = Finder::new(
            Box::new(ShiftedRegion { n: Cell::new(0) }),
            Box::new(RgbMatcher::new(0)),
        );
        f.set_region(Some(Rect::new(1000, 400, 40, 30)));
        let _ = f.find_on_screen(&target_tpl());
        assert!(
            !f.region_offscreen_warned,
            "帧本身就是该区域抓来的,不该被判成与画面不相交"
        );
    }

    /// 可由测试控制"当前画面有无目标"与"是否有新帧"的后端。`grab_into` 在
    /// dirty=false 时回报"画面未变"且不碰 dst,模拟 DXGI 的 WAIT_TIMEOUT。
    struct DirtyCap {
        present: Rc<Cell<bool>>,
        dirty: Rc<Cell<bool>>,
    }

    impl Capture for DirtyCap {
        fn grab(&mut self) -> Result<Frame> {
            Ok(frame(self.present.get()))
        }
        fn grab_into(&mut self, dst: &mut Frame) -> Result<bool> {
            if self.dirty.get() {
                *dst = frame(self.present.get());
                self.dirty.set(false);
                Ok(true)
            } else {
                Ok(false)
            }
        }
        fn backend(&self) -> &'static str {
            "mock-dirty"
        }
    }

    /// 回归:`find_all_on_screen` 等其他入口也会换掉 `self.frame`,但它们不写
    /// `find_on_screen` 的结果缓存。若换帧时不作废缓存,下一次 `find_on_screen`
    /// 会在 changed=false 时拿旧帧的命中回答当前画面 —— 对自动化就是"点错地方"。
    #[test]
    fn frame_update_by_other_entry_invalidates_find_cache() {
        let present = Rc::new(Cell::new(true));
        let dirty = Rc::new(Cell::new(true));
        let cap = DirtyCap {
            present: present.clone(),
            dirty: dirty.clone(),
        };
        let mut f = Finder::new(Box::new(cap), Box::new(RgbMatcher::new(0)));

        // 1) 首次查找命中,结果进缓存。
        assert!(f.find_on_screen(&target_tpl()).unwrap().is_some());

        // 2) 目标从画面消失,由另一个入口抓到这帧并给出正确结果(空)。
        present.set(false);
        dirty.set(true);
        assert!(f.find_all_on_screen(&target_tpl(), 0).unwrap().is_empty());

        // 3) 帧没再变,但缓存属于第 1) 步的旧帧,必须回答 None。
        assert!(
            f.find_on_screen(&target_tpl()).unwrap().is_none(),
            "其他入口更新帧后,find_on_screen 不得复用过期命中"
        );
    }

    /// 颜色搜索缓存:画面未变时复用上次色块(通过直接改写缓存帧来验证"确实跳过了重扫"),
    /// spec 变化则键不同、必须重扫。
    #[test]
    fn find_color_cache_reuses_when_unchanged() {
        let dirty = Rc::new(Cell::new(true));
        let cap = DirtyCap {
            present: Rc::new(Cell::new(true)),
            dirty: dirty.clone(),
        };
        let mut f = Finder::new(Box::new(cap), Box::new(RgbMatcher::new(0)));
        let spec = ColorSpec::new(255, 0, 0, 8);

        let first = f.find_color_on_screen(&spec, 1).unwrap();
        assert_eq!(first.len(), 1, "(10,10) 的 8x8 红块应命中");

        // 抹掉缓存帧里的红块,但后端仍报"未变"(dirty=false 不改 dst)。
        // 若缓存生效,第二次应复用旧结果,而不是重扫被改写的帧。
        for p in f.frame.pixels.as_chunks_mut::<4>().0 {
            p[0] = 0;
            p[1] = 0;
            p[2] = 0;
            p[3] = 255;
        }
        let second = f.find_color_on_screen(&spec, 1).unwrap();
        assert_eq!(second, first, "画面未变时应复用缓存,不重扫被改写的帧");

        // 换 spec:键不同 → 重扫,此刻帧已抹黑,绿块找不到。
        let green = ColorSpec::new(0, 255, 0, 8);
        assert!(
            f.find_color_on_screen(&green, 1).unwrap().is_empty(),
            "spec 变化必须重扫,不能复用旧颜色结果"
        );
    }

    /// 同一问题的区域直抓分支:`grab_region` 路径换帧时也必须作废缓存。
    #[test]
    fn region_frame_update_invalidates_find_cache() {
        struct DirtyRegion {
            n: Cell<usize>,
        }
        impl Capture for DirtyRegion {
            fn grab(&mut self) -> Result<Frame> {
                Ok(frame(false))
            }
            fn grab_region(&mut self, r: Rect) -> Result<Option<Frame>> {
                let mut px = vec![0u8; r.width * r.height * 4];
                // 第一次有目标,之后没有。
                if self.n.get() == 0 {
                    for y in 4..12 {
                        for x in 4..12 {
                            let i = (y * r.width + x) * 4;
                            px[i] = 255;
                            px[i + 3] = 255;
                        }
                    }
                }
                self.n.set(self.n.get() + 1);
                Ok(Some(Frame::rgba8(r.width, r.height, px)))
            }
            fn backend(&self) -> &'static str {
                "mock-dirty-region"
            }
        }
        let mut f = Finder::new(
            Box::new(DirtyRegion { n: Cell::new(0) }),
            Box::new(RgbMatcher::new(0)),
        );
        f.set_region(Some(Rect::new(20, 16, 24, 24)));
        let tpl = target_tpl();

        assert!(f.find_on_screen(&tpl).unwrap().is_some(), "第一次应有目标");
        // 第二次抓到的是"目标已消失"的帧,由 find_all 消费。
        assert!(f.find_all_on_screen(&tpl, 0).unwrap().is_empty());
        // 第三次帧内容仍是"无目标",缓存不得复活旧命中。
        assert!(
            f.find_on_screen(&tpl).unwrap().is_none(),
            "区域直抓路径换帧后也不得复用过期命中"
        );
    }
}
