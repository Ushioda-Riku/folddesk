#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, InvalidateRect, SetBkColor, SetTextColor,
    ValidateRect, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, SetFocus, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, VK_DOWN, VK_ESCAPE,
    VK_RETURN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowTextLengthW, GetWindowTextW, KillTimer, MoveWindow, PostQuitMessage,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, EN_CHANGE,
    ES_AUTOHSCROLL, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND, GWLP_WNDPROC, HWND_TOPMOST,
    MSG, OBJID_WINDOW, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_ACTIVATE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOLORIZATIONCOLORCHANGED,
    WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETFONT, WM_SETTINGCHANGE, WM_SIZE, WM_THEMECHANGED,
    WM_TIMER, WNDCLASSW, WNDPROC, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_CLIPCHILDREN, WS_POPUP, WS_VISIBLE,
};

use folddesk::core::layout::{
    compute_snap_left, compute_snap_right, compute_teleport_next_monitor, LayoutGuardian,
};
use folddesk::core::model::{MonitorInfo, WindowAction, WindowAudio, WindowInfo};
use folddesk::core::romaji::matches_japanese_query;
use folddesk::ui::hud::{
    apply_win11_backdrop, hit_test_boxes, HitTarget, HudRenderState, HudRenderer, CARD_STRIDE,
    HUD_LOGICAL_H, HUD_LOGICAL_W, LIST_BOTTOM, LIST_TOP, SEARCH_EDIT_DIP,
};
use folddesk::win32::audio::{adjust_pid_volume, query_process_audio_map, toggle_pid_mute};
use folddesk::win32::tray::{
    add_tray_icon, register_taskbar_created_msg, remove_tray_icon, show_tray_menu,
    toggle_autostart, CMD_EXIT, CMD_OPEN_HUD, CMD_RESTORE_LAYOUT, CMD_SAVE_LAYOUT,
    CMD_TOGGLE_AUTOSTART, WM_TRAY_ICON,
};
use folddesk::win32::windows_api::{
    activate_window, apply_window_rect, close_window, enumerate_monitors,
    enumerate_visible_windows, resolve_hud_placement, restore_layout_batch, toggle_window_topmost,
};

const HOTKEY_OPEN: i32 = 1;
const ID_SEARCH_EDIT: usize = 101;
const TIMER_AUDIO_POLL: usize = 8002;
const TIMER_LAYOUT_RESTORE: usize = 8003;

static mut ORIG_EDIT_PROC: WNDPROC = None;

struct AppState {
    hwnd: HWND,
    edit_hwnd: HWND,
    edit_brush: HBRUSH,
    edit_font: HFONT,
    renderer: HudRenderer,
    guardian: LayoutGuardian,
    restoring_layout: bool,
    visible: bool,
    last_active_map: HashMap<usize, u64>,
    monitors: Vec<MonitorInfo>,
    all_windows: Vec<WindowInfo>,
    ranked_indices: Vec<usize>,
    audio_map: HashMap<u32, WindowAudio>,
    query: String,
    noisy_only: bool,
    monitor_filter: Option<usize>,
    selected_idx: usize,
    scroll_offset: usize,
    hovered_target: Option<HitTarget>,
    pressed_target: Option<HitTarget>,
    status_toast: String,
    taskbar_created_msg: u32,
}

impl AppState {
    fn max_visible_rows(&self) -> usize {
        ((LIST_BOTTOM - LIST_TOP) / CARD_STRIDE).floor() as usize
    }

    fn sync_edit_layout_and_theme(&mut self) {
        let dpi = unsafe { GetDpiForWindow(self.hwnd).max(96) };
        let rc = SEARCH_EDIT_DIP.to_physical_rect(dpi);
        unsafe {
            let _ = MoveWindow(
                self.edit_hwnd,
                rc.left,
                rc.top,
                (rc.right - rc.left).max(40),
                (rc.bottom - rc.top).max(16),
                true,
            );
            if !self.edit_brush.0.is_null() {
                let _ = DeleteObject(self.edit_brush);
            }
            self.edit_brush = CreateSolidBrush(self.renderer.palette.edit_bg_colorref);

            if !self.edit_font.0.is_null() {
                let _ = DeleteObject(self.edit_font);
            }
            let h_px = -((14.0 * dpi as f32 / 96.0).round() as i32);
            self.edit_font = CreateFontW(
                h_px,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                w!("Segoe UI Variable Text"),
            );
            let _ = SendMessageW(
                self.edit_hwnd,
                WM_SETFONT,
                WPARAM(self.edit_font.0 as usize),
                LPARAM(1),
            );
            let _ = InvalidateRect(self.edit_hwnd, None, true);
        }
    }

