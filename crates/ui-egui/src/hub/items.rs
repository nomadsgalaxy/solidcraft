//! The Hub panel's list: its folders and designs in each of the four views, on their way to their
//! places when the view, the folder or the search changes.

use std::collections::HashMap;

use egui::{Align2, Color32, FontId, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use solidcraft_theme::Tokens;

use super::mock::{self, Kind, Node, Saved, Sync};
use super::{Act, HubState, UPLOAD_S, View, animated, name_error, name_field, turning_arrows};
use crate::SolveApp;
use crate::ui_kit::{self, BackingTooltipExt as _, Item, Menu, PartCard, PartCardSize, PartFace, PreviewArt};

/// A large row's picture.
const THUMB: f32 = 78.0;
/// The room the list keeps clear on the right for its scroll bar.
pub(super) const SCROLL_BAR: f32 = 10.0;

/// Seconds: an item's move to its place, the delay between one item and the next (up to
/// [`STAGGERED`] of them), and how long a new item stays lit.
const MOVE_S: f32 = 0.26;
const STAGGER_S: f32 = 0.016;
const STAGGERED: usize = 14;
const FLASH_S: f32 = 1.4;

/// What an item needs to be drawn, whichever view draws it.
struct Face {
    art: Option<PreviewArt>,
    selected: bool,
    /// How far an upload has come, 0 to 1.
    upload: Option<f32>,
    /// Waiting for the running synchronisation, or being opened.
    busy: bool,
    renaming: bool,
    /// Where a search found it, else what a folder holds, or who saved a design and when.
    detail: String,
}

pub(super) fn show(app: &mut SolveApp, hub: &mut HubState, ui: &mut Ui, now: f64) -> Option<Act> {
    let ctx = ui.ctx().clone();
    let t = Tokens::get();
    if hub.motion.as_ref().is_some_and(|m| (now - m.start) as f32 > MOVE_S + STAGGER_S * STAGGERED as f32) || !animated(&ctx) {
        hub.motion = None;
    }
    if hub.flash.is_some_and(|(_, at)| (now - at) as f32 > FLASH_S) {
        hub.flash = None;
    }
    let width = (ui.available_width() - SCROLL_BAR).max(1.0);
    let (places, height) = hub.layout(width);
    if places.is_empty() {
        nothing_here(hub, ui);
        hub.places.clear();
        return None;
    }
    let view = hub.shown_view();
    let mut act = None;
    // Each folder keeps its own scroll position; the tree has one for the whole hub.
    let salt = ("sc_hub_list", hub.active, hub.folder.filter(|_| view != View::Tree));
    egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]).show(ui, |ui| {
        let (list, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let mut drawn = HashMap::with_capacity(places.len());
        for (i, place) in places.iter().enumerate() {
            let (rect, opacity) = match &hub.motion {
                None => (place.rect, 1.0),
                Some(motion) => {
                    let late = i.min(STAGGERED) as f32 * STAGGER_S;
                    let p = solidcraft_theme::panel_motion_ease(((now - motion.start) as f32 - late) / MOVE_S);
                    match motion.from.get(&place.id) {
                        Some(from) => (from.lerp_towards(&place.rect, p), 1.0),
                        None => (place.rect.translate(vec2(motion.shift * (1.0 - p), 0.0)), p),
                    }
                }
            };
            drawn.insert(place.id, rect);
            let rect = rect.translate(list.min.to_vec2());
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let Some(node) = hub.hub().and_then(|h| h.node(place.id)).cloned() else { continue };
            let face = face(app, hub, &ctx, &node, now);
            let mut cell = ui.new_child(UiBuilder::new().id_salt(("sc_hub_item", hub.active, node.id)).max_rect(rect));
            cell.multiply_opacity(opacity);
            let asked = match view {
                View::Large => large_row(hub, &mut cell, rect, &node, &face, now),
                View::Compact => compact_row(hub, &mut cell, rect, &node, &face, now),
                View::Grid => card(hub, &mut cell, rect, &node, &face, now),
                View::Tree => tree_row(hub, &mut cell, rect, &node, &face, place.depth, now),
            };
            act = act.take().or(asked);
            if let Some((_, at)) = hub.flash.filter(|(id, _)| *id == node.id) {
                let left = 1.0 - solidcraft_theme::panel_motion_ease((now - at) as f32 / FLASH_S);
                let ink = t.accent.gamma_multiply(left);
                cell.painter().rect(rect, t.radius_md, ink.gamma_multiply(0.22), Stroke::new(1.5, ink), StrokeKind::Inside);
            }
            crate::scenario::publish_target(&format!("hub:item:{}", node.name), rect.intersect(ui.clip_rect()));
        }
        hub.places = drawn;
    });
    act
}

