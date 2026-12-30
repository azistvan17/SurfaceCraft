//! SurfaceCraft on Android.
//!
//! Runs the same [`surfacecraft_ui_egui::SurfaceCraftApp`] as the desktop app
//! through eframe on a `NativeActivity` (wgpu: Vulkan where the device has
//! it, GLES otherwise), with the on-screen touchpad over the viewport and
//! the system's document pickers for file access. Build the APK from
//! `android/` (see `android/README.md`); `cargo ndk` builds this crate into
//! its `jniLibs`.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

#[cfg(target_os = "android")]
mod documents;
// Plain state and geometry, built (and tested) on every system.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod touchpad;

#[cfg(target_os = "android")]
mod android {
    use std::path::PathBuf;
    use std::time::Instant;

    use surfacecraft_ui_egui::SurfaceCraftApp;
    use surfacecraft_ui_egui::shell::{AppAction, DialogThen};
    use winit::platform::android::activity::AndroidApp;

    use crate::documents::{Documents, PickerResult};
    use crate::touchpad::{MACRO_SLOTS, PadMode, PieAction, RECENT_SLOTS, Touchpad, layout};

    /// A file action in flight through the document picker.
    enum PendingFile {
        /// Waiting for a picked document to copy in, then deliver it.
        Pick(DialogThen),
        /// The export/save runs into a staging file first; once the app is
        /// idle again the picker creates the destination document.
        Stage { then: DialogThen, staging: PathBuf, name: String, delivered: bool },
        /// Waiting for the created document to receive the staged file.
        Create,
    }

    struct Shell {
        app: SurfaceCraftApp,
        documents: Option<Documents>,
        pending_file: Option<PendingFile>,
        touchpad: Touchpad,
        /// When the shell started, the touchpad gestures' clock.
        boot: Instant,
        /// The last command already noted into the macro recent row.
        last_noted: Option<String>,
        /// Escape goes into the next frame's input (Back with something open).
        escape: bool,
        /// The pie opened since the last raw input: cancel the press that
        /// opened it, so it does not also orbit or pick.
        pie_just_opened: bool,
        /// The macro slot already cycled by the current long touch.
        long_cycled: Option<usize>,
        /// Previous launch died before its first frame: show why, once.
        boot_report: Option<String>,
        /// Graphics backend this launch runs on ("gles" or "vulkan").
        backend: &'static str,
        /// App-private folder, for the boot-state marker.
        data_dir: Option<PathBuf>,
        frames_done: u32,
    }

    impl Shell {
        fn now(&self) -> f64 {
            self.boot.elapsed().as_secs_f64()
        }

