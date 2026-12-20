//! The Hub panel's list: its folders and designs in each of the four views, on their way to their
//! places when the view, the folder or the search changes.

use std::collections::HashMap;

use egui::{Align2, Color32, FontId, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2};
use solidcraft_theme::Tokens;

use super::provider::{Connection, Form, Kind, Node, Request, Sync};
use super::{Act, HubState, View, animated, details, name_error, name_field, turning_arrows};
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
    /// Why it can't be put in the open design; `None` when it can.
    no_insert: Option<String>,
}

pub(super) fn show(app: &mut SolveApp, hub: &mut HubState, ui: &mut Ui, now: f64) -> Option<Act> {
    hub.visible.clear();
    if let Some(connection) = hub.hub().map(|hub| hub.connection).filter(|connection| *connection != Connection::Connected) {
        hub.places.clear();
        hub.motion = None;
        hub.flash = None;
        let text = match connection {
            Connection::Expired => tr!("library.session_expired_status"),
            Connection::SignedOut => tr!("library.signed_out"),
            _ => tr!("library.disconnected_status"),
        };
        ui_kit::text(ui, text, ui_kit::Text::Inline);
        if matches!(connection, Connection::Expired | Connection::SignedOut)
            && ui_kit::button(ui, tr!("library.sign_in"), ui_kit::Button::Primary).clicked()
        {
            hub.ui_requests.push(Request::Connect);
        }
        return None;
    }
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
    hub.visible.clear();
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
            hub.visible.insert(node.id);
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

fn face(app: &mut SolveApp, hub: &HubState, _ctx: &egui::Context, node: &Node, _now: f64) -> Face {
    let detail = if let Some(open) = presence(node) {
        open
    } else if hub.query().is_some() {
        node.location.clone()
    } else if node.is_folder() {
        node.count.map(|n| if n == 1 { tr!("hub.files_one").to_owned() } else { tr!("hub.files", n = &n.to_string()) }).unwrap_or_default()
    } else {
        [node.owner.clone(), node.modified.map(saved)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    };
    let no_insert = if !matches!(node.kind, Kind::Design { .. }) {
        Some(tr!("hub.insert_designs_only").to_owned())
    } else if !node.abilities.insert {
        Some(tr!("hub.insert_unavailable").to_owned())
    } else if app.home.open || app.session.read_only {
        Some(tr!("hub.insert_needs_design").to_owned())
    } else {
        None
    };
    Face {
        art: hub.identity().and_then(|id| hub.pictures.get(&(id, node.key.clone())).copied()),
        selected: hub.selected == Some(node.id),
        upload: None,
        busy: false,
        renaming: hub.edit.as_ref().is_some_and(|edit| edit.node == Some(node.id)),
        detail,
        no_insert,
    }
}

/// What a file is, in words.
pub(super) fn kind_name(node: &Node) -> &'static str {
    match node.kind {
        Kind::Design { form: Form::Part, .. } => tr!("hub.kind_part"),
        Kind::Design { form: Form::Assembly, .. } => tr!("hub.kind_assembly"),
        Kind::Design { form: Form::Unified, .. } => tr!("hub.kind_unified"),
        Kind::Drawing => tr!("hub.kind_drawing"),
        Kind::Folder => tr!("hub.kind_folder"),
        Kind::File => tr!("hub.kind_file"),
        Kind::Design { form: Form::Unknown } => tr!("library.design_file"),
    }
}

pub(super) fn kind_icon(node: &Node) -> &'static str {
    match node.kind {
        Kind::Design { form: Form::Part, .. } => "body",
        Kind::Design { form: Form::Assembly, .. } => "component",
        Kind::Design { form: Form::Unified, .. } => "box",
        Kind::Drawing => "drawing_base_view",
        Kind::Folder => "folder",
        Kind::File => "new",
        Kind::Design { form: Form::Unknown } => "component",
    }
}

/// Who else has it open, in a line: the first by name and since when, how many more, and those
/// this account may not see only counted. `None` when nobody else has it open.
pub(super) fn opened_by(node: &Node) -> Option<String> {
    let hidden = node.hidden.opened_by;
    let Some(first) = node.opened_by.first() else {
        return match hidden {
            0 => None,
            1 => Some(tr!("hub.opened_by_hidden_one").to_owned()),
            n => Some(tr!("hub.opened_by_hidden", n = &n.to_string())),
        };
    };
    let more = node.opened_by.len() - 1 + hidden;
    Some(if more == 0 {
        tr!("hub.opened_by", name = &first.name, when = &first.since.map(saved).unwrap_or_default())
    } else {
        tr!("hub.opened_by_more", name = &first.name, n = &more.to_string())
    })
}