fn face(app: &mut SolveApp, hub: &HubState, ctx: &egui::Context, node: &Node, now: f64) -> Face {
    let art = match node.kind {
        Kind::Design { sample: Some(i) } => crate::home::sample_art(app, ctx, i),
        Kind::Design { sample: None } => hub.pictures.get(&(hub.active, node.id)).map(ui_kit::PreviewTextures::art),
        Kind::Folder => None,
    };
    let detail = match hub.hub() {
        Some(active) if hub.query().is_some() => {
            let names: Vec<&str> = active.path(node.parent).into_iter().filter_map(|id| active.node(id)).map(|n| n.name.as_str()).collect();
            if names.is_empty() { active.name.to_string() } else { names.join(" › ") }
        }
        Some(active) if node.is_folder() => match active.designs_in(node.id) {
            1 => tr!("hub.designs_one").to_string(),
            n => tr!("hub.designs", n = &n.to_string()),
        },
        _ => {
            let author = if node.author == mock::ME { tr!("hub.you") } else { node.author };
            format!("v{} · {author} · {}", node.version, saved(node.saved))
        }
    };
    Face {
        art,
        selected: hub.selected == Some(node.id),
        upload: hub.uploads.iter().find(|(id, _)| *id == node.id).map(|(_, at)| ((now - at) / UPLOAD_S).clamp(0.0, 1.0) as f32),
        busy: hub.sync.as_ref().is_some_and(|run| run.queue.contains(&node.id)) || hub.opening.as_ref().is_some_and(|o| o.node == node.id),
        renaming: hub.edit.as_ref().is_some_and(|e| e.node == Some(node.id)),
        detail,
    }
}

fn saved(saved: Saved) -> String {
    match saved {
        Saved::Now => tr!("hub.just_now").to_string(),
        Saved::On(day, month) => {
            let month = solidcraft_ui_text::tr_by_id(&format!("home.month_{month:02}")).to_string();
            tr!("home.short_date", day = &day.to_string(), month = &month)
        }
    }
}

/// An item's menu: Open and Rename.
fn menu_items() -> [Item; 2] {
    let item = |id: &str, label: &str| Item::action(id, label, "").alias(id);
    [item("hub:menu_open", tr!("hub.open")), item("hub:menu_rename", tr!("hub.rename"))]
}

fn picked(node: &Node, item: Option<Item>) -> Option<Act> {
    match item?.id.as_str() {
        "hub:menu_open" if node.is_folder() => Some(Act::Show(Some(node.id))),
        "hub:menu_open" => Some(Act::Open(node.id)),
        "hub:menu_rename" => Some(Act::Rename(node.id)),
        _ => None,
    }
}

/// What a click on an item asks for: a folder shows what it holds, a design is selected and a
/// double click opens it, as in the parts library. The right button has the item's menu.
fn clicks(response: &Response, node: &Node) -> Option<Act> {
    if let Some(act) = picked(node, Menu::context_items(response, &menu_items())) {
        return Some(act);
    }
    if node.is_folder() {
        return response.clicked().then_some(Act::Show(Some(node.id)));
    }
    if response.double_clicked() {
        return Some(Act::Open(node.id));
    }
    response.clicked().then_some(Act::Select(node.id))
}

/// A row's response and its ground: lit under the pointer, in the accent when selected.
fn ground(ui: &Ui, hub: &HubState, rect: Rect, node: &Node, selected: bool, rest: Color32) -> Response {
    let t = Tokens::get();
    let response = ui.interact(rect, Id::unique(("sc_hub_row", hub.active, node.id)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, node.name.as_str()));
    if selected {
        ui.painter().rect(rect, t.radius_md, t.accent_soft, t.control_border_stroke(t.accent), StrokeKind::Inside);
    } else {
        let lit = ui.ctx().animate_bool_with_time(response.id.with("lit"), response.hovered() || response.has_focus(), 0.12);
        ui.painter().rect_filled(rect, t.radius_md, rest.lerp_to_gamma(t.hover, lit));
    }
    response
}

