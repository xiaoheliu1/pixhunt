//! Windows 窗口截图后端:`PrintWindow`(PW_RENDERFULLCONTENT)把目标窗口的
//! **客户区**渲染到离屏 DC,窗口被其他窗口遮挡也能截(个别硬件加速合成窗口
//! 可能得到黑块,属系统限制)。输出 **BGRA**,坐标为窗口相对(客户区左上为原点),
//! 配合 [`Finder`](crate::Finder) 使用时无需再手动换算屏幕偏移。

use crate::capture::Capture;
use crate::frame::Frame;
use crate::{Error, Result};

use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
// windows 0.51 的元数据将 PrintWindow 归在 Win32::Storage::Xps 下(历史遗留分类)。
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS, PW_CLIENTONLY};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetClientRect, IsWindow, PW_RENDERFULLCONTENT,
};

/// 原生窗口句柄(与 `HWND` 底层一致,避免把 `windows` crate 类型泄漏进公共 API)。
pub type WindowHandle = isize;

fn to_hwnd(hwnd: WindowHandle) -> HWND {
    HWND(hwnd)
}

/// 复用 DC/位图的 PrintWindow 抓窗器,窗口尺寸变化时自动重建位图。
struct PrintCap {
    hwnd: HWND,
    hdc_win: HDC,
    hdc_mem: HDC,
    hbmp: HBITMAP,
    old: HGDIOBJ,
    w: usize,
    h: usize,
    bmi: BITMAPINFO,
}

impl PrintCap {
    /// 建 GDI 资源。任何一步失败都要把已经拿到的资源原样释放,不能留着半套
    /// 状态让后续 `grab` 去踩——`GetDIBits` 对无效 DC/位图只会静默返回 0。
    fn new(hwnd: WindowHandle) -> Result<Self> {
        unsafe {
            let hw = to_hwnd(hwnd);
            let hdc_win = GetDC(hw);
            if hdc_win.is_invalid() {
                return Err(Error::capture("GetDC failed for window"));
            }
            let (w, h) = client_size(hw);
            let bw = match i32::try_from(w.max(1)) {
                Ok(v) => v,
                Err(_) => {
                    let _ = ReleaseDC(hw, hdc_win);
                    return Err(Error::capture("window client width exceeds i32"));
                }
            };
            let bh = match i32::try_from(h.max(1)) {
                Ok(v) => v,
                Err(_) => {
                    let _ = ReleaseDC(hw, hdc_win);
                    return Err(Error::capture("window client height exceeds i32"));
                }
            };
            let hdc_mem = CreateCompatibleDC(hdc_win);
            if hdc_mem.is_invalid() {
                let _ = ReleaseDC(hw, hdc_win);
                return Err(Error::capture("CreateCompatibleDC failed"));
            }
            let hbmp = CreateCompatibleBitmap(hdc_win, bw, bh);
            if hbmp.is_invalid() {
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(hw, hdc_win);
                return Err(Error::capture("CreateCompatibleBitmap failed"));
            }
            let old = SelectObject(hdc_mem, hbmp);
            if old.is_invalid() {
                let _ = DeleteObject(hbmp);
                let _ = DeleteDC(hdc_mem);
                let _ = ReleaseDC(hw, hdc_win);
                return Err(Error::capture("SelectObject failed"));
            }
            Ok(Self {
                hwnd: hw,
                hdc_win,
                hdc_mem,
                hbmp,
                old,
                w,
                h,
                bmi: make_bmi(bw, bh),
            })
        }
    }

    /// 客户区尺寸变化时重建位图与 BITMAPINFO。
    ///
    /// 顺序和失败处理都不能省:`CreateCompatibleBitmap` 在进程 GDI 对象配额用尽时会
    /// 失败并返回无效句柄。旧写法无脑把它选进 DC(`SelectObject` 对无效句柄不会生效)、
    /// 再 `DeleteObject` 那张仍被 DC 选中的旧位图(删不掉),然后还把新尺寸写进
    /// `w/h/bmi` —— 从此 `GetDIBits` 永远返回 0,而下一次 `resize_if_needed` 又因为
    /// "尺寸没变"直接早退,这个实例**再也回不来**(即使 GDI 资源已经释放)。
    fn resize_if_needed(&mut self) -> (usize, usize) {
        let (w, h) = client_size(self.hwnd);
        if w == self.w && h == self.h {
            return (self.w, self.h);
        }
        if w == 0 || h == 0 {
            // 窗口被最小化/暂时没客户区:只记 0 尺寸,让 `grab_into` 报那句有用的错误。
            // 旧位图留在 DC 里不动 —— 等窗口恢复尺寸时再换入新的,那时旧的就绪可删。
            self.w = w;
            self.h = h;
            return (self.w, self.h);
        }
        let (Ok(bw), Ok(bh)) = (i32::try_from(w), i32::try_from(h)) else {
            // 尺寸超出 GDI 的 i32 边界:沿用旧位图与旧尺寸,下一帧再试。
            return (self.w, self.h);
        };
        unsafe {
            let new_hbmp = CreateCompatibleBitmap(self.hdc_win, bw, bh);
            if new_hbmp.is_invalid() {
                // 建不出来就沿用旧对象与旧尺寸,下一帧再试;不能改 `w/h/bmi`,
                // 否则位图尺寸与 bmi 不一致,错位画面不会自行恢复。
                return (self.w, self.h);
            }
            // 先确认能换入,再换:SelectObject 失败时新位图尚未被任何 DC 选中,
            // 这时可以直接删掉;旧位图还挂在 DC 上,不能提前动它。
            let prev = SelectObject(self.hdc_mem, new_hbmp);
            if prev.is_invalid() {
                let _ = DeleteObject(new_hbmp);
                return (self.w, self.h);
            }
            // 被换出的那张此刻已不属于任何 DC,这时才能删。
            let _ = DeleteObject(self.hbmp);
            self.hbmp = new_hbmp;
            self.bmi = make_bmi(bw, bh);
        }
        self.w = w;
        self.h = h;
        (self.w, self.h)
    }

