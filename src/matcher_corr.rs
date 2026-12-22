//! 基于 `corrmatch` 的高鲁棒匹配器:ZNCC + 金字塔,抗光照/轻微缩放变化。
//!
//! 工作在**灰度**上:把 [`Frame`] 与 [`Template`] 各转一次灰度后交给 corrmatch。
//! 只做**平移匹配**:模板走 `compile_unrotated`,不构建角度模板库。
//! 编译后的模板(金字塔)按 [`Template::content_key`] 缓存在内部,同一模板反复查找
//! 不必重编译;灰度 scratch 亦复用,避免每帧分配。比 [`crate::RgbMatcher`] 慢但更稳。
//! 延迟敏感的场合用 [`CorrMatcher::with_config`] 调 [`CorrConfig`];feature `parallel`
//! 打开时走 corrmatch 的分层并行搜索(结果仍为确定性)。
//!
//! 注意:ZNCC 依赖局部对比度,**纯色/零方差模板**在该度量下无意义,匹配不到属预期。

use std::cell::RefCell;

use crate::frame::{Frame, Rect};
use crate::matcher::{Match, Matcher};
use crate::template::Template;
use crate::Error;

use corrmatch::{
    CompileConfigNoRot, CompiledTemplate, ImageView, MatchConfig, Matcher as CorrInner,
    RotationMode, Template as CorrTemplate,
};

struct Cached {
    key: u64,
    inner: CorrInner,
}

/// 金字塔层数:建到最小边 ~4px 为止(上限 6 层)。
///
/// 与 `compile_rotated` 的行为对齐:rotated 路径会把 `min_dim < 3` 的退化层剔除,
/// 而 `CompileConfigNoRot::default()` 的 `max_levels=6` 会多留一层(如 64px 模板
/// 降到 2x2)。2x2 模板在粗筛层的 ZNCC 几乎没有区分度,容易选错种子。
fn no_rot_levels(w: usize, h: usize) -> usize {
    let mut levels = 0usize;
    let (mut cw, mut ch) = (w, h);
    while levels < 6 && cw.min(ch) >= 4 {
        levels += 1;
        cw /= 2;
        ch /= 2;
    }
    levels.max(1)
}

/// [`CorrMatcher`] 的搜索调参。只暴露对**延迟/命中质量**影响最大、且取值安全的
/// 几个旋钮;其余保持 corrmatch 默认。
///
/// 所有字段都会被夹到合法下限(而非报错),因此不会出现"配了个非法值就永远找
/// 不到"的静默失败。
/// ```
/// use pixhunt::{CorrConfig, CorrMatcher};
///
/// // 已知目标只在附近小范围移动:砍掉深层金字塔 + 缩小精修 ROI,换延迟
/// let m = CorrMatcher::with_config(CorrConfig {
///     max_image_levels: 3,
///     roi_radius: 4,
///     min_score: 0.7,
///     ..CorrConfig::default()
/// });
/// ```
#[derive(Clone, Debug)]
pub struct CorrConfig {
    /// 图像金字塔层数上限(默认 6)。调小 → 粗筛更便宜,但大位移/强缩放场景更易漏。
    pub max_image_levels: usize,
    /// 每层保留的候选束宽(默认 8)。调大更稳但更慢,最小 1。
    pub beam_width: usize,
    /// 逐层精修的 ROI 半径(默认 8)。已知目标位移很小时可调小提速。
    pub roi_radius: usize,
    /// **最终结果**的最低分门槛(默认 `0.5`)。低于此分视为未命中,`score` 取值
    /// `0.0..=1.0`(ZNCC 相似度)。
    ///
    /// 默认给门槛是因为 ZNCC **无目标时也会给出一个峰值**(噪声帧上通常 < 0.4):
    /// 不过滤的话 `find_on_screen` 会把 0.05 的"勉强像"照常返回 `Some`,与
    /// "确实命中"无法区分。v0.11 起默认从"不过滤"改为 `0.5`;要旧行为请显式写
    /// `f32::NEG_INFINITY`,要更强置信写 0.7+。
    ///
    /// 在 pixhunt 侧过滤,不会传给 corrmatch——后者的 `min_score` 是**逐金字塔层**的
    /// 候选门槛,而粗筛层的 ZNCC 分数天然偏低(降采样吃掉了对比度),拿它当最终阈值
    /// 会把真命中整条链路削空。
    pub min_score: f32,
    /// 分层并行搜索(默认跟随 feature `parallel`)。
    ///
    /// 打开需要 corrmatch 的 `rayon` feature,pixhunt 的 `parallel` feature 已代为传导;
    /// 没开该 feature 时这里会被归一为 false。
    pub parallel: bool,
}