    fn read_edit_text(&mut self) {
        unsafe {
            let len = GetWindowTextLengthW(self.edit_hwnd);
            if len <= 0 {
                self.query.clear();
                return;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            let n = GetWindowTextW(self.edit_hwnd, &mut buf) as usize;
            self.query = String::from_utf16_lossy(&buf[..n]);
        }
    }

    fn refresh_snapshot(&mut self, refresh_audio: bool) {
        let now = WindowInfo::now_secs();
        self.monitors = enumerate_monitors();
        if refresh_audio {
            self.audio_map = query_process_audio_map();
        }
        self.all_windows = enumerate_visible_windows(
            self.hwnd,
            &self.monitors,
            &self.last_active_map,
            &self.audio_map,
            now,
        );
        self.rebuild_ranking();
    }

    /// Deterministic MRU + Romaji/Japanese/ASCII filter (no unpredictable cluster shuffling!).
    fn rebuild_ranking(&mut self) {
        let q = self.query.trim().to_lowercase();
        let mut items: Vec<(usize, u64, u8)> = Vec::with_capacity(self.all_windows.len());
        for (i, w) in self.all_windows.iter().enumerate() {
            if self.noisy_only && !w.audio.is_making_noise() {
                continue;
            }
            if let Some(m) = self.monitor_filter {
                if w.monitor_idx != m {
                    continue;
                }
            }
            let match_rank = if q.is_empty() {
                1u8
            } else {
                let t = w.title.to_lowercase();
                let a = w.app_name.to_lowercase();
                if a.starts_with(&q) {
                    3
                } else if t.contains(&q) || a.contains(&q) || matches_japanese_query(&q, &w.title, &w.app_name) {
                    2
                } else {
                    continue;
                }
            };
            items.push((i, w.last_active_secs, match_rank));
        }

        // Deterministic sort: match quality desc, then strict MRU (last_active_secs desc)
        items.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
        self.ranked_indices = items.into_iter().map(|x| x.0).collect();

        if self.selected_idx >= self.ranked_indices.len() {
            self.selected_idx = self.ranked_indices.len().saturating_sub(1);
        }
        if self.scroll_offset > self.selected_idx {
            self.scroll_offset = self.selected_idx;
        }
    }

    fn selected_window(&self) -> Option<&WindowInfo> {
        let idx = *self.ranked_indices.get(self.selected_idx)?;
        self.all_windows.get(idx)
    }

    fn show_hud(&mut self) {
        self.query.clear();
        unsafe {
            let _ = SetWindowTextW(self.edit_hwnd, w!(""));
        }
        self.noisy_only = false;
        self.monitor_filter = None;
        self.selected_idx = 0;
        self.scroll_offset = 0;
        self.hovered_target = None;
        self.pressed_target = None;
        self.status_toast.clear();
        self.visible = true;
        self.refresh_snapshot(true);

        let (x, y, pw, ph) = resolve_hud_placement(HUD_LOGICAL_W, HUD_LOGICAL_H);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, pw, ph, SWP_SHOWWINDOW);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(self.edit_hwnd);
            let _ = SetTimer(self.hwnd, TIMER_AUDIO_POLL, 1000, None);
        }
        self.sync_edit_layout_and_theme();
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn hide_hud(&mut self) {
        if self.visible {
            self.visible = false;
            self.pressed_target = None;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_AUDIO_POLL);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn move_selection(&mut self, delta: isize) {
        if self.ranked_indices.is_empty() {
            return;
        }
        let max_idx = (self.ranked_indices.len() - 1) as isize;
        let next = (self.selected_idx as isize + delta).clamp(0, max_idx) as usize;
        if next == self.selected_idx {
            return;
        }
        self.selected_idx = next;
        let max_vis = self.max_visible_rows().max(1);
        if self.selected_idx < self.scroll_offset {
            self.scroll_offset = self.selected_idx;
        } else if self.selected_idx >= self.scroll_offset + max_vis {
            self.scroll_offset = self.selected_idx + 1 - max_vis;
        }
    }

    fn switch_to_window(&mut self, hwnd_raw: usize) {
        let _ = activate_window(hwnd_raw);
        let now = WindowInfo::now_secs();
        self.last_active_map.insert(hwnd_raw, now);
        self.hide_hud();
    }

    fn execute_window_action(&mut self, hwnd_raw: usize, action: WindowAction) {
        let Some(win) = self.all_windows.iter().find(|w| w.hwnd_raw == hwnd_raw).cloned() else {
            return;
        };
        if win.elevated && action != WindowAction::ToggleMute {
            self.status_toast = "管理者権限ウィンドウのため操作不可（UIPI保護）".to_string();
            return;
        }

        match action {
            WindowAction::SnapLeft => {
                if let Some(mon) = self.monitors.get(win.monitor_idx) {
                    apply_window_rect(hwnd_raw, compute_snap_left(mon.work_area));
                    self.status_toast = "左半分にスナップしました".to_string();
                }
            }
            WindowAction::SnapRight => {
                if let Some(mon) = self.monitors.get(win.monitor_idx) {
                    apply_window_rect(hwnd_raw, compute_snap_right(mon.work_area));
                    self.status_toast = "右半分にスナップしました".to_string();
                }
            }
            WindowAction::MoveOtherMonitor => {
                if let Some(target) = compute_teleport_next_monitor(win.rect, win.monitor_idx, &self.monitors) {
                    apply_window_rect(hwnd_raw, target);
                    self.status_toast = "別モニタへ移動しました".to_string();
                }
            }
            WindowAction::ToggleTopmost => {
                toggle_window_topmost(hwnd_raw, win.topmost);
                self.status_toast = if win.topmost {
                    "最前面固定を解除しました".to_string()
                } else {
                    "最前面に固定しました".to_string()
                };
            }
            WindowAction::ToggleMute => {
                if let Some(m) = toggle_pid_mute(win.pid) {
                    self.status_toast = if m { "ミュートしました".to_string() } else { "ミュートを解除しました".to_string() };
                }
            }
            WindowAction::CloseWindow => {
                close_window(hwnd_raw);
                self.status_toast = "ウィンドウに終了要求を送信しました".to_string();
            }
        }
        self.refresh_snapshot(true);
    }

    fn save_layout_now(&mut self) {
        let mons = enumerate_monitors();
        let wins = enumerate_visible_windows(self.hwnd, &mons, &self.last_active_map, &self.audio_map, WindowInfo::now_secs());
        let n = self.guardian.snapshot_windows(&mons, &wins);
        self.status_toast = format!("{n} 件のウィンドウ配置を保存しました");
    }

    fn restore_layout_now(&mut self) {
        self.restoring_layout = true;
        let mons = enumerate_monitors();
        let wins = enumerate_visible_windows(self.hwnd, &mons, &self.last_active_map, &self.audio_map, WindowInfo::now_secs());
        let plan = self.guardian.compute_restore_plan(&mons, &wins);
        if plan.is_empty() {
            self.status_toast = "すべてのウィンドウは保存済み配置です".to_string();
        } else {
            let moved = restore_layout_batch(&plan);
            self.status_toast = format!("{moved} 件のウィンドウ配置を復元しました");
        }
        self.restoring_layout = false;
        if self.visible {
            self.refresh_snapshot(false);
        }
    }

    fn handle_click(&mut self, x_dip: f32, y_dip: f32) {
        let Some(hit) = hit_test_boxes(&self.renderer.last_hit_boxes, x_dip, y_dip) else {
            return;
        };
        match hit {
            HitTarget::ToggleNoisyOnly => {
                self.noisy_only = !self.noisy_only;
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.rebuild_ranking();
            }
            HitTarget::LayoutPrimaryAction => {
                let drifted = self.guardian.compute_restore_plan(&self.monitors, &self.all_windows).len();
                if drifted > 0 {
                    self.restore_layout_now();
                } else {
                    self.save_layout_now();
                }
            }
            HitTarget::MonitorFilter(m) => {
                self.monitor_filter = if self.monitor_filter == m { None } else { m };
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.rebuild_ranking();
            }
            HitTarget::WindowCard { hwnd_raw, .. } => {
                self.switch_to_window(hwnd_raw);
            }
            HitTarget::WindowAudioCluster { pid, .. } => {
                if let Some(m) = toggle_pid_mute(pid) {
                    self.status_toast = if m { "ミュートしました".to_string() } else { "ミュートを解除しました".to_string() };
                    self.refresh_snapshot(true);
                }
            }
            HitTarget::WindowActionChip { hwnd_raw, action } => {
                self.execute_window_action(hwnd_raw, action);
            }
        }
    }

    fn paint(&mut self) {
        let windows: Vec<&WindowInfo> = self.ranked_indices.iter().filter_map(|&i| self.all_windows.get(i)).collect();
        let noisy_count = self.all_windows.iter().filter(|w| w.audio.is_making_noise()).count();
        let drifted_count = self.guardian.compute_restore_plan(&self.monitors, &self.all_windows).len();

        let state = HudRenderState {
            noisy_only: self.noisy_only,
            noisy_count,
            drifted_count,
            monitor_filter: self.monitor_filter,
            monitors: &self.monitors,
            windows: &windows,
            selected_idx: self.selected_idx,
            scroll_offset: self.scroll_offset,
            hovered_target: self.hovered_target,
            pressed_target: self.pressed_target,
            status_toast: &self.status_toast,
        };
        let dpi = unsafe { GetDpiForWindow(self.hwnd).max(96) };
        let _ = self.renderer.render(self.hwnd, dpi, &state);
    }
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FoldDesk")
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN {
        let vk = wparam.0 as u16;
        if vk == VK_DOWN.0 || vk == VK_UP.0 || vk == VK_RETURN.0 || vk == VK_ESCAPE.0 {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if vk == VK_ESCAPE.0 {
                            app.hide_hud();
                        } else if vk == VK_DOWN.0 {
                            app.move_selection(1);
                        } else if vk == VK_UP.0 {
                            app.move_selection(-1);
                        } else if vk == VK_RETURN.0 {
                            if let Some(w) = app.selected_window() {
                                let raw = w.hwnd_raw;
                                app.switch_to_window(raw);
                            }
                        }
                        let _ = InvalidateRect(app.hwnd, None, false);
                    }
                });
            }));
            return LRESULT(0);
        }
    }
    CallWindowProcW(ORIG_EDIT_PROC, hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _ts: u32,
) {
    if hwnd.0.is_null() || id_object != OBJID_WINDOW.0 || id_child != 0 {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        APP.with(|cell| {
            if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                if hwnd == app.hwnd || hwnd == app.edit_hwnd {
                    return;
                }
                let raw = hwnd.0 as usize;
                let now = WindowInfo::now_secs();
                if event == EVENT_SYSTEM_FOREGROUND {
                    // Cap ring buffer size to 256 entries (privacy & bounded memory)
                    if app.last_active_map.len() > 256 {
                        app.last_active_map.clear();
                    }
                    app.last_active_map.insert(raw, now);
                } else if event == EVENT_SYSTEM_MOVESIZEEND && !app.restoring_layout {
                    let mons = enumerate_monitors();
                    let wins = enumerate_visible_windows(app.hwnd, &mons, &app.last_active_map, &app.audio_map, now);
                    if let Some(w) = wins.iter().find(|w| w.hwnd_raw == raw) {
                        app.guardian.record_window_move(&mons, w);
                    }
                }
            }
        });
    }));
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let _mutex = CreateMutexW(None, true, w!("Local\\FoldDesk_SingleInstance_Mutex"));
        if windows::Win32::Foundation::GetLastError()
            == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
        {
            return;
        }

        let hinst: HINSTANCE = match GetModuleHandleW(None) {
            Ok(h) => h.into(),
            Err(_) => return,
        };

        let class_name = w!("FoldDeskHudClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wndproc),
            hInstance: hinst,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("FoldDesk"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            HUD_LOGICAL_W,
            HUD_LOGICAL_H,
            None,
            None,
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        // Native Win32 Edit control inside the search box for 100% OS-native Japanese IME & Win+H voice!
        let edit_hwnd = match CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            46,
            19,
            296,
            22,
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_SEARCH_EDIT as *mut c_void),
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };
        let cue = w!("ウィンドウ名・アプリ名・ローマ字で検索...");
        let _ = SendMessageW(edit_hwnd, 0x1501, WPARAM(1), LPARAM(cue.as_ptr() as isize));
        let prev = SetWindowLongPtrW(edit_hwnd, GWLP_WNDPROC, edit_subclass_proc as *const () as isize);
        ORIG_EDIT_PROC = std::mem::transmute::<isize, WNDPROC>(prev);

        let renderer = match HudRenderer::new() {
            Ok(r) => r,
            Err(_) => return,
        };
        apply_win11_backdrop(hwnd, renderer.palette);

        let mut guardian = LayoutGuardian::open(data_dir());
        let init_mons = enumerate_monitors();
        let init_audio = query_process_audio_map();
        let init_wins = enumerate_visible_windows(hwnd, &init_mons, &HashMap::new(), &init_audio, WindowInfo::now_secs());
        if guardian.saved_count_for(&init_mons) == 0 && !init_wins.is_empty() {
            guardian.snapshot_windows(&init_mons, &init_wins);
        }

        let taskbar_created_msg = register_taskbar_created_msg();
        add_tray_icon(hwnd);
        let _ = RegisterHotKey(hwnd, HOTKEY_OPEN, MOD_ALT | MOD_NOREPEAT, b'Q' as u32);

        let fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            HMODULE::default(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let move_hook = SetWinEventHook(
            EVENT_SYSTEM_MOVESIZEEND,
            EVENT_SYSTEM_MOVESIZEEND,
            HMODULE::default(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let mut init_state = AppState {
            hwnd,
            edit_hwnd,
            edit_brush: HBRUSH::default(),
            edit_font: HFONT::default(),
            renderer,
            guardian,
            restoring_layout: false,
            visible: false,
            last_active_map: HashMap::new(),
            monitors: init_mons,
            all_windows: init_wins,
            ranked_indices: Vec::new(),
            audio_map: init_audio,
            query: String::new(),
            noisy_only: false,
            monitor_filter: None,
            selected_idx: 0,
            scroll_offset: 0,
            hovered_target: None,
            pressed_target: None,
            status_toast: String::new(),
            taskbar_created_msg,
        };
        init_state.sync_edit_layout_and_theme();
        APP.with(|cell| *cell.borrow_mut() = Some(init_state));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnhookWinEvent(fg_hook);
        let _ = UnhookWinEvent(move_hook);
        let _ = UnregisterHotKey(hwnd, HOTKEY_OPEN);
        remove_tray_icon(hwnd);
    }
}

unsafe extern "system" fn main_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    catch_unwind(AssertUnwindSafe(|| main_wndproc_inner(hwnd, msg, wparam, lparam)))
        .unwrap_or_else(|_| DefWindowProcW(hwnd, msg, wparam, lparam))
}

