use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Logical rectangle in physical screen coordinates (supports negative multi-monitor coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    #[inline]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    #[inline]
    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    #[inline]
    pub fn center(self) -> (i32, i32) {
        (self.left + self.width() / 2, self.top + self.height() / 2)
    }
}

/// Physical monitor descriptor (handles negative origins like (-1920, -126)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: usize,
    pub device_name: String,
    pub is_primary: bool,
    pub work_area: ScreenRect,
    pub dpi: u32,
}

impl MonitorInfo {
    pub fn short_label(&self) -> String {
        if self.is_primary {
            format!("M{}*", self.index + 1)
        } else {
            format!("M{}", self.index + 1)
        }
    }
}

/// Live audio telemetry for a window's process (from WASAPI IAudioSessionManager2).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WindowAudio {
    pub has_session: bool,
    pub peak: f32,   // 0.0..=1.0 live meter level
    pub volume: f32, // 0.0..=1.0 session master volume
    pub muted: bool,
}

impl WindowAudio {
    #[inline]
    pub fn is_making_noise(self) -> bool {
        self.has_session && !self.muted && self.peak > 0.015
    }
}

/// Live snapshot of a visible, non-cloaked top-level Windows 11 window.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd_raw: usize,
    pub pid: u32,
    pub title: String,
    pub app_name: String,
    pub class_name: String,
    pub rect: ScreenRect,
    pub monitor_idx: usize,
    pub minimized: bool,
    pub maximized: bool,
    pub topmost: bool,
    pub elevated: bool,
    pub last_active_secs: u64,
    pub audio: WindowAudio,
}

impl WindowInfo {
    /// Stable cross-restart identity key for layout persistence & Markov tracking.
    pub fn identity_key(&self) -> String {
        let app = self.app_name.to_ascii_lowercase();
        let cls = self.class_name.to_ascii_lowercase();
        format!("{app}::{cls}")
    }

    pub fn display_title(&self, max_chars: usize) -> String {
        let src = if self.title.trim().is_empty() {
            self.app_name.as_str()
        } else {
            self.title.as_str()
        };
        let mut out = String::with_capacity(max_chars.min(src.len()) + 3);
        let mut count = 0usize;
        for ch in src.chars() {
            let c = if ch == '\r' || ch == '\n' || ch == '\t' {
                ' '
            } else {
                ch
            };
            if count >= max_chars {
                out.push('…');
                break;
            }
            out.push(c);
            count += 1;
        }
        out
    }

    pub fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

/// Perceptual 4-stop Recency Warmth Heat-Bar ramp (seconds -> minutes -> hours -> idle).
pub fn window_warmth_rgba(age_secs: u64, dark: bool) -> (u8, u8, u8, f32) {
    let u = (((age_secs.max(1) as f64).log10()) / 4.8).clamp(0.0, 1.0) as f32;
    let stops: [(f32, [f32; 4]); 4] = if dark {
        [
            (0.00, [224.0, 145.0, 50.0, 0.94]),  // Warm amber (active seconds ago)
            (0.32, [194.0, 138.0, 84.0, 0.78]),  // Ochre (active minutes ago)
            (0.65, [107.0, 130.0, 153.0, 0.62]), // Cool slate (earlier this session)
            (1.00, [140.0, 146.0, 154.0, 0.34]), // Muted gray (idle background)
        ]
    } else {
        [
            (0.00, [196.0, 109.0, 18.0, 0.92]),
            (0.32, [166.0, 114.0, 62.0, 0.74]),
            (0.65, [91.0, 115.0, 138.0, 0.58]),
            (1.00, [122.0, 128.0, 136.0, 0.32]),
        ]
    };
    for w in stops.windows(2) {
        let (u0, c0) = w[0];
        let (u1, c1) = w[1];
        if u <= u1 {
            let t = ((u - u0) / (u1 - u0)).clamp(0.0, 1.0);
            return (
                (c0[0] + (c1[0] - c0[0]) * t).round() as u8,
                (c0[1] + (c1[1] - c0[1]) * t).round() as u8,
                (c0[2] + (c1[2] - c0[2]) * t).round() as u8,
                c0[3] + (c1[3] - c0[3]) * t,
            );
        }
    }
    let last = stops[3].1;
    (last[0] as u8, last[1] as u8, last[2] as u8, last[3])
}

/// 1-click inline actions on a focused window card (zero shortcut memorization).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    SnapLeft,
    SnapRight,
    MoveOtherMonitor,
    ToggleTopmost,
    ToggleMute,
    CloseWindow,
}

impl WindowAction {
    pub fn chip_label(self, topmost: bool) -> &'static str {
        match self {
            WindowAction::SnapLeft => "Left 1/2",
            WindowAction::SnapRight => "Right 1/2",
            WindowAction::MoveOtherMonitor => "Other Screen",
            WindowAction::ToggleTopmost => {
                if topmost {
                    "Unpin Top"
                } else {
                    "Pin on Top"
                }
            }
            WindowAction::ToggleMute => "Mute",
            WindowAction::CloseWindow => "Close",
        }
    }
}
