//! Two versions of a design compared in 3D (docs/design/hub-sources.md, "Comparing versions in
//! 3D"): the server works out which surfaces were added, removed or changed
//! (`solidcraft_engine::version_compare`), and this shows them in a read-only tab, the two
//! versions side by side under one camera or laid over each other, with a legend that says in
//! words what each colour means and one row per changed body.

use egui::{Align2, Color32, Sense, Vec2, vec2};
use solidcraft_engine::doc::{Document, FeatureKind, MeshData};
use solidcraft_engine::version_compare::{Change, Side, VersionCompare};
use solidcraft_theme::Tokens;

use crate::SolveApp;
use crate::ui_kit::{self, Container, Surface};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Layout {
    /// A on the left, B on the right: one camera, so they turn together.
    #[default]
    SideBySide,
    /// B where it is, with A's removed and changed surfaces in the same place.
    Overlay,
}

/// The comparison open in a tab.
pub(crate) struct CompareView {
    /// The tab's session, so the legend shows only there.
    pub uid: u64,
    pub title: String,
    pub result: VersionCompare,
    pub layout: Layout,
    /// The bounds last framed: the bodies are meshed over a few frames after the tab opens, and
    /// each that comes in widens them. Unchanged bounds leave the camera to the person.
    pub framed: Option<solidcraft_engine::geom::Aabb3>,
    /// When it was opened or switched (`SolveApp::now`): the view is framed again for a second
    /// after, while the new tab's layout settles.
    pub since: f64,
    /// The theme's colours the meshes were painted with: a theme switch paints them again.
    pub colours: [Color32; 3],
    /// Where the legend was drawn last frame: messages keep out from under it.
    pub legend: Option<egui::Rect>,
}

/// The legend over the comparison in the tab shown, for what must keep out from under it.
pub(crate) fn legend(app: &SolveApp) -> Option<egui::Rect> {
    app.hub.compare.as_ref().filter(|view| view.uid == app.session.uid).and_then(|view| view.legend)
}

/// A compare the server is working on, shown with how far it got and a way to stop it.
pub(crate) struct Progress {
    pub title: String,
    /// 0 to 1.
    pub fraction: f32,
    /// Seconds it has run, and the most the server allows.
    pub elapsed: u64,
    pub limit: u64,
}

/// The theme colours a comparison is painted with: removed, changed, added.
fn palette() -> [Color32; 3] {
    let [removed, changed, added, ..] = Tokens::get().library_highlights;
    [removed, changed, added]
}

/// The colour a piece is painted, or `None` for the design's own neutral grey.
fn colour(t: &Tokens, side: Side, change: Change, layout: Layout) -> Option<Color32> {
    let [removed, changed, added, ..] = t.library_highlights;
    match (change, layout, side) {
        (Change::Unchanged, ..) => None,
        (Change::Added, ..) => Some(added),
        (Change::Removed, ..) => Some(removed),
        (Change::Changed, Layout::SideBySide, _) => Some(changed),
        // Laid over each other: where it was, and where it is now.
        (Change::Changed, Layout::Overlay, Side::A) => Some(removed),
        (Change::Changed, Layout::Overlay, Side::B) => Some(added),
    }
}

/// The meshes to show for `layout`, coloured from the theme.
pub(crate) fn meshes(result: &VersionCompare, layout: Layout) -> Vec<MeshData> {
    let t = Tokens::get();
    // Side by side: B moves right by A's width and a gap, so they never touch.
    let mut a_box = (f64::INFINITY, f64::NEG_INFINITY);
    let mut b_min = f64::INFINITY;
    for piece in &result.pieces {
        for x in piece.mesh.positions.iter().step_by(3).copied().filter(|x| x.is_finite()) {
            match piece.side {
                Side::A => a_box = (a_box.0.min(x), a_box.1.max(x)),
                Side::B => b_min = b_min.min(x),
            }
        }
    }
    let width = if a_box.1 >= a_box.0 { a_box.1 - a_box.0 } else { 0.0 };
    let shift = match layout {
        Layout::SideBySide if a_box.1.is_finite() && b_min.is_finite() => a_box.1 - b_min + (width * 0.25).max(5.0),
        _ => 0.0,
    };
    result
        .pieces
        .iter()
        .filter(|piece| layout == Layout::SideBySide || piece.side == Side::B || piece.change != Change::Unchanged)
        .map(|piece| {
            let mut mesh = piece.mesh.clone();
            if piece.side == Side::B && shift != 0.0 {
                mesh.positions = mesh.positions.iter().enumerate().map(|(i, v)| if i % 3 == 0 { v + shift } else { *v }).collect();
            }
            mesh.color = colour(&t, piece.side, piece.change, layout).map(|c| [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0]);
            mesh
        })
        .collect()
}