impl Default for CorrConfig {
    fn default() -> Self {
        CorrConfig {
            max_image_levels: 6,
            beam_width: 8,
            roi_radius: 8,
            min_score: 0.5,
            parallel: cfg!(feature = "parallel"),
        }
    }
}

impl CorrConfig {
    /// 把非法值夹到安全范围,保证下游 `MatchConfig::validate()` 永不会失败。
    fn sanitize(&self) -> CorrConfig {
        CorrConfig {
            max_image_levels: self.max_image_levels.max(1),
            beam_width: self.beam_width.max(1),
            roi_radius: self.roi_radius.max(1),
            // NaN 保持原样透传:`res.score < NaN` 恒为 false,门槛自然不生效(结果照常
            // 返回),与文档"配错也不静默找不到"的口径一致。默认值是 0.5 之后,
            // 把 NaN 归成 NEG_INFINITY 反而会让文档里"默认 0.5"在写了 NaN 时悄悄变味,
            // 透传则行为完全由 IEEE 比较语义决定,不多一条特例。正无穷钳到 f32::MAX
            // (任何结果都不达标),负无穷保持"不过滤"。
            min_score: match self.min_score {
                v if v.is_nan() => v,
                v if v == f32::INFINITY => f32::MAX,
                v => v,
            },
            // pixhunt 的 `parallel` feature 才会给 corrmatch 传导 rayon;未开该 feature 时
            // 强行置 true 会让下游 validate 报 ParallelUnavailable,find 静默返回 None。
            parallel: self.parallel && cfg!(feature = "parallel"),
        }
    }
}

/// ZNCC 匹配器(内部缓存已编译模板 + 复用的灰度缓冲)。
///
/// 编译产物**只留一个槽**:多模板轮询([`Finder::find_many_on_screen`](crate::Finder::find_many_on_screen))
/// 会每次都重编译,这看起来像 bug,实测却不值得改(`--release`,在小帧——
/// 边长为模板边长 + 8——上测,以隔离编译成本):编译增量 32x32 为 9µs、64x64 为
/// 53µs、128x128 为 171µs、256x256 为 212µs,而同一个 `find` 在 1920x1080 帧上要
/// ~15ms —— 占比不到 2%。换成多槽 LRU 换来的是常驻内存翻倍(编译产物含金字塔),
/// 不划算。
pub struct CorrMatcher {
    cfg: CorrConfig,
    cache: RefCell<Option<Cached>>,
    gray: RefCell<Vec<u8>>,
}

impl CorrMatcher {
    /// 默认配置(纯平移 + corrmatch 默认搜索参数,含 `min_score = 0.5` 的最终门槛)。
    pub fn new() -> Self {
        Self::with_config(CorrConfig::default())
    }

    /// 自定义搜索参数。非法值会被夹到安全下限,不会导致查找静默失败。
    pub fn with_config(cfg: CorrConfig) -> Self {
        CorrMatcher {
            cfg: cfg.sanitize(),
            cache: RefCell::new(None),
            gray: RefCell::new(Vec::new()),
        }
    }

    /// 当前生效的配置。
    pub fn config(&self) -> &CorrConfig {
        &self.cfg
    }