    /// PrintWindow 渲染客户区到内存位图,再 `GetDIBits` 直写 `dst`(BGRA)。
    ///
    /// **调用前必须先调 [`resize_if_needed`](Self::resize_if_needed)**,并按它返回的
    /// 尺寸备好 `dst`。这里**不再自己 resize**:再量一次的话,若两次之间客户区尺寸
    /// 变了,写出的字节数就与调用方声明的 `(w,h)` 不符。
    ///
    /// 句柄有效性由两个公开入口(`Capture::grab` / `Capture::grab_into`)在调用
    /// 前统一校验,这里不重复查。
    fn grab_into(&mut self, dst: &mut Vec<u8>) -> Result<()> {
        if self.w == 0 || self.h == 0 {
            return Err(Error::capture(
                "window has an empty client area (minimized?)",
            ));
        }
        // 保证缓冲够长:下面的 GetDIBits 会按裸指针直写 w*h*4 字节。长度已够时
        // resize 是 no-op(调用方 prepare_* 已备好,不重新分配)。尺寸来自客户区,
        // 但走 unsafe 前仍用 checked 算术,避免溢出把一个短缓冲交给 GDI 写爆。
        let bytes = self
            .w
            .checked_mul(self.h)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| Error::capture("window frame byte size overflow"))?;
        let rows = u32::try_from(self.h)
            .map_err(|_| Error::capture("window height exceeds u32 (GetDIBits limit)"))?;
        dst.resize(bytes, 0);
        unsafe {
            // PW_RENDERFULLCONTENT(2):让 DirectComposition/Chromium 系窗口也走
            // 渲染路径。PW_CLIENTONLY(1):位图只有客户区大小,不指定时 PrintWindow
            // 默认复制整个窗口(含标题栏),客户画面会被挤掉/裁剪。
            let flags = PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT | PW_CLIENTONLY.0);
            let ok: BOOL = PrintWindow(self.hwnd, self.hdc_mem, flags);
            if !ok.as_bool() {
                return Err(Error::capture("PrintWindow failed"));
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
}

impl Drop for PrintCap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc_mem, self.old);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.hdc_mem);
            ReleaseDC(self.hwnd, self.hdc_win);
        }
    }
}

fn client_size(hwnd: HWND) -> (usize, usize) {
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() {
            return (0, 0);
        }
        (
            (rc.right - rc.left).max(0) as usize,
            (rc.bottom - rc.top).max(0) as usize,
        )
    }
}

/// 句柄失效要赶在尺寸检查之前说清楚:销毁后 `GetClientRect` 给 0,若先撞上
/// "empty client area (minimized?)",会把"目标没了"误导成"等等就好"。
/// `IsWindow` 是纯查表,每次抓取多一次调用,成本可忽略。
fn check_hwnd(hwnd: HWND) -> Result<()> {
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return Err(Error::capture("window handle invalid (destroyed?)"));
        }
        Ok(())
    }
}

/// 调用方保证 `w > 0 && h > 0` 且都来自受检的 `i32` 转换。
fn make_bmi(w: i32, h: i32) -> BITMAPINFO {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // 负 = 自顶向下,免翻转;h>0 故不会溢出
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = 0; // BI_RGB
        bmi
    }
}

/// [`Capture`] 的 PrintWindow 实现:截指定窗口的客户区,产出 BGRA [`Frame`]。
///
/// 与全屏后端不同,这里的 [`Match`](crate::Match) 坐标是**窗口相对**的;
/// 需要屏幕绝对坐标时叠加窗口左上角偏移即可。
pub struct WindowCapture {
    inner: PrintCap,
}

impl WindowCapture {
    /// 用原生窗口句柄创建(如从其他库拿到的 `HWND.0 as isize`)。
    ///
    /// GDI 对象创建可能失败(句柄失效、GDI 配额耗尽),此时返回 Err 而不是
    /// 造出一个每帧都静默失败的抓窗器。
    pub fn new(hwnd: WindowHandle) -> Result<Self> {
        Ok(WindowCapture {
            inner: PrintCap::new(hwnd)?,
        })
    }

