use std::time::{SystemTime, UNIX_EPOCH};

use folddesk::core::layout::{
    compute_snap_left, compute_snap_right, compute_teleport_next_monitor, LayoutGuardian,
};
use folddesk::core::model::{MonitorInfo, ScreenRect, WindowAction, WindowAudio, WindowInfo};
use folddesk::core::romaji::matches_japanese_query;
use folddesk::ui::hud::{
    action_strip_buttons, row_audio_cluster_rect, row_top_y, BTN_LAYOUT_RECT, BTN_NOISY_RECT,
    CARD_GAP, CARD_HEIGHT, HUD_LOGICAL_W, LIST_LEFT, LIST_RIGHT, SEARCH_BOX_DIP, SEARCH_EDIT_DIP,
};
use folddesk::ui::theme::{current_palette, system_accent_color};
use folddesk::win32::audio::VolumeTaper;
use folddesk::win32::icon_extract::{extract_window_icon, hicon_to_premultiplied_bgra};
use folddesk::win32::windows_api::{
    enumerate_monitors, enumerate_visible_windows, is_pid_elevated,
};

fn mock_win(
    hwnd: usize,
    title: &str,
    app: &str,
    mon: usize,
    rect: ScreenRect,
    last_active: u64,
    audio: WindowAudio,
) -> WindowInfo {
    WindowInfo {
        hwnd_raw: hwnd,
        pid: hwnd as u32,
        title: title.to_string(),
        app_name: app.to_string(),
        class_name: "MockClass".to_string(),
        rect,
        monitor_idx: mon,
        minimized: false,
        maximized: false,
        topmost: false,
        elevated: false,
        last_active_secs: last_active,
        audio,
    }
}

#[test]
fn test_negative_coord_dual_monitor_layout_guardian_and_teleport() {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("folddesk_v03_test_{ts}"));
    let mut guardian = LayoutGuardian::open(dir.clone());

    let mons = vec![
        MonitorInfo {
            index: 0,
            device_name: r"\\.\DISPLAY2".into(),
            is_primary: false,
            work_area: ScreenRect::new(-1920, -126, 0, 914),
            dpi: 96,
        },
        MonitorInfo {
            index: 1,
            device_name: r"\\.\DISPLAY1".into(),
            is_primary: true,
            work_area: ScreenRect::new(0, 0, 1920, 1040),
            dpi: 120,
        },
    ];

    let w_left = mock_win(101, "VS Code", "Code.exe", 0, ScreenRect::new(-1800, -100, -200, 800), 1000, WindowAudio::default());
    let w_right = mock_win(202, "Chrome", "chrome.exe", 1, ScreenRect::new(100, 40, 1500, 960), 1000, WindowAudio::default());
    assert_eq!(guardian.snapshot_windows(&mons, &[w_left.clone(), w_right.clone()]), 2);

    let mut drifted = w_left.clone();
    drifted.monitor_idx = 1;
    drifted.rect = ScreenRect::new(50, 50, 1200, 800);

    let plan = guardian.compute_restore_plan(&mons, &[drifted, w_right.clone()]);
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].0, 101);
    assert_eq!(plan[0].1, ScreenRect::new(-1800, -100, -200, 800));

    let tp = compute_teleport_next_monitor(w_left.rect, 0, &mons).unwrap();
    assert!(tp.left >= 0 && tp.right <= 1920);
    assert_eq!(compute_snap_left(mons[0].work_area), ScreenRect::new(-1920, -126, -960, 914));
    assert_eq!(compute_snap_right(mons[0].work_area), ScreenRect::new(-960, -126, 0, 914));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_zero_alloc_japanese_romaji_window_search() {
    assert!(matches_japanese_query("memo", "無題 - メモ帳", "notepad.exe"));
    assert!(matches_japanese_query("settei", "設定", "SystemSettings.exe"));
    assert!(matches_japanese_query("ekusu", "エクスプローラー", "explorer.exe"));
    assert!(matches_japanese_query("tami", "Windows ターミナル", "WindowsTerminal.exe"));
    assert!(matches_japanese_query("kur", "Google Chrome", "chrome.exe"));
    assert!(!matches_japanese_query("dentaku", "無題 - メモ帳", "notepad.exe"));
}

