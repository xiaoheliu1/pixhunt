//! Windows GDI 截图后端:复用 DC/位图 + BitBlt(1:1) + 负 biHeight 免翻转,
//! 输出 **BGRA**。相比跨平台保底后端(`XCapCapture`)消除了每帧重建对象的开销;`grab_into`
//! 更把像素直接 `GetDIBits` 写进调用方缓冲,连内部中转 buffer 都省了。

use crate::capture::Capture;
use crate::frame::{Frame, Rect};
use crate::{Error, Result};

use std::ffi::c_void;
use windows::core::{w, PCWSTR};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDCW, DeleteDC, DeleteObject,
    GetDIBits, GetDeviceCaps, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ, HORZRES, SRCCOPY, VERTRES,
};

/// 区域直抓专用的一套 DC/位图,尺寸就是目标区域大小。首次区域抓取时建,区域尺寸
/// 变化时重建,其余帧复用 —— 轮询固定区域时零资源创建成本。
struct RegionCap {
    hdc_mem: HDC,
    hbmp: HBITMAP,
    old: HGDIOBJ,
    w: usize,
    h: usize,
    bmi: BITMAPINFO,
}

impl RegionCap {
    /// 保证位图尺寸是 `w×h`;尺寸不变时是 no-op。失败时**不改任何字段**,沿用旧对象。
    fn ensure(&mut self, screen_dc: HDC, w: usize, h: usize) -> Result<()> {
        if w == self.w && h == self.h {
            return Ok(());
        }
        let (Ok(bw), Ok(bh)) = (i32::try_from(w), i32::try_from(h)) else {
            return Err(Error::capture("region dimensions exceed i32 (GDI limit)"));
        };
        unsafe {
            let hbmp = CreateCompatibleBitmap(screen_dc, bw, bh);
            if hbmp.is_invalid() {
                return Err(Error::capture("CreateCompatibleBitmap (region) failed"));
            }
            let prev = SelectObject(self.hdc_mem, hbmp);
            if prev.is_invalid() {
                let _ = DeleteObject(hbmp);
                return Err(Error::capture("SelectObject (region) failed"));
            }
            // 能换入才删旧位图(此刻它已不属于任何 DC)。
            let _ = DeleteObject(self.hbmp);
            self.hbmp = hbmp;
            // `old` 必须始终是 DC 创建时的原始默认位图,只用于 Drop 时恢复 DC。
            // 不能更新成 prev:prev 是被换出的旧位图,上面刚 DeleteObject 掉,
            // 存到这里会让 Drop 把一个已删除的句柄选回 DC(资源误用)。
            let _ = prev;
            self.bmi = make_bmi(bw, bh);
            self.w = w;
            self.h = h;
        }
        Ok(())
    }

    fn new(screen_dc: HDC) -> Result<Self> {
        unsafe {
            let hdc_mem = CreateCompatibleDC(screen_dc);
            if hdc_mem.is_invalid() {
                return Err(Error::capture("CreateCompatibleDC (region) failed"));
            }
            // 先用 1×1 占位;ensure 会立刻换成真实区域尺寸。
            let hbmp = CreateCompatibleBitmap(screen_dc, 1, 1);
            if hbmp.is_invalid() {
                let _ = DeleteDC(hdc_mem);
                return Err(Error::capture("CreateCompatibleBitmap (region) failed"));
            }
            let old = SelectObject(hdc_mem, hbmp);
            if old.is_invalid() {
                let _ = DeleteObject(hbmp);
                let _ = DeleteDC(hdc_mem);
                return Err(Error::capture("SelectObject (region) failed"));
            }
            Ok(RegionCap {
                hdc_mem,
                hbmp,
                old,
                w: 0,
                h: 0,
                bmi: make_bmi(1, 1),
            })
        }
    }
}

impl Drop for RegionCap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc_mem, self.old);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.hdc_mem);
        }
    }
}

fn make_bmi(w: i32, h: i32) -> BITMAPINFO {
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h; // 负 = 自顶向下,免翻转
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = 0; // BI_RGB
    bmi
}