/// A read-only document of `meshes`, called `title`.
fn session(meshes: Vec<MeshData>, title: &str) -> Result<solidcraft_engine::Session, String> {
    crate::read_only_meshes::validate(&meshes)?;
    let mut doc = Document { name: title.to_owned(), ..Default::default() };
    doc.add_feature(FeatureKind::MeshImport { file: String::new(), meshes }, None).map_err(|e| e.to_string())?;
    let mut session = solidcraft_engine::Session::new(doc);
    session.read_only = true;
    session.mark_saved();
    Ok(session)
}

/// Opens `result` in a new tab, side by side.
pub(crate) fn open(app: &mut SolveApp, title: String, result: VersionCompare) -> Result<(), String> {
    if result.pieces.is_empty() {
        return Err(tr!("hub.compare_empty").into());
    }
    let layout = Layout::SideBySide;
    if !crate::documents::adopt_in_new_tab(app, session(meshes(&result, layout), &title)?) {
        return Err(tr!("library.unavailable").into());
    }
    app.home.open = false;
    app.hub.compare =
        Some(CompareView { uid: app.session.uid, title, result, layout, framed: None, since: app.now, colours: palette(), legend: None });
    Ok(())
}

/// The comparison painted again in the same tab: in `layout`, and in the theme's colours now. A
/// new layout is framed again; a new theme keeps the camera where the person left it.
fn repaint(app: &mut SolveApp, layout: Layout) {
    let Some(view) = app.hub.compare.as_mut().filter(|view| view.uid == app.session.uid) else { return };
    match session(meshes(&view.result, layout), &view.title) {
        Ok(mut session) => {
            // The same tab: it keeps its place among the open designs.
            session.uid = app.session.uid;
            session.document_id = app.session.document_id.clone();
            app.session = session;
            if view.layout != layout {
                view.layout = layout;
                view.framed = None;
                view.since = app.now;
            }
            view.colours = palette();
        }
        Err(error) => app.set_status(error, true),
    }
}

/// A theme switch paints the comparison in its tab again, in the new theme's colours.
pub(crate) fn follow_theme(app: &mut SolveApp) {
    if let Some(view) = app.hub.compare.as_ref().filter(|view| view.uid == app.session.uid && view.colours != palette()) {
        let layout = view.layout;
        repaint(app, layout);
    }
}

/// While the server compares: the title, how far it got, and Cancel.
pub(crate) fn show_progress(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(progress) = &app.hub.comparing else { return };
    let t = Tokens::get();
    let (title, fraction) = (progress.title.clone(), progress.fraction);
    let status = tr!("hub.compare_progress", elapsed = &progress.elapsed.to_string(), limit = &progress.limit.to_string());
    let mut cancel = false;
    Container::new(ctx, Surface::Popup)
        .area(egui::Id::unique("sc_hub_compare_progress"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-t.space_16, -t.space_16 - t.control_height * 2.0))
        .show(ctx, |ui| {
            Container::show_backing(ui, Container::popup_frame(ui.style()), |ui| {
                ui.set_width(420.0);
                crate::scenario::publish_rect("hub:compare_progress", ui.max_rect());
                ui.label(egui::RichText::new(tr!("hub.comparing")).strong());
                cancel = ui_kit::progress_action(ui, "hub:compare_progress", &title, &status, fraction, tr!("ui.cancel")).clicked();
            });
        });
    if cancel && let Some(hub) = app.hub.identity() {
        let _ = app.run("hub.action", serde_json::json!({"action": "cancel_compare", "hub": hub}));
    }
}

/// How long after opening the view is framed again: the first frames of a new tab frame it
/// against the last tab's layout.
const SETTLE_S: f64 = 1.0;

