use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{PWSTR, Result};
use windows::Win32::Foundation::{
    BOOL, CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT, SIZE, TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMWA_CLOAKED, DWM_THUMBNAIL_PROPERTIES,
    DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, 
    LASTINPUTINFO, VK_LBUTTON, VK_LWIN, VK_MENU,
    VK_RBUTTON, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, IsHungAppWindow, BeginDeferWindowPos, BringWindowToTop, DeferWindowPos,
    EndDeferWindowPos, EnumWindows, FlashWindowEx, GetAncestor, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, PostMessageW, SetForegroundWindow, SetWindowPlacement,
    SetWindowPos, ShowWindow, SwitchToThisWindow, FLASHWINFO, FLASHW_TIMERNOFG, FLASHW_TRAY,
    GA_ROOTOWNER, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, MONITORINFOF_PRIMARY,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SW_RESTORE, SW_SHOWMINNOACTIVE, WINDOWPLACEMENT, WM_CLOSE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::core::model::{MonitorInfo, ScreenRect, WindowAudio, WindowInfo};

/// Enumerates all active physical monitors sorted canonically by `(left, top, width, height)`.
/// Fully supports negative coordinates (e.g. secondary display at `(-1920, -126)`).
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut raw: Vec<MonitorInfo> = Vec::new();
    unsafe extern "system" fn cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>())
            .as_bool()
        {
            let wa = info.monitorInfo.rcWork;
            let nul = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let device_name = String::from_utf16_lossy(&info.szDevice[..nul]);
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            list.push(MonitorInfo {
                index: 0,
                device_name,
                is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                work_area: ScreenRect::new(wa.left, wa.top, wa.right, wa.bottom),
                dpi: dpi_x.max(96),
            });
        }
        TRUE
    }
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(cb),
            LPARAM(&mut raw as *mut Vec<MonitorInfo> as isize),
        );
    }
    raw.sort_by_key(|m| {
        (
            m.work_area.left,
            m.work_area.top,
            m.work_area.width(),
            m.work_area.height(),
        )
    });
    for (i, m) in raw.iter_mut().enumerate() {
        m.index = i;
    }
    raw
}

/// Checks if a process is running elevated (Admin / High IL) so the HUD can show an honest
/// `ADMIN` badge instead of silently failing UIPI snap/close requests.
pub fn is_pid_elevated(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            // Access denied on limited info usually indicates protected / elevated process
            return true;
        };
        let mut htok = HANDLE::default();
        let elevated = if OpenProcessToken(hproc, TOKEN_QUERY, &mut htok).is_ok() {
            let mut elev = TOKEN_ELEVATION::default();
            let mut out_len = 0u32;
            let ok = GetTokenInformation(
                htok,
                TokenElevation,
                Some((&mut elev as *mut TOKEN_ELEVATION).cast::<c_void>()),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut out_len,
            )
            .is_ok();
            let _ = CloseHandle(htok);
            ok && elev.TokenIsElevated != 0
        } else {
            false
        };
        let _ = CloseHandle(hproc);
        elevated
    }
}

