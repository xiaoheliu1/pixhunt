# 变更日志

本文件记录 pixhunt 的版本变更、破坏性升级指南与当时的设计取舍。
使用与 API 说明见 [README.md](README.md);面向新手的逐步教程见 [docs/GUIDE.md](docs/GUIDE.md)。

> 1.0 之前的历史按当时版本号原样保留(含"未采纳的建议"及理由),便于回溯决策;
> 1.0 起的稳定性承诺见 README 的"1.0 稳定性承诺"一节。

## v1.0.0 变更

**1.0 稳定版**。自本版本起遵循 SemVer:1.x 内不破坏公开 API、feature 与 MSRV(1.89),
详见 README 的"1.0 稳定性承诺"。匹配语义、命中集合、`(y, x)` 顺序、`score` / `tolerance`
口径与 v0.11 完全一致;唯一的编译面变化是给公开枚举加了 `#[non_exhaustive]`
(见下面"升级到 v1.0")。

新增(相对 v0.11):

- **`RgbMatcher::nearest` / `nearest_in` + `NearestMatch`**:诊断入口。整帧(或指定区域)
  里找与模板"最接近"的位置,返回左上角坐标、差异像素占比 `diff_ratio` 与平均通道绝对差
  `mean_abs_diff`,用来回答"为什么 `find` 找不到"——是位置偏了、颜色偏了还是图根本不对。
  不影响任何既有查找路径。
- **`Finder::diff_since_last_detail` + `DiffResult`**:`diff_since_last` 的增强版,除变化
  像素数外还给出变化像素的最小包围盒(屏幕绝对坐标),可直接喂给 `set_region` 做
  "只搜变化部分"。无变化时 `bbox` 为 `None`;无基线 / 布局变化时保守为整个受检区域。
  旧 `diff_since_last` 原样保留。
- **`examples/core_only.rs`**:演示 `default-features = false` 的 core-only 用法
  (宿主自抓帧、`Frame::rgba8` 注入),面向安卓等无截屏后端的平台。
- **CONTRIBUTING.md 与 issue 模板**:贡献指南与问题反馈入口。

发布材料 / 工程:

- **公开枚举加 `#[non_exhaustive]`**:`Error` / `CaptureKind` / `MatchKind` / `PollOutcome` /
  `PixelFormat`。1.0 之后给它们新增变体不再构成破坏性变更;代价是下游穷尽 `match`
  需要补通配分支(见迁移表)。赶在 1.0 冻结前做,之后不再有此窗口。
- **LICENSE-APACHE 补全为 Apache-2.0 许可证全文**(此前是指向官网的短指针,
  不满足再分发时附全文的要求)。
- **CI 增加 macOS 矩阵**:README 宣称跨平台,xcap 支持 macOS,此前只在
  Windows / Linux 上验证过。
- **刷新 Cargo.lock**:清掉 serde / pin-project-lite / async-executor 等已被 yank 的
  锁定版本(锁不入库,不影响下游解析;刷新后全量测试通过)。
- **`CorrMatcher` 的编译/匹配失败不再静默**:此前 `CorrTemplate` 构造、模板编译、
  帧视图构造、corrmatch 匹配失败都无声返回未命中/空,与"为什么找不到"的诊断理念
  不一致。现在这些路径在开 feature `tracing` 时各打一条 `op = "corr_compile"` /
  `"corr_match"` 的 warn(带掩码模板的 warn 此前已有);返回值口径不变。
- 文档修正:示例数量口径(实为 7 个)、GUIDE 附录速查表补 `nearest` / `nearest_in` /
  `NearestMatch` / `diff_since_last_detail` / `DiffResult`、README 片段 `let mut finder`、
  `wait_and_click` 示例内补 DPI 缩放提醒。

## 升级到 v1.0 (breaking)

行为无任何变化;编译面只有一处——五个公开枚举标记了 `#[non_exhaustive]`:

| v0.11 | v1.0 |
| --- | --- |
| 下游可以对 `Error` / `CaptureKind` / `MatchKind` / `PollOutcome` / `PixelFormat` 写**穷尽 `match`**(不带 `_` 分支) | 这些枚举是 `#[non_exhaustive]`,跨 crate 穷尽 `match` 编不过,需补 `_ => ...` 通配分支。**构造变体、`if let`、匹配部分变体的写法均不受影响** |

