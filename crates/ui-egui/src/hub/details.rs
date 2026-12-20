//! The card an arrow at the end of a design's row opens: what the design is, its owner and modification time, its
//! versions, the designs it uses and its drawings.

use egui::{Align2, FontId, Id, Rect, RectAlign, Response, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2};
use solidcraft_theme::Tokens;

use super::items::{kind_icon, kind_name, saved};
use super::provider::{Node, NodeId};
use super::{Act, HubState, animated, opened};
use crate::ui_kit::{self, BackingTooltipExt as _, Container, Surface};

const WIDTH: f32 = 324.0;
const HEAD: f32 = 92.0;
const TABS: f32 = 30.0;
const LIST: f32 = 164.0;
const VERSION_ROW: f32 = 40.0;
/// The row of buttons under the versions.
const FOOTER: f32 = 28.0;
const LINK_ROW: f32 = 32.0;
/// How far the card stands off its item, which is the height of its tip.
const POINT: f32 = 7.0;
/// Seconds the card takes to unfold.
const UNFOLD_S: f32 = 0.2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Summary,
    Versions,
    Uses,
    UsedIn,
    Drawings,
}

/// The card shown: whose it is, since when, and its tab.
pub(super) struct Details {
    pub node: NodeId,
    pub since: f64,
    pub tab: Tab,
    /// The versions picked in the Versions tab, at most two, the latest pick last.
    pub picked: Vec<String>,
}

/// The card of `node` by its `item`, when it is the one open. It points at `arrow`, where the item
/// has one.
pub(super) fn show(hub: &mut HubState, anchor: &Response, item: Rect, arrow: Option<Rect>, node: &Node, now: f64) -> Option<Act> {
    let (since, mut tab, mut picked) = hub.details.as_ref().filter(|d| d.node == node.id).map(|d| (d.since, d.tab, d.picked.clone()))?;
    // A version that's gone (a refresh) is no longer picked.
    picked.retain(|id| node.versions.iter().any(|v| &v.id == id));
    let t = Tokens::get();
    let ctx = anchor.ctx.clone();
    let grown = if animated(&ctx) { solidcraft_theme::panel_motion_ease((now - since) as f32 / UNFOLD_S) } else { 1.0 };
    if grown < 1.0 {
        ctx.request_repaint();
    }
    let full = HEAD + TABS + LIST;
    let width = WIDTH.min((ctx.content_rect().width() - t.space_24).max(1.0));
    let frame = Container::menu_frame().inner_margin(egui::Margin::ZERO);
    let gap = POINT;
    // Under the item where the window has room for the whole card, else over it, so the card does
    // not change sides while it unfolds.
    let below = ctx.content_rect().bottom() - item.bottom() >= full + gap + t.space_8;
    let align = if below { RectAlign::BOTTOM_END } else { RectAlign::TOP_END };
    let mut open = true;
    let mut act = None;
    Container::new(&ctx, Surface::Popup)
        .menu(anchor)
        .anchor(item)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(align)
        .align_alternatives(&[])
        .gap(gap)
        .width(width)
        .frame(frame)
        .show(|ui| {
            let (shown, _) = ui.allocate_exact_size(vec2(width, full * grown.max(0.05)), Sense::hover());
            let card = Rect::from_min_size(shown.min, vec2(width, full));
            let mut body = ui.new_child(UiBuilder::new().id_salt("sc_hub_details").max_rect(card));
            body.set_clip_rect(shown.intersect(ui.clip_rect()));
            body.multiply_opacity(grown);
            crate::scenario::publish_rect("hub:details", shown);
            if let Some(arrow) = arrow {
                point(&ctx, ui.layer_id(), shown, arrow.center().x, below, grown);
            }
            head(&body, card.with_max_y(card.top() + HEAD), node);
            let strip = Rect::from_min_size(pos2(card.left(), card.top() + HEAD), vec2(width, TABS)).shrink2(vec2(t.space_14, 0.0));
            tabs(hub, &body, strip, node, &mut tab);
            let list = Rect::from_min_max(pos2(card.left() + t.space_8, strip.bottom() + t.space_4), card.max - Vec2::splat(t.space_6));
            let clip = list.intersect(body.clip_rect());
            let mut inner = body.new_child(UiBuilder::new().id_salt(("sc_hub_details_list", tab as u8)).max_rect(list));
            inner.set_clip_rect(clip);
            act = match tab {
                Tab::Summary => metadata(hub, &mut inner, node),
                Tab::Versions => versions(hub, &mut inner, node, &mut picked),
                Tab::Uses => links(hub, &mut inner, &node.uses, node.hidden.uses, tr!("hub.uses_none")),
                Tab::UsedIn => links(hub, &mut inner, &node.used_in, node.hidden.used_in, tr!("hub.used_in_none")),
                Tab::Drawings => links(hub, &mut inner, &drawings(hub, node), 0, tr!("hub.drawings_none")),
            };
        });
    // Reserving, releasing or making a version current keeps the card open: it shows the result.
    let keep =
        matches!(act, None | Some(Act::Reserve(_) | Act::Release(_) | Act::Break(_) | Act::StepDownload(..) | Act::Promote(..) | Act::Request(_)));
    match &mut hub.details {
        Some(details) if open && keep => {
            details.tab = tab;
            details.picked = if act.is_some() { Vec::new() } else { picked };
        }
        _ => hub.details = None,
    }
    act
}