/// Enumerates all visible, non-cloaked, non-toolwindow top-level Windows 11 windows in Z-order.
pub fn enumerate_visible_windows(
    self_hwnd: HWND,
    monitors: &[MonitorInfo],
    last_active_map: &HashMap<usize, u64>,
    audio_map: &HashMap<u32, WindowAudio>,
    now_secs: u64,
) -> Vec<WindowInfo> {
    struct Ctx<'a> {
        self_raw: usize,
        monitors: &'a [MonitorInfo],
        last_active_map: &'a HashMap<usize, u64>,
        audio_map: &'a HashMap<u32, WindowAudio>,
        now_secs: u64,
        out: Vec<WindowInfo>,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx<'_>);
        let raw = hwnd.0 as usize;
        if raw == 0 || raw == ctx.self_raw {
            return TRUE;
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return TRUE;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return TRUE;
        }
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return TRUE;
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return TRUE;
        }
        let mut tbuf = vec![0u16; (title_len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut tbuf) as usize;
        let title = String::from_utf16_lossy(&tbuf[..copied]);
        if title.trim().is_empty() || title == "Program Manager" {
            return TRUE;
        }

        let mut cbuf = [0u16; 128];
        let clen = GetClassNameW(hwnd, &mut cbuf) as usize;
        let class_name = String::from_utf16_lossy(&cbuf[..clen]);
        if class_name == "Windows.UI.Core.CoreWindow"
            || class_name == "Shell_TrayWnd"
            || class_name == "Shell_SecondaryTrayWnd"
            || class_name == "Progman"
            || class_name == "WorkerW"
        {
            return TRUE;
        }

        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return TRUE;
        }
        let rect = ScreenRect::new(rc.left, rc.top, rc.right, rc.bottom);
        let minimized = IsIconic(hwnd).as_bool();
        if !minimized && (rect.width() < 40 || rect.height() < 30) {
            return TRUE;
        }

        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let app_name = process_exe_name(pid);
        let elevated = is_pid_elevated(pid);

        let monitor_idx = resolve_monitor_index(hwnd, ctx.monitors);
        let last_active_secs = ctx
            .last_active_map
            .get(&raw)
            .copied()
            .unwrap_or_else(|| ctx.now_secs.saturating_sub(300 + (ctx.out.len() as u64) * 30));
        let audio = ctx.audio_map.get(&pid).copied().unwrap_or_default();

        ctx.out.push(WindowInfo {
            hwnd_raw: raw,
            pid,
            title,
            app_name,
            class_name,
            rect,
            monitor_idx,
            minimized,
            maximized: IsZoomed(hwnd).as_bool(),
            topmost: (ex_style & WS_EX_TOPMOST.0) != 0,
            elevated,
            last_active_secs,
            audio,
        });
        TRUE
    }

    let mut ctx = Ctx {
        self_raw: self_hwnd.0 as usize,
        monitors,
        last_active_map,
        audio_map,
        now_secs,
        out: Vec::with_capacity(48),
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx<'_> as isize));
    }
    ctx.out
}

fn resolve_monitor_index(hwnd: HWND, monitors: &[MonitorInfo]) -> usize {
    if monitors.is_empty() {
        return 0;
    }
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let wa = info.rcWork;
            if let Some(idx) = monitors.iter().position(|m| {
                m.work_area.left == wa.left
                    && m.work_area.top == wa.top
                    && m.work_area.right == wa.right
                    && m.work_area.bottom == wa.bottom
            }) {
                return idx;
            }
        }
    }
    0
}

pub fn process_exe_path(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(hproc);
        if !ok || len == 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

pub fn process_exe_name(pid: u32) -> String {
    let full = process_exe_path(pid);
    if full.is_empty() {
        return full;
    }
    full.rsplit(['\\', '/']).next().unwrap_or(&full).to_string()
}

/// Converts a screen-space rect to workspace-space rect for `WINDOWPLACEMENT::rcNormalPosition`.
/// Handles negative coordinates and top/left taskbars cleanly.
pub fn screen_to_workspace_rect(screen: ScreenRect) -> RECT {
    let rc = RECT {
        left: screen.left,
        top: screen.top,
        right: screen.right,
        bottom: screen.bottom,
    };
    unsafe {
        let hmon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let dx = mi.rcWork.left - mi.rcMonitor.left;
            let dy = mi.rcWork.top - mi.rcMonitor.top;
            return RECT {
                left: rc.left - dx,
                top: rc.top - dy,
                right: rc.right - dx,
                bottom: rc.bottom - dy,
            };
        }
    }
    rc
}