/// 复用型 GDI 抓屏器(内部对象只建一次)。
struct FastCap {
    hdc_screen: HDC,
    hdc_mem: HDC,
    hbmp: HBITMAP,
    old: HGDIOBJ,
    w: usize,
    h: usize,
    bmi: BITMAPINFO,
    /// 区域直抓用的另一套小位图,首次区域抓取时懒建。
    region: Option<RegionCap>,
}

impl FastCap {
    fn new_primary() -> Result<Self> {
        unsafe {
            // 显式绑定主显示器("DISPLAY"),不用 GetDC(NULL):后者官方文档说
            // "整个屏幕",但 Windows 10 2004+ 的实际覆盖范围存在版本差异,拿它
            // 截图会在多屏机器上悄悄抓到别的位置。`w!` 会补上 PCWSTR 需要的终止符。
            let hdc_screen = CreateDCW(w!("DISPLAY"), PCWSTR::null(), PCWSTR::null(), None);
            if hdc_screen.is_invalid() {
                return Err(Error::capture(
                    "CreateDC(\"DISPLAY\") failed (no display session?)",
                ));
            }
            let w = GetDeviceCaps(hdc_screen, HORZRES).max(0) as usize;
            let h = GetDeviceCaps(hdc_screen, VERTRES).max(0) as usize;
            // 尺寸为 0 说明没有有效显示会话:必须早失败,否则会造出"位图 1x1 但
            // bmi/self.w/h 记 0"的残废实例(直到 grab_into 的 BitBlt/GetDIBits 才崩)。
            if w == 0 || h == 0 {
                let _ = DeleteDC(hdc_screen);
                return Err(Error::capture(
                    "CreateDC(\"DISPLAY\") reported a 0x0 desktop (no display session?)",
                ));
            }
            // GDI 的尺寸参数是 i32;负数或超上限会让 CreateCompatibleBitmap 失败,
            // 而 BITMAPINFO 里的负高度又是"自顶向下"的约定,不能靠 as 隐式转换。
            let (Ok(bw), Ok(bh)) = (i32::try_from(w), i32::try_from(h)) else {
                let _ = DeleteDC(hdc_screen);
                return Err(Error::capture("desktop dimensions exceed i32 (GDI limit)"));
            };
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            if hdc_mem.is_invalid() {
                let _ = DeleteDC(hdc_screen);
                return Err(Error::capture("CreateCompatibleDC failed"));
            }
            let hbmp = CreateCompatibleBitmap(hdc_screen, bw, bh);
            if hbmp.is_invalid() {
                let _ = DeleteDC(hdc_mem);
                let _ = DeleteDC(hdc_screen);
                return Err(Error::capture("CreateCompatibleBitmap failed"));
            }
            let old = SelectObject(hdc_mem, hbmp);
            if old.is_invalid() {
                let _ = DeleteObject(hbmp);
                let _ = DeleteDC(hdc_mem);
                let _ = DeleteDC(hdc_screen);
                return Err(Error::capture("SelectObject failed"));
            }

            let bmi = make_bmi(bw, bh);

            Ok(Self {
                hdc_screen,
                hdc_mem,
                hbmp,
                old,
                w,
                h,
                bmi,
                region: None,
            })
        }
    }