其余一切不变:API 签名、feature 组合、MSRV(1.89)、命中结果与顺序。从 0.11 升级
通常只需给上述枚举的穷尽 `match` 补一个通配分支。

## v0.11 变更

次版本号级别,含**三处破坏性改动**(见下面"升级到 v0.11")。来源是一轮对抗式审查,
逐条核验后落地 —— 审查清单里另有两条**没有采纳**,理由写在最后。

修复 / 加固:

- **GDI 后端:构造可上抛 + 显式绑定主屏**。`FastCap::new_primary` 此前 `GetDC(NULL)`
  不判空、`GdiCapture::new_primary()` 返回 `Self`,锁屏/无显示会话下会静默造出一个
  尺寸为 0 的残废实例;`CaptureKind::Auto` 因此"GDI 永不失败",永远回退不到 xcap。
  现在改用 `CreateDCW("DISPLAY")`(官方定义即"显示驱动 = 主显示器",不再依赖
  `GetDC(NULL)` 在 Windows 10 2004+ 上有争议的覆盖范围),`GetDC`/`CreateCompatibleDC`/
  `CreateCompatibleBitmap` 逐一判空,`new_primary() -> Result<Self>`,`Auto` 三档
  DXGI → GDI → xcap 每档都可能失败下抛。⚠️ 多屏机器上"旧代码到底抓没抓错屏"**本机
  单屏无法复现**,本次是把取屏方式改成语义无歧义的写法,不是实测坐实了旧 bug。
- **轮询:`interval = Duration::ZERO` 从"全速自旋"改为显式 `Err`**。旧行为合法但后果是
  永不退出、100% 打满单核的高频截屏(配合 `timeout = Duration::MAX`)。现在
  `find_until` / `wait_gone` 在入口直接返回 `Error::Capture`,**一帧都不拍**(mock 数
  拍帧次数钉住)。要极限节奏就自己拿 `find_on_screen` 组循环。
- **ZNCC:`CorrConfig::min_score` 默认从"不过滤"改为 `0.5`**。ZNCC 在**没有目标的画面上
  也会给出一个峰值**(噪声帧实测 < 0.4),不过滤时 `find_on_screen` 把 0.05 的"勉强像"
  照常返回 `Some`,与真命中无法区分。新增回归测试:同一模板在"有目标/无目标"两帧上,
  默认配置必须分别给 `Some`/`None`,而无门槛配置能同时看到两者分数。
- **`WindowCapture` 句柄失效早失败**:窗口销毁后旧写法要多绕几步(PrintWindow 返 0 →
  "PrintWindow failed",或客户区已 0 → "empty client area (minimized?)"),文案把
  "目标没了"误导成"等等就好"。现在 `grab` / `grab_into` 入口先 `IsWindow`,报
  "window handle invalid (destroyed?)"。有真建真毁隐藏窗口的单测钉住文案。
- **`Template::from_rgb` / `from_rgba` 的巨图提示**:`MAX_TEMPLATE_PIXELS` 此前只在
  `load` 把关(它面对的是外部文件),内存构造入口不设硬上限(会破坏语义),但 debug
  构建下超过 4000 万像素会 `debug_assert` 炸出提示——锚点预计算是 O(w·h) 全量遍历,
  误传尺寸时应立刻看见,而不是慢得莫名其妙。

未采纳的审查建议(记录理由):

- "给 `XCapCapture` 覆写 `grab_into` 消掉每帧分配"——v0.8 期**实测过是负收益**(省
  ~0.006ms 分配、多付 ~0.8ms 整帧 memcpy),xcap 也没有"写进调用方缓冲"的接口。已在
  `XCapCapture` 文档里把这一取舍写明,高频轮询请直接用 GDI/DXGI/Window。
- "把 `ACQUIRE_TIMEOUT_MS`、默认 tolerance 暴露到配置项"——公开 API 面积换不来对应
  收益,常量本身已是模块内常量化的好实践。

## 升级到 v0.11 (breaking)

