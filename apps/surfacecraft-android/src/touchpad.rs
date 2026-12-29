//! The on-screen touchpad: thumb islands over the viewport, a long-press pie
//! on the canvas, and a macro row of reverse-engineering commands.
//!
//! The interaction model follows the tester's SolidCraft touchpad spec:
//! - the pie replaces the touchpad's buttons and opens on a plain canvas
//!   long-press (~0.45 s), never from the pads;
//! - staying on a pad within ~1 cm for 0.5 s engages precision mode (the
//!   magnifier's trigger; the gain drops and a ring marks the cursor — a
//!   true zoomed inset needs a screenshot texture and is not faked here);
//! - MULTI latches: picks add instead of replacing, until toggled off;
//! - the macro row's first three slots are the most recent commands, the
//!   rest are assignable (long-press cycles the RE shortlist).
//!
//! This module is plain state and geometry, tested on every system; the
//! drawing and the calls into the app live in `lib.rs`.

/// Canvas long-press that opens the pie (seconds).
pub const PIE_DELAY: f64 = 0.45;
/// Pad dwell that engages precision mode (seconds).
pub const PRECISION_DELAY: f64 = 0.5;
/// How far a finger may wander during a dwell and still count as settled
/// (points; ~1 cm on a typical phone density).
pub const SETTLE_RADIUS: f32 = 38.0;
/// Cursor gain from the left pad (cursor points per finger point).
pub const CURSOR_GAIN: f32 = 1.6;
/// Cursor gain in precision mode.
pub const PRECISION_GAIN: f32 = 0.35;
/// Thumb island size (points).
pub const PAD_SIZE: f32 = 132.0;
/// Macro slots after the recent row.
pub const MACRO_SLOTS: usize = 6;
/// Recent commands shown before the macro slots.
pub const RECENT_SLOTS: usize = 3;

/// What the right pad drags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PadMode {
    /// Orbit the camera.
    #[default]
    Orbit,
    /// Pan the camera.
    Pan,
}

/// A pie sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieAction {
    /// Pick at the cursor.
    Pick,
    /// Toggle the MULTI latch.
    Multi,
    /// Right pad orbits.
    Orbit,
    /// Right pad pans.
    Pan,
    /// Frame everything.
    Fit,
    /// Undo.
    Undo,
    /// Redo.
    Redo,
    /// Import a mesh.
    Import,
}

impl PieAction {
    /// Sectors in order, starting at the top and going clockwise.
    pub const ALL: [PieAction; 8] = [
        PieAction::Pick,
        PieAction::Multi,
        PieAction::Pan,
        PieAction::Fit,
        PieAction::Redo,
        PieAction::Undo,
        PieAction::Import,
        PieAction::Orbit,
    ];

    /// Short label drawn in the sector.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            PieAction::Pick => "PICK",
            PieAction::Multi => "MULTI",
            PieAction::Orbit => "ORBIT",
            PieAction::Pan => "PAN",
            PieAction::Fit => "FIT",
            PieAction::Undo => "UNDO",
            PieAction::Redo => "REDO",
            PieAction::Import => "IMPORT",
        }
    }

    /// The sector a finger at `pos` selects around `centre`, if it has
    /// travelled far enough from the centre to mean it.
    #[must_use]
    pub fn at(centre: egui::Pos2, pos: egui::Pos2) -> Option<PieAction> {
        let d = pos - centre;
        if d.length() < 28.0 {
            return None;
        }
        // angle from straight up, clockwise, in sector units
        let mut a = d.x.atan2(-d.y);
        if a < 0.0 {
            a += std::f32::consts::TAU;
        }
        let idx = ((a / std::f32::consts::TAU * 8.0) + 0.5) as usize % 8;
        Some(PieAction::ALL[idx])
    }
}

/// The RE commands a macro slot can be assigned by long-press cycling.
pub const MACRO_CHOICES: [&str; 12] = [
    "region.auto_segment",
    "primitive.fit",
    "surface.fit",
    "surface.auto",
    "align.icp",
    "align.datum",
    "mesh.clean",
    "mesh.decimate",
    "deviation.compute",
    "body.from_regions",
    "scan.to_solid",
    "mesh.reconstruct",
];