/// Who has it reserved, in a line: by name and since when, "you" for this account, or only that
/// someone has when this account may not see who. `None` when nobody has.
pub(super) fn reserved(node: &Node) -> Option<String> {
    super::view_state::reservation_line(node, super::view_state::now_ms())
}

/// A row's line about people: who has it reserved, then who else has it open.
pub(super) fn presence(node: &Node) -> Option<String> {
    let parts: Vec<String> = [reserved(node), opened_by(node)].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// When a design was last saved; nothing for a folder.
fn last_saved(node: &Node) -> String {
    node.modified.map(saved).unwrap_or_default()
}
pub(super) use super::view_state::saved;

/// The menu on an item's right button.
fn menu_items(node: &Node, face: &Face) -> Vec<Item> {
    let item = |id: &str, label: &str, icon: &str| Item::action(id, label, icon).alias(id);
    let denied = || Some(tr!("hub.permission_required").to_owned());
    let unsupported = || Some(tr!("hub.unsupported").to_owned());
    let open = item("hub:menu_open", tr!("hub.open"), "open").off_because((!node.abilities.open).then(denied).flatten());
    let rename = item("hub:menu_rename", tr!("hub.rename"), "rename").off_because((!node.abilities.rename).then(denied).flatten());
    let delete = item("hub:menu_delete", tr!("hub.delete"), "delete").off_because((!node.abilities.delete).then(denied).flatten());
    let mut items = vec![open];
    if node.is_folder() && node.abilities.link_git {
        items.push(Item::sep());
        if node.git.is_some() {
            items.push(item("hub:menu_git_unlink", tr!("hub.git_unlink"), "close"));
        } else {
            items.push(item("hub:menu_git_link", tr!("hub.git_link_menu"), "hub"));
        }
    }
    if !node.is_folder() {
        items.push(item("hub:menu_insert", tr!("hub.insert_into_assembly"), "import").off_because(face.no_insert.clone()));
        items.push(item("hub:menu_details", tr!("hub.details"), "document_browser"));
    }
    items.extend([
        Item::sep(),
        item("hub:menu_copy", tr!("hub.copy"), "copy").off_because(unsupported()),
        item("hub:menu_move", tr!("hub.move"), "move").off_because(unsupported()),
        rename,
        Item::sep(),
        delete,
    ]);
    items
}
fn picked(node: &Node, item: Option<Item>) -> Option<Act> {
    match item?.id.as_str() {
        "hub:menu_open" if node.is_folder() && node.abilities.open => Some(Act::Show(Some(node.id))),
        "hub:menu_open" if node.abilities.open => Some(Act::Open(node.id)),
        "hub:menu_insert" if node.abilities.insert && matches!(node.kind, Kind::Design { .. }) => Some(Act::Insert(node.id)),
        "hub:menu_details" => Some(Act::Details(node.id)),
        "hub:menu_git_link" if node.abilities.link_git => Some(Act::LinkGit(node.id)),
        "hub:menu_git_unlink" if node.abilities.link_git => Some(Act::UnlinkGit(node.id)),
        "hub:menu_rename" if node.abilities.rename => Some(Act::Rename(node.id)),
        "hub:menu_delete" if node.abilities.delete => Some(Act::Delete(node.id)),
        _ => None,
    }
}

/// What a click on an item asks for: a folder shows what it holds, a design is selected and a
/// double click opens it, as in the parts library. The right button has the item's menu, and a
/// design that can go into the open design can be dragged there.
fn clicks(response: &Response, node: &Node, face: &Face) -> Option<Act> {
    if let Some(act) = picked(node, Menu::context_items(response, &menu_items(node, face))) {
        return Some(act);
    }
    if face.no_insert.is_none() && response.drag_started_by(egui::PointerButton::Primary) {
        return Some(Act::Drag(node.id));
    }
    if node.is_folder() {
        return (response.clicked() && node.abilities.open).then_some(Act::Show(Some(node.id)));
    }
    if node.abilities.open && (response.double_clicked() || response.has_focus() && response.ctx.input(|i| i.key_pressed(egui::Key::Enter))) {
        return Some(Act::Open(node.id));
    }
    response.clicked().then_some(Act::Select(node.id))
}

/// The arrow at the end of a design's row: it opens the design's card, and points up while the card
/// is open.
fn arrow(hub: &mut HubState, ui: &Ui, item: Rect, rect: Rect, node: &Node, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let response = ui.interact(rect, Id::unique(("sc_hub_arrow", hub.active, node.id)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr!("hub.details")));
    crate::scenario::publish_target(&format!("hub:more:{}", node.name), rect);
    let turned = details::turned(hub, ui.ctx(), node);
    let lit = if response.hovered() || response.has_focus() { 1.0 } else { turned };
    ui.painter().rect_filled(rect, t.control_radius, t.hover.gamma_multiply(lit));
    let ink = t.text_dim.lerp_to_gamma(t.accent, turned);
    let drop = 2.2 * (1.0 - 2.0 * turned);
    let at = |x: f32, y: f32| rect.center() + vec2(x, y);
    ui.painter().add(egui::Shape::line(vec![at(-4.0, -drop), at(0.0, drop), at(4.0, -drop)], Stroke::new(1.6, ink)));
    // The click that closes the card is the arrow's: the card is not drawn to take it as well.
    let act = if response.clicked() { Some(Act::Details(node.id)) } else { details::show(hub, &response, item, Some(rect), node, now) };
    response.backing_on_hover_text(tr!("hub.details"));
    act
}

/// A row's response and its ground: lit under the pointer, in the accent when selected.
fn ground(ui: &Ui, hub: &HubState, rect: Rect, node: &Node, selected: bool, rest: Color32) -> Response {
    let t = Tokens::get();
    let response = ui.interact(rect, Id::unique(("sc_hub_row", hub.active, node.id)), Sense::click_and_drag());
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
    if git_mark(ui, centre, node, backed) {
        return;
    }
    if node.is_folder() || node.sync.is_none() {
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
    let Some(sync) = node.sync else { return };
    let (ink, label) = match sync {
        Sync::Synced => (t.form_success, tr!("hub.synced")),
        Sync::ToSend => (t.accent, tr!("hub.to_send")),
        Sync::ToReceive => (t.warning, tr!("hub.to_receive")),
    };
    p.circle_filled(centre, 7.0, ink.gamma_multiply(0.18));
    let stroke = Stroke::new(1.4, ink);
    let at = |x: f32, y: f32| centre + vec2(x, y);
    if sync == Sync::Synced {
        p.add(egui::Shape::line(vec![at(-3.0, 0.2), at(-0.8, 2.4), at(3.2, -2.2)], stroke));
    } else {
        let up = if sync == Sync::ToSend { 1.0 } else { -1.0 };
        p.line_segment([at(0.0, 3.4 * up), at(0.0, -3.2 * up)], stroke);
        p.add(egui::Shape::line(vec![at(-2.6, -0.6 * up), at(0.0, -3.3 * up), at(2.6, -0.6 * up)], stroke));
    }
    let mark = ui.interact(Rect::from_center_size(centre, Vec2::splat(16.0)), Id::unique(("sc_hub_mark", node.id)), Sense::hover());
    mark.backing_on_hover_text(label);
}

/// A project kept in Git, or a file in one that needs attention (a conflict, a lock in Git): the
/// Git mark, with what it means under the pointer. Whether it drew one.
fn git_mark(ui: &Ui, centre: Pos2, node: &Node, backed: bool) -> bool {
    let Some((tip, attention)) = super::view_state::git_mark(node) else { return false };
    let t = Tokens::get();
    let ink = if attention { t.warning } else { t.accent };
    if backed {
        ui.painter().circle_filled(centre, 8.0, t.panel);
    }
    super::git::paint_mark(ui.painter(), centre, 14.0, ink);
    let mark = ui.interact(Rect::from_center_size(centre, Vec2::splat(16.0)), Id::unique(("sc_hub_git_mark", node.id)), Sense::hover());
    crate::scenario::publish_target(&format!("hub:git_mark:{}", node.name), mark.rect);
    mark.backing_on_hover_text(tip);
    true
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
            crate::icons::paint_icon(ui.painter(), Rect::from_center_size(thumb.center(), Vec2::splat(40.0)), kind_icon(node), 1.0);
        }
    }
    progress(ui, thumb, face.upload);
    if !face.selected {
        ui.painter().rect_stroke(rect, t.radius_md, t.control_border_stroke(t.border), StrokeKind::Inside);
    }
    let more = Rect::from_center_size(pos2(rect.right() - t.space_16, rect.center().y), Vec2::splat(t.form_close_size));
    let mark = pos2(more.left() - t.space_10, rect.center().y);
    let right = if node.is_folder() && node.git.is_none() { rect.right() - t.space_12 } else { mark.x - t.space_12 };
    let left = thumb.right() + t.space_10;
    let middle = rect.center().y;
    let act = clicks(&response, node, face);
    let line = Rect::from_min_max(pos2(left, middle - 20.0), pos2(right, middle));
    name(hub, ui, line, node, face, ui_kit::type_face::semibold(t.font_button), now);
    if !face.renaming {
        let detail = Rect::from_min_max(pos2(left, middle + 1.0), pos2(right, middle + 19.0));
        ui_kit::paint_text(ui, detail, &face.detail, FontId::proportional(t.font_small), t.text_dim, false);
    }
    sync_mark(ui, mark, node, face, false, now);
    // A folder has only its right-click menu.
    let asked = if node.is_folder() { None } else { arrow(hub, ui, rect, more, node, now) };
    act.or(asked)
}