| v0.10 | v0.11 |
| --- | --- |
| `GdiCapture::new_primary()` 返回 `GdiCapture` | 返回 **`Result<GdiCapture>`**;调用点加 `.unwrap()` / `?` 即可(显示会话不可用时现在是错误,不是残废实例) |
| `find_until` / `wait_gone` 传 `interval = Duration::ZERO` 时圈间不睡、全速轮询 | 直接返回 `Err(Error::Capture)`。要"只看一眼"请写 `timeout = Duration::ZERO`(仍然只拍一帧);要极限节奏自己拿 `find_on_screen` 组循环 |
| `CorrMatcher::new()` / `CorrConfig::default()` 的 `min_score` 不过滤,任何分数都返回 `Some` | 默认门槛 **0.5**,低于它的按未命中。要旧行为显式写 `min_score: f32::NEG_INFINITY`;要更稳写 0.7+ |
| `WindowCapture` 对已销毁窗口报"PrintWindow failed"/"empty client area" | 报 **"window handle invalid (destroyed?)"**。按错误**文案**分支的调用方需要跟一下 |

其余不变:命中集合、`(y, x)` 顺序、`score` 语义、`tolerance` 语义、各 feature 组合的
可编译性均与 v0.10 一致。**坐标口径**在单屏/主屏上与 v0.10 一致;⚠️ 多显示器机器上
`Gdi` / `Auto` 的帧尺寸与原点可能因取屏方式从 `GetDC(NULL)` 改为 `CreateDC("DISPLAY")`
而变化(旧代码到底抓哪块屏本机单屏无法复现,未实测),若你在多屏上用 GDI 后端请回归验证。

## v0.10 变更

次版本号级别,含一**个破坏性改动**(见下面"升级到 v0.10")。只动一件事:`RgbMatcher` 的
预筛锚点怎么取。命中结果与顺序逐个不变。

为什么改:

- 旧版固定取"中心 + 四角"那 5 个点。横幅 / 标签这类模板,中心与四角全部落在同一片
  底色上 —— 5 个锚点读的是**同一个颜色**,等于只有 1 个在工作;大容差下几乎每个位置都能
  过预筛,于是每个位置都要付一次整窗核对。实测靶子(1272x2800 真机截帧 + 594x136 大图
  模板,满屏相似横幅的列表页)容差 40 时旧版一次查找要 **3.4 秒**。
- 另一头,5x5 这类小模板上那 5 个点会重合(内缩 2 像素 + 坐标去重),实际只剩 1 个锚点。

改成什么:

- 锚点在**模板构造时**就算好并存进 `Template`(`load` / `from_rgb` / `from_rgba` / `with_mask`
  四个入口都会),一次查找零分配。锚点与容差无关,所以改 `tolerance` 不重算。
- 选点:局部对比度 + 颜色稀有度各 0.5 打分,按分数**降序**排列(第一枪最值钱);网格保证
  散布(每格**至多**一个);锚点之间颜色互斥,专治"5 个点读同一个颜色"。
- 个数按**可见区面积**反推,地板是旧版的 5 个、上限 12:预筛的代价是按位置算的内存取数
  (每个锚点落在屏幕不同行,基本等于一次 cache miss),不是越多越好。
- 内缩边距分轴自适应(不让小模板塌成一点,也不让细长条的边距被另一轴拖着压成 0);
  候选池等间隔子采样到 25 万点以内(构造成本不会因模板巨大而变成几百毫秒)。
- 掩码在打分**之前**生效:被掩像素不进候选池、不进颜色直方图、不参与邻域对比度。被掩处的
  RGB 是 png 里原样存着的残留值,混进直方图会凭空造出一个巨大的黑桶,把真正偏暗的边缘点
  误判成"常见色、低分"。
- 全程无 RNG、无时间相关状态:分格与并列都按线性下标(即 `(y, x)` 升序)打破,同一张
  模板永远得到同一组锚点。

不变量(零漏检的依据):锚点全是模板里**未被掩**的真实像素,所以"锚点全过"是"整窗匹配"的
**必要条件** —— 预筛只可能白比,不可能误杀真匹配。整窗核对一行未改,容差语义不变。