    /// 按**窗口标题**查找顶层窗口并创建(标题精确匹配,找不到返回 Err)。
    ///
    /// 便捷入口;生产环境更推荐自己枚举/持有句柄后用 [`WindowCapture::new`]。
    pub fn from_title(title: &str) -> Result<Self> {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let hw = FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr()));
            if hw.0 == 0 {
                return Err(Error::capture(format!(
                    "no top-level window with title {title:?}"
                )));
            }
            Self::new(hw.0 as isize)
        }
    }

    /// 当前客户区尺寸(尺寸变化后需重新 `grab` 才会更新)。
    pub fn size(&self) -> (usize, usize) {
        (self.inner.w, self.inner.h)
    }
}

impl Capture for WindowCapture {
    fn grab(&mut self) -> Result<Frame> {
        check_hwnd(self.inner.hwnd)?;
        // 尺寸**只取一次**:`resize_if_needed` 返回的就是接下来写入缓冲所用的权威
        // 尺寸,`WindowCap::grab_into` 内部不再重新测量。
        let (w, h) = self.inner.resize_if_needed();
        if w == 0 || h == 0 {
            return Err(Error::capture(
                "window has an empty client area (minimized?)",
            ));
        }
        // 缓冲长度由 WindowCap::grab_into 负责扩到 w*h*4,这里不必先填一遍零。
        let mut pixels = Vec::new();
        self.inner.grab_into(&mut pixels)?;
        Ok(Frame::bgra8(w, h, pixels))
    }

    fn grab_into(&mut self, dst: &mut Frame) -> Result<bool> {
        check_hwnd(self.inner.hwnd)?;
        // 尺寸只取一次,并用它同时定下 `Frame` 的宽高与缓冲长度 —— 两者出自同一次
        // 测量,不可能对不上(旧代码内外各量一次,中间客户区尺寸一变就脱节)。
        let (w, h) = self.inner.resize_if_needed();
        if w == 0 || h == 0 {
            return Err(Error::capture(
                "window has an empty client area (minimized?)",
            ));
        }
        dst.prepare_bgra(w, h);
        self.inner.grab_into(&mut dst.pixels)?;
        Ok(true) // PrintWindow 无从判断是否变化,保守视为已变
    }

    fn backend(&self) -> &'static str {
        "print-window"
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use windows::core::w;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowLongPtrW,
        CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, WM_NCCREATE, WNDCLASSW,
        WS_OVERLAPPEDWINDOW,
    };

    /// 隐藏测试窗口的窗口过程:WM_NCCREATE 把 CREATESTRUCTW 挂到窗口属性上,
    /// 其余消息一律走 DefWindowProcW(不这么做,创建/销毁阶段窗口会自己报错)。
    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        if msg == WM_NCCREATE {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// 句柄失效必须**早失败且说清原因**:真建一个隐藏窗口、销毁、再抓,报错要
    /// 指向 "handle invalid",而不是拖到 PrintWindow 给无法诊断的失败,也不是
    /// 误导性的 "empty client area (minimized?)"。
    #[test]
    fn destroyed_window_reports_invalid_handle() {
        let class = w!("PixhuntInvalidHwndTest");
        unsafe {
            let hmod = windows::Win32::Foundation::HINSTANCE::default();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: hmod,
                lpszClassName: class,
                ..std::mem::zeroed()
            };
            // 类名唯一且本测试进程内只注册一次,返回 0 就是真失败。
            assert!(RegisterClassW(&wc) != 0, "RegisterClassW failed");
            let hwnd = CreateWindowExW(
                Default::default(),
                class,
                w!("pixhunt invalid hwnd test"),
                WS_OVERLAPPEDWINDOW, // 不带 WS_VISIBLE:隐藏窗口,不打扰桌面
                0,
                0,
                200,
                160,
                HWND::default(),
                None,
                hmod,
                None,
            );
            assert!(hwnd.0 != 0, "测试窗口创建失败");
            // 前置确认:活着时客户区尺寸正常,而且**不会**报句柄错误
            // (不校验打印机会因 PW 路径报别的错,这里只钉"不是 handle invalid")。
            let mut cap = WindowCapture::new(hwnd.0).expect("隐藏窗口的 GDI 资源应能建起来");
            assert!(cap.size().0 > 0, "隐藏窗口的客户区也应有尺寸");
            // 存活时抓一次:成功或走 PrintWindow 的别的错都无所谓,唯独不能报
            // "handle invalid"——否则一个对所有句柄都返回失效的 check_hwnd 也能骗过本测试。
            let alive = cap.grab();
            assert!(
                !format!("{:?}", alive.as_ref().err()).contains("handle invalid"),
                "窗口还活着却被判成句柄失效: {alive:?}"
            );
            DestroyWindow(hwnd).ok();
            let err = cap.grab().expect_err("句柄已销毁,抓取必须报错而不是静默");
            let text = err.to_string();
            assert!(
                text.contains("handle invalid"),
                "错误应指向失效句柄,实际: {text}"
            );
        }
    }
}