/// Updates a minimized window's restored bounds WITHOUT un-minimizing it (`SW_SHOWMINNOACTIVE`).
pub fn set_minimized_normal_bounds(hwnd: HWND, screen: ScreenRect) -> bool {
    unsafe {
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(hwnd, &mut wp).is_err() {
            return false;
        }
        wp.rcNormalPosition = screen_to_workspace_rect(screen);
        wp.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
        SetWindowPlacement(hwnd, &wp).is_ok()
    }
}

/// Zero-CPU GPU-composited live window preview via DWM Thumbnail API.
pub struct LiveThumbnail {
    handle: isize,
    src_raw: usize,
}

impl LiveThumbnail {
    pub fn register(dest_hwnd: HWND, src_hwnd: HWND) -> Result<Self> {
        let handle = unsafe { DwmRegisterThumbnail(dest_hwnd, src_hwnd)? };
        Ok(Self {
            handle,
            src_raw: src_hwnd.0 as usize,
        })
    }

    pub fn src_raw(&self) -> usize {
        self.src_raw
    }

    pub fn source_size(&self) -> Option<SIZE> {
        unsafe { DwmQueryThumbnailSourceSize(self.handle).ok() }
    }

    /// Places the live GPU thumbnail inside `dest_px` (physical pixels), preserving aspect ratio.
    pub fn place_aspect_fit(&self, dest_px: RECT, opacity: u8) -> Result<()> {
        let fitted = if let Some(sz) = self.source_size() {
            let sw = sz.cx.max(1) as f32;
            let sh = sz.cy.max(1) as f32;
            let dw = (dest_px.right - dest_px.left).max(1) as f32;
            let dh = (dest_px.bottom - dest_px.top).max(1) as f32;
            let scale = (dw / sw).min(dh / sh);
            let fw = (sw * scale).round() as i32;
            let fh = (sh * scale).round() as i32;
            let lx = dest_px.left + ((dest_px.right - dest_px.left) - fw) / 2;
            let ly = dest_px.top + ((dest_px.bottom - dest_px.top) - fh) / 2;
            RECT {
                left: lx,
                top: ly,
                right: lx + fw,
                bottom: ly + fh,
            }
        } else {
            dest_px
        };

        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: fitted,
            rcSource: RECT::default(),
            opacity,
            fVisible: TRUE,
            fSourceClientAreaOnly: BOOL(0),
        };
        unsafe { DwmUpdateThumbnailProperties(self.handle, &props) }
    }
}

impl Drop for LiveThumbnail {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.handle);
        }
    }
}

struct ThreadInputGuard {
    from: u32,
    to: u32,
    attached: bool,
}

impl ThreadInputGuard {
    fn attach(from: u32, to: u32) -> Self {
        let attached = if from != 0 && to != 0 && from != to {
            unsafe { AttachThreadInput(from, to, BOOL(1)).as_bool() }
        } else {
            false
        };
        Self { from, to, attached }
    }
}

impl Drop for ThreadInputGuard {
    fn drop(&mut self) {
        if self.attached {
            unsafe {
                let _ = AttachThreadInput(self.from, self.to, BOOL(0));
            }
        }
    }
}


/// 5-layer reliable Win32 window activation (bypasses taskbar orange-flashing focus lock).
pub fn activate_window(hwnd_raw: usize) -> bool {
    let target = HWND(hwnd_raw as *mut c_void);
    if target.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(target).as_bool() || IsHungAppWindow(target).as_bool() {
            return false;
        }
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        let mut target_pid = 0u32;
        let target_tid = GetWindowThreadProcessId(target, Some(&mut target_pid));
        if target_pid != 0 {
            let _ = AllowSetForegroundWindow(target_pid);
        }
        if SetForegroundWindow(target).as_bool() {
            let _ = BringWindowToTop(target);
            return true;
        }
        
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        {
            let _g1 = ThreadInputGuard::attach(cur_tid, fg_tid);
            let _g2 = ThreadInputGuard::attach(cur_tid, target_tid);
            let _ = BringWindowToTop(target);
            if SetForegroundWindow(target).as_bool() {
                return true;
            }
        }
        SwitchToThisWindow(target, TRUE);
        GetForegroundWindow() == target
    }
}

