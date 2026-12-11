use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, RegisterWindowMessageW,
    SetForegroundWindow, TrackPopupMenu, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WM_APP,
};

pub const WM_TRAY_ICON: u32 = WM_APP + 101;
pub const CMD_OPEN_HUD: usize = 2001;
pub const CMD_SAVE_LAYOUT: usize = 2002;
pub const CMD_RESTORE_LAYOUT: usize = 2003;
pub const CMD_TOGGLE_AUTOSTART: usize = 2006;
pub const CMD_EXIT: usize = 2099;

pub fn register_taskbar_created_msg() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

pub fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            ..Default::default()
        };
        let tip = "FoldDesk v0.3 — Alt+Q Window, Audio & Monitor HUD";
        for (i, u) in tip.encode_utf16().take(127).enumerate() {
            nid.szTip[i] = u;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut size = 0u32;
        let ok = RegQueryValueExW(hkey, w!("FoldDesk"), None, None, None, Some(&mut size)).is_ok();
        let _ = RegCloseKey(hkey);
        ok && size > 2
    }
}

pub fn toggle_autostart() -> bool {
    let currently = is_autostart_enabled();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return currently;
        }
        if currently {
            let _ = RegDeleteValueW(hkey, w!("FoldDesk"));
            let _ = RegCloseKey(hkey);
            false
        } else {
            if let Ok(exe) = std::env::current_exe() {
                let mut val: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().collect();
                val.push(0);
                let bytes = std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2);
                let _ = RegSetValueExW(hkey, w!("FoldDesk"), 0, REG_SZ, Some(bytes));
            }
            let _ = RegCloseKey(hkey);
            true
        }
    }
}

pub fn show_tray_menu(hwnd: HWND, saved_windows: usize) -> usize {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return 0;
        };
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_OPEN_HUD, w!("Open FoldDesk  (Alt+Q)"));
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_SAVE_LAYOUT,
            w!("Save Monitor Layout Snapshot"),
        );
        if saved_windows > 0 {
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                CMD_RESTORE_LAYOUT,
                w!("Restore Saved Monitor Layout"),
            );
        }
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(
            hmenu,
            MF_STRING
                | if is_autostart_enabled() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_TOGGLE_AUTOSTART,
            w!("Start with Windows"),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(hmenu, MF_STRING, CMD_EXIT, w!("Exit FoldDesk"));

        let mut pt = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(hmenu);
        cmd.0 as usize
    }
}