/// Default macro slots: the scan-to-CAD pipeline in working order.
pub const MACRO_DEFAULTS: [&str; MACRO_SLOTS] =
    ["region.auto_segment", "primitive.fit", "surface.fit", "align.icp", "deviation.compute", "scan.to_solid"];

/// Touchpad state.
#[derive(Clone, Debug)]
pub struct Touchpad {
    /// Whether the islands are shown at all.
    pub enabled: bool,
    /// Interface zoom (0.65 on a fresh install, the foldable default).
    pub zoom: f32,
    /// The virtual cursor (screen points), once placed.
    pub cursor: Option<egui::Pos2>,
    /// The MULTI latch: picks add instead of replacing.
    pub multi: bool,
    /// What the right pad drags.
    pub mode: PadMode,
    /// Precision mode (settled pad dwell): slow cursor, ring shown.
    pub precision: bool,
    /// Most recent commands, newest first (the macro row's first slots).
    pub recent: Vec<String>,
    /// Assignable macro slots.
    pub slots: [Option<String>; MACRO_SLOTS],
    /// The open pie: centre and the sector currently pointed at.
    pub pie: Option<(egui::Pos2, Option<PieAction>)>,
    /// A canvas touch being watched for the pie long-press:
    /// (start position, start time, moved too far).
    canvas_press: Option<(egui::Pos2, f64, bool)>,
    /// A pad touch being watched for the precision dwell.
    pad_press: Option<(egui::Pos2, f64)>,
}

impl Default for Touchpad {
    fn default() -> Self {
        Self {
            enabled: true,
            zoom: 0.65,
            cursor: None,
            multi: false,
            mode: PadMode::default(),
            precision: false,
            recent: Vec::new(),
            slots: MACRO_DEFAULTS.map(|s| Some(s.to_string())),
            pie: None,
            canvas_press: None,
            pad_press: None,
        }
    }
}

/// Where the islands sit inside `viewport`: (left pad, right pad, macro row).
#[must_use]
pub fn layout(viewport: egui::Rect) -> (egui::Rect, egui::Rect, egui::Rect) {
    let pad = PAD_SIZE.min(viewport.width() * 0.32).min(viewport.height() * 0.45);
    let margin = 10.0;
    let bottom = viewport.max.y - margin;
    let left = egui::Rect::from_min_size(egui::pos2(viewport.min.x + margin, bottom - pad), egui::Vec2::splat(pad));
    let right =
        egui::Rect::from_min_size(egui::pos2(viewport.max.x - margin - pad, bottom - pad), egui::Vec2::splat(pad));
    let macro_w = (viewport.width() - 2.0 * (pad + 2.0 * margin)).clamp(0.0, 560.0);
    let macro_rect =
        egui::Rect::from_center_size(egui::pos2(viewport.center().x, bottom - 26.0), egui::Vec2::new(macro_w, 52.0));
    (left, right, macro_rect)
}

impl Touchpad {
    /// Places the cursor (clamped into `viewport`).
    pub fn set_cursor(&mut self, pos: egui::Pos2, viewport: egui::Rect) {
        self.cursor =
            Some(egui::pos2(pos.x.clamp(viewport.min.x, viewport.max.x), pos.y.clamp(viewport.min.y, viewport.max.y)));
    }

    /// Moves the cursor by a pad drag, at the current gain.
    pub fn drag_cursor(&mut self, delta: egui::Vec2, viewport: egui::Rect) {
        let gain = if self.precision { PRECISION_GAIN } else { CURSOR_GAIN };
        let from = self.cursor.unwrap_or_else(|| viewport.center());
        self.set_cursor(from + delta * gain, viewport);
    }

    /// Notes a command that just ran, for the recent row. App-internal and
    /// history commands do not count as work worth repeating.
    pub fn note_command(&mut self, id: &str) {
        if id.starts_with("app.") || matches!(id, "edit.undo" | "edit.redo" | "doc.new") {
            return;
        }
        self.recent.retain(|c| c != id);
        self.recent.insert(0, id.to_string());
        self.recent.truncate(RECENT_SLOTS);
    }

