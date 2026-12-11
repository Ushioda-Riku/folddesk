use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{Error, PCWSTR, PWSTR, Result};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1RenderTarget, D2D1_BITMAP_PROPERTIES,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetClassLongPtrW, GetIconInfo, GetWindowThreadProcessId, SendMessageTimeoutW,
    GCLP_HICONSM, HICON, ICONINFO, ICON_SMALL, ICON_SMALL2, SMTO_ABORTIFHUNG, WM_GETICON,
};

/// Top-down tightly packed premultiplied 32-bit BGRA icon buffer ready for Direct2D.
pub struct BgraIcon {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// RAII wrapper that calls `DestroyIcon` ONLY when owned (from `ExtractIconExW`),
/// never on borrowed window/class handles.
pub struct WindowIcon {
    handle: HICON,
    owned: bool,
}

impl WindowIcon {
    #[inline]
    pub fn as_raw(&self) -> HICON {
        self.handle
    }
}

impl Drop for WindowIcon {
    fn drop(&mut self) {
        if self.owned && !self.handle.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.handle);
            }
        }
    }
}

struct IconInfoGuard(ICONINFO);
impl Drop for IconInfoGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.0.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.0.hbmColor.0));
            }
            if !self.0.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.0.hbmMask.0));
            }
        }
    }
}

struct CompatDcGuard(HDC);
impl Drop for CompatDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Extracts a top-level window's native small icon without leaking GDI/USER handles:
/// 1. `SendMessageTimeoutW(WM_GETICON, ICON_SMALL2 / ICON_SMALL)` (borrowed)
/// 2. `GetClassLongPtrW(GCLP_HICONSM)` (borrowed)
/// 3. `ExtractIconExW` from the process executable path (owned, RAII-destroyed)
pub fn extract_window_icon(hwnd: HWND) -> Option<WindowIcon> {
    for icon_type in [ICON_SMALL2, ICON_SMALL] {
        let mut result: usize = 0;
        let sent = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(icon_type as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                40,
                Some(&mut result),
            )
        };
        if sent.0 != 0 && result != 0 {
            return Some(WindowIcon {
                handle: HICON(result as *mut c_void),
                owned: false,
            });
        }
    }

    let class_icon = unsafe { GetClassLongPtrW(hwnd, GCLP_HICONSM) };
    if class_icon != 0 {
        return Some(WindowIcon {
            handle: HICON(class_icon as *mut c_void),
            owned: false,
        });
    }

    let exe_path = query_window_process_path(hwnd)?;
    extract_exe_small_icon_utf16(&exe_path)
}

/// Extracts small icon directly from a null-terminated UTF-16 executable path (owned HICON).
pub fn extract_exe_small_icon_utf16(exe_path_nul: &[u16]) -> Option<WindowIcon> {
    let mut small_icon = HICON::default();
    let count = unsafe {
        ExtractIconExW(
            PCWSTR(exe_path_nul.as_ptr()),
            0,
            None,
            Some(&mut small_icon),
            1,
        )
    };
    if count > 0 && count != u32::MAX && !small_icon.is_invalid() {
        Some(WindowIcon {
            handle: small_icon,
            owned: true,
        })
    } else {
        None
    }
}

/// Extracts small icon from a filesystem path and converts directly to premultiplied BGRA.
pub fn extract_exe_icon_bgra(path: &std::path::Path) -> Option<BgraIcon> {
    let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    wide.push(0);
    let icon = extract_exe_small_icon_utf16(&wide)?;
    hicon_to_premultiplied_bgra(icon.as_raw()).ok()
}