    /// 确保缓存中的编译模板对应当前 `tpl`(内容变了才重编译)。
    fn ensure_compiled(&self, tpl: &Template) -> Option<()> {
        let key = tpl.content_key();
        let mut cache = self.cache.borrow_mut();
        if cache.as_ref().map(|c| c.key) == Some(key) {
            return Some(());
        }
        let corr_tpl = match CorrTemplate::new(tpl.to_gray(), tpl.width, tpl.height) {
            Ok(t) => t,
            Err(_) => {
                px_warn!(
                    op = "corr_compile",
                    "CorrTemplate 构造失败,按未命中返回;请检查模板尺寸与内容(过小/零方差?)"
                );
                return None;
            }
        };
        // 只做平移匹配:走 compile_unrotated,不构建永远用不到的角度模板库;
        // 匹配侧仍显式关闭旋转搜索,与编译产物保持一致。
        let compile_cfg = CompileConfigNoRot {
            max_levels: no_rot_levels(tpl.width, tpl.height),
        };
        let compiled = match CompiledTemplate::compile_unrotated(&corr_tpl, compile_cfg) {
            Ok(c) => c,
            Err(_) => {
                px_warn!(
                    op = "corr_compile",
                    "模板编译失败,按未命中返回;请检查模板尺寸与内容"
                );
                return None;
            }
        };
        let inner = CorrInner::new(compiled).with_config(MatchConfig {
            rotation: RotationMode::Disabled,
            // 已经 `sanitize` 过,下游 `validate()` 不会再报错。
            parallel: self.cfg.parallel,
            max_image_levels: self.cfg.max_image_levels,
            beam_width: self.cfg.beam_width,
            roi_radius: self.cfg.roi_radius,
            ..MatchConfig::default()
        });
        *cache = Some(Cached { key, inner });
        Some(())
    }

    /// 带明确错误的查找入口:模板带掩码时返回 [`Error`],而不是在 release 下静默
    /// 把被掩像素算进 ZNCC(那会给出一个看似正常、实则错误的坐标,自动化会照着它点)。
    ///
    /// [`Matcher::find`] 因为返回 `Option<Match>` 没有错误通道,只能对带掩码模板
    /// 退化为 `None` 并打一条 warn;要拿到具体原因就用这个方法。
    pub fn try_find(&self, frame: &Frame, tpl: &Template) -> crate::Result<Option<Match>> {
        if tpl.mask.is_some() {
            return Err(masked_template_error());
        }
        Ok(self.find_core(frame, tpl))
    }

    /// 带明确错误的多结果查找入口:语义与 [`Matcher::find_all`] 相同,但模板带掩码时
    /// 返回 [`Error`] 而不是静默返回空/错结果。受 topk 精度约束,最多返回 2 个结果。
    pub fn try_find_all(
        &self,
        frame: &Frame,
        tpl: &Template,
        region: Rect,
        max: usize,
    ) -> crate::Result<Vec<Match>> {
        if tpl.mask.is_some() {
            return Err(masked_template_error());
        }
        Ok(self.find_all_core(frame, tpl, region, max))
    }

    /// 真正的单结果匹配(无掩码校验;调用方需先确认 `tpl.mask.is_none()`)。
    fn find_core(&self, frame: &Frame, tpl: &Template) -> Option<Match> {
        self.ensure_compiled(tpl)?;
        frame.to_gray_into(&mut self.gray.borrow_mut());
        let cache = self.cache.borrow();
        let gray = self.gray.borrow();
        let inner = &cache.as_ref()?.inner;
        let view = match ImageView::from_slice(&gray, frame.width, frame.height) {
            Ok(v) => v,
            Err(_) => {
                px_warn!(
                    op = "corr_match",
                    "帧视图构造失败(帧尺寸与缓冲不符?),按未命中返回"
                );
                return None;
            }
        };
        let res = match inner.match_image(view) {
            Ok(r) => r,
            Err(_) => {
                px_warn!(
                    op = "corr_match",
                    "corrmatch 匹配失败,按未命中返回;要具体原因请用 try_find"
                );
                return None;
            }
        };
        if res.score < self.cfg.min_score {
            return None;
        }
        Some(Match {
            x: res.x as i32,
            y: res.y as i32,
            score: res.score,
        })
    }