    /// 桌面尺寸变化(改分辨率、改缩放比例、切换主显示器、RDP 重连)后重建位图与 bmi,
    /// 返回**此后写入缓冲所用的权威尺寸**。
    ///
    /// 不处理的话后果很隐蔽:位图还是旧尺寸,`BitBlt` 只填旧区域、`GetDIBits` 又按旧
    /// `bmi` 读,画面从此**错位且不会自行恢复**,除非重建整个 `GdiCapture`。
    /// 代价是每次抓取多两次 `GetDeviceCaps` 调用,实测可忽略。
    ///
    /// 返回值是给调用方"只量一次"用的:重建失败时返回的仍是**当前实际生效**的旧尺寸,
    /// 而不是刚才量到、却没换上的新尺寸 —— 后者会让调用方按新尺寸备缓冲、实际写入旧
    /// 尺寸的数据,`Frame.width/height` 与 `pixels` 长度就此脱节。
    fn resize_if_needed(&mut self) -> (usize, usize) {
        unsafe {
            let w = GetDeviceCaps(self.hdc_screen, HORZRES).max(0) as usize;
            let h = GetDeviceCaps(self.hdc_screen, VERTRES).max(0) as usize;
            if w == 0 || h == 0 || (w == self.w && h == self.h) {
                return (self.w, self.h);
            }
            let (Ok(bw), Ok(bh)) = (i32::try_from(w), i32::try_from(h)) else {
                return (self.w, self.h); // 超出 GDI 的 i32 边界:沿用旧位图与旧尺寸。
            };
            let new_hbmp = CreateCompatibleBitmap(self.hdc_screen, bw, bh);
            if new_hbmp.is_invalid() {
                // 建不出来就沿用旧对象,让后面的 BitBlt / GetDIBits 走正常报错路径。
                return (self.w, self.h);
            }
            // 先确认换入成功:失败时新位图还没被任何 DC 选中,可以直接删;
            // 旧位图仍挂在 DC 上,绝不能提前动它。
            let prev = SelectObject(self.hdc_mem, new_hbmp);
            if prev.is_invalid() {
                let _ = DeleteObject(new_hbmp);
                return (self.w, self.h);
            }
            // 被换出的那张此刻不属于任何 DC,可以安全删除。
            let _ = DeleteObject(self.hbmp);
            self.hbmp = new_hbmp;
            self.bmi.bmiHeader.biWidth = bw;
            self.bmi.bmiHeader.biHeight = -bh; // 负 = 自顶向下
            self.w = w;
            self.h = h;
        }
        (self.w, self.h)
    }