/// The card's tip, between it and the arrow it belongs to.
fn point(ctx: &egui::Context, layer: egui::LayerId, card: Rect, x: f32, below: bool, opacity: f32) {
    let t = Tokens::get();
    let (edge, out) = if below { (card.top(), -1.0) } else { (card.bottom(), 1.0) };
    let (base, tip) = (edge - out, edge + out * POINT);
    let corners = [pos2(x - POINT, base), pos2(x, tip), pos2(x + POINT, base)];
    let painter = ctx.layer_painter(layer);
    painter.add(egui::Shape::convex_polygon(corners.to_vec(), t.dialog_body.gamma_multiply(opacity), Stroke::NONE));
    let border = t.primary_border(t.dialog_border);
    painter.add(egui::Shape::line(corners.to_vec(), Stroke::new(border.width, border.color.gamma_multiply(opacity))));
}

fn drawings(_hub: &HubState, node: &Node) -> Vec<NodeId> {
    node.drawings.clone()
}

fn metadata(hub: &HubState, ui: &mut Ui, node: &Node) -> Option<Act> {
    let mut act = None;
    egui::ScrollArea::vertical().id_salt("hub_metadata").show(ui, |ui| {
        act = super::git::summary(hub, ui, node).or(step_row(ui, node));
        if let Some(owner) = &node.owner {
            ui_kit::value_row(ui, tr!("hub.owner"), owner);
        }
        if let Some(modified) = node.modified {
            ui_kit::value_row(ui, tr!("library.modified"), &saved(modified));
        }
        if let Some(size) = node.size {
            ui_kit::value_row(ui, tr!("library.size"), &tr!("library.bytes", n = &size.to_string()));
        }
        ui_kit::value_row(ui, tr!("library.location"), &node.location);
        if let Some(open) = super::items::opened_by(node) {
            ui_kit::value_row(ui, tr!("hub.opened_by_label"), &open);
        }
        if let Some(reserved) = super::items::reserved(node) {
            ui_kit::value_row(ui, tr!("hub.reserved_label"), &reserved);
        }
        act = act.take().or(reservation_buttons(ui, node));
        ui_kit::value_row(ui, tr!("library.access"), &access(node));
    });
    act
}

pub(crate) use super::view_state::access;

/// Reserve, Release, or, for someone allowed to end another person's reservation, a button that
/// says plainly that it breaks it and what follows.
fn reservation_buttons(ui: &mut Ui, node: &Node) -> Option<Act> {
    use super::view_state::ReservationChoice as Choice;
    let choices = super::view_state::reservation_choices(node);
    if choices.is_empty() {
        return None;
    }
    let mut act = None;
    ui.horizontal_wrapped(|ui| {
        for choice in choices {
            let (label, tip, style, handle, chosen) = match &choice {
                Choice::Reserve => {
                    (tr!("hub.reserve"), tr!("hub.reserve_tip").to_owned(), ui_kit::Button::Small, "hub:reserve", Act::Reserve(node.id))
                }
                Choice::Release => {
                    (tr!("hub.release"), tr!("hub.release_tip").to_owned(), ui_kit::Button::Small, "hub:release", Act::Release(node.id))
                }
                Choice::Break { holder } => (
                    tr!("hub.break_reservation"),
                    tr!("hub.break_reservation_tip", name = holder),
                    ui_kit::Button::DangerOutlined,
                    "hub:break_reservation",
                    Act::Break(node.id),
                ),
            };
            let r = ui_kit::button(ui, label, style).backing_on_hover_text(tip);
            crate::scenario::publish_target(handle, r.rect);
            if r.clicked() {
                act = Some(chosen);
            }
        }
    });
    act
}