实测(真机截帧 1272x2800 + 594x136 模板,`--release --features parallel`,帧按 BGRA 建 =
与安卓注入同口径;2 枪预热 + 12 次取中位。可用 `cargo run --release --features parallel --
example ab_prefilter -- <帧 png> <模板 png>` 复现):

| 场景 | 容差 | v0.9 | v0.10 |
| --- | --- | --- | --- |
| 全屏扫不到(MISS) | 0 | 3.22ms | 2.91ms |
| | 10 | 3.10ms | 3.31ms |
| | 25 | **927ms** | 3.25ms |
| | 40 | **3140ms** | 3.23ms |
| 列表页命中 (42,545) | 0 | **1210ms** | 1.16ms |
| | 10 | 2183ms | 1.40ms |
| | 25 | 3711ms | 1.72ms |
| | 40 | 3471ms | 1.39ms |

命中坐标前后完全一致。合成横幅场景的单测里量得更直接:旧那 5 个点在 240x120 的底色画面上
放过 **18194** 个错位置,新一组只放过 **13** 个。

表里那两行分别是"一张全屏扫不到的 1272x2800 截帧"与"一张满屏相似横幅的列表页截帧(命中
(42,545))"。同一协议重跑过一遍:MISS 那格 2.8~2.9ms、命中那格 0.93~1.0ms,与表格同量级
(表格记的是当时那一次,不是多次里挑的最优)。

机制更正(跟原先的预期不一样,按实测改口):原本以为"排序 + 去同色会把每个位置的取数从
2~3 次降到 1 次,连底价(平坦画面扫满)也会跟着降"。实测**底价几乎没动**(3.22 → 2.91ms,
那一格就是全屏扫满,内存取数的物理底价)。上表 `tol=0` 从 1210ms 到 1.16ms 靠的是另一件事:
列表页满屏相似横幅,旧版即使容差 0 也有成万个位置能过预筛、每个都要整窗核对,新锚点把它们
在第一枪就拒掉了。**省下的是错候选的整窗核对,不是取数次数。**

crate 自带 bench 的口径(同一台机器,HEAD 快照与改动版**交替**跑、共 4 轮,
`--sample-size 50 --measurement-time 3`):`rgb_find_fullscreen_1080p` / `rgb_find_masked_1080p` /
`rgb_find_all_fullscreen_1080p` 均值差 **+3~5%**,而轮间抖动本身就有 ±7%,所以判定为"无量级
变化"(这个场景是**纯色模板** + 渐变帧,模板自己单色时任何选点法都拿不到不同色的锚点,而且
首锚点与旧版是同一个点);`rgb_find_all_flat_1080p_max1` 稳定**快 ~12%**(698ns → 611ns)。
⚠️ criterion 自己报的 "Performance has regressed +39%" 是拿**陈旧基线**比出来的,不是这一轮
对拍的结果。

测试 / 文档:

- 新增 16 条单测(锚点自适应 13 条 + 轮询 3 条),钉住这几件事:零漏检(真匹配处
  在 tol 0/1/10/25/40/64 都要过预筛)、全掩模板语义、小模板不塌成一点、个数地板与上限、
  锚点不得落在被掩像素上、被掩像素不污染稀有度、确定性、超大模板子采样,以及上面那组
  "新旧锚点放过多少个错位置"的对照。`cargo test --all-features` 的 **lib 测试 85 条通过**
  (`--release` 84 条,少的那条是本来就带 `#[cfg(debug_assertions)]` 的 frame 溢出测试,
  发布构建里不参与编译),另有 5 条 doctest 通过。
- `docs/GUIDE.md` 同步:8.4.1 / 8.4.2 / 8.4.3 写明构造会算锚点与 `with_mask` 会重算,8.6.2 的
  工作原理改成新选点法(并写明纯色模板那条退化场景为什么不受影响),迁移表补 v0.9→v0.10。
- 新增常驻测量入口 `examples/ab_prefilter.rs`(只用公开 API,所以能同时在改动前/后的代码上跑)。

轮询等待(`find_until` / `wait_gone`)动了三处:

- **每等满 5 秒打一条进度 trace**(`op = "poll_progress"`,带"已等了多久"与"拍了几次";
  进度在每轮搜索结束后检查,`interval` 大于 5 秒时实际是每轮一条)。
  等很久时,这是唯一能区分"还在转"和"已经卡死"的东西;不开 feature `tracing` 时整块不
  参与编译,连轮次计数都不存在。