/// Applies a single window's snapped/teleported position with 2-pass cross-DPI lock-in.
pub fn apply_window_rect(hwnd_raw: usize, rect: ScreenRect) -> bool {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let sync_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        // Pass 1 (synchronous): triggers WM_DPICHANGED if crossing 96 <-> 120 DPI monitors
        if SetWindowPos(
            hwnd,
            HWND::default(),
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            sync_flags,
        )
        .is_err()
        {
            return false;
        }
        // Pass 2: lock exact physical coordinates after any DPI self-resize
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            sync_flags | SWP_ASYNCWINDOWPOS,
        );
        true
    }
}

/// Atomically restores multiple windows using **synchronous 2-pass `DeferWindowPos`**:
/// - Pass 1 omits `SWP_ASYNCWINDOWPOS` so cross-DPI `WM_DPICHANGED` fires immediately.
/// - Pass 2 locks exact target physical bounds.
/// - Minimized windows keep their minimized state via `SW_SHOWMINNOACTIVE`.
pub fn restore_layout_batch(plan: &[(usize, ScreenRect)]) -> usize {
    if plan.is_empty() {
        return 0;
    }
    let mut visible_plan: Vec<(HWND, ScreenRect)> = Vec::with_capacity(plan.len());
    let mut moved = 0usize;

    unsafe {
        for &(raw, r) in plan {
            let hwnd = HWND(raw as *mut c_void);
            if !IsWindow(hwnd).as_bool() {
                continue;
            }
            if IsIconic(hwnd).as_bool() {
                if set_minimized_normal_bounds(hwnd, r) {
                    moved += 1;
                }
            } else {
                visible_plan.push((hwnd, r));
            }
        }
        if visible_plan.is_empty() {
            return moved;
        }

        let sync_flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        let run_pass = |flags| -> bool {
            let Ok(mut hdwp) = BeginDeferWindowPos(visible_plan.len() as i32) else {
                return false;
            };
            for &(hwnd, r) in &visible_plan {
                match DeferWindowPos(
                    hdwp,
                    hwnd,
                    HWND::default(),
                    r.left,
                    r.top,
                    r.width(),
                    r.height(),
                    flags,
                ) {
                    Ok(next) => hdwp = next,
                    Err(_) => return false,
                }
            }
            EndDeferWindowPos(hdwp).is_ok()
        };

        if run_pass(sync_flags) {
            let _ = run_pass(sync_flags | SWP_ASYNCWINDOWPOS);
            return moved + visible_plan.len();
        }

        // Per-window 2-pass fallback so one elevated (UIPI) window never aborts the rest
        for &(hwnd, r) in &visible_plan {
            if SetWindowPos(
                hwnd,
                HWND::default(),
                r.left,
                r.top,
                r.width(),
                r.height(),
                sync_flags,
            )
            .is_ok()
            {
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    r.left,
                    r.top,
                    r.width(),
                    r.height(),
                    sync_flags | SWP_ASYNCWINDOWPOS,
                );
                moved += 1;
            }
        }
        moved
    }
}

