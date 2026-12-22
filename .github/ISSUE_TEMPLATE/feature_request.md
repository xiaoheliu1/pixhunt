---
name: 提需求
about: 新功能、新后端、新算法或文档改进建议
title: "[Feature] "
labels: enhancement
---

## 想解决什么问题

用一两句话说明你遇到的场景,而不是直接给实现方案。例如:"我盯的窗口会被遮挡,PrintWindow 截不到正确内容"比"加个新截图 API"更有用。

## 期望的行为

如果已经有了想法,描述你期望的接口或行为大概长什么样。

## 为什么现有能力不够

请说明为什么下面这些已有的能力不适用:

- 后端:`Monitor`(xcap)/ `Gdi` / `Dxgi` / `WindowCapture`(PrintWindow,遮挡也能截)
- 算法:`Rgb`(容差逐像素)/ `Corr`(ZNCC,抗明暗变化)
- 辅助:`find_all` 多结果、region 限定、`find_until` 轮询、颜色搜索、`diff_since_last` 变化检测、`RgbMatcher::nearest` 诊断

## 预算意识(重要)

这个库对性能与 API 面积都很克制。README 里记录了若干"实测为负、因此没做"的改动(多尺度容错、DXGI 脏矩形、暴露内部常量等)。如果你的需求命中这些,请说明新证据或新场景——否则主线会维持现状。

另外,1.0 起遵循 SemVer:能靠**加新方法 / 加新 feature**解决的,不会改现有签名或 feature 名。

## 平台与 feature

这个改动会涉及哪些平台?是否需要新的 feature 门控?会不会抬高 MSRV(当前 1.89)?