        /// File actions: the UI queues a request, the activity's picker
        /// answers with a local path (imports) or receives a staged file
        /// (exports and project saves).
        fn poll_files(&mut self, ctx: &egui::Context) {
            if self.pending_file.is_none()
                && let Some(then) = self.app.take_file_request()
            {
                let Some(documents) = &self.documents else {
                    self.app.status = "No document picker on this device".to_string();
                    return;
                };
                match then {
                    DialogThen::OpenProject | DialogThen::ImportMesh | DialogThen::ImportStep => {
                        documents.pick_open();
                        self.pending_file = Some(PendingFile::Pick(then));
                    }
                    DialogThen::SaveProject | DialogThen::ExportStep(_) | DialogThen::ExportMesh(_) => {
                        let name = match then {
                            DialogThen::SaveProject => "project.scproj",
                            DialogThen::ExportStep(_) => "model.step",
                            _ => "mesh.stl",
                        };
                        let staging = documents.staging_path(name);
                        self.pending_file =
                            Some(PendingFile::Stage { then, staging, name: name.to_string(), delivered: false });
                    }
                }
            }
            // Stage the export, then hand it to the create-document picker
            // once the command that writes it has finished.
            let mut create: Option<(String, PathBuf)> = None;
            if let Some(PendingFile::Stage { then, staging, name, delivered }) = &mut self.pending_file {
                if !*delivered {
                    let path = staging.to_string_lossy().to_string();
                    self.app.deliver_file_path(*then, &path);
                    *delivered = true;
                } else if !self.app.is_busy() {
                    create = Some((name.clone(), staging.clone()));
                }
            }
            if let Some((name, staging)) = create {
                if staging.exists() {
                    if let Some(documents) = &self.documents {
                        documents.pick_create(&name, &staging);
                    }
                    self.pending_file = Some(PendingFile::Create);
                } else {
                    self.pending_file = None;
                }
                return;
            }
            let Some(documents) = &self.documents else { return };
            // Back is answered even while a picker is up; a picker answer
            // waits while a command runs, as on the desktop.
            let Some(result) = documents.take_result() else { return };
            match result {
                PickerResult::Back => {
                    if self.app.palette_command.is_some() || self.app.field_pick.is_some() {
                        self.escape = true;
                    } else if !self.app.picks.is_empty() {
                        self.app.clear_picks();
                    } else {
                        documents.to_background();
                    }
                    ctx.request_repaint();
                }
                PickerResult::Picked(path) => {
                    if let Some(PendingFile::Pick(then)) = self.pending_file.take() {
                        self.app.deliver_file_path(then, &path.to_string_lossy());
                    }
                }
                PickerResult::Saved => {
                    self.pending_file = None;
                    self.app.status = "Saved".to_string();
                }
                PickerResult::Cancelled => {
                    self.pending_file = None;
                }
                PickerResult::Error(message) => {
                    self.pending_file = None;
                    self.app.status = message;
                }
            }
        }

        /// The macro recent row follows what actually ran.
        fn note_recent(&mut self) {
            let last = self.app.session.log.iter().rev().find(|e| e.ok).map(|e| e.command.clone());
            if let Some(command) = last
                && self.last_noted.as_deref() != Some(command.as_str())
            {
                self.touchpad.note_command(&command);
                self.last_noted = Some(command);
            }
        }

        fn pick_at_cursor(&mut self) {
            let (Some(cursor), Some(viewport)) = (self.touchpad.cursor, self.app.viewport_rect) else { return };
            let local = cursor - viewport.min;
            self.app.pick_at(
                f64::from(local.x),
                f64::from(local.y),
                f64::from(viewport.width()),
                f64::from(viewport.height()),
                self.touchpad.multi,
            );
            if let Some(documents) = &self.documents {
                documents.vibrate(12);
            }
        }

        fn pie_action(&mut self, action: PieAction) {
            match action {
                PieAction::Pick => self.pick_at_cursor(),
                PieAction::Multi => self.touchpad.multi = !self.touchpad.multi,
                PieAction::Orbit => self.touchpad.mode = PadMode::Orbit,
                PieAction::Pan => self.touchpad.mode = PadMode::Pan,
                PieAction::Fit => self.app.perform(AppAction::FitAll),
                PieAction::Undo => self.app.perform(AppAction::Undo),
                PieAction::Redo => self.app.perform(AppAction::Redo),
                PieAction::Import => self.app.perform(AppAction::ImportMesh),
            }
        }

