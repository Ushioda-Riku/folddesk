//! Direct2D + DirectWrite Authentic Windows 11 Fluent Design 2 Single-Pane HUD.
//!
//! Layout (`520 × 484 DIP`, strict 4-DIP grid):
//!   - Transparent `Clear(0, 0, 0, 0)` over real DWM Acrylic (`DWMSBT_TRANSIENTWINDOW`).
//!   - Native Win32 `Edit` control inside `SEARCH_EDIT_DIP` for 100% OS-native Japanese IME & Win+H voice.
//!   - `Segoe Fluent Icons` font glyphs (zero hand-drawn primitive icons).
//!   - Win11 Type Ramp (`14 DIP` Body / `12 DIP` Caption) + `CreateEllipsisTrimmingSign` (`…`) for CJK legibility.
//!   - Win11 selection: subtle neutral fill + 3px left System Accent vertical pill.
//!   - Explicit UIPI handling: `ADMIN` windows visibly disable restricted actions instead of silent failure.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{w, Interface, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::core::model::{MonitorInfo, WindowAction, WindowInfo};
use crate::ui::theme::{current_palette, ThemePalette};
use crate::win32::icon_extract::{
    create_d2d_icon_bitmap, extract_window_icon, hicon_to_premultiplied_bgra,
};

// Strict 4-DIP single-pane geometry (16 + 488 + 16 = 520)
pub const HUD_LOGICAL_W: i32 = 520;
pub const HUD_LOGICAL_H: i32 = 484;

pub const LIST_LEFT: f32 = 16.0;
pub const LIST_RIGHT: f32 = 504.0;
pub const LIST_TOP: f32 = 88.0;
pub const LIST_BOTTOM: f32 = 424.0;

pub const CARD_HEIGHT: f32 = 48.0;
pub const CARD_GAP: f32 = 4.0;
pub const CARD_STRIDE: f32 = CARD_HEIGHT + CARD_GAP; // 52.0 DIP
pub const ACTION_BAR_TOP: f32 = 428.0;
pub const FOOTER_TOP: f32 = 458.0;

// Top Bar (y: 12..48, height 36 DIP)
pub const SEARCH_BOX_DIP: DipRect = DipRect::new(16.0, 12.0, 348.0, 48.0);
/// Inner rect where the native Win32 Edit control is placed (after search glyph).
pub const SEARCH_EDIT_DIP: DipRect = DipRect::new(46.0, 19.0, 342.0, 41.0);
pub const BTN_NOISY_RECT: DipRect = DipRect::new(356.0, 12.0, 432.0, 48.0);
pub const BTN_LAYOUT_RECT: DipRect = DipRect::new(440.0, 12.0, 504.0, 48.0);