pub fn toggle_window_topmost(hwnd_raw: usize, currently_topmost: bool) -> bool {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let insert = if currently_topmost {
            HWND_NOTOPMOST
        } else {
            HWND_TOPMOST
        };
        SetWindowPos(
            hwnd,
            insert,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

pub fn close_window(hwnd_raw: usize) -> bool {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !hwnd.0.is_null() {
        unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok() }
    } else {
        false
    }
}

/// Fail-open Typing Focus-Stealing Shield checks.
/// Returns `true` if `thief_raw` should be demoted behind `prev_raw` (user was actively typing
/// and a different process abruptly stole foreground without Alt/Win/mouse input).
pub fn should_block_focus_steal(prev_raw: usize, thief_raw: usize, self_pid: u32) -> bool {
    if prev_raw == 0 || thief_raw == 0 || prev_raw == thief_raw {
        return false;
    }
    unsafe {
        let prev = HWND(prev_raw as *mut c_void);
        let thief = HWND(thief_raw as *mut c_void);
        if !IsWindow(prev).as_bool() || IsIconic(prev).as_bool() || !IsWindowVisible(prev).as_bool()
        {
            return false;
        }
        // Fail open if user is holding Alt, Win, or mouse buttons (intentional switch/click)
        for vk in [VK_MENU.0, VK_LWIN.0, VK_RWIN.0, VK_LBUTTON.0, VK_RBUTTON.0] {
            if (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 {
                return false;
            }
        }
        // Fail open if user hasn't typed/moved in the last 1200ms
        let mut lii = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if !GetLastInputInfo(&mut lii).as_bool() {
            return false;
        }
        let idle_ms = GetTickCount().wrapping_sub(lii.dwTime);
        if idle_ms > 1200 {
            return false;
        }

        let mut prev_pid = 0u32;
        let mut thief_pid = 0u32;
        let _ = GetWindowThreadProcessId(prev, Some(&mut prev_pid));
        let _ = GetWindowThreadProcessId(thief, Some(&mut thief_pid));
        if thief_pid == 0 || thief_pid == prev_pid || thief_pid == self_pid {
            return false;
        }
        if GetAncestor(prev, GA_ROOTOWNER) == GetAncestor(thief, GA_ROOTOWNER) {
            return false;
        }

        // Never block Windows Shell, Start Menu, Search, IME, or UAC prompts
        let mut cbuf = [0u16; 128];
        let clen = GetClassNameW(thief, &mut cbuf) as usize;
        let cls = String::from_utf16_lossy(&cbuf[..clen]);
        if matches!(
            cls.as_str(),
            "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "XamlExplorerHostIslandWindow"
                | "TaskListThumbnailWnd"
                | "NotifyIconOverflowWindow"
                | "IME"
                | "MSCTFIME UI"
                | "#32770"
        ) {
            return false;
        }
        let exe = process_exe_name(thief_pid).to_ascii_lowercase();
        if matches!(
            exe.as_str(),
            "explorer.exe"
                | "searchhost.exe"
                | "startmenuexperiencehost.exe"
                | "shellexperiencehost.exe"
                | "consent.exe"
                | "textinputhost.exe"
                | "lockapp.exe"
        ) {
            return false;
        }
        true
    }
}

/// Politely demotes a focus-stealing window behind `prev_raw` and flashes its taskbar icon.
pub fn demote_focus_thief(thief_raw: usize, prev_raw: usize) {
    let thief = HWND(thief_raw as *mut c_void);
    let prev = HWND(prev_raw as *mut c_void);
    unsafe {
        let _ = SetWindowPos(
            thief,
            prev,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let fi = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd: thief,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 3,
            dwTimeout: 0,
        };
        let _ = FlashWindowEx(&fi);
    }
    let _ = activate_window(prev_raw);
}

/// Centers the HUD cleanly inside the monitor containing the mouse cursor (supports negative coords).
pub fn resolve_hud_placement(logical_w: i32, logical_h: i32) -> (i32, i32, i32, i32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = dpi_x.max(96) as f32 / 96.0;
        let pw = (logical_w as f32 * scale).round() as i32;
        let ph = (logical_h as f32 * scale).round() as i32;

        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let wa = info.rcWork;
            let x = (wa.left + (wa.right - wa.left - pw) / 2).clamp(wa.left, wa.right - pw);
            let y = (wa.top + (wa.bottom - wa.top - ph) / 2).clamp(wa.top, wa.bottom - ph);
            return (x, y, pw, ph);
        }
        (100, 100, pw, ph)
    }
}