        /// The touchpad islands, macro row, cursor and pie, drawn over the
        /// viewport after the app itself.
        fn draw_touchpad(&mut self, ui: &mut egui::Ui) {
            let Some(viewport) = self.app.viewport_rect else { return };
            // The islands' own switch, drawn either way so they can come back.
            let toggle = egui::Rect::from_min_size(viewport.min + egui::vec2(10.0, 10.0), egui::vec2(46.0, 28.0));
            if ui.interact(toggle, egui::Id::unique("touchpad-toggle"), egui::Sense::click()).clicked() {
                self.touchpad.enabled = !self.touchpad.enabled;
            }
            ui.painter().rect(
                toggle,
                8.0,
                egui::Color32::from_black_alpha(110),
                egui::Stroke::new(1.0, egui::Color32::from_white_alpha(90)),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                toggle.center(),
                egui::Align2::CENTER_CENTER,
                if self.touchpad.enabled { "PAD" } else { "pad" },
                egui::FontId::proportional(12.0),
                egui::Color32::from_white_alpha(220),
            );
            if !self.touchpad.enabled {
                return;
            }
            if self.touchpad.cursor.is_none() {
                self.touchpad.set_cursor(viewport.center(), viewport);
            }
            let (left, right, macro_rect) = layout(viewport);
            let painter = ui.painter().clone();
            let island = egui::Color32::from_black_alpha(110);
            let edge = egui::Color32::from_white_alpha(90);
            let text = egui::Color32::from_white_alpha(220);

            // Left pad: drag moves the cursor, tap picks at it.
            let left_resp = ui.interact(left, egui::Id::unique("touchpad-left"), egui::Sense::click_and_drag());
            if left_resp.dragged() {
                self.touchpad.drag_cursor(left_resp.drag_delta(), viewport);
            }
            if left_resp.clicked() {
                self.pick_at_cursor();
            }
            painter.rect(left, 18.0, island, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            painter.text(
                left.center(),
                egui::Align2::CENTER_CENTER,
                "CURSOR\ntap: pick",
                egui::FontId::proportional(13.0),
                text,
            );

            // Right pad: drag orbits or pans, tap fits.
            let right_resp = ui.interact(right, egui::Id::unique("touchpad-right"), egui::Sense::click_and_drag());
            if right_resp.dragged() {
                let d = right_resp.drag_delta();
                match self.touchpad.mode {
                    PadMode::Orbit => self.app.camera.orbit(f64::from(d.x) * 1.6, f64::from(d.y) * 1.6),
                    PadMode::Pan => {
                        self.app.camera.pan(f64::from(d.x) * 1.6, f64::from(d.y) * 1.6, f64::from(viewport.height()))
                    }
                }
            }
            if right_resp.clicked() {
                self.app.perform(AppAction::FitAll);
            }
            painter.rect(right, 18.0, island, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            let mode_label = match self.touchpad.mode {
                PadMode::Orbit => "ORBIT\ntap: fit",
                PadMode::Pan => "PAN\ntap: fit",
            };
            painter.text(
                right.center(),
                egui::Align2::CENTER_CENTER,
                mode_label,
                egui::FontId::proportional(13.0),
                text,
            );

            // Macro row: recent commands first (accent frame), then slots.
            // Tap opens the command; long-press a slot cycles its assignment.
            if macro_rect.width() > 120.0 {
                let cells = RECENT_SLOTS + MACRO_SLOTS;
                let cell_w = macro_rect.width() / cells as f32;
                let mut chosen: Option<String> = None;
                for i in 0..cells {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(macro_rect.min.x + cell_w * i as f32 + 2.0, macro_rect.min.y + 4.0),
                        egui::vec2(cell_w - 4.0, macro_rect.height() - 8.0),
                    );
                    let (label, command, recent) = if i < RECENT_SLOTS {
                        let command = self.touchpad.recent.get(i).cloned();
                        (command.clone().unwrap_or_else(|| "—".to_string()), command, true)
                    } else {
                        let command = self.touchpad.slots[i - RECENT_SLOTS].clone();
                        (command.clone().unwrap_or_else(|| "—".to_string()), command, false)
                    };
                    let resp =
                        ui.interact(rect, egui::Id::unique(("touchpad-macro", i)), egui::Sense::click_and_drag());
                    if resp.clicked()
                        && let Some(command) = &command
                    {
                        chosen = Some(command.clone());
                    }
                    if !recent && resp.long_touched() && self.long_cycled != Some(i) {
                        self.touchpad.cycle_slot(i - RECENT_SLOTS);
                        self.long_cycled = Some(i);
                    }
                    if resp.drag_stopped() && self.long_cycled == Some(i) {
                        self.long_cycled = None;
                    }
                    let stroke = if recent {
                        egui::Stroke::new(1.5, egui::Color32::from_rgb(0x4d, 0xa3, 0xff))
                    } else {
                        egui::Stroke::new(1.0, edge)
                    };
                    painter.rect(rect, 8.0, island, stroke, egui::StrokeKind::Inside);
                    let short = label.rsplit('.').next().unwrap_or(&label).replace('_', " ");
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        short,
                        egui::FontId::proportional(11.0),
                        text,
                    );
                }
                if let Some(command) = chosen {
                    self.app.choose_command_named(&command);
                }
            }

            // The cursor, with its precision ring and MULTI latch state.
            if let Some(cursor) = self.touchpad.cursor {
                let colour =
                    if self.touchpad.multi { egui::Color32::from_rgb(0xff, 0xb0, 0x40) } else { egui::Color32::WHITE };
                painter.circle_stroke(
                    cursor,
                    if self.touchpad.precision { 26.0 } else { 12.0 },
                    egui::Stroke::new(1.5, colour),
                );
                painter.line_segment(
                    [cursor - egui::vec2(16.0, 0.0), cursor + egui::vec2(16.0, 0.0)],
                    egui::Stroke::new(1.0, colour),
                );
                painter.line_segment(
                    [cursor - egui::vec2(0.0, 16.0), cursor + egui::vec2(0.0, 16.0)],
                    egui::Stroke::new(1.0, colour),
                );
                if self.touchpad.multi {
                    painter.text(
                        cursor + egui::vec2(0.0, -34.0),
                        egui::Align2::CENTER_CENTER,
                        "MULTI",
                        egui::FontId::proportional(11.0),
                        colour,
                    );
                }
            }

            // The pie, while a canvas long-press is held.
            if let Some((centre, sector)) = self.touchpad.pie {
                painter.circle_filled(centre, 104.0, egui::Color32::from_black_alpha(150));
                painter.circle_stroke(centre, 104.0, egui::Stroke::new(1.0, edge));
                for (i, action) in PieAction::ALL.iter().enumerate() {
                    let angle = i as f32 / 8.0 * std::f32::consts::TAU;
                    let at = centre + egui::vec2(angle.sin(), -angle.cos()) * 72.0;
                    let selected = sector == Some(*action);
                    if selected {
                        painter.circle_filled(at, 30.0, egui::Color32::from_rgb(0x4d, 0xa3, 0xff));
                    }
                    painter.text(
                        at,
                        egui::Align2::CENTER_CENTER,
                        action.label(),
                        egui::FontId::proportional(12.0),
                        if selected { egui::Color32::WHITE } else { text },
                    );
                }
            }
        }
    }