/// How a design stands with the hub: a tick, an arrow up (to send) or down (to receive), or turning
/// arrows while it is on its way. `backed` sets it on a disc, over a picture.
fn sync_mark(ui: &Ui, centre: Pos2, node: &Node, face: &Face, backed: bool, now: f64) {
    if node.is_folder() {
        return;
    }
    let t = Tokens::get();
    let p = ui.painter();
    if backed {
        p.circle_filled(centre, 8.0, t.panel);
    }
    if face.busy || face.upload.is_some() {
        turning_arrows(ui, centre, 4.5, Some(now), Stroke::new(1.3, t.accent));
        return;
    }
    let (ink, label) = match node.sync {
        Sync::Synced => (t.form_success, tr!("hub.synced")),
        Sync::ToSend => (t.accent, tr!("hub.to_send")),
        Sync::ToReceive => (t.warning, tr!("hub.to_receive")),
    };
    p.circle_filled(centre, 7.0, ink.gamma_multiply(0.18));
    let stroke = Stroke::new(1.4, ink);
    let at = |x: f32, y: f32| centre + vec2(x, y);
    if node.sync == Sync::Synced {
        p.add(egui::Shape::line(vec![at(-3.0, 0.2), at(-0.8, 2.4), at(3.2, -2.2)], stroke));
    } else {
        let up = if node.sync == Sync::ToSend { 1.0 } else { -1.0 };
        p.line_segment([at(0.0, 3.4 * up), at(0.0, -3.2 * up)], stroke);
        p.add(egui::Shape::line(vec![at(-2.6, -0.6 * up), at(0.0, -3.3 * up), at(2.6, -0.6 * up)], stroke));
    }
    let mark = ui.interact(Rect::from_center_size(centre, Vec2::splat(16.0)), Id::unique(("sc_hub_mark", node.id)), Sense::hover());
    mark.backing_on_hover_text(label);
}

/// An upload's progress along the bottom of `rect`.
fn progress(ui: &Ui, rect: Rect, fraction: Option<f32>) {
    let Some(fraction) = fraction else { return };
    let t = Tokens::get();
    let bar = rect.with_min_y(rect.bottom() - 3.0);
    ui.painter().rect_filled(bar, 1, t.dialog_rule);
    ui.painter().rect_filled(bar.with_max_x(bar.left() + bar.width() * fraction), 1, t.accent);
}

/// The item's name in `rect`, or the field that changes it.
fn name(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, font: FontId, now: f64) {
    let t = Tokens::get();
    if !face.renaming {
        ui_kit::paint_text(ui, rect, &node.name, font, t.form_ink, false);
        return;
    }
    let field = Rect::from_center_size(rect.center(), vec2(rect.width(), t.control_height));
    if let Some(error) = hub.edit.as_ref().and_then(|e| e.error) {
        let at = field.left_bottom() + vec2(0.0, t.space_2);
        ui.painter().text(at, Align2::LEFT_TOP, name_error(error), FontId::proportional(t.font_small), t.form_error);
    }
    name_field(hub, ui, field, "", now);
}

fn large_row(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let response = ground(ui, hub, rect, node, face.selected, t.card_fill);
    let thumb = rect.with_max_x(rect.left() + THUMB).shrink(t.space_4);
    if node.is_folder() {
        ui.painter().rect_filled(thumb, t.radius_md, t.accent.gamma_multiply(0.10));
        let lift = ui.ctx().animate_bool_with_time(response.id.with("lift"), response.hovered(), 0.15);
        let icon = Rect::from_center_size(thumb.center() - vec2(0.0, lift * 2.0), Vec2::splat(28.0 + lift * 3.0));
        crate::icons::paint_ink(ui.painter(), icon, "folder", t.accent);
    } else {
        ui_kit::file_preview(ui, response.id.with("preview"), thumb, face.art, response.hovered(), 1.0);
        if face.art.is_none() {
            crate::icons::paint_icon(ui.painter(), Rect::from_center_size(thumb.center(), Vec2::splat(24.0)), "box", 1.0);
        }
    }
    progress(ui, thumb, face.upload);
    if !face.selected {
        ui.painter().rect_stroke(rect, t.radius_md, t.control_border_stroke(t.border), StrokeKind::Inside);
    }
    let more = Rect::from_center_size(pos2(rect.right() - t.space_16, rect.center().y), Vec2::splat(t.form_close_size));
    let mark = pos2(more.left() - t.space_10, rect.center().y);
    let right = if node.is_folder() { more.left() } else { mark.x - t.space_12 };
    let left = thumb.right() + t.space_10;
    let middle = rect.center().y;
    let act = clicks(&response, node);
    let line = Rect::from_min_max(pos2(left, middle - 20.0), pos2(right, middle));
    name(hub, ui, line, node, face, ui_kit::type_face::semibold(t.font_button), now);
    if !face.renaming {
        let detail = Rect::from_min_max(pos2(left, middle + 1.0), pos2(right, middle + 19.0));
        ui_kit::paint_text(ui, detail, &face.detail, FontId::proportional(t.font_small), t.text_dim, false);
    }
    sync_mark(ui, mark, node, face, false, now);
    let button = ui_kit::quiet_icon_button_at(ui, more, "chevron", tr!("hub.more"));
    crate::scenario::publish_target(&format!("hub:more:{}", node.name), more);
    act.or_else(|| picked(node, Menu::button_items(&button, &menu_items())))
}