fn compact_row(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let response = ground(ui, hub, rect, node, face.selected, t.panel);
    let act = clicks(&response, node, face);
    let icon = Rect::from_center_size(pos2(rect.left() + t.space_14, rect.center().y), Vec2::splat(t.space_16));
    if node.is_folder() {
        crate::icons::paint_ink(ui.painter(), icon, "folder", t.accent);
    } else {
        crate::icons::paint_icon(ui.painter(), icon, kind_icon(node), 1.0);
    }
    let detail = if node.is_folder() || hub.query().is_some() { face.detail.clone() } else { presence(node).unwrap_or_else(|| last_saved(node)) };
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
    let asked = details::show(hub, &response, rect, None, node, now);
    act.or(asked)
}

fn card(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let size = PartCardSize::Medium;
    let accent = crate::workspace::tab_accent(&t, "MODEL");
    let part = if node.is_folder() { PartFace::Folder { count: &face.detail } } else { PartFace::Part { picture: face.art, badge: None } };
    let shown = if face.renaming { "" } else { node.name.as_str() };
    let response =
        ui_kit::part_card(ui, PartCard { name: shown, face: part, size, width: rect.width(), selected: face.selected, dragging: false, accent });
    let act = clicks(&response, node, face);
    let picture = rect.with_max_y(rect.top() + size.picture());
    if face.renaming {
        name(hub, ui, rect.with_min_y(picture.bottom()), node, face, FontId::proportional(t.font_label), now);
    }
    sync_mark(ui, picture.right_top() + vec2(-t.space_12, t.space_12), node, face, true, now);
    if matches!(node.kind, Kind::Drawing) {
        crate::icons::paint_icon(ui.painter(), Rect::from_center_size(picture.center(), Vec2::splat(56.0)), kind_icon(node), 1.0);
    }
    progress(ui, picture.shrink(1.0), face.upload);
    let asked = details::show(hub, &response, rect, None, node, now);
    act.or(asked)
}