/// The STEP kept beside a design: ready (with Download), being made, or missing and why.
fn step_row(ui: &mut Ui, node: &Node) -> Option<Act> {
    let line = super::view_state::step_line(node)?;
    let mut act = None;
    ui.horizontal_wrapped(|ui| {
        let r = ui.label(egui::RichText::new(line.text).color(super::git::ink(line.tone)));
        crate::scenario::publish_target("hub:step", r.rect);
        if let Some(path) = line.download {
            let r = ui_kit::button(ui, tr!("hub.step_download"), ui_kit::Button::Small).backing_on_hover_text(tr!("hub.step_download_tip"));
            crate::scenario::publish_target("hub:step_download", r.rect);
            if r.clicked() {
                act = Some(Act::StepDownload(node.id, path));
            }
        }
    });
    act
}

/// The name, what it is, and its modification time.
fn head(ui: &Ui, rect: Rect, node: &Node) {
    let t = Tokens::get();
    let inner = rect.shrink2(vec2(t.space_14, t.space_12));
    let line = |top: f32, height: f32| Rect::from_min_size(inner.min + vec2(0.0, top), vec2(inner.width(), height));
    ui_kit::paint_text(ui, line(0.0, 22.0), &node.name, ui_kit::type_face::semibold(t.font_heading), t.text, false);
    let kind = line(24.0, 18.0);
    let icon = Rect::from_center_size(pos2(kind.left() + 7.0, kind.center().y), Vec2::splat(14.0));
    crate::icons::paint_icon(ui.painter(), icon, kind_icon(node), 1.0);
    ui_kit::paint_text(ui, kind.with_min_x(kind.left() + 20.0), kind_name(node), FontId::proportional(t.font_label), t.text_dim, false);
    if let Some(modified) = node.modified {
        ui_kit::paint_text(ui, line(48.0, 18.0), &saved(modified), FontId::proportional(t.font_label), t.text, false);
    }
}

/// Versions, Uses and Drawings, each with how many there are; a line slides under the one shown.
fn tabs(hub: &HubState, ui: &Ui, strip: Rect, node: &Node, tab: &mut Tab) {
    let t = Tokens::get();
    ui.painter().hline(strip.x_range(), strip.bottom() - 0.5, t.primary_border(t.border));
    let caps = hub.hub().map(|hub| hub.capabilities).unwrap_or_default();
    let all = [
        (Tab::Summary, "hub:tab_summary", tr!("hub.summary"), 0, true),
        (Tab::Versions, "hub:tab_versions", tr!("hub.versions"), node.versions.len(), caps.versions),
        (Tab::Uses, "hub:tab_uses", tr!("hub.uses"), node.uses.len() + node.hidden.uses, caps.uses),
        (Tab::UsedIn, "hub:tab_used_in", tr!("hub.used_in"), node.used_in.len() + node.hidden.used_in, caps.uses),
        (Tab::Drawings, "hub:tab_drawings", tr!("hub.drawings"), node.drawings.len(), caps.drawings),
    ];
    let mut x = strip.left();
    let mut under = None;
    for (this, handle, label, count, enabled) in all {
        let current = *tab == this;
        let font = if current { ui_kit::type_face::semibold(t.font_label) } else { FontId::proportional(t.font_label) };
        let ink = if !enabled {
            t.text_dim.gamma_multiply(0.5)
        } else if current {
            t.text
        } else {
            t.text_dim
        };
        let name = ui.painter().layout_no_wrap(label.to_string(), font, ink);
        let count = ui.painter().layout_no_wrap(
            if enabled && this != Tab::Summary { count.to_string() } else { String::new() },
            FontId::proportional(t.font_small),
            t.text_dim,
        );
        let width = name.rect.width() + t.space_4 + count.rect.width() + 2.0 * t.space_8;
        let rect = Rect::from_min_size(pos2(x, strip.top()), vec2(width, strip.height()));
        // A tab this hub doesn't offer gives way when the strip runs out of room.
        if !enabled && rect.right() > strip.right() {
            continue;
        }
        let response = ui.interact(rect, Id::unique(("sc_hub_tab", handle)), if enabled { Sense::click() } else { Sense::hover() });
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        crate::scenario::publish_target(handle, rect);
        if response.hovered() && !current {
            ui.painter().rect_filled(rect.shrink2(vec2(0.0, t.space_4)), t.control_radius, t.hover);
        }
        let middle = rect.center().y;
        let after = rect.left() + t.space_8 + name.rect.width() + t.space_4;
        ui.painter().galley(pos2(rect.left() + t.space_8, middle - name.size().y / 2.0), name, ink);
        ui.painter().galley(pos2(after, middle - count.size().y / 2.0), count, t.text_dim);
        if response.clicked() && enabled {
            *tab = this;
        }
        if *tab == this {
            under = Some((rect.left() - strip.left(), rect.right() - strip.left()));
        }
        if !enabled {
            response.backing_on_hover_text(tr!("hub.unsupported"));
        }
        x = rect.right();
    }
    if let Some((from, to)) = under {
        let time = if animated(ui.ctx()) { 0.16 } else { 0.0 };
        let slide = |key: &str, to: f32| strip.left() + ui.ctx().animate_value_with_time(Id::unique(("sc_hub_tab_line", key, node.id)), to, time);
        ui.painter().hline(slide("from", from)..=slide("to", to), strip.bottom() - 1.0, Stroke::new(2.0, t.accent));
    }
}