fn query_window_process_path(hwnd: HWND) -> Option<Vec<u16>> {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let process =
        OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
    let mut buf = vec![0u16; 1024];
    loop {
        let mut len = buf.len() as u32;
        match unsafe {
            QueryFullProcessImageNameW(
                process.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        } {
            Ok(()) => {
                buf.truncate(len as usize + 1);
                return Some(buf);
            }
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && buf.len() < 16384 => {
                buf.resize(buf.len() * 2, 0);
            }
            Err(_) => return None,
        }
    }
}

/// Converts any `HICON` (32-bit alpha, legacy mask-only, or monochrome) into premultiplied BGRA.
/// Strictly frees `hbmColor`, `hbmMask`, and memory DC via RAII guards (zero GDI leaks).
pub fn hicon_to_premultiplied_bgra(hicon: HICON) -> Result<BgraIcon> {
    let mut raw_info = ICONINFO::default();
    unsafe { GetIconInfo(hicon, &mut raw_info)? };
    let info = IconInfoGuard(raw_info);

    let dc = CompatDcGuard(unsafe { CreateCompatibleDC(HDC::default()) });
    if dc.0.is_invalid() {
        return Err(Error::from_win32());
    }

    let has_color = !info.0.hbmColor.is_invalid();
    let has_mask = !info.0.hbmMask.is_invalid();
    if !has_color && !has_mask {
        return Err(Error::from_win32());
    }

    let mut bmp = BITMAP::default();
    let dim_handle = if has_color {
        HGDIOBJ(info.0.hbmColor.0)
    } else {
        HGDIOBJ(info.0.hbmMask.0)
    };
    let copied = unsafe {
        GetObjectW(
            dim_handle,
            size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut BITMAP as *mut c_void),
        )
    };
    if copied == 0 {
        return Err(Error::from_win32());
    }

    let width = bmp.bmWidth.unsigned_abs();
    let raw_height = bmp.bmHeight.unsigned_abs();
    let height = if has_color { raw_height } else { raw_height / 2 };
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err(Error::from_win32());
    }

    let byte_len = (width as usize) * (height as usize) * 4;
    if !has_color {
        let mut mask_both = vec![0u8; byte_len * 2];
        let mut bmi = top_down_bgra_bmi(width, height * 2);
        let lines = unsafe {
            GetDIBits(
                dc.0,
                info.0.hbmMask,
                0,
                height * 2,
                Some(mask_both.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        if lines == 0 {
            return Err(Error::from_win32());
        }
        let (and_plane, xor_plane) = mask_both.split_at(byte_len);
        let mut pixels = vec![0u8; byte_len];
        for ((dst, and_px), xor_px) in pixels
            .chunks_exact_mut(4)
            .zip(and_plane.chunks_exact(4))
            .zip(xor_plane.chunks_exact(4))
        {
            match (and_px[0] != 0, xor_px[0] != 0) {
                (false, false) => dst.copy_from_slice(&[0, 0, 0, 255]),
                (false, true) => dst.copy_from_slice(&[255, 255, 255, 255]),
                (true, _) => dst.copy_from_slice(&[0, 0, 0, 0]),
            }
        }
        return Ok(BgraIcon {
            width,
            height,
            pixels,
        });
    }

    let mut pixels = vec![0u8; byte_len];
    let mut bmi = top_down_bgra_bmi(width, height);
    let lines = unsafe {
        GetDIBits(
            dc.0,
            info.0.hbmColor,
            0,
            height,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err(Error::from_win32());
    }

    let has_alpha = bmp.bmBitsPixel == 32 && pixels.chunks_exact(4).any(|px| px[3] != 0);
    if has_alpha {
        for px in pixels.chunks_exact_mut(4) {
            let a = px[3] as u32;
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
        }
    } else if has_mask {
        let mut mask_pixels = vec![0u8; byte_len];
        let mut mask_bmi = top_down_bgra_bmi(width, height);
        let mask_lines = unsafe {
            GetDIBits(
                dc.0,
                info.0.hbmMask,
                0,
                height,
                Some(mask_pixels.as_mut_ptr() as *mut c_void),
                &mut mask_bmi,
                DIB_RGB_COLORS,
            )
        };
        if mask_lines == 0 {
            return Err(Error::from_win32());
        }
        for (px, mask_px) in pixels.chunks_exact_mut(4).zip(mask_pixels.chunks_exact(4)) {
            if mask_px[0] != 0 {
                px.copy_from_slice(&[0, 0, 0, 0]);
            } else {
                px[3] = 255;
            }
        }
    } else {
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    Ok(BgraIcon {
        width,
        height,
        pixels,
    })
}

fn top_down_bgra_bmi(width: u32, height: u32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn create_d2d_icon_bitmap(
    rt: &ID2D1RenderTarget,
    icon: &BgraIcon,
) -> Result<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe {
        rt.CreateBitmap(
            D2D_SIZE_U {
                width: icon.width,
                height: icon.height,
            },
            Some(icon.pixels.as_ptr() as *const c_void),
            icon.width * 4,
            &props,
        )
    }
}