- 把三件事写明了(代码早就如此,只是没写在脸上):`timeout` **没有任何上限**,写多久就等
  多久;`Duration::ZERO` 是只看一眼(`interval` 传 ZERO 曾是"圈间不额外睡",**v0.11 起改为
  直接报 `Err`**,见"升级到 v0.11");轮询中**没有中途
  叫停的通道**——只有"命中""到点""截图报错"三个出口,要"等很久又能随时收手"得自己拿
  `find_on_screen` 组循环(本轮起新增了 `find_until_with` / `wait_gone_with` 可取消版本,
  见"本轮新增能力")。`docs/GUIDE.md` 开头那句"等一个按钮出现(最多等 10 秒)"是把
  示例当上限写了,已改;依赖示例里残留的 `0.9` 也全部跟到 `0.10`。
- 上面两句都补了能**当场跑**的测试:`Duration::ZERO` 两条用"数拍了多少次"的 mock 钉住
  "确实只拍一帧";进度日志那条装了个自己写的假订阅器(不多一个依赖),收到
  `op = "poll_progress"` 才算过。为了让它能在一眨眼里跑完,5 秒那个阈值从常量改成了
  `poll` 的入参(两个公开入口仍传 5 秒);阈值留在常量里的话,测试就得真等满 5 秒。
  这条测试不是写了就算:把 `op` 改名后它**确实会红**(一开始用"包含"比对时不会,已改成全等)。

## 升级到 v0.10 (breaking)

破坏面只有一处,就在 `Template`:

| v0.9 | v0.10 |
| --- | --- |
| 可以写 `Template { rgb, width, height, mask }` | 结构体内多出两个**不可见**的预计算字段(预筛锚点表、可见区外接框),这种**字面量构造编不过**。改走 `Template::from_rgb(...)` / `from_rgba(...)` / `load(...)` 即可;读字段(`tpl.width` 等)不受影响 |
| `Template` 是"纯数据",clone 不贵 | 构造时算一次锚点(代价与面积成正比,常规尺寸是微秒量级);**宿主侧请缓存 `Arc<Template>`**,不要每次找图 `load` 一遍。安卓侧 `TEMPLATES` 已同步改成 `HashMap<PathBuf, Arc<Template>>`,去掉每次 `.cloned()` 白拷一张模板像素(另一个宿主 `rhai_demo` 同形改动也已跟上) |
| 改掩码只是换个比较集合 | `with_mask` 现在会**重算**锚点与外接框(这是正确性要求:锚点必须是还参与比较的像素) |

行为上不需要你改任何代码:命中集合、坐标、`(y, x)` 顺序、`score` 口径、`tolerance` 语义全部
不变。真机 A/B 的上表里前后报的是同一个坐标。

## v0.9 变更

次版本号级别:新增一个可插拔能力 + 一批修复加固。**默认开启 `capture-xcap`,桌面用户的体验与 0.8.x 完全一致**。

新增能力:

- **xcap 后端改为可选**:新增 feature `capture-xcap`(默认开)。`default-features = false` 时
  只剩匹配核心(`Frame` / `Template` / `RgbMatcher` / 颜色搜索),xcap 不进依赖树,画面由
  宿主自己抓并用 `Frame::rgba8` 注入 —— 面向安卓 / iOS 等**没有截屏后端**的平台(如 Kotlin
  MediaProjection 抓帧喂进来)。`CaptureKind::Monitor` / `XCapCapture` 仅在此开关打开时存在。
  ⚠️ 语义变化:0.8.2 里 xcap 是硬依赖、`default = []`,`default-features = false` 与开默认毫无
  区别(拿不到 xcap 的唯一方式以前不存在);现在 `default-features = false` 会真的剔除 xcap。
  此前没有任何配置会因此从"能用"变"不能用",只是新开了一条 core-only 用法。

修复:

- **GDI 后端改分辨率那一帧的尺寸同步顺序**:`GdiCapture::grab` / `grab_into` 此前先读旧尺寸
  再触发内部重建,导致分辨率变化的那一帧 `Frame::width/height` 与 `pixels` 缓冲不是同一个尺寸
  —— 新尺寸更大时是一张静默错位的画面(找图莫名全灭),新尺寸更小时按下标读到缓冲之外。
  改成先重建、再取尺寸(与 `WindowCapture` 的正确写法一致),并加 `debug_assert` 兜住。
  ⚠️ 这一条是**代码推断**:要真改一次分辨率才能复现,本机没构造出该场景,未跑通前后对比。
- **`Template::load` 挡住解压炸弹**:先把文件头里的宽高拿来做 `checked_mul` + 4000 万像素上限
  校验,不超线才真正解码;超限返回 `Err(Error::Image(ImageError::Limits(..)))`。此前直接按
  文件头声明的尺寸分配,一张几百 KB 却写巨大尺寸的 PNG 能把内存打死。

文档 / 门禁:

- **DXGI 多显示器选屏语义更正**:`DxgiCapture` 取的是 `EnumAdapters(0)` + `EnumOutputs(0)`,
  单显卡时那就是主屏,多显卡(核显 + 独显)时**不保证**是主显示器;README/`docs/GUIDE.md` 补上
  "各后端到底抓哪一块屏"的说明与副屏排查提示。
- **CI 覆盖面补齐**:`--no-default-features` 现在跑**全量 test(含 doctest)**,不再用 `--lib` 绕过
  (`src/lib.rs` 顶部示例已用 feature cfg 兜住 `CaptureKind::Monitor`);新增单后端 clippy、
  Linux `--all-features` clippy、MSRV 的 no-default 构建,以及安卓(aarch64 / x86_64)交叉 check。

## v0.8.2 变更

修订号级别:没有破坏性改动,`find_all` 的**命中集合与顺序和 v0.8.1 逐个字节相同**(测试里
与朴素 O(n²) 参照逐字节对照过)。改的是"知情权"和一件算法:

- **`find_on_screen` 现在明写:命中不止一处时,你从返回值里看不出来**。它返回扫描序
  `(y, x)` 的第一个(最上、同样靠上时最靠左)——这个选择是确定的,串行/并行、换后端都给
  同一个坐标——但 `Some` 只表示"至少有一处"。要判唯一就数到 2:

  ```rust
  match finder.find_all_on_screen(&tpl, 2)?.len() {
      0 => {}                                       // 没找到
      1 => {}                                       // 唯一,可以放心点
      _ => {}                                       // 不止一处:缩小 region 或换更有特征的模板
  }
  ```

  ⚠️ `MatchKind::Corr` 下这个守卫**无效**:`CorrMatcher` 没有覆写 `find_all`,永远只返回
  1 个,于是它看起来"永远唯一"。
- **`find_all` 的早停从"行"粒度细化到"列"粒度**:重叠覆盖的判定挪到逐像素验证**之前**
  (被前面的命中盖住的列直接不验证)、攒够 `max` 当场收工、整行/整块都被覆盖就一行都不扫。
  平坦画面因此再掉一到四个数量级(1920x1200 纯色帧,`--release`,同一台机器上同一份探针
  代码、同一场景顺序;`max=0` 的命中数见括号。每格是"该场景只跑一次"的冷启动值):

  | 模板 | `max` | v0.8.1 | v0.8.2 |
  | --- | --- | --- | --- |
  | 8x8(36000 命中) | 0 | 串行 571ms / parallel 184.9ms | **串行 ~9.9ms / parallel ~9.8ms** |
  | 8x8 | 1 | 串行 604µs / parallel 3.41ms | **~83µs / ~77µs**(稳态 ~0.7µs) |
  | 8x8(唯一性守卫) | 2 | 串行 442µs / parallel 3.10ms | **~7µs / ~7.5µs** |
  | 240x80(唯一性守卫) | 2 | 串行 104.4ms / parallel 553.2ms | **~147µs / ~147µs** |
  | 240x80(120 命中) | 0 | 串行 121.0s / parallel 35.3s | **~6.6ms / ~7.5ms** |

  稳态中位数见 `docs/GUIDE.md` 第 10 章的 criterion 交替对拍表(1080p:`max=0` 串行
  461ms → 8.2ms、parallel 138.2ms → 8.7ms;`max=1` 437.7µs → 0.64µs)。