    /// Cycles a macro slot to the next RE choice (long-press assignment).
    pub fn cycle_slot(&mut self, slot: usize) {
        if slot >= MACRO_SLOTS {
            return;
        }
        let next = match &self.slots[slot] {
            Some(current) => MACRO_CHOICES
                .iter()
                .position(|c| c == current)
                .map_or(MACRO_CHOICES[0], |i| MACRO_CHOICES[(i + 1) % MACRO_CHOICES.len()]),
            None => MACRO_CHOICES[0],
        };
        self.slots[slot] = Some(next.to_string());
    }

    /// Watches a canvas touch for the pie: call on press, move and release.
    /// Returns true when the pie just opened (the caller cancels the press
    /// the app already saw and consumes the rest of the touch).
    pub fn canvas_touch(&mut self, phase: egui::TouchPhase, pos: egui::Pos2, now: f64) -> bool {
        match phase {
            egui::TouchPhase::Start => {
                self.canvas_press = Some((pos, now, false));
                false
            }
            egui::TouchPhase::Move => {
                if let Some((start, _, moved)) = &mut self.canvas_press
                    && (*start - pos).length() > SETTLE_RADIUS
                {
                    *moved = true;
                }
                if let Some((centre, sector)) = &mut self.pie {
                    *sector = PieAction::at(*centre, pos);
                }
                self.tick(now)
            }
            egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                self.canvas_press = None;
                false
            }
        }
    }

    /// Watches a pad touch for the precision dwell.
    pub fn pad_touch(&mut self, phase: egui::TouchPhase, pos: egui::Pos2, now: f64) {
        match phase {
            egui::TouchPhase::Start => self.pad_press = Some((pos, now)),
            egui::TouchPhase::Move => {
                if let Some((start, _)) = self.pad_press
                    && (start - pos).length() > SETTLE_RADIUS
                {
                    // wandered off: the dwell restarts where it settled
                    self.pad_press = Some((pos, now));
                    self.precision = false;
                }
            }
            egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                self.pad_press = None;
                self.precision = false;
            }
        }
    }

    /// Time-based transitions; call every frame while a finger is down.
    /// Returns true when the pie just opened.
    pub fn tick(&mut self, now: f64) -> bool {
        if let Some((start, since)) = self.pad_press
            && now - since >= PRECISION_DELAY
        {
            let _ = start;
            self.precision = true;
        }
        if self.pie.is_none()
            && let Some((start, since, moved)) = self.canvas_press
            && !moved
            && now - since >= PIE_DELAY
        {
            self.pie = Some((start, None));
            self.canvas_press = None;
            return true;
        }
        false
    }

    /// Whether a finger is being watched (frames must keep coming).
    #[must_use]
    pub fn holding(&self) -> bool {
        self.canvas_press.is_some() || self.pad_press.is_some() || self.pie.is_some()
    }

    /// Closes the pie, returning the sector it was released on.
    pub fn release_pie(&mut self) -> Option<PieAction> {
        self.pie.take().and_then(|(_, sector)| sector)
    }

    /// Settings worth keeping between runs, as JSON.
    #[must_use]
    pub fn settings_json(&self) -> String {
        serde_json::json!({
            "enabled": self.enabled,
            "zoom": self.zoom,
            "slots": self.slots,
            "recent": self.recent,
        })
        .to_string()
    }

    /// Restores [`Self::settings_json`]; anything unreadable keeps defaults.
    pub fn restore_settings(&mut self, json: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
        if let Some(enabled) = v.get("enabled").and_then(serde_json::Value::as_bool) {
            self.enabled = enabled;
        }
        if let Some(zoom) = v.get("zoom").and_then(serde_json::Value::as_f64)
            && (0.3..=2.0).contains(&zoom)
        {
            self.zoom = zoom as f32;
        }
        if let Some(slots) = v.get("slots").and_then(serde_json::Value::as_array) {
            for (slot, value) in self.slots.iter_mut().zip(slots) {
                *slot = value.as_str().map(str::to_string);
            }
        }
        if let Some(recent) = v.get("recent").and_then(serde_json::Value::as_array) {
            self.recent = recent.iter().filter_map(|c| c.as_str().map(str::to_string)).take(RECENT_SLOTS).collect();
        }
    }
}