/// Every version, the newest first: its number, what was written about it, who saved it and when.
/// A click picks a version (two at most); the row of buttons under the list acts on the picks.
fn versions(hub: &HubState, ui: &mut Ui, node: &Node, picked: &mut Vec<String>) -> Option<Act> {
    let t = Tokens::get();
    let whole = ui.max_rect();
    let footer = Rect::from_min_max(pos2(whole.left(), whole.bottom() - FOOTER), whole.max);
    let mut rows_ui = ui.new_child(UiBuilder::new().id_salt("sc_hub_version_rows").max_rect(whole.with_max_y(footer.top() - t.space_4)));
    rows_ui.set_clip_rect(rows_ui.max_rect().intersect(ui.clip_rect()));
    rows_ui.spacing_mut().item_spacing = Vec2::ZERO;
    let small = FontId::proportional(t.font_small);
    let newest = node.versions.last().map(|v| v.id.clone());
    if let Some(text) = super::view_state::versions_empty(node) {
        rows_ui.painter().text(rows_ui.max_rect().center(), Align2::CENTER_CENTER, text, FontId::proportional(t.font_label), t.text_dim);
    }
    egui::ScrollArea::vertical().id_salt("sc_hub_versions").auto_shrink([false, false]).show_rows(
        &mut rows_ui,
        VERSION_ROW,
        node.versions.len(),
        |ui, rows| {
            for row in rows {
                let Some(version) = node.versions.iter().rev().nth(row) else { continue };
                let current = row == 0;
                let chosen = picked.contains(&version.id);
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), VERSION_ROW), Sense::hover());
                let response = ui.interact(rect, Id::unique(("sc_hub_version", node.id, row)), Sense::click());
                let label = tr!("hub.version_n", n = &version.label);
                response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, chosen, &label));
                crate::scenario::publish_target(&format!("hub:version:{}", version.label), rect);
                if chosen {
                    ui.painter().rect(rect, t.radius_md, t.accent_soft, Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
                } else if response.hovered() {
                    ui.painter().rect_filled(rect, t.radius_md, t.hover);
                }
                if response.clicked() {
                    if chosen {
                        picked.retain(|id| id != &version.id);
                    } else {
                        picked.push(version.id.clone());
                        if picked.len() > 2 {
                            picked.remove(0);
                        }
                    }
                }
                let middle = rect.center().y;
                let badge = Rect::from_center_size(pos2(rect.left() + t.space_24, middle), vec2(34.0, 20.0));
                let (fill, ink) = if current { (t.accent_soft, t.accent) } else { (t.card_fill, t.text_dim) };
                ui.painter().rect_filled(badge, t.control_radius, fill);
                let number = version.label.clone();
                ui.painter().text(badge.center(), Align2::CENTER_CENTER, number, ui_kit::type_face::semibold(t.font_small), ink);
                let left = badge.right() + t.space_10;
                let mut right = rect.right() - t.space_12;
                if current {
                    let tag = ui.painter().text(pos2(right, middle), Align2::RIGHT_CENTER, tr!("hub.current"), small.clone(), t.accent);
                    right = tag.left() - t.space_8;
                }
                let note = Rect::from_min_max(pos2(left, middle - 17.0), pos2(right, middle));
                ui_kit::paint_text(ui, note, &version.note, FontId::proportional(t.font_label), t.text, false);
                let by = Rect::from_min_max(pos2(left, middle), pos2(right, middle + 16.0));
                ui_kit::paint_text(
                    ui,
                    by,
                    &[version.author.clone(), version.saved.map(saved)].into_iter().flatten().collect::<Vec<_>>().join(" · "),
                    small.clone(),
                    t.text_dim,
                    false,
                );
            }
        },
    );
    // The actions on the picks.
    let mut bar =
        ui.new_child(UiBuilder::new().id_salt("sc_hub_version_bar").max_rect(footer).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let caps = hub.hub().map(|hub| hub.capabilities).unwrap_or_default();
    let a = node.abilities;
    let mut act = None;
    let mut add = |bar: &mut Ui, handle: &str, label: &str, tip: &str, enabled: bool, then: Act| {
        let r = ui_kit::button(bar, label, if enabled { ui_kit::Button::Small } else { ui_kit::Button::Enabled(false) }).backing_on_hover_text(tip);
        crate::scenario::publish_target(handle, r.rect);
        if enabled && r.clicked() {
            act = Some(then);
        }
    };
    match picked.as_slice() {
        [] => {
            bar.label(egui::RichText::new(tr!("hub.versions_pick")).size(t.font_small).color(t.text_dim));
        }
        [one] => {
            let is_newest = newest.as_ref() == Some(one);
            add(
                &mut bar,
                "hub:version_open",
                tr!("hub.version_open"),
                tr!("hub.version_open_tip"),
                a.open_version,
                Act::OpenVersion(node.id, one.clone()),
            );
            if !is_newest {
                add(
                    &mut bar,
                    "hub:version_promote",
                    tr!("hub.version_promote"),
                    tr!("hub.version_promote_tip"),
                    a.restore,
                    Act::Promote(node.id, one.clone()),
                );
                if let Some(newest) = &newest {
                    add(
                        &mut bar,
                        "hub:version_compare_current",
                        tr!("hub.version_compare_current"),
                        tr!("hub.version_compare_tip"),
                        a.open_version && caps.compare,
                        Act::Compare(node.id, one.clone(), newest.clone()),
                    );
                }
            }
        }
        [first, second, ..] => {
            add(
                &mut bar,
                "hub:version_compare",
                tr!("hub.version_compare"),
                tr!("hub.version_compare_tip"),
                a.open_version && caps.compare,
                Act::Compare(node.id, first.clone(), second.clone()),
            );
        }
    }
    act
}