    impl eframe::App for Shell {
        fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
            self.poll_files(ctx);
            self.note_recent();
            self.touchpad.zoom = ctx.zoom_factor();
            // Long-presses are checked per frame; a still finger sends no
            // events to wake one.
            if self.touchpad.holding() {
                ctx.request_repaint();
                if self.touchpad.tick(self.now()) {
                    self.pie_just_opened = true;
                    if let Some(documents) = &self.documents {
                        documents.vibrate(20);
                    }
                }
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            self.frames_done += 1;
            if self.frames_done == 2 {
                // Second frame: the first one, viewport texture included,
                // actually rendered. Marking ok in the first ui() was too
                // early - the viewport panicked after it and the fallback
                // never switched backend.
                // This backend works: keep it for the next launch.
                if let Some(dir) = &self.data_dir {
                    let _ = std::fs::write(dir.join("boot-state.txt"), format!("ok:{}", self.backend));
                }
                boot_log(&format!("first frame on {}", self.backend));
            }
            self.app.draw(ui);
            self.draw_touchpad(ui);
            if let Some(report) = self.boot_report.clone() {
                let mut open = true;
                egui::Window::new("Previous launch crashed")
                    .open(&mut open)
                    .collapsible(false)
                    .show(ui.ctx(), |ui| {
                        ui.label("The last launch died before its first frame, so this one switched graphics backend. Details (also in Android/data/dev.pawlus.surfacecraft/files/boot.log):");
                        ui.monospace(&report);
                    });
                if !open {
                    self.boot_report = None;
                }
            }
        }

        fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
            if std::mem::take(&mut self.escape) {
                for pressed in [true, false] {
                    raw.events.push(egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            if std::mem::take(&mut self.pie_just_opened)
                && let Some((centre, _)) = self.touchpad.pie
            {
                raw.events.push(egui::Event::PointerButton {
                    pos: centre,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            if !self.touchpad.enabled {
                return;
            }
            let Some(viewport) = self.app.viewport_rect else { return };
            let (left, right, macro_rect) = layout(viewport);
            let now = self.now();
            let pie_open = self.touchpad.pie.is_some();
            let mut released_pie = false;
            raw.events.retain(|event| {
                let egui::Event::Touch { phase, pos, .. } = event else {
                    // While the pie is held, the finger drives the pie alone:
                    // no orbit, no pick from the press that opened it.
                    return !pie_open;
                };
                let (phase, pos) = (*phase, *pos);
                if pie_open {
                    match phase {
                        egui::TouchPhase::Move => {
                            if let Some((centre, sector)) = &mut self.touchpad.pie {
                                *sector = PieAction::at(*centre, pos);
                            }
                        }
                        egui::TouchPhase::End | egui::TouchPhase::Cancel => released_pie = true,
                        egui::TouchPhase::Start => {}
                    }
                    return false;
                }
                if left.contains(pos) || right.contains(pos) {
                    self.touchpad.pad_touch(phase, pos, now);
                    return true;
                }
                if macro_rect.contains(pos) {
                    return true;
                }
                if viewport.contains(pos) {
                    self.touchpad.canvas_touch(phase, pos, now);
                }
                true
            });
            if released_pie && let Some(action) = self.touchpad.release_pie() {
                self.pie_action(action);
                ctx.request_repaint();
            }
        }

        fn save(&mut self, storage: &mut dyn eframe::Storage) {
            storage.set_string(crate::touchpad::STORAGE_KEY, self.touchpad.settings_json());
            <SurfaceCraftApp as eframe::App>::save(&mut self.app, storage);
        }
    }

    /// Where boot/crash lines go: app-private folder plus the app-specific
    /// external folder, which a file manager can open without root
    /// (Android/data/dev.pawlus.surfacecraft/files/).
    static LOG_DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();

    fn boot_log(line: &str) {
        log::info!("{line}");
        if let Some(dirs) = LOG_DIRS.get() {
            for dir in dirs {
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("boot.log")) {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
    }

    pub fn run(app: AndroidApp) {
        android_logger::init_once(
            android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("SurfaceCraft"),
        );
        if let Some(data) = app.internal_data_path() {
            let mut dirs = vec![data];
            let external = PathBuf::from("/storage/emulated/0/Android/data/dev.pawlus.surfacecraft/files");
            if std::fs::create_dir_all(&external).is_ok() {
                dirs.push(external);
            }
            let _ = LOG_DIRS.set(dirs);
        }
        // A panic otherwise dies silently in logcat under the runtime's tag;
        // name it ours and leave it in boot.log where the user can read it.
        std::panic::set_hook(Box::new(|info| {
            boot_log(&format!("PANIC: {info}"));
        }));
        boot_log("SurfaceCraft starting");
        // The event loop must run on the NativeActivity main thread:
        // android-activity panics ("poll events from non-main thread", seen
        // in boot.log on device) if events are polled from a spawned
        // thread, however large its stack. So eframe runs here directly.
        // Stack note: the kernel wants an 8 MiB stack (the wasm build links
        // one in) and this thread's stack is not guaranteed that much;
        // heavy kernel work should move to worker threads with big stacks
        // later, rather than moving the event loop off the main thread.
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_inner(app))).is_err() {
            boot_log("main thread panicked; see PANIC line above");
        }
        // The activity ended; winit's event loop cannot start again in this
        // process, so end it and let the next launch start fresh. `_exit`
        // skips destructors other threads may still be using.
        #[allow(unsafe_code)]
        // SAFETY: `_exit` takes no pointers and never returns.
        unsafe {
            libc::_exit(0)
        }
    }

    fn run_inner(app: AndroidApp) {
        let data = app.internal_data_path();
        let activity = app.activity_as_ptr();
        // Backend choice: GLES first on Android — wgpu's Vulkan path dies
        // before the first frame on the tester's Honor (bootscreen, then
        // crash, build #5), while GLES 3 covers this viewport easily. The
        // boot-state marker flips to the other backend automatically if a
        // launch dies before its first frame, and sticks once one works.
        let prev =
            data.as_ref().and_then(|d| std::fs::read_to_string(d.join("boot-state.txt")).ok()).unwrap_or_default();
        let (backend, backends) = match prev.trim() {
            "starting:gles" => ("vulkan", wgpu::Backends::VULKAN),
            "ok:vulkan" => ("vulkan", wgpu::Backends::VULKAN),
            _ => ("gles", wgpu::Backends::GL),
        };
        let boot_report = if prev.trim().starts_with("starting:") {
            let tail = data
                .as_ref()
                .and_then(|d| std::fs::read_to_string(d.join("boot.log")).ok())
                .map(|log| {
                    log.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")
                })
                .unwrap_or_default();
            Some(format!("previous state: {}\n{tail}", prev.trim()))
        } else {
            None
        };
        if let Some(d) = &data {
            let _ = std::fs::write(d.join("boot-state.txt"), format!("starting:{backend}"));
        }
        boot_log(&format!("backend: {backend} (previous state: {})", prev.trim()));
        let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
        setup.instance_descriptor.backends = backends;
        let options = eframe::NativeOptions {
            android_app: Some(app),
            persistence_path: data.as_ref().map(|d| d.join("app.ron")),
            wgpu_options: egui_wgpu::WgpuConfiguration {
                wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(setup),
                ..Default::default()
            },
            ..Default::default()
        };
        let shell_data = data.clone();
        let result = eframe::run_native(
            "SurfaceCraft",
            options,
            Box::new(move |cc| {
                match cc.wgpu_render_state.as_ref() {
                    Some(rs) => boot_log(&format!("adapter: {:?}", rs.adapter.get_info())),
                    None => boot_log("no wgpu render state"),
                }
                // A fresh install starts at 65% interface scale (the
                // tester's foldable default); eframe persists the zoom
                // factor with the window from then on.
                let stored = cc.storage.and_then(|s| s.get_string(crate::touchpad::STORAGE_KEY));
                let mut touchpad = Touchpad::default();
                if let Some(stored) = &stored {
                    touchpad.restore_settings(stored);
                }
                cc.egui_ctx.set_zoom_factor(touchpad.zoom);
                let documents = data.as_deref().map(|d| Documents::new(d, activity));
                boot_log("creating app");
                let shell = Shell {
                    app: SurfaceCraftApp::new(cc),
                    documents,
                    pending_file: None,
                    touchpad,
                    boot: Instant::now(),
                    last_noted: None,
                    escape: false,
                    pie_just_opened: false,
                    long_cycled: None,
                    boot_report,
                    backend,
                    data_dir: shell_data,
                    frames_done: 0,
                };
                boot_log("app created, waiting for first frame");
                Ok(Box::new(shell))
            }),
        );
        if let Err(e) = result {
            boot_log(&format!("SurfaceCraft could not start: {e}"));
        }
    }
}

/// The activity's entry point: android-activity's glue calls it by this name.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android::run(app);
}