unsafe fn main_wndproc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let is_taskbar_recreated = APP.with(|cell| {
        cell.try_borrow()
            .ok()
            .as_deref()
            .and_then(|o| o.as_ref())
            .map(|a| a.taskbar_created_msg != 0 && msg == a.taskbar_created_msg)
            .unwrap_or(false)
    });
    if is_taskbar_recreated {
        add_tray_icon(hwnd);
        return LRESULT(0);
    }

    match msg {
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            return APP.with(|cell| {
                if let Some(app) = cell.try_borrow().ok().as_deref().and_then(|o| o.as_ref()) {
                    SetTextColor(hdc, app.renderer.palette.edit_fg_colorref);
                    SetBkColor(hdc, app.renderer.palette.edit_bg_colorref);
                    return LRESULT(app.edit_brush.0 as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            });
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == ID_SEARCH_EDIT && code == EN_CHANGE {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        app.read_edit_text();
                        app.selected_idx = 0;
                        app.scroll_offset = 0;
                        app.rebuild_ranking();
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_OPEN {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.visible {
                            app.hide_hud();
                        } else {
                            app.show_hud();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            let _ = SetTimer(hwnd, TIMER_LAYOUT_RESTORE, 2200, None);
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let ev = wparam.0 as u32;
            if ev == PBT_APMRESUMEAUTOMATIC || ev == PBT_APMRESUMESUSPEND {
                let _ = SetTimer(hwnd, TIMER_LAYOUT_RESTORE, 2800, None);
            }
            LRESULT(1)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_AUDIO_POLL {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.visible {
                            app.audio_map = query_process_audio_map();
                            for w in &mut app.all_windows {
                                w.audio = app.audio_map.get(&w.pid).copied().unwrap_or_default();
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                });
            } else if wparam.0 == TIMER_LAYOUT_RESTORE {
                let _ = KillTimer(hwnd, TIMER_LAYOUT_RESTORE);
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        app.restore_layout_now();
                    }
                });
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED | WM_THEMECHANGED => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.renderer.refresh_theme(hwnd);
                    app.sync_edit_layout_and_theme();
                    if app.visible {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = *(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_SHOWWINDOW,
            );
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.sync_edit_layout_and_theme();
                    let _ = InvalidateRect(hwnd, None, false);
                }
            });
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.renderer.resize(w, h);
                }
            });
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                let fg = GetForegroundWindow();
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        if app.visible && fg != app.hwnd && fg != app.edit_hwnd {
                            app.hide_hud();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = ((lparam.0 & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            let y_dip = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    let hit = hit_test_boxes(&app.renderer.last_hit_boxes, x_dip, y_dip);
                    if let Some(HitTarget::WindowCard { idx, .. }) = hit {
                        app.selected_idx = idx;
                    }
                    if app.hovered_target != hit {
                        app.hovered_target = hit;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = ((lparam.0 & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            let y_dip = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.pressed_target = hit_test_boxes(&app.renderer.last_hit_boxes, x_dip, y_dip);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let x_dip = ((lparam.0 & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            let y_dip = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) * 96.0 / dpi;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.pressed_target = None;
                    app.handle_click(x_dip, y_dip);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta_raw = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let notches = delta_raw / 120.0;
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    if let Some(HitTarget::WindowAudioCluster { pid, .. }) = app.hovered_target {
                        if let Some(new_vol) = adjust_pid_volume(pid, notches) {
                            let pct = (new_vol * 100.0).round() as i32;
                            app.status_toast = format!("アプリ音量 → {pct}%");
                            app.audio_map = query_process_audio_map();
                            for w in &mut app.all_windows {
                                w.audio = app.audio_map.get(&w.pid).copied().unwrap_or_default();
                            }
                        }
                    } else if notches < 0.0 {
                        app.move_selection(1);
                    } else if notches > 0.0 {
                        app.move_selection(-1);
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                    app.paint();
                }
            });
            let _ = ValidateRect(hwnd, None);
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONDOWN {
                APP.with(|cell| {
                    if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                        app.show_hud();
                    }
                });
            } else if ev == WM_RBUTTONUP {
                let saved = APP.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .as_deref()
                        .and_then(|o| o.as_ref())
                        .map(|a| a.guardian.saved_count_for(&a.monitors))
                        .unwrap_or(0)
                });
                match show_tray_menu(hwnd, saved) {
                    CMD_OPEN_HUD => APP.with(|cell| {
                        if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                            app.show_hud();
                        }
                    }),
                    CMD_SAVE_LAYOUT => APP.with(|cell| {
                        if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                            app.save_layout_now();
                        }
                    }),
                    CMD_RESTORE_LAYOUT => APP.with(|cell| {
                        if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(|o| o.as_mut()) {
                            app.restore_layout_now();
                        }
                    }),
                    CMD_TOGGLE_AUTOSTART => {
                        let _ = toggle_autostart();
                    }
                    CMD_EXIT => PostQuitMessage(0),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
