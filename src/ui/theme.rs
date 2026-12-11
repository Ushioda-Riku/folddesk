//! Authentic Windows 11 Fluent Design 2 Theme Engine.
//!
//! - Uses transparent `Clear(0, 0, 0, 0)` when transparency is enabled so DWM Acrylic
//!   (`DWMSBT_TRANSIENTWINDOW`) renders untouched without a muddy opaque veil.
//! - Neutral achromatic Fluent 2 surface tokens (no Tailwind blue-slate tint).
//! - Dynamic OS System Accent Color from `HKCU\Software\Microsoft\Windows\DWM\AccentColor`
//!   with automatic Dark/Light luminance adaptation.
//! - Respects `EnableTransparency` (falls back to OS solid `#202020` / `#F3F3F3`)
//!   and High Contrast (`SPI_GETHIGHCONTRAST` -> `GetSysColor`).

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_BTNTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub dark: bool,
    pub transparency: bool,
    pub high_contrast: bool,
    pub bg_surface: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub card_hover: D2D1_COLOR_F,
    pub card_selected: D2D1_COLOR_F,
    pub card_pressed: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub card_border_top: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub text_disabled: D2D1_COLOR_F,
    pub badge_bg: D2D1_COLOR_F,
    pub input_bg: D2D1_COLOR_F,
    pub audio_green: D2D1_COLOR_F,
    pub pin_gold: D2D1_COLOR_F,
    pub danger_red: D2D1_COLOR_F,
    /// Native Win32 Edit control colors (`WM_CTLCOLOREDIT`)
    pub edit_bg_colorref: COLORREF,
    pub edit_fg_colorref: COLORREF,
}

#[inline]
pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (r as f32) / 255.0,
        g: (g as f32) / 255.0,
        b: (b as f32) / 255.0,
        a,
    }
}

#[inline]
fn colorref_to_d2d(c: u32) -> D2D1_COLOR_F {
    let r = (c & 0xFF) as u8;
    let g = ((c >> 8) & 0xFF) as u8;
    let b = ((c >> 16) & 0xFF) as u8;
    rgba(r, g, b, 1.0)
}

#[inline]
const fn rgb_colorref(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

fn read_hkcu_dword(subkey: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut val: u32 = 0;
        let mut size: u32 = size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            value,
            None,
            None,
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok { Some(val) } else { None }
    }
}

pub fn is_system_dark_mode() -> bool {
    read_hkcu_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("AppsUseLightTheme"),
    )
    .map(|v| v == 0)
    .unwrap_or(true)
}

pub fn is_transparency_enabled() -> bool {
    read_hkcu_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("EnableTransparency"),
    )
    .map(|v| v != 0)
    .unwrap_or(true)
}

pub fn is_high_contrast_enabled() -> bool {
    unsafe {
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some((&mut hc as *mut HIGHCONTRASTW).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
        } else {
            false
        }
    }
}

/// Reads Windows 11 system accent color (`HKCU\Software\Microsoft\Windows\DWM\AccentColor`, ABGR)
/// and adapts luminance for Dark (`AccentLight2`) vs Light (`AccentDark1`) legibility.
pub fn system_accent_color(dark: bool) -> D2D1_COLOR_F {
    let raw = read_hkcu_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
        .unwrap_or(0xFF_D47800); // Win11 default blue (#0078D4 in ABGR)
    let r = (raw & 0xFF) as f32 / 255.0;
    let g = ((raw >> 8) & 0xFF) as f32 / 255.0;
    let b = ((raw >> 16) & 0xFF) as f32 / 255.0;
    if dark {
        // Lighten toward white by 32% (approximates WinUI 3 AccentLight2)
        D2D1_COLOR_F {
            r: (r + (1.0 - r) * 0.32).clamp(0.0, 1.0),
            g: (g + (1.0 - g) * 0.32).clamp(0.0, 1.0),
            b: (b + (1.0 - b) * 0.32).clamp(0.0, 1.0),
            a: 1.0,
        }
    } else {
        // Deepen by 18% (approximates WinUI 3 AccentDark1)
        D2D1_COLOR_F {
            r: (r * 0.82).clamp(0.0, 1.0),
            g: (g * 0.82).clamp(0.0, 1.0),
            b: (b * 0.82).clamp(0.0, 1.0),
            a: 1.0,
        }
    }
}