- ⚠️ **两点代价,请按需评估**:① 有纹理画面的 `find_all` 慢一点(1080p criterion 交替 6 轮
  的中位:串行 3.99ms → 4.17ms,+4.5%;parallel 2.59ms → 2.82ms,+9%);② **平坦画面上
  `parallel` 不再比串行快**——
  重叠抑制必须严格按 `(y, x)` 顺序增量做,"被覆盖的列免验证"天生是顺序的,行块并行会把它
  打回逐候选验证(实测:240x80 模板 `max=0`,只做到块粒度早停的并行要 ~7.3s,而串行流式
  ~6.6ms)。所以这种画面下库里会主动放弃并行。

## v0.8.1 变更

修订号级别:没有破坏性改动(只新增一个方法),但有四处**行为修正**,升级后结果可能和 0.8.0 不同:

- **`find_all` 的返回顺序改成文档承诺的 `(y, x)` 升序**(从上到下、从左到右)。此前实际按
  `x` 优先排,且重叠去重"留先遇到的那个"因此留下的是**最左**而非**最上**的命中。现在与
  `find_color_on_screen` 口径一致。依赖旧顺序的代码需要复核。
- **`find_all` 的去重从二次方改为按行增量,`max` 现在真的限制工作量**。此前 `max` 只截断
  结果长度、扫描和去重照样跑完全程:1920x1200 纯色帧 + 8x8 纯色模板、`max=0`(36000 命中)
  实测 **23.5 秒**,`max=1` 也要 ~471ms。当时(v0.8.1)降到 **串行 ~571ms / 开 `parallel`
  ~185ms**(1920x1200 冷启动单次,与上面 v0.8.2 那表同一协议;这一节早期写的 ~347ms /
  ~151ms 在本机没能复现,已按复测值改掉),`max=1` ~0.6ms —— v0.8.2 又把它们压到
  **~9.9ms** 与 **~0.7µs**,见上面 v0.8.2 一节。
  `max` 给 0 的旧代码不会变错,只是从"卡住半小时"变成能跑完。
- **设了 `region` 且后端支持区域直抓(`XCapCapture`,以及本轮起 `GdiCapture`)时,静态帧缓存开始生效**。
  此前这条路径把每帧都当"画面变了",于是"盯着一小块反复轮询"时缓存 100% 失效(实测静态
  画面连查 3 次搜 3 次,现在搜 1 次)。复用结果与重新搜一遍**完全一致**。`Gdi`/`Dxgi`/
  `Window` 走全屏路径,`changed` 由后端自己报,不受影响。
- **`find_until` / `wait_gone` 传 `Duration::MAX` 不再 panic**。此前 `Instant::now() + timeout`
  溢出会当场中止进程;现在算不出截止时刻就当永不超时。

新增:

- **`Match::center(&tpl) -> (i32, i32)`**:把命中换算成中心坐标。`find_center_on_screen`
  只覆盖单结果,`find_all` / `find_many` 的结果此前要自己写 `m.x + tpl.width as i32 / 2`。
- **`region` 完全落在画面外时提示一次**:`tracing` feature 开启后输出 `warn`(未改动返回值,
  仍是 `Ok(None)`),用来区分"region 坐标写错了"和"屏幕上确实没这张图"。
- **文档口径**:README/`Match` 字段注释都写明 `Rgb` 的 `score` 恒为 `1.0`(此前只有说明书
  里有);`MatchKind::Corr` 侧补上"ZNCC 走灰度、不认模板掩码"的提醒。

## v0.8 新功能

- **透明掩码模板**:`Template::load` 自动识别 PNG alpha;新增 `Template::from_rgba` / `with_mask`;`RgbMatcher` 比较时跳过掩码像素。
- **`find_center_on_screen`**:返回模板**中心**坐标,省去手动加半尺寸。
- **`diff_since_last(rect)`**:对比上一次截图,返回指定区域内颜色有变的像素数。
- **`CaptureKind::WindowByTitle(..)`**:`FinderBuilder` 直接按窗口标题精确匹配截窗口,无需先拿句柄。
- **图片格式扩展**:`Template::load` 现支持 **PNG + JPEG + WebP**(之前仅 PNG)。
- **GDI 后端不再 panic**:`BitBlt` / `GetDIBits` 失败(锁屏、休眠唤醒瞬间等)改为返回
  `Err`,与 DXGI / Window 后端行为一致。之前这里会 `assert!` 直接中止进程。