fn tree_row(hub: &mut HubState, ui: &mut Ui, rect: Rect, node: &Node, face: &Face, depth: usize, now: f64) -> Option<Act> {
    let t = Tokens::get();
    let folder = node.is_folder();
    let mark = pos2(rect.right() - t.space_10, rect.center().y);
    let end = mark.x - t.space_10;
    let handle = format!("hub:{}", node.name);
    let secondary = if folder { face.detail.clone() } else { presence(node).unwrap_or_else(|| last_saved(node)) };
    let row = ui_kit::Row {
        depth,
        fold: folder.then(|| hub.unfolded.contains(&node.id)),
        icon: kind_icon(node),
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
    let mut act = out.resp.as_ref().and_then(|response| clicks(response, node, face));
    if folder && node.abilities.open && (out.fold || out.clicked) {
        act = Some(Act::Fold(node.id));
    }
    if face.renaming {
        let left = out.label_left.unwrap_or(rect.left() + t.space_24 * 2.0);
        name(hub, ui, Rect::from_min_max(pos2(left, rect.top()), pos2(end, rect.bottom())), node, face, FontId::proportional(t.font_label), now);
    }
    sync_mark(ui, mark, node, face, false, now);
    progress(ui, rect, face.upload);
    let asked = out.resp.as_ref().and_then(|response| details::show(hub, response, rect, None, node, now));
    act.or(asked)
}

/// An empty folder, or a search that found nothing.
fn nothing_here(hub: &HubState, ui: &Ui) {
    let t = Tokens::get();
    let at = ui.max_rect().center_top() + vec2(0.0, 72.0);
    let (icon, text) = if hub.query().is_some() { ("zoom", tr!("hub.no_match")) } else { ("folder", tr!("hub.empty")) };
    crate::icons::paint_ink(ui.painter(), Rect::from_center_size(at, Vec2::splat(40.0)), icon, t.text_dim.gamma_multiply(0.5));
    ui.painter().text(at + vec2(0.0, 34.0), Align2::CENTER_TOP, text, FontId::proportional(t.font_label), t.text_dim);
}

#[cfg(test)]
mod tests {
    use super::super::provider::{Abilities, Saved};
    use super::*;

    fn file(kind: Kind, insert: bool) -> Node {
        let abilities = Abilities { open: true, insert, download: true, ..Default::default() };
        Node {
            key: "example-4".into(),
            id: 4,
            parent: None,
            name: "Bracket.sc".into(),
            kind,
            abilities,
            owner: None,
            modified: None,
            size: None,
            location: String::new(),
            count: None,
            sync: None,
            versions: vec![],
            versions_known: true,
            uses: vec![],
            drawings: vec![],
            used_in: vec![],
            opened_by: vec![],
            reservation: None,
            hidden: Default::default(),
            git: None,
            step: None,
        }
    }

    /// The menu's Insert into assembly: enabled, or off with the reason it can't be used.
    fn insert_item(app: &mut SolveApp, node: &Node) -> Item {
        let face = face(app, &HubState::default(), &egui::Context::default(), node, 0.0);
        menu_items(node, &face).into_iter().find(|item| item.id == "hub:menu_insert").unwrap()
    }

    #[test]
    fn insert_into_assembly_says_why_it_is_off() {
        crate::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
        app.home.open = false;
        let design = file(Kind::Design { form: Form::Part }, true);
        let item = insert_item(&mut app, &design);
        assert!(item.enabled, "{:?}", item.tip);
        assert_eq!(item.label, "Insert into assembly");
        assert_eq!(picked(&design, Some(item)).map(|act| matches!(act, Act::Insert(4))), Some(true));
        // Open still comes first, as the default.
        assert_eq!(menu_items(&design, &face(&mut app, &HubState::default(), &egui::Context::default(), &design, 0.0))[0].id, "hub:menu_open");

        let drawing = file(Kind::Drawing, false);
        let item = insert_item(&mut app, &drawing);
        assert!(!item.enabled && item.tip.as_deref() == Some(tr!("hub.insert_designs_only")));
        assert!(picked(&drawing, Some(item)).is_none());

        let not_allowed = file(Kind::Design { form: Form::Part }, false);
        assert_eq!(insert_item(&mut app, &not_allowed).tip.as_deref(), Some(tr!("hub.insert_unavailable")));

        app.home.open = true;
        assert_eq!(insert_item(&mut app, &design).tip.as_deref(), Some(tr!("hub.insert_needs_design")));
        app.home.open = false;
        app.session.read_only = true;
        assert_eq!(insert_item(&mut app, &design).tip.as_deref(), Some(tr!("hub.insert_needs_design")));

        let mut open = file(Kind::Design { form: Form::Part }, true);
        assert!(opened_by(&open).is_none());
        open.hidden.opened_by = 1;
        assert_eq!(opened_by(&open).as_deref(), Some(tr!("hub.opened_by_hidden_one")));
        open.opened_by = vec![super::super::provider::Opener { name: "Ann".into(), since: Some(Saved::Timestamp(1_797_000_000_000)) }];
        assert_eq!(opened_by(&open), Some(tr!("hub.opened_by_more", name = "Ann", n = "1")));
        open.hidden.opened_by = 0;
        assert_eq!(opened_by(&open), Some(tr!("hub.opened_by", name = "Ann", when = &saved(Saved::Timestamp(1_797_000_000_000)))));
        assert!(opened_by(&open).is_some_and(|line| line.starts_with("Opened by Ann since ")), "{:?}", opened_by(&open));

        let folder = file(Kind::Folder, false);
        let face = face(&mut app, &HubState::default(), &egui::Context::default(), &folder, 0.0);
        assert!(menu_items(&folder, &face).iter().all(|item| item.id != "hub:menu_insert"));
    }
}