    /// 抓一帧,BGRA 直接写入 `dst`。`dst` 会被就地扩到 `w*h*4`(长度已够时
    /// `resize` 是 no-op,复用原容量、不重新分配)。
    ///
    /// **调用前必须先调 [`resize_if_needed`](Self::resize_if_needed)**,并按它返回的
    /// 尺寸备好 `dst`。这里**不再自己 resize**:再量一次的话,若两次之间分辨率变了,
    /// 写出的字节数就与调用方声明的 `(w,h)` 不符(旧代码正是这么错的)。
    ///
    /// GDI 失败返回 `Err` 而**不是 panic**:显示器休眠、分辨率切换、无人登录的
    /// 活动会话等瞬态场景都是可恢复错误,不该让调用方进程跟着崩。
    fn grab_into(&mut self, dst: &mut Vec<u8>) -> Result<()> {
        // 先保证长度:GetDIBits 按 bmi 从指针起直写 w*h*4 字节,缓冲短了就是堆溢出写。
        // 尺寸是 GDI 的 i32 量级,但走到裸指针前仍全部用受检转换与 checked 算术。
        let bytes = self
            .w
            .checked_mul(self.h)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| Error::capture("desktop frame byte size overflow"))?;
        let bw = i32::try_from(self.w)
            .map_err(|_| Error::capture("desktop width exceeds i32 (GDI limit)"))?;
        let bh = i32::try_from(self.h)
            .map_err(|_| Error::capture("desktop height exceeds i32 (GDI limit)"))?;
        let rows = u32::try_from(self.h)
            .map_err(|_| Error::capture("desktop height exceeds u32 (GetDIBits limit)"))?;
        dst.resize(bytes, 0);
        unsafe {
            if BitBlt(self.hdc_mem, 0, 0, bw, bh, self.hdc_screen, 0, 0, SRCCOPY).is_err() {
                return Err(Error::capture("BitBlt failed"));
            }
            let ret = GetDIBits(
                self.hdc_mem,
                self.hbmp,
                0,
                rows,
                Some(dst.as_mut_ptr() as *mut c_void),
                &mut self.bmi,
                DIB_RGB_COLORS,
            );
            if ret == 0 {
                return Err(Error::capture("GetDIBits failed"));
            }
        }
        Ok(())
    }

    /// 只抓 `rect`(屏幕绝对坐标)这一块,返回 `(w, h, pixels)`。区域越界或为空时
    /// 返回 `Ok(None)`,由上层回退"全屏抓取再裁剪"。
    ///
    /// 坐标口径:本后端绑主显示器(`CreateDCW("DISPLAY")`),其 DC 原点就是主屏左上角。
    /// Windows 坐标系里主屏左上角恒为 (0,0)(虚拟桌面原点可以是负数,但那不影响主屏
    /// DC 的 (0,0)),所以单屏 / 主屏区域的 rect 可直接当 DC 源坐标用。多屏时本后端
    /// 只覆盖主屏:落在副屏的 rect(负坐标无法用 usize 表示,或越过主屏宽高)会被下面的
    /// 越界检查挡下并返回 `None`,由上层回退全屏 + 裁剪(结果仍正确,只是不省那次拷贝)。
    /// 因此绝不会拿主屏的像素冒充副屏区域给出错位画面。
    fn grab_region_pixels(&mut self, rect: Rect) -> Result<Option<(usize, usize, Vec<u8>)>> {
        let (x, y) = (rect.x, rect.y);
        let (rw, rh) = (rect.width, rect.height);
        if rw == 0 || rh == 0 {
            return Ok(None);
        }
        let (sw, sh) = (self.w, self.h);
        if x.checked_add(rw).is_none_or(|s| s > sw) || y.checked_add(rh).is_none_or(|s| s > sh) {
            return Ok(None);
        }
        let (Ok(x), Ok(y), Ok(bw), Ok(bh)) = (
            i32::try_from(x),
            i32::try_from(y),
            i32::try_from(rw),
            i32::try_from(rh),
        ) else {
            return Ok(None);
        };
        let bytes = rw
            .checked_mul(rh)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| Error::capture("region frame byte size overflow"))?;
        let rows = u32::try_from(rh)
            .map_err(|_| Error::capture("region height exceeds u32 (GetDIBits limit)"))?;

        if self.region.is_none() {
            self.region = Some(RegionCap::new(self.hdc_screen)?);
        }
        let region = self.region.as_mut().expect("just initialized");
        region.ensure(self.hdc_screen, rw, rh)?;
        let mut pixels = vec![0u8; bytes];
        unsafe {
            // 源坐标 (x,y) 直接给 BitBlt,只搬 w×h 到小位图的 (0,0)。
            if BitBlt(region.hdc_mem, 0, 0, bw, bh, self.hdc_screen, x, y, SRCCOPY).is_err() {
                return Err(Error::capture("BitBlt (region) failed"));
            }
            let ret = GetDIBits(
                region.hdc_mem,
                region.hbmp,
                0,
                rows,
                Some(pixels.as_mut_ptr() as *mut c_void),
                &mut region.bmi,
                DIB_RGB_COLORS,
            );
            if ret == 0 {
                return Err(Error::capture("GetDIBits (region) failed"));
            }
        }
        Ok(Some((rw, rh, pixels)))
    }
}

impl Drop for FastCap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc_mem, self.old);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.hdc_mem);
            // 屏幕 DC 来自 CreateDCW,配对的是 DeleteDC(旧的 GetDC(NULL) 才用 ReleaseDC)。
            let _ = DeleteDC(self.hdc_screen);
        }
    }
}

/// [`Capture`] 的 GDI 实现,产出 BGRA [`Frame`]。
pub struct GdiCapture {
    inner: FastCap,
}

impl GdiCapture {
    /// 在主显示器上创建(仅 Windows)。
    ///
    /// 通过 `CreateDCW("DISPLAY")` **显式绑定主显示器**,尺寸取该 DC 的
    /// `HORZRES/VERTRES`,不含副屏,也不含负坐标区域;显示会话不可用(锁屏过渡、
    /// 无人登录)时返回 [`Error::Capture`] 而不是留下一个残废实例。多屏时要按坐标
    /// 选屏请用 `XCapCapture::from_point`,要盯某个窗口请用 `WindowCapture`。
    pub fn new_primary() -> Result<Self> {
        Ok(GdiCapture {
            inner: FastCap::new_primary()?,
        })
    }
}

