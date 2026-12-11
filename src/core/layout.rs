use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::model::{MonitorInfo, ScreenRect, WindowInfo};

/// Normalized monitor-relative window placement in `[0.0, 1.0]`.
/// Resolution- and DPI-invariant across DisplayPort/HDMI/USB-C sleep/wake/undock!
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct NormalizedPlacement {
    pub monitor_idx: usize,
    pub nx: f32,
    pub ny: f32,
    pub nw: f32,
    pub nh: f32,
    pub maximized: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct PersistedLayouts {
    /// `topology_signature -> { window_identity_key -> NormalizedPlacement }`
    topologies: HashMap<String, HashMap<String, NormalizedPlacement>>,
}

/// Multi-Monitor Sleep/Wake/Undock Layout Guardian.
/// Saves normalized window positions per monitor topology signature and deterministically
/// snaps scrambled windows back onto their rightful monitors with zero off-screen clipping.
#[derive(Debug, Clone)]
pub struct LayoutGuardian {
    store_path: Option<PathBuf>,
    data: PersistedLayouts,
}

impl Default for LayoutGuardian {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl LayoutGuardian {
    pub fn in_memory() -> Self {
        Self {
            store_path: None,
            data: PersistedLayouts::default(),
        }
    }

    pub fn open(dir: impl AsRef<Path>) -> Self {
        let _ = fs::create_dir_all(dir.as_ref());
        let path = dir.as_ref().join("layouts.json");
        let data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<PersistedLayouts>(&s).ok())
            .unwrap_or_default();
        Self {
            store_path: Some(path),
            data,
        }
    }

    pub fn save(&self) {
        if let Some(ref p) = self.store_path {
            if let Ok(json) = serde_json::to_string_pretty(&self.data) {
                let tmp = p.with_extension("json.tmp");
                if fs::write(&tmp, json).is_ok() {
                    let _ = fs::rename(&tmp, p);
                }
            }
        }
    }

    /// Deterministic monitor topology signature (e.g. "2:0,0,1920,1040|-1920,-126,0,1034").
    pub fn topology_signature(monitors: &[MonitorInfo]) -> String {
        let mut parts: Vec<String> = monitors
            .iter()
            .map(|m| {
                let r = m.work_area;
                format!("{},{},{},{}", r.left, r.top, r.right, r.bottom)
            })
            .collect();
        parts.sort();
        format!("{}:{}", monitors.len(), parts.join("|"))
    }

    /// Snapshots all live non-minimized windows under the current monitor topology.
    pub fn snapshot_windows(&mut self, monitors: &[MonitorInfo], windows: &[WindowInfo]) -> usize {
        if monitors.is_empty() {
            return 0;
        }
        let sig = Self::topology_signature(monitors);
        let map = self.data.topologies.entry(sig).or_default();
        let mut count = 0usize;
        for w in windows {
            if w.minimized || w.rect.width() < 80 || w.rect.height() < 60 {
                continue;
            }
            if let Some(norm) = normalize_to_monitor(w.rect, w.monitor_idx, w.maximized, monitors) {
                map.insert(w.identity_key(), norm);
                count += 1;
            }
        }
        self.save();
        count
    }

    /// Records a single window's final position after the user finishes moving/resizing it.
    pub fn record_window_move(&mut self, monitors: &[MonitorInfo], w: &WindowInfo) {
        if monitors.is_empty() || w.minimized || w.rect.width() < 80 || w.rect.height() < 60 {
            return;
        }
        let sig = Self::topology_signature(monitors);
        if let Some(norm) = normalize_to_monitor(w.rect, w.monitor_idx, w.maximized, monitors) {
            self.data
                .topologies
                .entry(sig)
                .or_default()
                .insert(w.identity_key(), norm);
            self.save();
        }
    }

    /// Computes exact `(hwnd_raw, target_rect)` restoration plan for all windows that drifted
    /// by more than `12 px` from their saved topology snapshot.
    pub fn compute_restore_plan(
        &self,
        monitors: &[MonitorInfo],
        windows: &[WindowInfo],
    ) -> Vec<(usize, ScreenRect)> {
        if monitors.is_empty() {
            return Vec::new();
        }
        let sig = Self::topology_signature(monitors);
        let Some(saved) = self.data.topologies.get(&sig) else {
            return Vec::new();
        };

        let mut plan = Vec::new();
        for w in windows {
            if w.minimized {
                continue;
            }
            if let Some(&norm) = saved.get(&w.identity_key()) {
                let target = denormalize_to_monitor(norm, monitors);
                let drift = (w.rect.left - target.left).abs()
                    + (w.rect.top - target.top).abs()
                    + (w.rect.width() - target.width()).abs()
                    + (w.rect.height() - target.height()).abs();
                if drift > 12 {
                    plan.push((w.hwnd_raw, target));
                }
            }
        }
        plan
    }

    pub fn saved_count_for(&self, monitors: &[MonitorInfo]) -> usize {
        let sig = Self::topology_signature(monitors);
        self.data.topologies.get(&sig).map(|m| m.len()).unwrap_or(0)
    }
}

/// Converts physical screen rect to normalized `[0.0, 1.0]` coordinates inside its monitor work area.
pub fn normalize_to_monitor(
    rect: ScreenRect,
    monitor_idx: usize,
    maximized: bool,
    monitors: &[MonitorInfo],
) -> Option<NormalizedPlacement> {
    let m = monitors.get(monitor_idx)?;
    let wa = m.work_area;
    let ww = wa.width().max(1) as f32;
    let wh = wa.height().max(1) as f32;
    Some(NormalizedPlacement {
        monitor_idx,
        nx: ((rect.left - wa.left) as f32 / ww).clamp(0.0, 0.95),
        ny: ((rect.top - wa.top) as f32 / wh).clamp(0.0, 0.95),
        nw: (rect.width() as f32 / ww).clamp(0.12, 1.0),
        nh: (rect.height() as f32 / wh).clamp(0.12, 1.0),
        maximized,
    })
}

/// Denormalizes back to physical coordinates, clamped strictly inside the monitor's work area.
pub fn denormalize_to_monitor(norm: NormalizedPlacement, monitors: &[MonitorInfo]) -> ScreenRect {
    let m = monitors
        .get(norm.monitor_idx)
        .or_else(|| monitors.first())
        .expect("monitors non-empty");
    let wa = m.work_area;
    let ww = wa.width().max(1) as f32;
    let wh = wa.height().max(1) as f32;
    let w = (norm.nw * ww).round().clamp(240.0, ww) as i32;
    let h = (norm.nh * wh).round().clamp(160.0, wh) as i32;
    let left = (wa.left + (norm.nx * ww).round() as i32).clamp(wa.left, wa.right - w);
    let top = (wa.top + (norm.ny * wh).round() as i32).clamp(wa.top, wa.bottom - h);
    ScreenRect::new(left, top, left + w, top + h)
}

/// Computes exact 1-click Left Half / Right Half / Teleport-to-Other-Monitor target rects.
pub fn compute_snap_left(work: ScreenRect) -> ScreenRect {
    let half = work.width() / 2;
    ScreenRect::new(work.left, work.top, work.left + half, work.bottom)
}

pub fn compute_snap_right(work: ScreenRect) -> ScreenRect {
    let half = work.width() / 2;
    ScreenRect::new(work.left + half, work.top, work.right, work.bottom)
}

/// Teleports a window from its current monitor to the next monitor, preserving relative
/// position & aspect proportion even across mismatched resolutions & negative coordinates!
pub fn compute_teleport_next_monitor(
    rect: ScreenRect,
    current_mon: usize,
    monitors: &[MonitorInfo],
) -> Option<ScreenRect> {
    if monitors.len() < 2 {
        return None;
    }
    let next_idx = (current_mon + 1) % monitors.len();
    let norm = normalize_to_monitor(rect, current_mon, false, monitors)?;
    let target_norm = NormalizedPlacement {
        monitor_idx: next_idx,
        ..norm
    };
    Some(denormalize_to_monitor(target_norm, monitors))
}
