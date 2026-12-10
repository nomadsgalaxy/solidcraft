//! Scratch-only native Teams design harness; uses the real SolveApp and library seams.

use solidcraft_ui_egui::{Services, SolveApp, ui_kit};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
fn fixture_root(phone: bool, dark: bool) -> PathBuf {
    std::env::current_dir().unwrap_or_default().join("capture-fixtures").join(format!(
        "{}-{}",
        if phone { "phone" } else { "desktop" },
        if dark { "dark" } else { "light" }
    ))
}
struct Capture {
    app: SolveApp,
    scenes: Vec<String>,
    index: usize,
    frames: u32,
    done: Arc<AtomicBool>,
    waiting: bool,
    out: PathBuf,
    phone: bool,
    dark: bool,
    kit: bool,
}
impl Capture {
    fn configure(&mut self) {
        let name = &self.scenes[self.index];
        self.app.home.open = false;
        self.app.header =
            if self.phone { solidcraft_ui_egui::toolbar::HeaderLayout::COMPACT } else { solidcraft_ui_egui::toolbar::HeaderLayout::DESKTOP };
        let _ =
            solidcraft_ui_egui::prefs::control(&mut self.app, &serde_json::json!({"theme":if self.dark {"dark"}else{"light"},"layout":"compact"}));
        let root = fixture_root(self.phone, self.dark).join(
            if matches!(name.as_str(), "local" | "connect-url" | "connect-browser" | "connect-keychain" | "connect-expired") {
                "Example parts"
            } else {
                "Example Team"
            },
        );
        let _ = solidcraft_ui_egui::parts_library::control(&mut self.app, &serde_json::json!({"folder":root,"size":"medium"}));
        if !matches!(
            name.as_str(),
            "local" | "team-root" | "source-switch" | "connect-url" | "connect-browser" | "connect-keychain" | "connect-expired"
        ) {
            let _ = solidcraft_ui_egui::parts_library::control(&mut self.app, &serde_json::json!({"subfolder":"Fixture Project/Parts"}));
        }
        if self.phone && name == "review-note" {
            let _ = self.app.run("view.browser", serde_json::json!({"visible":false}));
        }
        if name == "recent" {
            let _ = solidcraft_ui_egui::parts_library::control(&mut self.app, &serde_json::json!({"subfolder":"Recent"}));
        }
        if name == "detail" {
            self.app.parts_library.selected = Some(root.join("Fixture Project/Parts/Bracket.solidcraft"));
            self.app.parts_library.filter = "Bracket".into();
        }
        if matches!(name.as_str(), "open" | "save-as") {
            self.app.home.open = true;
        }
        if name == "disconnected" {
            self.app.set_status("example.org is disconnected. Your changes are still open.", true);
        }
        if name == "home-recent" || name == "home-recent-bottom" {
            self.app.home.add_recent(&fixture_root(self.phone, self.dark).join("Example library/Bracket.solidcraft").to_string_lossy());
            self.app.home.add_recent(&fixture_root(self.phone, self.dark).join("Example library/Spacer.solidcraft").to_string_lossy());
        }
        match name.as_str() {
            "home-start" | "home-recent" | "home-recent-bottom" | "home-samples" | "home-recover" | "home-export" | "home-navigation" => {
                self.app.home.open = true
            }
            "dialog-component.insert_design" => {
                solidcraft_ui_egui::documents::new_tab(&mut self.app);
                self.app.start("component.insert_design");
            }
            "assistant-panel" => {
                self.app.preferences.ai_features = true;
                self.app.agent_chat.open = true;
            }
            "command-search" => solidcraft_ui_egui::shortcut_box::open(&mut self.app, None),
            "design-properties" => solidcraft_ui_egui::design_properties::open(&mut self.app),
            "library-empty" => self.app.start("view.parts_library"),
            "review-list" | "review-note" => {
                let review = fixture_root(self.phone, self.dark).join("Open team file/Fixture assembly.solidcraft");
                if let Some(parent) = review.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::remove_file(review.with_file_name("Fixture assembly.solidcraft.markups.json"));
                let _ = self.app.run("file.save", serde_json::json!({"path":review}));
                let _ = self.app.run("markup.add", serde_json::json!({"at":[20,15,20],"text":"Check the mounting clearance.","by":"bob"}));
                let _ = self.app.run("markup.reply", serde_json::json!({"markup":1,"text":"I will check the spacer before saving.","by":"alice"}));
                self.app.preferences.library_open = false;
                self.app.start("view.review");
            }
            "messages" => {
                self.app.set_status("Example save started.", false);
                self.app.set_status("Example save failed. Your changes are still open.", true);
                self.app.messages.open = true;
            }
            "tab-tooltip" => {
                let _ = self.app.run("file.save", serde_json::json!({"path":fixture_root(self.phone,self.dark).join("Example bracket.solidcraft")}));
            }
            "toast-error" => self.app.set_status("Example save failed. Your changes are still open.", true),
            "workspace-render" => {
                let _ = solidcraft_ui_egui::workspace::enter(&mut self.app, "render");
            }
            "workspace-sketch" => {
                let _ = self.app.run("sketch.create", serde_json::json!({"plane":"XY"}));
            }
            "workspace-drawing" => {
                let _ = self.app.run("drawing.create", serde_json::json!({}));
                let _ = solidcraft_ui_egui::workspace::enter(&mut self.app, "drawing");
            }
            _ => {
                if let Some(p) = name.strip_prefix("preferences-").and_then(|s| s.parse::<usize>().ok()) {
                    solidcraft_ui_egui::prefs::open_at(&mut self.app, p);
                }
                if let Some(command) = name.strip_prefix("dialog-") {
                    self.app.start(command);
                }
                if let Some(tab) = name.strip_prefix("ribbon-") {
                    self.app.ui.tab = tab.to_string();
                }
            }
        }
        self.app.status = None;
    }
}
impl eframe::App for Capture {
    fn persist_egui_memory(&self) -> bool {
        false
    }
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        if self.index >= self.scenes.len() {
            return;
        }
        if self.frames == 0 {
            raw.events.extend([
                egui::Event::PointerButton {
                    pos: egui::Pos2::ZERO,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
                egui::Event::PointerGone,
            ]);
        }
        if self.kit {
            return;
        }
        let name = &self.scenes[self.index];
        if name == "library-drag" || name == "library-dropped" {
            if let Some(source) = solidcraft_ui_egui::scenario::handle_at("library:Bracket") {
                let dest =
                    if self.phone { egui::pos2(350., 580.) } else { self.app.viewport.rect.map(|r| r.center()).unwrap_or(egui::pos2(700., 500.)) };
                match self.frames {
                    8 => raw.events.extend([
                        egui::Event::PointerMoved(source),
                        egui::Event::PointerButton {
                            pos: source,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        },
                    ]),
                    9 => raw.events.push(egui::Event::PointerMoved(source + egui::vec2(12., 0.))),
                    10 => raw.events.push(egui::Event::PointerMoved(dest)),
                    11 if name == "library-dropped" => raw.events.push(egui::Event::PointerButton {
                        pos: dest,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    }),
                    _ => {}
                }
                if self.frames == 15 {
                    eprintln!("DRAG {} LINKS {:?}", name, self.app.session.execute("component.links", &serde_json::json!({})));
                }
            }
        }
        if matches!(name.as_str(), "library-header-menu" | "library-collapsed") {
            use ui_kit::panel_runtime::{HostControlTarget, HostPointerTarget};
            let instance = solidcraft_engine::panels::InstanceId("parts-library".into());
            let target = match name.as_str() {
                "library-header-menu" => HostControlTarget::Pointer(HostPointerTarget::Header { instance }),
                "library-collapsed" => HostControlTarget::Pointer(HostPointerTarget::Collapse { instance }),
                _ => HostControlTarget::Pointer(HostPointerTarget::Header { instance }),
            };
            if let Some(control) = self.app.universal_panel_frame().and_then(|f| f.controls.iter().find(|c| c.target == target)) {
                let b = control.bounds;
                let pos = egui::pos2(b.origin.x + b.size.width * 0.5, b.origin.y + b.size.height * 0.5);
                if self.frames == 8 || self.frames == 9 {
                    raw.events.extend([
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: if name == "library-header-menu" { egui::PointerButton::Secondary } else { egui::PointerButton::Primary },
                            pressed: self.frames == 8,
                            modifiers: Default::default(),
                        },
                    ]);
                }
            }
        }
        if name == "library-sort" && self.frames == 8 {
            solidcraft_ui_egui::context_menu::open_for(
                &mut self.app,
                egui::pos2(160., 230.),
                solidcraft_ui_egui::context_menu::Target::PartsLibrarySort,
            );
        }
        if name == "library-context" && (self.frames == 8 || self.frames == 9) {
            if let Some(pos) = solidcraft_ui_egui::scenario::handle_at("library:Bracket") {
                raw.events.extend([
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed: self.frames == 8,
                        modifiers: Default::default(),
                    },
                ]);
            }
        }
        if name == "review-note" && (self.frames == 8 || self.frames == 9) {
            if let Some(pos) =
                solidcraft_ui_egui::scenario::handle_at("review:row:1").or_else(|| solidcraft_ui_egui::scenario::handle_at("review:pin:1"))
            {
                raw.events.extend([
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: self.frames == 8,
                        modifiers: Default::default(),
                    },
                ]);
            }
        }
        if name == "tab-tooltip" {
            if let Some(pos) = solidcraft_ui_egui::scenario::handle_at("tab:design:0") {
                raw.events.push(egui::Event::PointerMoved(pos));
            }
        }
        if name == "library-hover" {
            if let Some(pos) = solidcraft_ui_egui::scenario::handle_at("library:Bracket") {
                raw.events.push(egui::Event::PointerMoved(pos));
            }
        }
        if matches!(name.as_str(), "home-samples" | "home-recent-bottom") && self.frames == 8 {
            raw.events.extend([
                egui::Event::PointerMoved(egui::pos2(if self.phone { 200. } else { 900. }, 500.)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    delta: egui::vec2(0., if name == "home-samples" { -2200. } else { -700. }),
                    modifiers: Default::default(),
                },
            ]);
        }
        let target = match (name.as_str(), self.phone, self.frames) {
            ("file-menu", _, 8 | 9) => Some(("appbar:file", self.frames == 8)),
            ("home-navigation", true, 4 | 5) => Some(("home:navigation", self.frames == 4)),
            ("home-recover" | "home-export", true, 4 | 5) => Some(("home:navigation", self.frames == 4)),
            ("home-recover", _, 8 | 9) => Some(("home:recover", self.frames == 8)),
            ("home-export", _, 8 | 9) => Some(("home:export", self.frames == 8)),
            _ => None,
        };
        if let Some((target, pressed)) = target {
            if let Some(rect) = solidcraft_ui_egui::scenario::rect_of(target)
                .or_else(|| (target == "home:navigation").then(|| solidcraft_ui_egui::scenario::rect_of("dialog:widget:")).flatten())
            {
                let pos = rect.center();
                raw.events.extend([
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
                ]);
            } else {
                eprintln!("Missing target {target}");
            }
        }
        if !matches!(name.as_str(), "library-drag" | "library-dropped" | "file-menu" | "review-note") {
            raw.events.push(egui::Event::PointerGone);
        }
        self.app.raw_input_hook(raw);
    }
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.done.swap(false, Ordering::SeqCst) {
            self.index += 1;
            self.frames = 0;
            self.waiting = false;
            if self.index >= self.scenes.len() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            ctx.memory_mut(|m| *m = Default::default());
            ctx.data_mut(|data| data.clear());
            if !self.kit {
                self.app = SolveApp::new(
                    solidcraft_engine::Session::default(),
                    Services { pick_folder: Some(Box::new(|_| Box::pin(async { None }))), ..Default::default() },
                );
                if let Some(rs) = &frame.wgpu_render_state {
                    self.app.set_wgpu(rs, 24, 8, 1);
                }
                if !self.kit {
                    let _ = self.app.run("solid.box", serde_json::json!({"length":40,"width":30,"height":20}));
                    self.app.session.mark_saved();
                    let _ = self.app.run("view.fit", serde_json::json!({}));
                }
                self.configure();
            }
        }
        if self.index >= self.scenes.len() {
            return;
        }
        if self.kit {
            self.app.apply_preferences(ctx);
            solidcraft_theme::set_dark(self.dark);
            solidcraft_theme::apply(ctx);
        } else {
            self.app.logic(ctx);
        }
        self.frames += 1;
        let active = matches!(
            self.scenes[self.index].as_str(),
            "file-menu"
                | "home-samples"
                | "home-recent-bottom"
                | "home-navigation"
                | "home-recover"
                | "home-export"
                | "library-header-menu"
                | "library-collapsed"
                | "library-sort"
                | "library-context"
                | "library-drag"
                | "library-dropped"
                | "review-note"
        );
        if self.frames
            >= (if self.kit {
                3
            } else if active {
                45
            } else {
                45
            })
            && !self.waiting
        {
            self.waiting = true;
            let name = &self.scenes[self.index];
            let path =
                self.out.join(format!("{}-{}-{}.png", if self.phone { "phone" } else { "desktop" }, if self.dark { "dark" } else { "light" }, name));
            let done = self.done.clone();
            ctx.request_screenshot(move |shot| {
                let pixels: Vec<u8> = shot.pixels.iter().flat_map(|p| p.to_array()).collect();
                if let Err(e) = image::save_buffer(&path, &pixels, shot.width() as u32, shot.height() as u32, image::ColorType::Rgba8) {
                    eprintln!("CAPTURE FAILED {}: {e}", path.display());
                } else {
                    eprintln!("CAPTURE {}", path.display());
                }
                done.store(true, Ordering::SeqCst);
            });
        }
        ctx.request_repaint();
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if self.index >= self.scenes.len() {
            return;
        }
        if self.kit {
            solidcraft_theme::set_dark(self.dark);
            ui_kit::scope(ui, |ui| {
                ui.painter().rect_filled(ui.max_rect(), 0., solidcraft_theme::Tokens::get().dialog_body);
                if let Some(element) = ui_kit::gallery::ELEMENTS.get(self.index) {
                    ui.heading(format!("{}", element.name));
                    ui.add_space(12.);
                    ui_kit::gallery::example(ui, element);
                }
            });
        } else {
            self.app.ui(ui);
            solidcraft_ui_egui::teams_mockup_fixture::overlays(ui.ctx(), &self.app);
        }
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    solidcraft_ui_egui::i18n::install();
    let args: Vec<_> = std::env::args().collect();
    let kit = args.iter().any(|s| s == "kit");
    let phone = args.iter().any(|s| s == "phone");
    let dark = args.iter().any(|s| s == "dark");
    let out = PathBuf::from(args.get(1).ok_or("output directory required")?);
    std::fs::create_dir_all(&out)?;
    for root_name in ["Example parts", "Example Team"] {
        let root = fixture_root(phone, dark).join(root_name);
        let folders = if root_name == "Example parts" {
            vec!["Fasteners"]
        } else {
            vec!["Fixture Project/Parts/Fasteners", "Recent", "Shared with me", "Fixture Project/Parts"]
        };
        for dir in folders {
            std::fs::create_dir_all(root.join(dir))?;
        }
        for dir in ["", "Fixture Project/Parts", "Recent"] {
            if (root_name == "Example Team" && dir.is_empty()) || (root_name == "Example parts" && !dir.is_empty()) {
                continue;
            }
            for (name, length) in [("Bracket", 40.), ("Spacer", 20.)] {
                if root.join(dir).join(format!("{name}.solidcraft")).exists() {
                    continue;
                }
                let mut session = solidcraft_engine::Session::default();
                session.execute("solid.box", &serde_json::json!({"length":length,"width":12,"height":8})).map_err(|e| e.to_string())?;
                session
                    .execute("file.save", &serde_json::json!({"path":root.join(dir).join(format!("{name}.solidcraft"))}))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    let mut scenes: Vec<String> = vec![std::env::var("SOLIDCRAFT_TEAMS_MOCKUP").unwrap_or_else(|_| "local".into())];
    if let Some(filter) = args.iter().find_map(|s| s.strip_prefix("only=")) {
        scenes.retain(|s| s == filter);
    }
    if scenes.is_empty() {
        return Err("no scenes".into());
    }
    eframe::run_native(
        "SolidCraft Teams design review",
        eframe::NativeOptions {
            persist_window: false,
            depth_buffer: 24,
            stencil_buffer: 8,
            viewport: egui::ViewportBuilder::default().with_inner_size(if phone { [390., 844.] } else { [1280., 720.] }).with_resizable(false),
            ..Default::default()
        },
        Box::new(move |cc| {
            solidcraft_ui_egui::fonts::setup_bundled_fonts(&cc.egui_ctx);
            let mut app = SolveApp::new(
                solidcraft_engine::Session::default(),
                Services { pick_folder: Some(Box::new(|_| Box::pin(async { None }))), ..Default::default() },
            );
            if let Some(rs) = &cc.wgpu_render_state {
                app.set_wgpu(rs, 24, 8, 1);
            }
            if !kit {
                let _ = app.run("solid.box", serde_json::json!({"length":40,"width":30,"height":20}));
                app.session.mark_saved();
                let _ = app.run("view.fit", serde_json::json!({}));
            }
            let mut capture =
                Capture { app, scenes, index: 0, frames: 0, done: Arc::new(AtomicBool::new(false)), waiting: false, out, phone, dark, kit };
            capture.configure();
            Ok(Box::new(capture))
        }),
    )
    .map_err(Into::into)
}
