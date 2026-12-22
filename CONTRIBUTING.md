# 参与贡献

欢迎提 issue、开 PR、或直接指出文档里的错误。这个库**代码、注释、测试与文档由 AI 编码助手生成或改写**,不保证逐行经过人工细读——所以每一份外部审视都很有价值,尤其是"文档说 A、代码实际做 B"这类不一致。

## 开发前先知道三件事

1. **feature 门控很多**。截图后端(`capture-xcap` / `capture-gdi` / `capture-dxgi` / `capture-window`)、算法(`match-corr`)、加速(`parallel`)、诊断(`tracing`)各自独立。改代码时**至少**要保证 `default`、`--no-default-features`、`--all-features` 三种组合都能编译——CI 里还额外把每个 Windows 后端单独编一遍。
2. **MSRV 是 1.89**,不要随手用更高版本才有的 API。
3. **1.0 起遵循 SemVer**:1.x 内不改公开 API 签名、feature 名、MSRV。要动这些请先开 issue 讨论,留到 2.0。

## 本地验证(提交前请跑)

```bash
cargo fmt --all --check
cargo test --release
cargo clippy --release --all-targets -- -D warnings
cargo test --release --no-default-features
cargo test --release --all-features          # Windows 上
cargo doc --no-deps --all-features           # RUSTDOCFLAGS="-D warnings" 更严
```

改了 Rust 代码后请确认 CI 里覆盖的 feature 组合都过(见 `.github/workflows/ci.yml`);`cargo fmt` 会把行尾统一成 LF(见 `.gitattributes`)。

## 提交与 PR

- **一事一提交**:一个提交只做一件事(修一个 bug / 加一个 API / 补一节文档),本仓库的历史就是这么走的。
- 提交信息用 conventional commits:`fix(scope): 做了什么` / `feat(scope): 加了什么` / `docs: 补了什么` / `hardening(scope): 加固了什么`。
- PR 里请写清:改了哪一层(后端 / 匹配核心 / Finder / 文档)、在哪个 feature 组合和平台上验证过、有没有破坏性变更。

## 报 bug 时请尽量给全

- **版本号 / feature / 平台**:`pixhunt = { version = "...", features = [...] }` 原文,操作系统与目标三元组。
- **最小复现**:能跑的一段代码 + 模板图。找不到图的问题,附上模板截图与屏幕截图能极大加快定位。
- **实际 vs 期望**:尤其说明容差 `tolerance`、region、`MatchKind`(Rgb 还是 Corr)。
- 先翻一下 [docs/GUIDE.md](docs/GUIDE.md) 第 11 章"常见报错与排查"——很多"找不到"是 DPI 缩放、模板与运行时不同倍率、`parallel` 在平坦画面退化等已知情形。

## 性能相关的改动

本仓库对性能主张很谨慎:数字都是特定机器上的实测,只当量级参考。如果你要改匹配热路径:

- 用仓库自带的 `cargo bench --bench match`(criterion),**同一台机器上交替跑**改动前后两版、多轮取中位,别拿陈旧基线比。
- 端到端瓶颈在截图,不是在匹配。要谈"快了多少",先说清是纯匹配还是含截图、用的哪个后端。
- 负收益的"优化"是事实而非失败:仓库里记录了若干实测为负的改动(如给 xcap 覆写 `grab_into`),写进 CHANGELOG 供后人避坑同样欢迎。

## 许可

提交即表示你同意按 MIT OR Apache-2.0 双许可发布你的贡献。