    /// 多结果匹配:借 corrmatch 的 `match_image_topk` 拿到候选,再按 pixhunt 的契约
    /// 做"最终分数门槛 + 模板尺寸非重叠抑制 + `(y,x)` 升序"后处理。
    ///
    /// # k 的上限为什么是 2
    /// corrmatch 的 `match_image_topk(k)` 在 k>1 时会走内部的 `cfg_for_topk`,把
    /// `beam_width` 从 8 拉到 k、`per_angle_topk` 拉到 k×8。实测(512x512 合成帧、
    /// 两处完全相同的 32x32 目标):k=2 时两者都得满分 1.0、坐标精确;而 k=64 时
    /// 返回的是 4 个分数 0.6 左右的假峰,两个真目标全漏 —— 上游的粗筛参数被拉大
    /// 后精修质量显著下降。因此这里把 k 钉在 2,宁可少返回也不要假峰:
    ///
    /// - `max = 1 / 2`(判"命中是否唯一"的常见用法):k=2 足够,能真正数出两处;
    /// - `max = 0` 或 `max > 2`:受 topk 精度约束,最多只返回 2 个 —— ZNCC 本就不
    ///   适合"找几十个",噪声帧上到处都是伪峰,这正是 `min_score` 默认 0.5 的原因。
    ///
    /// 也试过"迭代 `match_image` + 屏蔽命中区域"想绕开 topk,但任何形式的图像内
    /// 屏蔽(涂 0 / 填均值 / 翻转)都会经金字塔归一化污染整幅图,导致远处的真目标
    /// 分数掉到阈值以下 —— 单结果 `find` 的精度优势无法在迭代中保持。
    fn find_all_core(&self, frame: &Frame, tpl: &Template, region: Rect, max: usize) -> Vec<Match> {
        if self.ensure_compiled(tpl).is_none() {
            return Vec::new();
        }
        let r = frame.clamp(region);
        let sub = frame.crop(r);
        sub.to_gray_into(&mut self.gray.borrow_mut());
        // topk 精度只在 k<=2 时有保证(见上文),max 再大也只取 2 个候选。
        // max=0 表示不限,同样按 2 处理(不能用 clamp(1,2):0 会被夹成 1)。
        let k = if max == 0 { 2 } else { max.min(2) };
        let cache = self.cache.borrow();
        let gray = self.gray.borrow();
        let view = match ImageView::from_slice(&gray, sub.width, sub.height) {
            Ok(v) => v,
            Err(_) => {
                px_warn!(
                    op = "corr_match",
                    "帧视图构造失败(区域尺寸与缓冲不符?),find_all 按空返回"
                );
                return Vec::new();
            }
        };
        let inner = match cache.as_ref() {
            Some(c) => &c.inner,
            None => return Vec::new(),
        };
        let cands = match inner.match_image_topk(view, k) {
            Ok(v) => v,
            Err(_) => {
                px_warn!(
                    op = "corr_match",
                    "corrmatch topk 匹配失败,find_all 按空返回;要具体原因请用 try_find_all"
                );
                return Vec::new();
            }
        };
        let mut found: Vec<Match> = cands
            .into_iter()
            .filter(|c| c.score >= self.cfg.min_score)
            .map(|c| Match {
                x: c.x as i32 + r.x as i32,
                y: c.y as i32 + r.y as i32,
                score: c.score,
            })
            .collect();
        // topk 按分数降序返回;pixhunt 的契约是按 (y,x) 升序,重叠时留最上最左。
        found.sort_by_key(|m| (m.y, m.x));
        let (tw, th) = (tpl.width.max(1) as i32, tpl.height.max(1) as i32);
        let mut kept: Vec<Match> = Vec::with_capacity(found.len());
        for m in found {
            let overlaps = kept
                .iter()
                .any(|p| (m.x - p.x).abs() < tw && (m.y - p.y).abs() < th);
            if overlaps {
                continue;
            }
            kept.push(m);
            if max != 0 && kept.len() >= max {
                break;
            }
        }
        kept
    }
}

fn masked_template_error() -> Error {
    Error::capture(
        "CorrMatcher 不支持带掩码(zNCC 无掩码接口):透明区会参与打分,结果不可信;\
         改用 RgbMatcher,或去掉 mask 后重试",
    )
}