pub fn current_palette() -> ThemePalette {
    if is_high_contrast_enabled() {
        let win_bg = unsafe { GetSysColor(COLOR_WINDOW) };
        let win_fg = unsafe { GetSysColor(COLOR_WINDOWTEXT) };
        let hi_bg = unsafe { GetSysColor(COLOR_HIGHLIGHT) };
        let hi_fg = unsafe { GetSysColor(COLOR_HIGHLIGHTTEXT) };
        let btn_fg = unsafe { GetSysColor(COLOR_BTNTEXT) };
        let bg_c = colorref_to_d2d(win_bg);
        let fg_c = colorref_to_d2d(win_fg);
        let hi_c = colorref_to_d2d(hi_bg);
        return ThemePalette {
            dark: true,
            transparency: false,
            high_contrast: true,
            bg_surface: bg_c,
            card_bg: bg_c,
            card_hover: hi_c,
            card_selected: hi_c,
            card_pressed: hi_c,
            card_border: fg_c,
            card_border_top: fg_c,
            accent: hi_c,
            text_primary: fg_c,
            text_secondary: colorref_to_d2d(btn_fg),
            text_disabled: colorref_to_d2d(btn_fg),
            badge_bg: bg_c,
            input_bg: bg_c,
            audio_green: hi_c,
            pin_gold: colorref_to_d2d(hi_fg),
            danger_red: hi_c,
            edit_bg_colorref: COLORREF(win_bg),
            edit_fg_colorref: COLORREF(win_fg),
        };
    }

    let dark = is_system_dark_mode();
    let transparency = is_transparency_enabled();
    let accent = system_accent_color(dark);

    if dark {
        ThemePalette {
            dark: true,
            transparency,
            high_contrast: false,
            // Transparent clear lets real DWM Acrylic shine through; solid fallback is Win11 #202020
            bg_surface: if transparency {
                rgba(0, 0, 0, 0.0)
            } else {
                rgba(32, 32, 32, 1.0)
            },
            // Neutral achromatic Fluent 2 layers (CardBackgroundFillColorDefault / SubtleFillColor)
            card_bg: rgba(255, 255, 255, 0.05),
            card_hover: rgba(255, 255, 255, 0.08),
            card_selected: rgba(255, 255, 255, 0.09),
            card_pressed: rgba(255, 255, 255, 0.04),
            card_border: rgba(255, 255, 255, 0.07),
            card_border_top: rgba(255, 255, 255, 0.14),
            accent,
            text_primary: rgba(255, 255, 255, 1.0),
            text_secondary: rgba(255, 255, 255, 0.72),
            text_disabled: rgba(255, 255, 255, 0.36),
            badge_bg: rgba(255, 255, 255, 0.07),
            input_bg: rgba(32, 32, 32, 0.85),
            audio_green: rgba(108, 203, 95, 1.0), // WinUI 3 SystemFillColorSuccess
            pin_gold: rgba(252, 225, 0, 1.0),     // WinUI 3 SystemFillColorCaution
            danger_red: rgba(255, 153, 164, 1.0), // WinUI 3 SystemFillColorCritical
            edit_bg_colorref: rgb_colorref(34, 34, 34),
            edit_fg_colorref: rgb_colorref(255, 255, 255),
        }
    } else {
        ThemePalette {
            dark: false,
            transparency,
            high_contrast: false,
            bg_surface: if transparency {
                rgba(0, 0, 0, 0.0)
            } else {
                rgba(243, 243, 243, 1.0)
            },
            card_bg: rgba(255, 255, 255, 0.68),
            card_hover: rgba(0, 0, 0, 0.04),
            card_selected: rgba(0, 0, 0, 0.05),
            card_pressed: rgba(0, 0, 0, 0.025),
            card_border: rgba(0, 0, 0, 0.06),
            card_border_top: rgba(0, 0, 0, 0.12),
            accent,
            text_primary: rgba(0, 0, 0, 0.90),
            text_secondary: rgba(0, 0, 0, 0.60),
            text_disabled: rgba(0, 0, 0, 0.36),
            badge_bg: rgba(0, 0, 0, 0.05),
            input_bg: rgba(255, 255, 255, 0.92),
            audio_green: rgba(15, 123, 15, 1.0),
            pin_gold: rgba(157, 93, 0, 1.0),
            danger_red: rgba(196, 43, 28, 1.0),
            edit_bg_colorref: rgb_colorref(251, 251, 251),
            edit_fg_colorref: rgb_colorref(24, 24, 24),
        }
    }
}
