//! The browser viewer loads and draws a design without entering the editing UI.
use crate::SolveApp;

impl SolveApp {
    /// Progress a design load and its meshes without shortcuts, plugins, dialogs or agent calls.
    pub fn read_only_logic(&mut self, ctx: &egui::Context) {
        self.apply_look(ctx);
        self.publish_tab_accent(ctx);
        crate::gpu::tick_tessellation(self);
        crate::file_load::tick(self, ctx);
        crate::timeline::tick_open_rebuild(self, ctx);
        crate::open_meshing::tick(self, ctx);
        crate::open_meshing::refresh(self, ctx.input(|i| i.time));
        self.now = ctx.input(|i| i.time);
        if !self.fitted {
            self.fit_view();
            self.fitted = true;
        }
        if self.cam.up != self.ui.up_axis {
            self.set_up_axis(self.ui.up_axis);
        }
        if self.cam.frame != self.session.doc.view_frame {
            self.follow_view_frame();
        }
        self.step_view_animation(ctx);
    }

    /// Use the regular viewport renderer and shared camera controls, with no editing interaction.
    pub fn read_only_ui(&mut self, ui: &mut egui::Ui) {
        self.home.open = false;
        self.session.read_only = true;
        crate::panel_runtime::hide_app_host(self);
        crate::file_load::show(self, ui.ctx());
        let rect = ui.available_rect_before_wrap();
        self.shell.content = Some(rect);
        self.viewport.host_windows = Some(Vec::new());
        self.viewport.host_confirm = None;
        let mut scene = ui.new_child(egui::UiBuilder::new().id_salt("read_only_viewer").max_rect(rect));
        crate::viewport::show_read_only(self, &mut scene);
        crate::open_meshing::show(self, ui.ctx());
        self.resolve_fit(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};
    use serde_json::json;

    #[test]
    fn viewer_input_never_starts_an_edit_or_changes_the_design() {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), crate::Services::default());
        app.run("sketch.create", json!({"plane":"XY"})).unwrap();
        app.run("sketch.rectangle.two_point", json!({"p0":[-10,-10],"p1":[10,10]})).unwrap();
        app.run("sketch.finish", json!({})).unwrap();
        app.session.mark_saved();
        let before = serde_json::to_value(app.session.design()).unwrap();
        let ctx = egui::Context::default();
        crate::fonts::setup_bundled_fonts(&ctx);
        for (i, events) in [
            vec![],
            vec![Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }],
            vec![Event::Key { key: Key::E, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }],
            vec![
                Event::PointerMoved(pos2(400.0, 300.0)),
                Event::PointerButton { pos: pos2(400.0, 300.0), button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            ],
            vec![Event::PointerButton { pos: pos2(400.0, 300.0), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }],
            vec![Event::PointerButton { pos: pos2(400.0, 300.0), button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE }],
            vec![Event::PointerButton { pos: pos2(400.0, 300.0), button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE }],
        ]
        .into_iter()
        .enumerate()
        {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                    time: Some(i as f64 / 60.0),
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.read_only_logic(ui.ctx());
                    app.read_only_ui(ui);
                },
            )
            .textures_delta
            .clear();
        }
        assert_eq!(serde_json::to_value(app.session.design()).unwrap(), before);
        assert!(app.tool.is_none());
        assert!(app.dialog.is_none());
        assert!(app.session.read_only);
        assert!(!app.session.is_dirty());
    }
    #[test]
    fn viewer_progresses_an_answered_design_load_without_editing_logic() {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let mut source = solidcraft_engine::Session::default();
        source.execute("file.new", &json!({"name":"Viewer load fixture"})).unwrap();
        source.execute("solid.box", &json!({"length":60,"width":40,"height":8,"corner":[-30,-20,0],"operation":"new"})).unwrap();
        let scratch = Scratch(std::env::temp_dir().join(format!("solidcraft-viewer-{}-{}", std::process::id(), source.uid)));
        std::fs::create_dir(&scratch.0).unwrap();
        let path = scratch.0.join("fixture.sc").to_string_lossy().into_owned();
        source.execute("file.save", &json!({"path":path})).unwrap();
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), crate::Services::default());
        let receiver = app.open_path_answered(&path);
        let ctx = egui::Context::default();
        crate::fonts::setup_bundled_fonts(&ctx);
        let mut reply = None;
        for i in 0..1000 {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
                    time: Some(i as f64 / 60.0),
                    ..Default::default()
                },
                |ui| {
                    app.read_only_logic(ui.ctx());
                    app.read_only_ui(ui);
                },
            )
            .textures_delta
            .clear();
            if let Ok(value) = receiver.try_recv() {
                reply = Some(value);
            }
            if reply.is_some() && crate::open_meshing::shown_world(&app).bodies.len() == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let reply = reply.expect("viewer load completed");
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(app.session.doc.name, "Viewer load fixture");
        assert_eq!(crate::open_meshing::shown_world(&app).bodies.len(), 1, "the loaded solid is available to the viewport");
        assert!(app.session.read_only);
        assert!(app.tool.is_none());
        assert!(!app.session.is_dirty());
    }
}