impl Capture for GdiCapture {
    fn grab(&mut self) -> Result<Frame> {
        // 尺寸**只取一次**:`resize_if_needed` 返回的就是接下来写入缓冲所用的权威
        // 尺寸,`FastCap::grab_into` 内部不再重新测量(旧代码两边各量一次,两次之间
        // 分辨率一变,`Frame` 声明的宽高就与像素长度脱节)。
        let (w, h) = self.inner.resize_if_needed();
        // 缓冲由 FastCap::grab_into 负责扩到 w*h*4,这里不必先填一遍零。
        let mut pixels = Vec::new();
        self.inner.grab_into(&mut pixels)?;
        debug_assert_eq!(pixels.len(), w * h * 4, "抓屏写出的帧尺寸与缓冲不一致");
        Ok(Frame::bgra8(w, h, pixels))
    }

    fn grab_into(&mut self, dst: &mut Frame) -> Result<bool> {
        // 尺寸只取一次,并用它同时定下 `Frame` 的宽高与缓冲长度 —— 两者出自同一次
        // 测量,不可能对不上。分辨率一变(改分辨率 / 改缩放 / 切主屏 / RDP 重连)时
        // 若两边各自测量,就会得到"声明新尺寸、像素旧尺寸"(静默错位画面)或反过来
        // (匹配路径切片下标 panic)的帧。
        let (w, h) = self.inner.resize_if_needed();
        dst.prepare_bgra(w, h);
        self.inner.grab_into(&mut dst.pixels)?;
        debug_assert_eq!(dst.pixels.len(), w * h * 4, "抓屏写出的帧尺寸与缓冲不一致");
        Ok(true) // GDI 无从判断画面是否变化,保守视为已变
    }

    fn grab_region(&mut self, rect: Rect) -> Result<Option<Frame>> {
        // 先量一次权威桌面尺寸(分辨率变化后跟上),区域越界检查用的是它。
        let _ = self.inner.resize_if_needed();
        Ok(self
            .inner
            .grab_region_pixels(rect)?
            .map(|(w, h, pixels)| Frame::bgra8(w, h, pixels)))
    }

    fn backend(&self) -> &'static str {
        "gdi"
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    /// 区域直抓:返回的帧尺寸就是请求的 w×h,缓冲长度与帧头一致;越界/空区域返回 None
    /// 让上层回退。显示会话不可用时(锁屏 / CI 无桌面)跳过,不把环境问题当代码失败。
    #[test]
    fn grab_region_size_and_bounds() {
        let Ok(mut cap) = GdiCapture::new_primary() else {
            eprintln!("no display session; skipping GDI region test");
            return;
        };
        let full = cap.grab().expect("全屏抓取应成功");
        let (sw, sh) = (full.width, full.height);

        // 主屏左上角 64x48 区域。
        let sub = cap
            .grab_region(Rect::new(0, 0, 64, 48))
            .expect("区域抓取不应报错")
            .expect("在原点是合法区域");
        assert_eq!((sub.width, sub.height), (64, 48));
        assert_eq!(sub.pixels.len(), 64 * 48 * 4);

        // 直接区域抓取应与"全屏再裁剪"逐字节一致(左上角 (0,0) 的同一次抓取语义)。
        // 静态桌面下两次抓取画面不变;若屏幕正在动,只比尺寸不比像素。
        let full2 = cap.grab().expect("全屏抓取应成功");
        let cropped = full2.crop(Rect::new(0, 0, 64, 48));
        if cropped.pixels == sub.pixels {
            // 静态桌面:逐字节一致,最理想。
        } else {
            // 动态桌面:至少确认裁出来的是同一块数据布局(尺寸/格式),不误判为 bug。
            assert_eq!((cropped.width, cropped.height), (sub.width, sub.height));
            assert_eq!(cropped.format, sub.format);
        }

        // 空区域 / 越界 → None(回退全屏路径),不报错、不截断。
        assert!(cap.grab_region(Rect::new(0, 0, 0, 10)).unwrap().is_none());
        assert!(cap.grab_region(Rect::new(sw, sh, 4, 4)).unwrap().is_none());
    }
}