// Segoe Fluent Icons Unicode glyphs
const GLYPH_SEARCH: &str = "\u{E721}";
const GLYPH_VOLUME: &str = "\u{E767}";
const GLYPH_MUTE: &str = "\u{E74F}";
const GLYPH_PIN: &str = "\u{E718}";
const GLYPH_CLOSE: &str = "\u{E8BB}";
const GLYPH_SHIELD: &str = "\u{E72E}";
const GLYPH_LAYOUT: &str = "\u{E744}";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DipRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl DipRect {
    #[inline]
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    #[inline]
    pub fn width(&self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    #[inline]
    pub fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    #[inline]
    pub fn intersects(&self, other: &DipRect) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    #[inline]
    pub fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }

    #[inline]
    pub fn to_physical_rect(&self, dpi: u32) -> RECT {
        let s = dpi.max(96) as f32 / 96.0;
        RECT {
            left: (self.left * s).round() as i32,
            top: (self.top * s).round() as i32,
            right: (self.right * s).round() as i32,
            bottom: (self.bottom * s).round() as i32,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    ToggleNoisyOnly,
    LayoutPrimaryAction,
    MonitorFilter(Option<usize>),
    WindowCard { idx: usize, hwnd_raw: usize },
    WindowAudioCluster { hwnd_raw: usize, pid: u32 },
    WindowActionChip { hwnd_raw: usize, action: WindowAction },
}

impl HitTarget {
    pub fn hover_hint(self) -> &'static str {
        match self {
            HitTarget::ToggleNoisyOnly => "音が出ているウィンドウだけ表示",
            HitTarget::LayoutPrimaryAction => "崩れたマルチモニタ配置を復元 / 現在配置を保存",
            HitTarget::MonitorFilter(None) => "全モニタのウィンドウを表示",
            HitTarget::MonitorFilter(Some(_)) => "このモニタのウィンドウに絞り込み",
            HitTarget::WindowCard { .. } => "クリックまたは Enter で切替 · 音声ピル上でホイール音量調整",
            HitTarget::WindowAudioCluster { .. } => "クリックでミュート切替 · ホイールでアプリ別音量調整",
            HitTarget::WindowActionChip { action, .. } => match action {
                WindowAction::SnapLeft => "選択ウィンドウを左半分にスナップ",
                WindowAction::SnapRight => "選択ウィンドウを右半分にスナップ",
                WindowAction::MoveOtherMonitor => "選択ウィンドウを別モニタへ移動",
                WindowAction::ToggleTopmost => "最前面固定（ピン留め）を切替",
                WindowAction::ToggleMute => "ミュート切替",
                WindowAction::CloseWindow => "選択ウィンドウを閉じる",
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct ComputedHitBox {
    pub rect: DipRect,
    pub target: HitTarget,
}

pub fn hit_test_boxes(boxes: &[ComputedHitBox], x_dip: f32, y_dip: f32) -> Option<HitTarget> {
    for b in boxes.iter().rev() {
        if b.rect.contains(x_dip, y_dip) {
            return Some(b.target);
        }
    }
    None
}

/// Bottom action strip buttons (`y: 428..454`) with >= 16 DIP destructive dead-zone before `[×]`.
pub fn action_strip_buttons(
    has_multi_monitor: bool,
    topmost: bool,
) -> Vec<(DipRect, WindowAction, &'static str)> {
    let top = ACTION_BAR_TOP;
    let bottom = top + 26.0;
    let mut x = LIST_LEFT;
    let mut out = Vec::with_capacity(5);

    let items: &[(&str, f32, WindowAction)] = if has_multi_monitor {
        &[
            ("左半分", 60.0, WindowAction::SnapLeft),
            ("右半分", 60.0, WindowAction::SnapRight),
            ("別モニタ", 72.0, WindowAction::MoveOtherMonitor),
            (if topmost { "ピン解除" } else { "最前面" }, 68.0, WindowAction::ToggleTopmost),
        ]
    } else {
        &[
            ("左半分", 68.0, WindowAction::SnapLeft),
            ("右半分", 68.0, WindowAction::SnapRight),
            (if topmost { "ピン解除" } else { "最前面" }, 76.0, WindowAction::ToggleTopmost),
        ]
    };

    for &(label, w, act) in items {
        out.push((DipRect::new(x, top, x + w, bottom), act, label));
        x += w + 8.0;
    }

    let close_rect = DipRect::new(LIST_RIGHT - 32.0, top, LIST_RIGHT, bottom);
    out.push((close_rect, WindowAction::CloseWindow, GLYPH_CLOSE));
    out
}

#[inline]
pub fn row_audio_cluster_rect(card_top: f32) -> DipRect {
    DipRect::new(LIST_RIGHT - 72.0, card_top + 10.0, LIST_RIGHT - 8.0, card_top + 38.0)
}

#[inline]
pub fn row_top_y(visible_idx: usize) -> f32 {
    LIST_TOP + (visible_idx as f32) * CARD_STRIDE
}

pub fn short_app_label(app: &str) -> &str {
    let trimmed = app.trim_end_matches(".exe").trim_end_matches(".EXE");
    if trimmed.is_empty() { "App" } else { trimmed }
}

pub struct HudRenderState<'a> {
    pub noisy_only: bool,
    pub noisy_count: usize,
    pub drifted_count: usize,
    pub monitor_filter: Option<usize>,
    pub monitors: &'a [MonitorInfo],
    pub windows: &'a [&'a WindowInfo],
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub hovered_target: Option<HitTarget>,
    pub pressed_target: Option<HitTarget>,
    pub status_toast: &'a str,
}

struct BrushCache {
    text: ID2D1SolidColorBrush,
    sub: ID2D1SolidColorBrush,
    disabled: ID2D1SolidColorBrush,
    card: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    sel: ID2D1SolidColorBrush,
    pressed: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    border_top: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    input: ID2D1SolidColorBrush,
    badge: ID2D1SolidColorBrush,
    audio: ID2D1SolidColorBrush,
    pin: ID2D1SolidColorBrush,
    danger: ID2D1SolidColorBrush,
}

pub struct HudRenderer {
    d2d_factory: ID2D1Factory,
    rt: Option<ID2D1HwndRenderTarget>,
    brushes: Option<BrushCache>,
    icon_cache: HashMap<usize, Option<ID2D1Bitmap>>,
    fmt_body: IDWriteTextFormat,
    fmt_caption: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_icon: IDWriteTextFormat,
    pub palette: ThemePalette,
    pub last_hit_boxes: Vec<ComputedHitBox>,
}

impl HudRenderer {
    pub fn new() -> Result<Self> {
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        // Win11 Fluent 2 Type Ramp: Body 14 DIP, Caption 12 DIP, with ellipsis trimming
        let fmt_body = create_text_format(&dwrite, w!("Segoe UI Variable Text"), 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, true)?;
        let fmt_caption = create_text_format(&dwrite, w!("Segoe UI Variable Small"), 12.0, DWRITE_FONT_WEIGHT_NORMAL, true)?;
        let fmt_badge = create_text_format(&dwrite, w!("Segoe UI Variable Small"), 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, false)?;
        let fmt_icon = create_text_format(&dwrite, w!("Segoe Fluent Icons"), 13.0, DWRITE_FONT_WEIGHT_NORMAL, false)?;
        unsafe {
            let _ = fmt_icon.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        }

        Ok(Self {
            d2d_factory,
            rt: None,
            brushes: None,
            icon_cache: HashMap::with_capacity(64),
            fmt_body,
            fmt_caption,
            fmt_badge,
            fmt_icon,
            palette: current_palette(),
            last_hit_boxes: Vec::with_capacity(64),
        })
    }

    pub fn refresh_theme(&mut self, hwnd: HWND) {
        self.palette = current_palette();
        self.brushes = None;
        apply_win11_backdrop(hwnd, self.palette);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(ref rt) = self.rt {
            let _ = unsafe { rt.Resize(&D2D_SIZE_U { width, height }) };
        }
    }

    fn ensure_target(&mut self, hwnd: HWND, dpi: f32) -> Result<()> {
        if self.rt.is_none() {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let w = (rc.right - rc.left).max(1) as u32;
            let h = (rc.bottom - rc.top).max(1) as u32;
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: w, height: h },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let target =
                unsafe { self.d2d_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props)? };
            unsafe {
                target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            }
            self.rt = Some(target);
            self.brushes = None;
            self.icon_cache.clear();
        } else if let Some(ref rt) = self.rt {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1) as u32;
                let h = (rc.bottom - rc.top).max(1) as u32;
                let cur = rt.GetPixelSize();
                if cur.width != w || cur.height != h {
                    let _ = rt.Resize(&D2D_SIZE_U { width: w, height: h });
                }
                rt.SetDpi(dpi, dpi);
            }
        }

        if self.brushes.is_none() {
            let rt_base: ID2D1RenderTarget = self.rt.as_ref().unwrap().cast()?;
            let p = self.palette;
            unsafe {
                self.brushes = Some(BrushCache {
                    text: rt_base.CreateSolidColorBrush(&p.text_primary, None)?,
                    sub: rt_base.CreateSolidColorBrush(&p.text_secondary, None)?,
                    disabled: rt_base.CreateSolidColorBrush(&p.text_disabled, None)?,
                    card: rt_base.CreateSolidColorBrush(&p.card_bg, None)?,
                    hover: rt_base.CreateSolidColorBrush(&p.card_hover, None)?,
                    sel: rt_base.CreateSolidColorBrush(&p.card_selected, None)?,
                    pressed: rt_base.CreateSolidColorBrush(&p.card_pressed, None)?,
                    border: rt_base.CreateSolidColorBrush(&p.card_border, None)?,
                    border_top: rt_base.CreateSolidColorBrush(&p.card_border_top, None)?,
                    accent: rt_base.CreateSolidColorBrush(&p.accent, None)?,
                    input: rt_base.CreateSolidColorBrush(&p.input_bg, None)?,
                    badge: rt_base.CreateSolidColorBrush(&p.badge_bg, None)?,
                    audio: rt_base.CreateSolidColorBrush(&p.audio_green, None)?,
                    pin: rt_base.CreateSolidColorBrush(&p.pin_gold, None)?,
                    danger: rt_base.CreateSolidColorBrush(&p.danger_red, None)?,
                });
            }
        }
        Ok(())
    }

    pub fn render(&mut self, hwnd: HWND, dpi: u32, state: &HudRenderState<'_>) -> Result<()> {
        self.ensure_target(hwnd, dpi as f32)?;
        self.last_hit_boxes.clear();

        let palette = self.palette;
        let rt: ID2D1RenderTarget = self.rt.as_ref().unwrap().cast()?;

        if self.icon_cache.len() > 96 {
            self.icon_cache.clear();
        }
        let max_visible = ((LIST_BOTTOM - LIST_TOP) / CARD_STRIDE).floor() as usize;
        for win in state.windows.iter().skip(state.scroll_offset).take(max_visible) {
            if !self.icon_cache.contains_key(&win.hwnd_raw) {
                let bmp = extract_window_icon(HWND(win.hwnd_raw as *mut c_void))
                    .and_then(|icon| hicon_to_premultiplied_bgra(icon.as_raw()).ok())
                    .and_then(|bgra| create_d2d_icon_bitmap(&rt, &bgra).ok());
                self.icon_cache.insert(win.hwnd_raw, bmp);
            }
        }

        let b = self.brushes.as_ref().unwrap();
        let mut hit_boxes = Vec::with_capacity(48);

        unsafe {
            let size = rt.GetSize();
            let w = size.width;
            let h = size.height;

            rt.BeginDraw();
            // Clear(0,0,0,0) when transparency enabled -> authentic DWM Acrylic!
            rt.Clear(Some(&palette.bg_surface));

            // 1. TOP BAR: Search frame (hosts native Win32 Edit) + Audio filter + Layout button
            let search_rr = D2D1_ROUNDED_RECT {
                rect: SEARCH_BOX_DIP.to_d2d(),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            rt.FillRoundedRectangle(&search_rr, &b.input);
            rt.DrawRoundedRectangle(&search_rr, &b.border, 1.0, None);
            // Win11 bottom accent line on focused search input
            rt.DrawLine(
                D2D_POINT_2F { x: SEARCH_BOX_DIP.left + 6.0, y: SEARCH_BOX_DIP.bottom - 1.0 },
                D2D_POINT_2F { x: SEARCH_BOX_DIP.right - 6.0, y: SEARCH_BOX_DIP.bottom - 1.0 },
                &b.accent,
                2.0,
                None,
            );
            draw_text(
                &rt,
                GLYPH_SEARCH,
                &self.fmt_icon,
                D2D_RECT_F {
                    left: SEARCH_BOX_DIP.left + 6.0,
                    top: SEARCH_BOX_DIP.top,
                    right: SEARCH_BOX_DIP.left + 36.0,
                    bottom: SEARCH_BOX_DIP.bottom,
                },
                &b.sub,
            );

            // [Audio] pill
            let noisy_t = HitTarget::ToggleNoisyOnly;
            let noisy_brush = if state.noisy_only {
                &b.sel
            } else if state.pressed_target == Some(noisy_t) {
                &b.pressed
            } else if state.hovered_target == Some(noisy_t) {
                &b.hover
            } else {
                &b.badge
            };
            let noisy_rr = D2D1_ROUNDED_RECT {
                rect: BTN_NOISY_RECT.to_d2d(),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            rt.FillRoundedRectangle(&noisy_rr, noisy_brush);
            rt.DrawRoundedRectangle(
                &noisy_rr,
                if state.noisy_only { &b.audio } else { &b.border },
                1.0,
                None,
            );
            draw_text(
                &rt,
                GLYPH_VOLUME,
                &self.fmt_icon,
                D2D_RECT_F {
                    left: BTN_NOISY_RECT.left + 4.0,
                    top: BTN_NOISY_RECT.top,
                    right: BTN_NOISY_RECT.left + 26.0,
                    bottom: BTN_NOISY_RECT.bottom,
                },
                if state.noisy_only || state.noisy_count > 0 { &b.audio } else { &b.sub },
            );
            let noisy_lbl = if state.noisy_count > 0 {
                format!("音声({})", state.noisy_count)
            } else {
                "音声".to_string()
            };
            draw_text(
                &rt,
                &noisy_lbl,
                &self.fmt_badge,
                D2D_RECT_F {
                    left: BTN_NOISY_RECT.left + 26.0,
                    top: BTN_NOISY_RECT.top,
                    right: BTN_NOISY_RECT.right - 4.0,
                    bottom: BTN_NOISY_RECT.bottom,
                },
                &b.text,
            );
            hit_boxes.push(ComputedHitBox { rect: BTN_NOISY_RECT, target: noisy_t });

            // [Layout] button
            let lay_t = HitTarget::LayoutPrimaryAction;
            let lay_brush = if state.pressed_target == Some(lay_t) {
                &b.pressed
            } else if state.hovered_target == Some(lay_t) {
                &b.hover
            } else {
                &b.badge
            };
            let lay_rr = D2D1_ROUNDED_RECT {
                rect: BTN_LAYOUT_RECT.to_d2d(),
                radiusX: 6.0,
                radiusY: 6.0,
            };
            rt.FillRoundedRectangle(&lay_rr, lay_brush);
            rt.DrawRoundedRectangle(
                &lay_rr,
                if state.drifted_count > 0 { &b.accent } else { &b.border },
                1.0,
                None,
            );
            draw_text(
                &rt,
                GLYPH_LAYOUT,
                &self.fmt_icon,
                D2D_RECT_F {
                    left: BTN_LAYOUT_RECT.left + 4.0,
                    top: BTN_LAYOUT_RECT.top,
                    right: BTN_LAYOUT_RECT.left + 24.0,
                    bottom: BTN_LAYOUT_RECT.bottom,
                },
                if state.drifted_count > 0 { &b.accent } else { &b.sub },
            );
            let lay_lbl = if state.drifted_count > 0 {
                format!("復元{}", state.drifted_count)
            } else {
                "配置".to_string()
            };
            draw_text(
                &rt,
                &lay_lbl,
                &self.fmt_badge,
                D2D_RECT_F {
                    left: BTN_LAYOUT_RECT.left + 24.0,
                    top: BTN_LAYOUT_RECT.top,
                    right: BTN_LAYOUT_RECT.right - 4.0,
                    bottom: BTN_LAYOUT_RECT.bottom,
                },
                &b.text,
            );
            hit_boxes.push(ComputedHitBox { rect: BTN_LAYOUT_RECT, target: lay_t });

            // 2. MONITOR FILTER STRIP (y: 56..80)
            let mut px = LIST_LEFT;
            let all_rect = DipRect::new(px, 56.0, px + 44.0, 80.0);
            let all_active = state.monitor_filter.is_none();
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: all_rect.to_d2d(), radiusX: 4.0, radiusY: 4.0 },
                if all_active { &b.sel } else { &b.badge },
            );
            if all_active {
                rt.DrawLine(
                    D2D_POINT_2F { x: all_rect.left + 8.0, y: all_rect.bottom - 1.5 },
                    D2D_POINT_2F { x: all_rect.right - 8.0, y: all_rect.bottom - 1.5 },
                    &b.accent,
                    2.0,
                    None,
                );
            }
            draw_text(
                &rt,
                "すべて",
                &self.fmt_caption,
                D2D_RECT_F { left: all_rect.left + 4.0, top: all_rect.top, right: all_rect.right - 4.0, bottom: all_rect.bottom },
                &b.text,
            );
            hit_boxes.push(ComputedHitBox { rect: all_rect, target: HitTarget::MonitorFilter(None) });
            px += 50.0;

            for mon in state.monitors {
                let mr = DipRect::new(px, 56.0, px + 56.0, 80.0);
                if mr.right > LIST_RIGHT { break; }
                let active = state.monitor_filter == Some(mon.index);
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: mr.to_d2d(), radiusX: 4.0, radiusY: 4.0 },
                    if active { &b.sel } else { &b.badge },
                );
                if active {
                    rt.DrawLine(
                        D2D_POINT_2F { x: mr.left + 8.0, y: mr.bottom - 1.5 },
                        D2D_POINT_2F { x: mr.right - 8.0, y: mr.bottom - 1.5 },
                        &b.accent,
                        2.0,
                        None,
                    );
                }
                let lbl = format!("画面 {}", mon.index + 1);
                draw_text(
                    &rt,
                    &lbl,
                    &self.fmt_caption,
                    D2D_RECT_F { left: mr.left + 6.0, top: mr.top, right: mr.right - 4.0, bottom: mr.bottom },
                    &b.text,
                );
                hit_boxes.push(ComputedHitBox { rect: mr, target: HitTarget::MonitorFilter(Some(mon.index)) });
                px += 62.0;
            }

            // 3. WINDOW LIST (Deterministic MRU + Romaji search, fixed 48 DIP rows)
            if state.windows.is_empty() {
                draw_text(
                    &rt,
                    "一致するウィンドウがありません",
                    &self.fmt_body,
                    D2D_RECT_F { left: LIST_LEFT + 8.0, top: LIST_TOP + 24.0, right: LIST_RIGHT - 8.0, bottom: LIST_TOP + 56.0 },
                    &b.sub,
                );
            } else {
                for (vis_idx, (abs_idx, win)) in state
                    .windows
                    .iter()
                    .enumerate()
                    .skip(state.scroll_offset)
                    .take(max_visible)
                    .enumerate()
                {
                    let y = row_top_y(vis_idx);
                    if y + CARD_HEIGHT > LIST_BOTTOM { break; }
                    let is_selected = abs_idx == state.selected_idx;
                    let card_rect = DipRect::new(LIST_LEFT, y, LIST_RIGHT, y + CARD_HEIGHT);
                    let card_target = HitTarget::WindowCard { idx: abs_idx, hwnd_raw: win.hwnd_raw };
                    let is_pressed = state.pressed_target == Some(card_target);
                    let is_hovered = state.hovered_target == Some(card_target);

                    let crr = D2D1_ROUNDED_RECT { rect: card_rect.to_d2d(), radiusX: 6.0, radiusY: 6.0 };
                    let fill = if is_pressed {
                        &b.pressed
                    } else if is_selected {
                        &b.sel
                    } else if is_hovered {
                        &b.hover
                    } else {
                        &b.card
                    };
                    rt.FillRoundedRectangle(&crr, fill);
                    rt.DrawRoundedRectangle(&crr, &b.border, 1.0, None);
                    // Subtle 1px Win11 top elevation highlight
                    if is_selected || is_hovered {
                        rt.DrawLine(
                            D2D_POINT_2F { x: card_rect.left + 6.0, y: card_rect.top + 0.5 },
                            D2D_POINT_2F { x: card_rect.right - 6.0, y: card_rect.top + 0.5 },
                            &b.border_top,
                            1.0,
                            None,
                        );
                    }

                    // Win11 Fluent 2 left 3px System Accent vertical pill on selected row!
                    if is_selected {
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: LIST_LEFT + 2.0,
                                    top: y + 12.0,
                                    right: LIST_LEFT + 5.0,
                                    bottom: y + CARD_HEIGHT - 12.0,
                                },
                                radiusX: 1.5,
                                radiusY: 1.5,
                            },
                            &b.accent,
                        );
                    }

                    // Native 24×24 DIP App Icon
                    let icon_rect = D2D_RECT_F {
                        left: LIST_LEFT + 14.0,
                        top: y + 12.0,
                        right: LIST_LEFT + 38.0,
                        bottom: y + 36.0,
                    };
                    if let Some(Some(bmp)) = self.icon_cache.get(&win.hwnd_raw) {
                        rt.DrawBitmap(bmp, Some(&icon_rect), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    } else {
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: icon_rect, radiusX: 4.0, radiusY: 4.0 },
                            &b.badge,
                        );
                    }

                    let has_audio = win.audio.has_session;
                    let text_right = if has_audio { LIST_RIGHT - 80.0 } else { LIST_RIGHT - 12.0 };

                    // 14 DIP Title with ellipsis trimming
                    draw_text(
                        &rt,
                        &win.title,
                        &self.fmt_body,
                        D2D_RECT_F { left: LIST_LEFT + 46.0, top: y + 4.0, right: text_right, bottom: y + 25.0 },
                        &b.text,
                    );

                    // 12 DIP Metadata line
                    let mut meta = format!("{} · 画面{}", short_app_label(&win.app_name), win.monitor_idx + 1);
                    if win.topmost { meta.push_str(" · 最前面"); }
                    if win.elevated { meta.push_str(" · 管理者(UIPI)"); }
                    if win.minimized { meta.push_str(" · 最小化"); }
                    draw_text(
                        &rt,
                        &meta,
                        &self.fmt_caption,
                        D2D_RECT_F { left: LIST_LEFT + 46.0, top: y + 25.0, right: text_right, bottom: y + 43.0 },
                        if win.elevated { &b.pin } else { &b.sub },
                    );

                    hit_boxes.push(ComputedHitBox { rect: card_rect, target: card_target });

                    // Clickable & wheel-scrollable Audio pill
                    if has_audio {
                        let ar = row_audio_cluster_rect(y);
                        let at = HitTarget::WindowAudioCluster { hwnd_raw: win.hwnd_raw, pid: win.pid };
                        let ab = if state.pressed_target == Some(at) {
                            &b.pressed
                        } else if state.hovered_target == Some(at) {
                            &b.hover
                        } else {
                            &b.badge
                        };
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: ar.to_d2d(), radiusX: 4.0, radiusY: 4.0 },
                            ab,
                        );
                        rt.DrawRoundedRectangle(
                            &D2D1_ROUNDED_RECT { rect: ar.to_d2d(), radiusX: 4.0, radiusY: 4.0 },
                            if win.audio.muted { &b.danger } else if win.audio.is_making_noise() { &b.audio } else { &b.border },
                            1.0,
                            None,
                        );
                        draw_text(
                            &rt,
                            if win.audio.muted { GLYPH_MUTE } else { GLYPH_VOLUME },
                            &self.fmt_icon,
                            D2D_RECT_F { left: ar.left + 2.0, top: ar.top, right: ar.left + 24.0, bottom: ar.bottom },
                            if win.audio.muted { &b.danger } else if win.audio.is_making_noise() { &b.audio } else { &b.sub },
                        );
                        let pct = format!("{}%", (win.audio.volume * 100.0).round() as i32);
                        draw_text(
                            &rt,
                            &pct,
                            &self.fmt_caption,
                            D2D_RECT_F { left: ar.left + 24.0, top: ar.top, right: ar.right - 4.0, bottom: ar.bottom },
                            &b.text,
                        );
                        hit_boxes.push(ComputedHitBox { rect: ar, target: at });
                    }
                }
            }

            // 4. BOTTOM QUICK ACTION STRIP (for selected window; disabled visibly for ADMIN/UIPI!)
            if let Some(sw) = state.windows.get(state.selected_idx).copied() {
                let btns = action_strip_buttons(state.monitors.len() > 1, sw.topmost);
                for (rect, act, label) in btns {
                    let is_close = act == WindowAction::CloseWindow;
                    let is_disabled = sw.elevated;
                    let at = HitTarget::WindowActionChip { hwnd_raw: sw.hwnd_raw, action: act };
                    let fill = if is_disabled {
                        &b.card
                    } else if state.pressed_target == Some(at) {
                        &b.pressed
                    } else if state.hovered_target == Some(at) {
                        &b.hover
                    } else {
                        &b.badge
                    };
                    let brr = D2D1_ROUNDED_RECT { rect: rect.to_d2d(), radiusX: 4.0, radiusY: 4.0 };
                    rt.FillRoundedRectangle(&brr, fill);
                    rt.DrawRoundedRectangle(&brr, &b.border, 1.0, None);

                    if is_close {
                        draw_text(
                            &rt,
                            GLYPH_CLOSE,
                            &self.fmt_icon,
                            rect.to_d2d(),
                            if is_disabled { &b.disabled } else { &b.danger },
                        );
                    } else {
                        let txt_brush = if is_disabled { &b.disabled } else { &b.text };
                        if act == WindowAction::ToggleTopmost && sw.topmost && !is_disabled {
                            draw_text(
                                &rt,
                                GLYPH_PIN,
                                &self.fmt_icon,
                                D2D_RECT_F { left: rect.left + 2.0, top: rect.top, right: rect.left + 20.0, bottom: rect.bottom },
                                &b.pin,
                            );
                            draw_text(
                                &rt,
                                label,
                                &self.fmt_caption,
                                D2D_RECT_F { left: rect.left + 20.0, top: rect.top, right: rect.right - 2.0, bottom: rect.bottom },
                                txt_brush,
                            );
                        } else {
                            draw_text(
                                &rt,
                                label,
                                &self.fmt_caption,
                                D2D_RECT_F { left: rect.left + 8.0, top: rect.top, right: rect.right - 4.0, bottom: rect.bottom },
                                txt_brush,
                            );
                        }
                    }
                    hit_boxes.push(ComputedHitBox { rect, target: at });
                }
                if sw.elevated {
                    draw_text(
                        &rt,
                        GLYPH_SHIELD,
                        &self.fmt_icon,
                        D2D_RECT_F { left: LIST_RIGHT - 56.0, top: ACTION_BAR_TOP, right: LIST_RIGHT - 36.0, bottom: ACTION_BAR_TOP + 26.0 },
                        &b.pin,
                    );
                }
            }

            // 5. CALM FOOTER (y: 458..484)
            rt.DrawLine(
                D2D_POINT_2F { x: 16.0, y: FOOTER_TOP },
                D2D_POINT_2F { x: w - 16.0, y: FOOTER_TOP },
                &b.border,
                1.0,
                None,
            );
            let footer_msg = if !state.status_toast.is_empty() {
                state.status_toast
            } else if let Some(hov) = state.hovered_target {
                hov.hover_hint()
            } else {
                "Enter で切替 · 音声ピル上でホイール音量調整 · Esc で閉じる"
            };
            draw_text(
                &rt,
                footer_msg,
                &self.fmt_caption,
                D2D_RECT_F { left: 16.0, top: FOOTER_TOP, right: w - 16.0, bottom: h },
                if !state.status_toast.is_empty() { &b.accent } else { &b.sub },
            );

            rt.EndDraw(None, None)?;
        }

        self.last_hit_boxes = hit_boxes;
        Ok(())
    }
}

fn create_text_format(
    dwrite: &IDWriteFactory,
    family: windows::core::PCWSTR,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    ellipsis: bool,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let fmt = dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("ja-JP"),
        )?;
        fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        if ellipsis {
            if let Ok(sign) = dwrite.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
        }
        Ok(fmt)
    }
}

unsafe fn draw_text(
    rt: &ID2D1RenderTarget,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return;
    }
    rt.DrawText(
        &wide,
        fmt,
        &rect,
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

pub fn apply_win11_backdrop(hwnd: HWND, palette: ThemePalette) {
    unsafe {
        let margins = if palette.transparency && !palette.high_contrast {
            MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 }
        } else {
            MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 0 }
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let dark_val: i32 = if palette.dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_val as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );

        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );

        let backdrop = if palette.transparency && !palette.high_contrast {
            DWMSBT_TRANSIENTWINDOW.0
        } else {
            DWMSBT_NONE.0
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const i32).cast::<c_void>(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}