fn compact_row(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let response = ground(ui, hub, rect, node, face.selected, t.panel);
    let act = clicks(&response, node);
    let icon = Rect::from_center_size(pos2(rect.left() + t.space_14, rect.center().y), Vec2::splat(t.space_16));
    if node.is_folder() {
        crate::icons::paint_ink(ui.painter(), icon, "folder", t.accent);
    } else {
        crate::icons::paint_icon(ui.painter(), icon, "body", 1.0);
    }
    let detail = if node.is_folder() || hub.query().is_some() { face.detail.clone() } else { saved(node.saved) };
    let font = FontId::proportional(t.font_small);
    let wide = ui.painter().layout_no_wrap(detail.clone(), font.clone(), t.text_dim).size().x.ceil() + 1.0;
    let mark = pos2(rect.right() - t.space_12, rect.center().y);
    let end = mark.x - t.space_14;
    let start = end - wide.min(rect.width() * 0.45);
    ui_kit::paint_text(ui, Rect::from_min_max(pos2(start, rect.top()), pos2(end, rect.bottom())), &detail, font, t.text_dim, false);
    let line = Rect::from_min_max(pos2(icon.right() + t.space_8, rect.top()), pos2(start - t.space_8, rect.bottom()));
    name(hub, ui, line, node, face, FontId::proportional(t.font_label), now);
    sync_mark(ui, mark, node, face, false, now);
    progress(ui, rect, face.upload);
    act
}

fn card(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let size = PartCardSize::Medium;
    let accent = crate::workspace::tab_accent(&t, "MODEL");
    let part = if node.is_folder() { PartFace::Folder { count: &face.detail } } else { PartFace::Part { picture: face.art, badge: None } };
    let shown = if face.renaming { "" } else { node.name.as_str() };
    let response =
        ui_kit::part_card(ui, PartCard { name: shown, face: part, size, width: rect.width(), selected: face.selected, dragging: false, accent });
    let act = clicks(&response, node);
    let picture = rect.with_max_y(rect.top() + size.picture());
    if face.renaming {
        name(hub, ui, rect.with_min_y(picture.bottom()), node, face, FontId::proportional(t.font_label), now);
    }
    sync_mark(ui, picture.right_top() + vec2(-t.space_12, t.space_12), node, face, true, now);
    progress(ui, picture.shrink(1.0), face.upload);
    act
}

fn tree_row(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, depth: usize, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let folder = node.is_folder();
    let mark = pos2(rect.right() - t.space_10, rect.center().y);
    let end = mark.x - t.space_10;
    let handle = format!("hub:{}", node.name);
    let secondary = if folder { face.detail.clone() } else { saved(node.saved) };
    let row = ui_kit::Row {
        depth,
        fold: folder.then(|| hub.unfolded.contains(&node.id)),
        icon: if folder { "folder" } else { "body" },
        icon_ink: folder.then_some(t.accent),
        label: if face.renaming { "" } else { &node.name },
        handle: Some(&handle),
        name: true,
        // The folder shown is where Upload and New folder put things.
        selected: face.selected || (folder && hub.selected.is_none() && hub.folder == Some(node.id)),
        secondary: &secondary,
        ..Default::default()
    };
    // The sync marks have a column of their own at the right.
    let mut line = ui.new_child(UiBuilder::new().id_salt("row").max_rect(rect.with_max_x(end)));
    let out = ui_kit::tree_row(&mut line, Id::unique(("sc_hub_tree", hub.active, node.id)), &row);
    let mut act = out.resp.as_ref().and_then(|response| clicks(response, node));
    if folder && (out.fold || out.clicked) {
        hub.show_folder(Some(node.id), now);
        act = Some(Act::Fold(node.id));
    }
    if face.renaming {
        let left = out.label_left.unwrap_or(rect.left() + t.space_24 * 2.0);
        name(hub, ui, Rect::from_min_max(pos2(left, rect.top()), pos2(end, rect.bottom())), node, face, FontId::proportional(t.font_label), now);
    }
    sync_mark(ui, mark, node, face, false, now);
    progress(ui, rect, face.upload);
    act
}

/// An empty folder, or a search that found nothing.
fn nothing_here(hub: &HubState, ui: &Ui) {
    let t = Tokens::get();
    let at = ui.max_rect().center_top() + vec2(0.0, 72.0);
    let (icon, text) = if hub.query().is_some() { ("zoom", tr!("hub.no_match")) } else { ("folder", tr!("hub.empty")) };
    crate::icons::paint_ink(ui.painter(), Rect::from_center_size(at, Vec2::splat(40.0)), icon, t.text_dim.gamma_multiply(0.5));
    ui.painter().text(at + vec2(0.0, 34.0), Align2::CENTER_TOP, text, FontId::proportional(t.font_label), t.text_dim);
}