impl Default for CorrMatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Matcher for CorrMatcher {
    fn find(&self, frame: &Frame, tpl: &Template) -> Option<Match> {
        if tpl.mask.is_some() {
            // trait 契约是 Option,没有错误通道:只能退化为"未命中"并留一条 warn,
            // 绝不能像旧版那样在 release 下静默算出一个错误坐标。要拿到具体原因
            // 请用 `CorrMatcher::try_find`。
            px_warn!(
                op = "corr_masked_template",
                "CorrMatcher 收到带掩码的模板,已拒绝匹配(返回未命中);改用 RgbMatcher 或 try_find 获取错误"
            );
            return None;
        }
        self.find_core(frame, tpl)
    }

    fn find_all(&self, frame: &Frame, tpl: &Template, region: Rect, max: usize) -> Vec<Match> {
        if tpl.mask.is_some() {
            px_warn!(
                op = "corr_masked_template",
                "CorrMatcher 收到带掩码的模板,已拒绝 find_all(返回空);改用 RgbMatcher 或 try_find_all 获取错误"
            );
            return Vec::new();
        }
        self.find_all_core(frame, tpl, region, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Rect;

    /// 一张有起伏的背景(保证局部对比度,ZNCC 才有意义)。
    fn noisy_bg(w: usize, h: usize) -> Vec<u8> {
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                px[i] = ((x * 7 + y * 13) % 256) as u8;
                px[i + 1] = ((x * 3 + y * 11) % 256) as u8;
                px[i + 2] = ((x * 5 + y * 17) % 256) as u8;
                px[i + 3] = 255;
            }
        }
        px
    }

    /// 在 (tx,ty) 贴一块高对比、有纹理的 patch,返回其 RGB 字节。
    fn paste_textured(px: &mut [u8], w: usize, tx: usize, ty: usize, s: usize) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(s * s * 3);
        for yy in 0..s {
            for xx in 0..s {
                let i = ((ty + yy) * w + (tx + xx)) * 4;
                // 棋盘状强对比 + 渐变,保证模板方差且无短周期自相似
                let checker = if (xx / 4 + yy / 4) % 2 == 0 { 240 } else { 15 };
                let r = (checker - xx as i32 * 2).clamp(0, 255) as u8;
                let g = (checker - yy as i32 * 2).clamp(0, 255) as u8;
                let b = ((xx * 5 + yy * 3) % 256) as u8;
                px[i] = r;
                px[i + 1] = g;
                px[i + 2] = b;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        rgb
    }

    /// 同一模板查两次:第二次走缓存编译路径,结果应与第一次一致。
    #[test]
    fn cached_compile_is_consistent() {
        let (w, h) = (256usize, 256usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 150, 120, 32);
        let frame = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 32, 32);
        let m = CorrMatcher::new();
        let a = m.find(&frame, &t).expect("first find");
        let b = m.find(&frame, &t).expect("cached find");
        assert_eq!((a.x, a.y), (150, 120));
        assert_eq!(a.x, b.x);
        assert_eq!(a.y, b.y);
    }