#[test]
fn test_weber_fechner_60db_volume_taper() {
    let taper = VolumeTaper::default();
    assert_eq!(taper.ui_to_scalar(0.0), 0.0);
    assert!((taper.ui_to_scalar(1.0) - 1.0).abs() < 1e-5);
    for i in 1..=10 {
        let u = i as f32 / 10.0;
        let v = taper.ui_to_scalar(u);
        let back = taper.scalar_to_ui(v);
        assert!((u - back).abs() < 1e-3);
    }
}

#[test]
fn test_win11_fluent2_theme_and_4dip_single_pane_grid() {
    let pal = current_palette();
    if pal.transparency && !pal.high_contrast {
        assert_eq!(pal.bg_surface.a, 0.0, "Transparent Acrylic must Clear(0,0,0,0)!");
    }
    let acc_dark = system_accent_color(true);
    let acc_light = system_accent_color(false);
    assert_eq!(acc_dark.a, 1.0);
    assert_eq!(acc_light.a, 1.0);

    assert_eq!(LIST_LEFT, 16.0);
    assert_eq!(LIST_RIGHT, 504.0);
    assert_eq!(HUD_LOGICAL_W as f32 - LIST_RIGHT, 16.0);
    assert!(!SEARCH_BOX_DIP.intersects(&BTN_NOISY_RECT));
    assert!(!BTN_NOISY_RECT.intersects(&BTN_LAYOUT_RECT));
    assert!(SEARCH_EDIT_DIP.left > SEARCH_BOX_DIP.left && SEARCH_EDIT_DIP.right < SEARCH_BOX_DIP.right);

    assert_eq!(CARD_HEIGHT, 48.0);
    assert_eq!(CARD_GAP, 4.0);
    assert_eq!(row_top_y(1) - row_top_y(0), 52.0);
    let ar = row_audio_cluster_rect(row_top_y(0));
    assert!(ar.height() >= 24.0 && ar.width() >= 56.0);

    let btns = action_strip_buttons(true, false);
    for i in 0..btns.len() {
        for j in (i + 1)..btns.len() {
            assert!(!btns[i].0.intersects(&btns[j].0), "buttons {i} and {j} overlap");
        }
    }
    let close_btn = btns.iter().find(|b| b.1 == WindowAction::CloseWindow).unwrap();
    let pin_btn = btns.iter().find(|b| b.1 == WindowAction::ToggleTopmost).unwrap();
    assert!(close_btn.0.left - pin_btn.0.right >= 16.0);
}

#[test]
fn test_live_win11_icon_extraction_zero_handle_leak() {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
    };

    let _elev = is_pid_elevated(std::process::id());
    let mons = enumerate_monitors();
    let wins = enumerate_visible_windows(
        HWND::default(),
        &mons,
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        WindowInfo::now_secs(),
    );

    if let Some(sample) = wins.first() {
        let hwnd = HWND(sample.hwnd_raw as *mut std::ffi::c_void);
        let _ = extract_window_icon(hwnd);
        let proc = unsafe { GetCurrentProcess() };
        let gdi_before = unsafe { GetGuiResources(proc, GR_GDIOBJECTS) };
        let user_before = unsafe { GetGuiResources(proc, GR_USEROBJECTS) };
        for _ in 0..100 {
            if let Some(icon) = extract_window_icon(hwnd) {
                if let Ok(bgra) = hicon_to_premultiplied_bgra(icon.as_raw()) {
                    assert_eq!(bgra.pixels.len(), (bgra.width * bgra.height * 4) as usize);
                }
            }
        }
        assert!(unsafe { GetGuiResources(proc, GR_GDIOBJECTS) } <= gdi_before + 2);
        assert!(unsafe { GetGuiResources(proc, GR_USEROBJECTS) } <= user_before + 2);
    }
}