/// The legend over the comparison's tab: what each colour means, the layout, and what changed.
pub(crate) fn show(app: &mut SolveApp, ctx: &egui::Context) {
    show_progress(app, ctx);
    follow_theme(app);
    // Framed on its bodies as they are meshed: framing at open would frame an empty view.
    let bounds = crate::viewport::view_bounds(app);
    if !bounds.is_empty()
        && let Some(view) =
            app.hub.compare.as_mut().filter(|view| view.uid == app.session.uid && (view.framed != Some(bounds) || app.now - view.since < SETTLE_S))
    {
        view.framed = Some(bounds);
        // The new tab's camera may still be gliding from the last one; that would undo the fit.
        app.cancel_view_animation();
        app.fit_view();
    }
    let Some(view) = app.hub.compare.as_ref().filter(|view| view.uid == app.session.uid) else { return };
    let t = Tokens::get();
    let layout = view.layout;
    let mut picked = None;
    let [removed, changed, added, ..] = t.library_highlights;
    let keys: Vec<(Color32, &str)> = match layout {
        Layout::SideBySide => vec![(added, tr!("hub.compare_added")), (removed, tr!("hub.compare_removed")), (changed, tr!("hub.compare_changed"))],
        Layout::Overlay => vec![(added, tr!("hub.compare_now")), (removed, tr!("hub.compare_before"))],
    };
    let rows: Vec<(String, &str)> = view
        .result
        .bodies
        .iter()
        .filter(|body| body.change != Change::Unchanged)
        .take(12)
        .map(|body| {
            let what = match body.change {
                Change::Added => tr!("hub.compare_body_added"),
                Change::Removed => tr!("hub.compare_body_removed"),
                _ => tr!("hub.compare_body_changed"),
            };
            (body.body.clone(), what)
        })
        .collect();
    let limited = view.result.limited;
    let title = view.title.clone();
    let shown = Container::new(ctx, Surface::Popup)
        .area(egui::Id::unique("sc_hub_compare"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-t.space_16, -t.space_16 - t.control_height * 2.0))
        .show(ctx, |ui| {
            Container::show_backing(ui, Container::popup_frame(ui.style()), |ui| {
                ui.set_max_width(280.0);
                crate::scenario::publish_rect("hub:compare", ui.max_rect());
                ui.label(egui::RichText::new(&title).strong());
                ui.horizontal(|ui| {
                    for (this, handle, label) in [
                        (Layout::SideBySide, "hub:compare_side", tr!("hub.compare_side_by_side")),
                        (Layout::Overlay, "hub:compare_overlay", tr!("hub.compare_overlay")),
                    ] {
                        let r = ui_kit::button(ui, label, if layout == this { ui_kit::Button::SmallSelected } else { ui_kit::Button::Small });
                        crate::scenario::publish_target(handle, r.rect);
                        if r.clicked() {
                            picked = Some(this);
                        }
                    }
                });
                let marks = super::view_state::marks(&keys.iter().map(|key| key.0).collect::<Vec<_>>());
                for ((colour, text), mark) in keys.into_iter().zip(marks) {
                    ui.horizontal(|ui| {
                        let (swatch, _) = ui.allocate_exact_size(Vec2::splat(t.space_12), Sense::hover());
                        crate::scenario::publish_target(&format!("hub:compare_key:{text}"), swatch);
                        paint_swatch(ui.painter(), swatch, colour, mark);
                        ui.label(text);
                    });
                }
                ui.horizontal(|ui| {
                    let (swatch, _) = ui.allocate_exact_size(Vec2::splat(t.space_12), Sense::hover());
                    ui.painter().rect_stroke(swatch, t.radius_sm, egui::Stroke::new(1.0, t.text_dim), egui::StrokeKind::Inside);
                    ui.label(tr!("hub.compare_unchanged"));
                });
                ui.separator();
                if rows.is_empty() {
                    ui.label(tr!("hub.compare_no_change"));
                }
                for (body, what) in &rows {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(body).strong());
                        ui.label(*what);
                    });
                }
                if limited {
                    ui.label(egui::RichText::new(tr!("hub.compare_limited")).color(t.warning));
                }
            });
        });
    if let Some(view) = app.hub.compare.as_mut() {
        view.legend = Some(shown.response.rect);
    }
    if let Some(layout) = picked.filter(|picked| *picked != layout) {
        repaint(app, layout);
    }
}

/// A legend swatch: filled, or outlined in `colour` and then hatched, or crossed corner to corner,
/// when another key already has that colour. Kept sparse so each reads apart at swatch size.
fn paint_swatch(painter: &egui::Painter, rect: egui::Rect, colour: Color32, mark: super::view_state::Mark) {
    use super::view_state::Mark;
    let t = Tokens::get();
    if mark == Mark::Solid {
        painter.rect_filled(rect, t.radius_sm, colour);
        return;
    }
    let stroke = egui::Stroke::new(1.0, colour);
    painter.rect_stroke(rect, t.radius_sm, egui::Stroke::new(1.5, colour), egui::StrokeKind::Inside);
    if mark == Mark::CrossHatched {
        painter.line_segment([rect.left_top(), rect.right_bottom()], stroke);
        painter.line_segment([rect.left_bottom(), rect.right_top()], stroke);
        return;
    }
    let clip = painter.with_clip_rect(rect.shrink(1.0));
    let step = rect.width() / 3.0;
    for i in -3..=3 {
        let x = rect.center().x + i as f32 * step;
        clip.line_segment([egui::pos2(x - rect.height(), rect.bottom()), egui::pos2(x + rect.height(), rect.top())], stroke);
    }
}