- **截图后端会自己跟上桌面尺寸变化**:GDI 每次抓取前比对桌面分辨率,变了就重建位图;DXGI
  在复制对象失效(改分辨率、锁屏 / 休眠唤醒、显卡重置)后自动重建并重取。之前 GDI 会一直
  输出错位画面、DXGI 会**永远停在失效前的旧帧**。
- **`find_all` 对带掩码的模板按可见区外接框去重**:此前按整张模板外接框判定,大模板 +
  小图标会把相邻目标漏报成一个。
- **`diff_since_last` 复用基线缓冲**,不再每次重新分配整帧:1080p 实测 5.6 ms → 3.4 ms。

## 升级到 v0.8 (breaking)
破坏面集中在 `Template` 的字段与两处行为变化:

| v0.7 | v0.8 |
| --- | --- |
| `Template` 只有 `rgb` / `width` / `height` 三个字段 | 多出 `pub mask: Option<Vec<bool>>`。用结构体字面量手工构造的代码需要补这个字段;走 `load` / `from_rgb` / `from_rgba` 构造的**不受影响** |
| `find_all` 按整张模板的外接框抑制重叠 | 带掩码的模板改按**可见像素外接框**抑制。同一张图上报的结果可能**变多**(小图标不再被大模板的外接框吞掉);无掩码时行为不变 |
| GDI 截图失败时 `assert!` panic | 返回 `Err`。原先靠捕获 panic 兜底的写法要改成处理 `Result` |
| 改分辨率 / 锁屏唤醒后需重建 `Finder` 才能恢复 | 后端自己跟上桌面尺寸变化,**无需重建** |

另一点:`CorrMatcher` 收到带掩码的模板时,debug 构建会 `debug_assert!` 提示,因为 ZNCC 那条路径
没有掩码接口、会给出与 `RgbMatcher` 不一致的结果。release 构建零开销,照常运行。

## 升级到 v0.7 (breaking)
`Error::Capture` 改成命名字段变体,让截图失败能保住**错误链**:

| v0.6 | v0.7 |
| --- | --- |
| `Error::Capture(String)`(`source()` 恒为 `None`) | `Error::Capture { message, source }` |
| 手写 `Error::Capture(msg.into())` | `Error::capture(msg)`;要带底层错误用 `Error::capture_from(ctx, e)` |

`message` 是"在哪一步失败"(如 `xcap Monitor::capture_image()`),`source` 是原始错误
(xcap 内部还会再包一层 io / D-Bus / Win32 错误,不保留就取不到了)。`Display` 仍把两者
拼成一行,所以只做 `e.to_string()` / `?` 上抛的代码**输出不变**,只有 `match` 到
`Error::Capture(s)` 的地方需要改成 `Error::Capture { message, .. }`。

## 升级到 v0.6 (breaking)
v0.6 把默认截图后端从已停维的 `screenshots` 换成 [xcap](https://crates.io/crates/xcap):

| v0.5 | v0.6 |
| --- | --- |
| `CaptureKind::Screenshots` | `CaptureKind::Monitor` |
| `ScreenshotsCapture` | `XCapCapture`(另有 `from_point()` 可绑指定显示器) |
| MSRV 1.75 | **MSRV 1.88**(下限来自 xcap 在 Linux 上的依赖 zbus;开 `match-corr` 需 1.89) |
| 限定区域 = 抓全屏再裁剪 | `Monitor` 后端**直接区域抓取**(端到端实测 47ms → 20ms) |

> 上表是 v0.6 当时的口径。自 2026-11-26 起,默认功能与 `match-corr` 的 MSRV 统一为 **1.89**(上游 `ashpd`/`zbus` 已要求 1.89)。

命中坐标语义不变:仍是**屏幕绝对坐标**。`Gdi` / `Dxgi` / `Window` 不支持区域直抓,
限定区域时自动回退为"抓全屏再裁剪",结果一致。