/// Storage key for the touchpad settings.
pub const STORAGE_KEY: &str = "surfacecraft.touchpad";

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))
    }

    #[test]
    fn layout_stays_inside_the_viewport() {
        let (left, right, macros) = layout(viewport());
        for r in [left, right, macros] {
            assert!(viewport().contains_rect(r), "{r:?}");
        }
        assert!(left.max.x <= macros.min.x && macros.max.x <= right.min.x);
    }

    #[test]
    fn pie_sectors_follow_the_finger() {
        let c = egui::pos2(400.0, 400.0);
        assert_eq!(PieAction::at(c, c + egui::vec2(0.0, -80.0)), Some(PieAction::Pick));
        assert_eq!(PieAction::at(c, c + egui::vec2(80.0, 0.0)), Some(PieAction::Pan));
        assert_eq!(PieAction::at(c, c + egui::vec2(0.0, 80.0)), Some(PieAction::Redo));
        assert_eq!(PieAction::at(c, c + egui::vec2(-80.0, 0.0)), Some(PieAction::Import));
        assert_eq!(PieAction::at(c, c + egui::vec2(4.0, -4.0)), None);
    }

    #[test]
    fn canvas_long_press_opens_the_pie_but_a_drag_does_not() {
        let mut pad = Touchpad::default();
        let at = egui::pos2(600.0, 300.0);
        assert!(!pad.canvas_touch(egui::TouchPhase::Start, at, 0.0));
        assert!(!pad.tick(PIE_DELAY - 0.01));
        assert!(pad.tick(PIE_DELAY));
        assert_eq!(pad.release_pie(), None);

        assert!(!pad.canvas_touch(egui::TouchPhase::Start, at, 10.0));
        assert!(!pad.canvas_touch(egui::TouchPhase::Move, at + egui::vec2(90.0, 0.0), 10.2));
        assert!(!pad.tick(11.0));
        assert!(pad.pie.is_none());
    }

    #[test]
    fn pad_dwell_engages_precision_and_release_clears_it() {
        let mut pad = Touchpad::default();
        let at = egui::pos2(100.0, 700.0);
        pad.pad_touch(egui::TouchPhase::Start, at, 0.0);
        pad.pad_touch(egui::TouchPhase::Move, at + egui::vec2(10.0, 0.0), 0.3);
        assert!(!pad.tick(PRECISION_DELAY));
        assert!(pad.precision);
        pad.pad_touch(egui::TouchPhase::End, at, 0.6);
        assert!(!pad.precision);
    }

    #[test]
    fn recent_row_is_newest_first_without_duplicates() {
        let mut pad = Touchpad::default();
        for id in ["primitive.fit", "surface.fit", "primitive.fit", "edit.undo", "align.icp", "mesh.clean"] {
            pad.note_command(id);
        }
        assert_eq!(pad.recent, ["mesh.clean", "align.icp", "primitive.fit"]);
    }

    #[test]
    fn cursor_gain_and_clamp() {
        let mut pad = Touchpad::default();
        pad.set_cursor(viewport().center(), viewport());
        pad.drag_cursor(egui::vec2(10.0, 0.0), viewport());
        assert_eq!(pad.cursor.map(|c| c.x), Some(600.0 + 10.0 * CURSOR_GAIN));
        pad.drag_cursor(egui::vec2(10_000.0, 0.0), viewport());
        assert_eq!(pad.cursor.map(|c| c.x), Some(1200.0));
    }

    #[test]
    fn settings_round_trip() {
        let mut pad = Touchpad::default();
        pad.cycle_slot(0);
        pad.note_command("surface.auto");
        let json = pad.settings_json();
        let mut restored = Touchpad::default();
        restored.restore_settings(&json);
        assert_eq!(restored.slots, pad.slots);
        assert_eq!(restored.recent, pad.recent);
        restored.restore_settings("not json");
        assert_eq!(restored.slots, pad.slots);
    }
}