/// Other designs or drawings, each a click from being opened, or what to say when there are none.
/// `hidden` more are there that this account may not see: they're only counted.
fn links(hub: &HubState, ui: &mut Ui, ids: &[NodeId], hidden: usize, none: &str) -> Option<Act> {
    let t = Tokens::get();
    let nodes: Vec<&Node> = ids.iter().filter_map(|id| hub.hub()?.node(*id)).collect();
    let unseen = match hidden {
        0 => None,
        1 => Some(tr!("hub.hidden_designs_one").to_owned()),
        n => Some(tr!("hub.hidden_designs", n = &n.to_string())),
    };
    if nodes.is_empty() {
        let text = unseen.unwrap_or_else(|| none.to_owned());
        ui.painter().text(ui.max_rect().center(), Align2::CENTER_CENTER, text, FontId::proportional(t.font_label), t.text_dim);
        return None;
    }
    let mut act = None;
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    egui::ScrollArea::vertical().id_salt("sc_hub_links").auto_shrink([false, false]).show(ui, |ui| {
        for node in nodes {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINK_ROW), Sense::hover());
            let response = ui.interact(rect, Id::unique(("sc_hub_link", node.id)), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, node.name.as_str()));
            crate::scenario::publish_target(&format!("hub:link:{}", node.name), rect);
            if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, t.radius_md, t.hover);
            }
            let icon = Rect::from_center_size(pos2(rect.left() + t.space_16, rect.center().y), Vec2::splat(t.space_16));
            crate::icons::paint_icon(ui.painter(), icon, kind_icon(node), 1.0);
            let version = node.latest().map(|v| v.label.clone()).unwrap_or_default();
            let at = pos2(rect.right() - t.space_12, rect.center().y);
            let tag = ui.painter().text(at, Align2::RIGHT_CENTER, version, FontId::proportional(t.font_small), t.text_dim);
            let name = Rect::from_min_max(pos2(icon.right() + t.space_8, rect.top()), pos2(tag.left() - t.space_8, rect.bottom()));
            ui_kit::paint_text(ui, name, &node.name, FontId::proportional(t.font_label), t.text, false);
            if response.clicked() {
                act = Some(Act::Open(node.id));
            }
        }
        if let Some(unseen) = &unseen {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINK_ROW), Sense::hover());
            ui_kit::paint_text(ui, rect.shrink2(vec2(t.space_12, 0.0)), unseen, FontId::proportional(t.font_small), t.text_dim, false);
        }
    });
    act
}

/// How far a design's arrow is turned: up while its card is open.
pub(super) fn turned(hub: &HubState, ctx: &egui::Context, node: &Node) -> f32 {
    opened(ctx, &format!("arrow:{}:{}", hub.active, node.id), hub.details.as_ref().is_some_and(|d| d.node == node.id))
}