    /// trait 默认的 find_in(裁剪)对 CorrMatcher 也应给出绝对坐标。
    #[test]
    fn region_default_works() {
        let (w, h) = (256usize, 256usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 60, 70, 32);
        let frame = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 32, 32);
        let m = CorrMatcher::new();
        let hit = m
            .find_in(&frame, &t, Rect::new(50, 60, 64, 64))
            .expect("区域内应命中");
        assert_eq!((hit.x, hit.y), (60, 70));
    }

    /// 层数守卫:模板金字塔不能降到 2x2 这类退化层,否则粗筛 ZNCC 无区分度。
    #[test]
    fn levels_stop_at_non_degenerate_size() {
        assert_eq!(no_rot_levels(64, 64), 5);
        assert_eq!(no_rot_levels(32, 32), 4);
        assert_eq!(no_rot_levels(8, 8), 2);
        assert_eq!(no_rot_levels(4, 4), 1);
        // 过小模板仍保底 1 层
        assert_eq!(no_rot_levels(2, 2), 1);
        // 非方形按短边收敛
        assert_eq!(no_rot_levels(1000, 60), 4);
    }

    /// 大屏 + 较大模板:应命中真实位置(走无旋转的纯平移路径)。
    #[test]
    fn big_frame_textured_template_hits() {
        let (w, h) = (960usize, 540usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 600, 380, 64);
        let frame = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 64, 64);
        let hit = CorrMatcher::new().find(&frame, &t).expect("全屏应命中");
        assert!(
            (hit.x - 600).abs() <= 2 && (hit.y - 380).abs() <= 2,
            "命中偏移过多: {:?}",
            (hit.x, hit.y)
        );
        assert!(hit.score > 0.9, "命中置信度过低: {}", hit.score);
    }

    /// 回归(v0.11 默认阈值):屏幕上是"有对比度但没有目标"的噪声画面时,ZNCC
    /// 仍会给出一个峰值,但它应远低于真命中。默认配置必须回答 `None`,而不是把
    /// 低分假命中照常返回 `Some`;显式关掉门槛(`NEG_INFINITY`)才拿得到那个峰值,
    /// 用它当场钉死"默认 0.5 确实拦住了这一类"。
    #[test]
    fn default_min_score_rejects_weak_peak() {
        let (w, h) = (256usize, 256usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 150, 120, 32);
        let with_target = Frame::rgba8(w, h, px.clone());
        // 同一张模板,拿去贴到**没放过目标**的背景上——这才是"无中生有"的那一帧。
        px[..].copy_from_slice(&noisy_bg(w, h));
        let no_target = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 32, 32);

        // 无门槛时先看清两个分数:真命中应高,假峰值应低。
        let loose = CorrMatcher::with_config(CorrConfig {
            min_score: f32::NEG_INFINITY,
            ..CorrConfig::default()
        });
        let hit = loose
            .find(&with_target, &t)
            .expect("无门槛时真命中必须可见");
        assert!(hit.score > 0.9, "真命中分数应很高: {}", hit.score);
        let fake = loose.find(&no_target, &t).expect("无门槛时假峰值也会返回");
        assert!(
            fake.score < 0.5,
            "无目标帧的峰值应低于默认门槛 0.5,否则这条回归不成立(实测 {})",
            fake.score
        );

        // 默认配置:高者留、低者拒。
        let m = CorrMatcher::new();
        assert!(
            m.find(&with_target, &t).is_some(),
            "真命中不能被默认门槛削掉"
        );
        assert!(
            m.find(&no_target, &t).is_none(),
            "低置信假峰值必须被默认 min_score 拦住"
        );
    }

    /// 带掩码模板:try_find 明确报错(不再 release 静默算错),trait find 退化为未命中。
    #[test]
    fn masked_template_reports_error_not_wrong_match() {
        let (w, h) = (256usize, 256usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 150, 120, 32);
        let frame = Frame::rgba8(w, h, px);
        let mut t = Template::from_rgb(rgb, 32, 32);
        // 把整块模板掩掉(任意非 None 的 mask 都应被拒)。
        t.mask = Some(vec![true; 32 * 32]);

        let m = CorrMatcher::new();
        let err = m.try_find(&frame, &t).expect_err("带掩码必须报错");
        assert!(err.to_string().contains("掩码"), "错误应说明原因: {err}");
        // trait 入口不 panic、返回未命中(而不是错误坐标)。
        assert!(m.find(&frame, &t).is_none());
        assert!(m.try_find_all(&frame, &t, frame.full_rect(), 2).is_err());
        assert!(m.find_all(&frame, &t, frame.full_rect(), 2).is_empty());
    }

    /// find_all 至少能给出两个不重叠的命中,并兑现 (y,x) 升序 + max 上限。
    #[test]
    fn find_all_returns_multiple_nonoverlapping_hits() {
        let (w, h) = (512usize, 512usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 100, 80, 32);
        // 第二块同样的模板,相隔足够远(不重叠)。
        for yy in 0..32 {
            for xx in 0..32 {
                let src = ((80 + yy) * w + (100 + xx)) * 4;
                let dst = ((300 + yy) * w + (350 + xx)) * 4;
                let quad = [px[src], px[src + 1], px[src + 2], px[src + 3]];
                px[dst..dst + 4].copy_from_slice(&quad);
            }
        }
        let frame = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 32, 32);
        let m = CorrMatcher::new();
        // 唯一性守卫:两处完全相同的目标,max=2 必须报 2 个(不是 1 个)。
        // 回归:旧实现 max=2 时 k=2 正确,但 max=0 时 k=64 会退化成假峰;
        // 这里同时钉住坐标与分数,防止只断言 len 而放过"4 个 0.6 分假峰"的伪命中。
        let guard = m.find_all(&frame, &t, frame.full_rect(), 2);
        assert_eq!(guard.len(), 2, "max=2 守卫应报出两处,实际 {:?}", guard);
        // 精修有 subpixel 舍入,给 1px 容差。
        assert!(
            (guard[0].x - 100).abs() <= 1 && (guard[0].y - 80).abs() <= 1,
            "第一处坐标: {:?}",
            guard[0]
        );
        assert!(
            (guard[1].x - 350).abs() <= 1 && (guard[1].y - 300).abs() <= 1,
            "第二处坐标: {:?}",
            guard[1]
        );
        assert!(
            guard[0].score >= 0.95 && guard[1].score >= 0.95,
            "真命中应接近满分: {:?}",
            guard
        );
        // (y,x) 升序 + 不重叠(模板 32x32)。
        for pair in guard.windows(2) {
            assert!(
                (pair[0].y, pair[0].x) <= (pair[1].y, pair[1].x),
                "结果应按 (y,x) 升序: {:?}",
                guard
            );
            assert!(
                (pair[0].x - pair[1].x).abs() >= 32 || (pair[0].y - pair[1].y).abs() >= 32,
                "结果不应重叠: {:?}",
                guard
            );
        }
        // max=0 受 topk 精度上限(k<=2)约束,最多 2 个,且仍须是真目标。
        let all = m.find_all(&frame, &t, frame.full_rect(), 0);
        assert_eq!(all.len(), 2, "max=0 也应报出这两处真目标,实际 {:?}", all);
        assert!(
            all.iter().all(|h| h.score >= 0.95),
            "不应混入低分假峰: {:?}",
            all
        );
        // max 上限生效。
        let limited = m.find_all(&frame, &t, frame.full_rect(), 1);
        assert_eq!(limited.len(), 1);
    }

    /// 非法参数被夹到安全下限,而不是导致静默失败。
    #[test]
    fn invalid_config_is_clamped() {
        let c = CorrConfig {
            max_image_levels: 0,
            beam_width: 0,
            roi_radius: 0,
            min_score: f32::NAN,
            parallel: true,
        };
        let s = c.sanitize();
        assert_eq!(s.max_image_levels, 1);
        assert_eq!(s.beam_width, 1);
        assert_eq!(s.roi_radius, 1);
        // NaN 原样透传(比较恒为 false,门槛不生效),不再归成 NEG_INFINITY
        assert!(s.min_score.is_nan());
        // parallel 只在 feature 打开时才保留 true
        assert_eq!(s.parallel, cfg!(feature = "parallel"));
    }

    /// 夹完之后的配置仍能正常命中(验证不会把可用参数改坑)。
    #[test]
    fn clamped_config_still_finds() {
        let (w, h) = (256usize, 256usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 150, 120, 32);
        let frame = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 32, 32);
        let m = CorrMatcher::with_config(CorrConfig {
            max_image_levels: 0,
            beam_width: 0,
            roi_radius: 0,
            min_score: f32::NAN,
            parallel: true,
        });
        let hit = m.find(&frame, &t).expect("非法入参被夹安全后应命中");
        assert_eq!((hit.x, hit.y), (150, 120));
    }

    /// `min_score` 门槛应生效:高于峰值时当作未命中。
    #[test]
    fn min_score_filters_weak_hits() {
        let (w, h) = (256usize, 256usize);
        let mut px = noisy_bg(w, h);
        let rgb = paste_textured(&mut px, w, 150, 120, 32);
        let frame = Frame::rgba8(w, h, px);
        let t = Template::from_rgb(rgb, 32, 32);

        let loose = CorrMatcher::with_config(CorrConfig {
            min_score: 0.5,
            ..CorrConfig::default()
        });
        assert!(loose.find(&frame, &t).is_some(), "高于 0.5 的命中应保留");

        let strict = CorrMatcher::with_config(CorrConfig {
            min_score: 1.0001,
            ..CorrConfig::default()
        });
        assert!(
            strict.find(&frame, &t).is_none(),
            "不可能的阈值应过滤掉结果"
        );
    }
}
