//! The Hub panel, a working prototype: a full-height panel at the window's left, under the
//! application bar, to browse the folders and designs a team shares. The bar's nine-square button,
//! right of Home, opens and closes it, on the Start page and beside a design, and the rest of the
//! window makes room for it.
//!
//! Only the interface is real. The hubs, people and designs come from [`mock`], nothing is read from
//! or sent to a disk or network, and changes last until the app closes. A design opens as a copy of
//! one of the built-in samples.

mod details;
mod items;
mod mock;

use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, FontId, Id, Rect, Response, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2};
use mock::{Form, Hub, Kind, MoveError, NameError, NodeId};
use serde_json::json;
use solidcraft_engine::Session;
use solidcraft_theme::Tokens;

use crate::SolveApp;
use crate::ui_kit::{self, BackingTooltipExt as _, Container, Edge, Item, Menu, PartCardSize, Surface};

const WIDTH: f32 = 348.0;
const MIN_WIDTH: f32 = 300.0;
const MAX_WIDTH: f32 = 640.0;
const HEADER: f32 = 42.0;
const FOOTER: f32 = 28.0;
const LARGE_ROW: f32 = 66.0;
/// The design's own component, which every other one is placed in.
const ROOT: u64 = 0;

/// Seconds: the panel's slide, and the simulated work (one design sent or received, the shortest
/// synchronisation, one upload).
const OPEN_S: f32 = 0.22;
const SETTLE_S: f64 = 0.45;
const SYNC_S: f64 = 1.1;
const UPLOAD_S: f64 = 1.8;

/// How the panel lays its folders and designs out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// A picture, the name, and who saved it when.
    #[default]
    Large,
    /// One line each.
    Compact,
    Grid,
    /// The whole hub, its folders folding in place.
    Tree,
}

impl View {
    const ALL: [View; 4] = [View::Large, View::Compact, View::Grid, View::Tree];
}

/// A name being typed: a new folder's, or (`node`) another one for a folder or design.
struct Edit {
    node: Option<NodeId>,
    text: String,
    error: Option<NameError>,
    focused: bool,
}

/// Items on their way to their places: from where they were, or, for one that was not there,
/// fading in from `shift` points to the side.
struct Motion {
    from: HashMap<NodeId, Rect>,
    shift: f32,
    start: f64,
}

struct SyncRun {
    start: f64,
    /// How long it takes in all, for its progress.
    lasts: f64,
    /// The designs left to send or receive, and how many are done.
    queue: Vec<NodeId>,
    done: usize,
}

/// What a design being built is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Open,
    /// Show it on a new drawing sheet.
    Draw,
    /// Place it in the design that is open.
    Insert,
}

/// Something on its way to another folder: a copy, or (`moving`) the thing itself.
struct Carried {
    node: NodeId,
    moving: bool,
}

/// A design being built on a thread, to open or insert when it is ready.
struct Opening {
    node: NodeId,
    name: String,
    purpose: Purpose,
    built: std::sync::mpsc::Receiver<Option<Session>>,
}

/// Where an item goes, from the list's top left, and how deep in the tree it is.
struct Place {
    id: NodeId,
    rect: Rect,
    depth: usize,
}

#[derive(Default)]
pub struct HubState {
    pub open: bool,
    /// The panel's width once someone has dragged its edge.
    width: Option<f32>,
    /// The made-up hubs, filled in the first time the panel opens.
    hubs: Vec<Hub>,
    active: usize,
    /// The folder shown; `None` at the top of the hub.
    folder: Option<NodeId>,
    view: View,
    searching: bool,
    query: String,
    /// The search has just opened: its field takes the focus once it is there.
    focus_search: bool,
    selected: Option<NodeId>,
    unfolded: HashSet<NodeId>,
    edit: Option<Edit>,
    sync: Option<SyncRun>,
    uploads: Vec<(NodeId, f64)>,
    /// Pictures of uploaded designs, by hub and node.
    pictures: HashMap<(usize, NodeId), std::sync::Arc<ui_kit::PreviewTextures>>,
    /// The item just made or changed, lit for a moment.
    flash: Option<(NodeId, f64)>,
    motion: Option<Motion>,
    /// Where the items were drawn last frame.
    places: HashMap<NodeId, Rect>,
    opening: Option<Opening>,
    /// The design whose card is open.
    details: Option<details::Details>,
    carried: Option<Carried>,
    /// What the confirmation asks to delete.
    deleting: Option<NodeId>,
}

/// What was asked of an item this frame.
enum Act {
    Show(Option<NodeId>),
    Fold(NodeId),
    Select(NodeId),
    Open(NodeId),
    Rename(NodeId),
    /// Open or close a design's card.
    Details(NodeId),
    /// Copy something, or (`true`) move it, to a folder still to be chosen.
    Carry(NodeId, bool),
    Delete(NodeId),
    NewVersion(NodeId),
    CreateDrawing(NodeId),
    Insert(NodeId),
}

impl HubState {
    fn hub(&self) -> Option<&Hub> {
        self.hubs.get(self.active)
    }

    /// The query, when there is one to look for.
    fn query(&self) -> Option<&str> {
        Some(self.query.trim()).filter(|q| self.searching && !q.is_empty())
    }

    /// The view drawn: a search lists what it finds, so the tree gives way to lines.
    fn shown_view(&self) -> View {
        if self.view == View::Tree && self.query().is_some() { View::Compact } else { self.view }
    }

    /// Let the items glide from where they are to where the next layout puts them.
    fn rearrange(&mut self, now: f64) {
        self.motion = Some(Motion { from: self.places.clone(), shift: 0.0, start: now });
    }

    /// Show `folder`; its items come in from the right on the way down, from the left on the way up.
    fn show_folder(&mut self, folder: Option<NodeId>, now: f64) {
        // A folder found by a search is shown itself, not the search's results.
        self.query.clear();
        if self.folder == folder {
            return;
        }
        let depth = |id| self.hub().map_or(0, |hub| hub.path(id).len());
        let shift = if depth(folder) >= depth(self.folder) { 56.0 } else { -56.0 };
        self.folder = folder;
        self.selected = None;
        self.edit = None;
        self.details = None;
        if self.view != View::Tree {
            self.motion = Some(Motion { from: HashMap::new(), shift, start: now });
        }
    }

    fn switch(&mut self, hub: usize, now: f64) {
        if hub == self.active || hub >= self.hubs.len() {
            return;
        }
        // Work under way in the hub left behind is done, so it shows no half-sent design later.
        advance(self, f64::INFINITY);
        (self.active, self.folder, self.selected, self.edit, self.flash) = (hub, None, None, None, None);
        (self.details, self.carried, self.deleting) = (None, None, None);
        self.unfolded.clear();
        self.query.clear();
        self.motion = Some(Motion { from: HashMap::new(), shift: 56.0, start: now });
    }

    /// Unfold the folders above `id`, so the tree shows it.
    fn reveal(&mut self, id: NodeId) {
        let above = self.hub().map(|hub| hub.path(hub.node(id).and_then(|n| n.parent))).unwrap_or_default();
        self.unfolded.extend(above);
    }

    /// Show what was just made or changed: select it and light it up.
    fn point_out(&mut self, id: NodeId, now: f64) {
        self.reveal(id);
        self.selected = Some(id);
        self.flash = Some((id, now));
    }

    /// Put what is being carried in the folder shown.
    fn put_down(&mut self, now: f64) {
        let (Some(carried), Some(hub)) = (self.carried.take(), self.hubs.get_mut(self.active)) else { return };
        let put = if carried.moving {
            hub.move_to(carried.node, self.folder).is_ok().then_some(carried.node)
        } else {
            let made = hub.copy(carried.node, self.folder);
            for (from, to) in &made {
                if let Some(picture) = self.pictures.get(&(self.active, *from)).cloned() {
                    self.pictures.insert((self.active, *to), picture);
                }
            }
            made.first().map(|(_, copy)| *copy)
        };
        self.rearrange(now);
        if let Some(id) = put {
            self.point_out(id, now);
        }
    }

    fn delete(&mut self, id: NodeId, now: f64) {
        let Some(hub) = self.hubs.get_mut(self.active) else { return };
        let gone = hub.subtree(id);
        let above = hub.node(id).and_then(|n| n.parent);
        hub.delete(id);
        let lost = |id: &NodeId| gone.contains(id);
        if self.folder.as_ref().is_some_and(lost) {
            self.folder = above;
        }
        self.selected = self.selected.filter(|id| !lost(id));
        self.carried = self.carried.take().filter(|c| !lost(&c.node));
        self.details = self.details.take().filter(|d| !lost(&d.node));
        self.edit = self.edit.take().filter(|e| !e.node.as_ref().is_some_and(lost));
        self.uploads.retain(|(id, _)| !lost(id));
        let active = self.active;
        self.pictures.retain(|(hub, id), _| *hub != active || !lost(id));
        self.rearrange(now);
    }

    /// Keep the name being typed. `false` while it can't be kept, its reason beside it.
    fn commit(&mut self, now: f64) -> bool {
        let (Some(edit), Some(hub)) = (&mut self.edit, self.hubs.get_mut(self.active)) else { return true };
        let kept = match edit.node {
            Some(id) => hub.rename(id, &edit.text).map(|()| id),
            None => hub.create_folder(self.folder, &edit.text),
        };
        match kept {
            Ok(id) => {
                self.edit = None;
                self.rearrange(now);
                self.point_out(id, now);
                true
            }
            Err(error) => {
                edit.error = Some(error);
                false
            }
        }
    }

    /// Where every item goes in a list `width` wide, and the list's height.
    fn layout(&self, width: f32) -> (Vec<Place>, f32) {
        let Some(hub) = self.hub() else { return (Vec::new(), 0.0) };
        let t = Tokens::get();
        let view = self.shown_view();
        let rows = match (view, self.query()) {
            (View::Tree, _) => {
                let mut rows = Vec::new();
                unfold(hub, None, 0, &self.unfolded, &mut rows);
                rows
            }
            (_, Some(query)) => hub.search(query).into_iter().map(|id| (id, 0)).collect(),
            (_, None) => hub.children(self.folder).into_iter().map(|id| (id, 0)).collect(),
        };
        let (columns, cell, gap) = match view {
            View::Grid => {
                let (columns, gap) = (PartCardSize::Medium.columns_in(width), PartCardSize::gap());
                (columns, vec2((width - gap * (columns - 1) as f32) / columns as f32, PartCardSize::Medium.height()), vec2(gap, t.space_10))
            }
            View::Tree => (1, vec2(width, ui_kit::TREE_ROW_HEIGHT), Vec2::ZERO),
            View::Compact => (1, vec2(width, t.control_height + t.space_2), Vec2::ZERO),
            View::Large => (1, vec2(width, LARGE_ROW), vec2(0.0, t.space_6)),
        };
        let height = rows.len().div_ceil(columns) as f32 * (cell.y + gap.y);
        let place = |(i, (id, depth)): (usize, (NodeId, usize))| {
            let at = vec2((i % columns) as f32 * (cell.x + gap.x), (i / columns) as f32 * (cell.y + gap.y));
            Place { id, depth, rect: Rect::from_min_size(at.to_pos2(), cell) }
        };
        (rows.into_iter().enumerate().map(place).collect(), height)
    }
}

/// The tree's rows under `parent`: each node with its depth, unfolded folders followed by their own.
fn unfold(hub: &Hub, parent: Option<NodeId>, depth: usize, open: &HashSet<NodeId>, rows: &mut Vec<(NodeId, usize)>) {
    for id in hub.children(parent) {
        rows.push((id, depth));
        if open.contains(&id) {
            unfold(hub, Some(id), depth + 1, open, rows);
        }
    }
}

/// Show or hide the panel.
pub fn toggle(app: &mut SolveApp) {
    app.hub.open = !app.hub.open;
    if app.hub.hubs.is_empty() {
        app.hub.hubs = mock::hubs();
    }
}

fn search_id() -> Id {
    Id::unique("sc_hub_search")
}

fn name_id() -> Id {
    Id::unique("sc_hub_name")
}

/// Esc while one of the panel's fields has the focus, or its card or question is open, is the
/// panel's: no tool is cancelled.
pub(crate) fn takes_esc(hub: &HubState, ctx: &egui::Context) -> bool {
    let field = ctx.memory(|m| m.has_focus(search_id()) || m.has_focus(name_id()));
    (field || hub.details.is_some() || hub.deleting.is_some()) && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

fn animated(ctx: &egui::Context) -> bool {
    ctx.global_style().animation_time > 0.0
}

/// How far open a band of the panel (or the panel itself) is, 0 to 1.
fn opened(ctx: &egui::Context, key: &str, open: bool) -> f32 {
    let time = if animated(ctx) { OPEN_S } else { 0.0 };
    ctx.animate_bool_with_time_and_easing(Id::unique(("sc_hub", key)), open, time, egui::emath::easing::cubic_out)
}

/// The panel, taking its room from `ui`'s left before the page or workspace is laid out.
pub(crate) fn show(app: &mut SolveApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    finish_opening(app, &ctx);
    let progress = opened(&ctx, "open", app.hub.open);
    if progress <= 0.0 {
        (app.hub.details, app.hub.deleting) = (None, None);
        return;
    }
    let t = Tokens::get();
    let room = (ui.available_width() * 0.6).max(1.0);
    let full = app.hub.width.unwrap_or(WIDTH).min(room);
    let container = Container::new(&ctx, Surface::ApplicationBar);
    let panel = container.edge("sc_hub", Edge::Left).resizable(false).exact_size((full * progress).max(1.0)).show_separator_line(false);
    // The panel's state leaves the app while its body runs, which reads the app for pictures.
    let mut hub = std::mem::take(&mut app.hub);
    advance(&mut hub, now);
    container.show_edge(ui, panel, container.edge_frame(t.panel), |ui| {
        let outer = ui.max_rect();
        ui.expand_to_include_rect(outer);
        // The body keeps its width and slides in with the panel's edge.
        let body = Rect::from_min_max(pos2(outer.right() - full, outer.top()), outer.max);
        let mut inner = ui.new_child(UiBuilder::new().id_salt("sc_hub_body").max_rect(body));
        inner.set_clip_rect(outer.intersect(ui.clip_rect()));
        crate::scenario::publish_rect("hub:panel", outer);
        contents(app, &mut hub, &mut inner, body, now);
        edge(&mut hub, &inner, body, room);
    });
    confirm_delete(&mut hub, &ctx, now);
    app.hub = hub;
    let hub = &app.hub;
    if hub.sync.is_some() || hub.motion.is_some() || hub.flash.is_some() || !hub.uploads.is_empty() || hub.opening.is_some() {
        ctx.request_repaint();
    }
}

/// The panel's right edge: a line, lit while it is dragged to change the width.
fn edge(hub: &mut HubState, ui: &Ui, body: Rect, room: f32) {
    let t = Tokens::get();
    let grip = Rect::from_min_max(pos2(body.right() - 5.0, body.top()), body.max);
    let response = crate::motion::handle(ui, grip, Id::unique("sc_hub_edge"), Sense::drag());
    crate::scenario::publish_target("hub:edge", grip);
    let lit = response.hovered() || response.dragged();
    if lit {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        hub.width = Some((pointer.x - body.left()).clamp(MIN_WIDTH, MAX_WIDTH).min(room));
    }
    let stroke = if lit { Stroke::new(2.0, t.accent) } else { t.primary_border(t.border) };
    ui.painter().vline(body.right() - stroke.width / 2.0, body.y_range(), stroke);
}

/// A band `height` tall cut from the top of `rest`, as a Ui of its own clipped to it.
fn band(ui: &mut Ui, rest: &mut Rect, height: f32, salt: &str) -> Ui {
    let rect = Rect::from_min_size(rest.min, vec2(rest.width(), height.min(rest.height()).max(0.0)));
    rest.min.y = rect.bottom();
    let mut band = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    band.set_clip_rect(rect.expand2(vec2(4.0, 0.0)).intersect(ui.clip_rect()));
    band
}

fn contents(app: &mut SolveApp, hub: &mut HubState, ui: &mut Ui, body: Rect, now: f64) {
    let t = Tokens::get();
    let ctx = ui.ctx().clone();
    let mut rest = body;
    header(hub, &mut band(ui, &mut rest, HEADER, "header"), now);
    let foot = Rect::from_min_max(pos2(body.left(), body.bottom() - FOOTER), body.max);
    footer(hub, ui, foot, now);
    rest.max.y = foot.top();
    rest = rest.shrink2(vec2(t.space_12, 0.0));

    let searching = opened(&ctx, "search", hub.searching);
    if searching > 0.0 {
        let mut row = band(ui, &mut rest, (t.control_height + t.space_12) * searching, "search");
        row.set_opacity(searching);
        search(hub, &mut row, now);
    }
    let mut row = band(ui, &mut rest, t.control_height + t.space_14, "actions");
    ui_kit::scope(&mut row, |ui| actions(app, hub, ui, now));
    path(hub, &mut band(ui, &mut rest, t.control_height + t.space_6, "path"), now);
    let new = hub.edit.as_ref().filter(|e| e.node.is_none());
    let error = new.is_some_and(|e| e.error.is_some());
    let naming = opened(&ctx, "naming", new.is_some());
    if naming > 0.0 {
        let height = t.control_height + t.space_10 + if error { t.font_small + t.space_6 } else { 0.0 };
        let mut row = band(ui, &mut rest, height * naming, "naming");
        row.set_opacity(naming);
        new_folder(hub, &mut row, now);
    }
    let carrying = opened(&ctx, "carrying", hub.carried.is_some());
    if carrying > 0.0 {
        let mut row = band(ui, &mut rest, (t.control_height + t.space_14) * carrying, "carried");
        row.set_opacity(carrying);
        carried(hub, &mut row, now);
    }
    rest.min.y = (rest.min.y + t.space_4).min(rest.max.y);
    // The scroll bar runs in the panel's margin, so the items line up with the controls above.
    let mut list = ui.new_child(UiBuilder::new().id_salt("list").max_rect(rest.with_max_x(rest.max.x + items::SCROLL_BAR)));
    match items::show(app, hub, &mut list, now) {
        Some(Act::Show(folder)) => hub.show_folder(folder, now),
        Some(Act::Fold(id)) => {
            hub.rearrange(now);
            if !hub.unfolded.remove(&id) {
                hub.unfolded.insert(id);
            }
        }
        Some(Act::Select(id)) => hub.selected = Some(id),
        Some(Act::Open(id)) => open(app, hub, id),
        Some(Act::Insert(id)) => build(app, hub, id, Purpose::Insert),
        Some(Act::Details(id)) => {
            let shown = hub.details.take().is_some_and(|d| d.node == id);
            hub.selected = Some(id);
            hub.details = (!shown).then(|| details::Details { node: id, since: now, tab: details::Tab::default() });
        }
        Some(Act::Carry(node, moving)) => hub.carried = Some(Carried { node, moving }),
        Some(Act::Delete(id)) => hub.deleting = Some(id),
        Some(Act::NewVersion(id)) => {
            if let Some(active) = hub.hubs.get_mut(hub.active) {
                active.new_version(id);
                hub.point_out(id, now);
            }
        }
        Some(Act::CreateDrawing(id)) => {
            if let Some(drawing) = hub.hubs.get_mut(hub.active).and_then(|active| active.create_drawing(id)) {
                hub.rearrange(now);
                hub.point_out(drawing, now);
                build(app, hub, drawing, Purpose::Draw);
            }
        }
        Some(Act::Rename(id)) => {
            let text = hub.hub().and_then(|h| h.node(id)).map(|n| n.name.clone()).unwrap_or_default();
            hub.selected = Some(id);
            hub.edit = Some(Edit { node: Some(id), text, error: None, focused: false });
        }
        None => {}
    }
}

/// The hub's name, a menu of the others; synchronise, search and close.
fn header(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0, t.panel_header);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, t.primary_border(t.border));
    let side = t.form_close_size;
    let button =
        |n: f32| Rect::from_center_size(pos2(rect.right() - t.space_12 - side * (n + 0.5) - t.space_2 * n, rect.center().y), Vec2::splat(side));

    if ui_kit::icon_button_at(ui, button(0.0), "close", tr!("hub.close")).clicked() {
        hub.open = false;
    }
    crate::scenario::publish_target("hub:close", button(0.0));
    if ui_kit::icon_button_colored(ui, button(1.0), "zoom", tr!("hub.search"), hub.searching.then_some(t.accent)).clicked() {
        hub.searching = !hub.searching;
        hub.rearrange(now);
        hub.focus_search = hub.searching;
    }
    crate::scenario::publish_target("hub:search_toggle", button(1.0));
    if sync_button(ui, button(2.0), hub.sync.as_ref().map(|run| now - run.start)).clicked() && hub.sync.is_none() {
        let queue = hub.hub().map(Hub::unsynced).unwrap_or_default();
        let lasts = SYNC_S.max(SETTLE_S * (queue.len() + 1) as f64);
        hub.sync = Some(SyncRun { start: now, lasts, queue, done: 0 });
    }
    crate::scenario::publish_target("hub:sync", button(2.0));

    let Some(name) = hub.hub().map(|h| h.name) else { return };
    let font = ui_kit::type_face::semibold(t.font_heading);
    let (icon, chevron) = (16.0, 12.0);
    let natural = ui.painter().layout_no_wrap(name.to_string(), font.clone(), t.text).size().x;
    let left = rect.left() + t.space_8;
    let width = (natural + icon + chevron + t.space_24 + t.space_2).min(button(2.0).left() - t.space_8 - left);
    let title = Rect::from_min_size(pos2(left, rect.center().y - 14.0), vec2(width, 28.0));
    let response = ui.interact(title, Id::unique("sc_hub_title"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    crate::scenario::publish_target("hub:switch", title);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(title, t.control_radius, t.hover);
    }
    let icon = Rect::from_center_size(pos2(title.left() + t.space_4 + icon / 2.0, title.center().y), Vec2::splat(icon));
    crate::icons::paint_ink(ui.painter(), icon, "hub", t.accent);
    let chevron = Rect::from_center_size(pos2(title.right() - t.space_6 - chevron / 2.0, title.center().y), Vec2::splat(chevron));
    crate::icons::paint_ink(ui.painter(), chevron, "chevron", t.text_dim);
    let text = Rect::from_min_max(pos2(icon.right() + t.space_8, title.top()), pos2(chevron.left() - t.space_2, title.bottom()));
    ui_kit::paint_text(ui, text, name, font, t.text, false);
    let entry = |(i, h): (usize, &Hub)| {
        let id = format!("hub:to:{i}");
        Item::action(&id, h.name, "hub").checked(i == hub.active).alias(&id)
    };
    let hubs: Vec<Item> = hub.hubs.iter().enumerate().map(entry).collect();
    let picked = Menu::button_items(&response, &hubs).and_then(|picked| hubs.iter().position(|h| h.id == picked.id));
    if let Some(i) = picked {
        hub.switch(i, now);
    }
    response.backing_on_hover_text(tr!("hub.switch"));
}

/// The synchronise button: two arrows in a ring, turning for as long as the work (`running`) lasts.
fn sync_button(ui: &Ui, rect: Rect, running: Option<f64>) -> Response {
    let t = Tokens::get();
    let response = ui.interact(rect, Id::unique("sc_hub_sync"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, running.is_none(), tr!("hub.sync")));
    if response.hovered() {
        ui.painter().rect_filled(rect, t.control_radius, t.hover);
    }
    let ink = match running {
        Some(_) => t.accent,
        None if response.hovered() || response.has_focus() => t.form_ink,
        None => t.form_dim,
    };
    turning_arrows(ui, rect.center(), rect.width() * 0.25, running, Stroke::new(1.5, ink));
    response.backing_on_hover_text(tr!("hub.sync"))
}

/// Two arrows in a ring, turned by the seconds in `time`.
fn turning_arrows(ui: &Ui, centre: egui::Pos2, radius: f32, time: Option<f64>, stroke: Stroke) {
    const STEPS: usize = 14;
    const SWEEP: f32 = 2.35;
    let turn = time.filter(|_| animated(ui.ctx())).map_or(0.0, |s| (s * 1.1).fract() as f32 * std::f32::consts::TAU);
    for half in [0.0, std::f32::consts::PI] {
        let out = |k: f32| Vec2::angled(turn + half + SWEEP * k);
        let arc = (0..=STEPS).map(|k| centre + out(k as f32 / STEPS as f32) * radius).collect();
        ui.painter().add(egui::Shape::line(arc, stroke));
        let (end, reach) = (out(1.0), radius * 0.5);
        let (tip, along) = (centre + end * radius, vec2(-end.y, end.x));
        let head = vec![tip + along * reach * 1.2, tip + end * reach, tip - end * reach];
        ui.painter().add(egui::Shape::convex_polygon(head, stroke.color, Stroke::NONE));
    }
}

fn search(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let before = hub.query.clone();
    let response = ui_kit::search_field(ui, search_id(), &mut hub.query, tr!("hub.search_hint"));
    crate::scenario::publish_target("hub:search", response.rect);
    if std::mem::take(&mut hub.focus_search) {
        response.request_focus();
    }
    if hub.query != before {
        hub.rearrange(now);
    }
    if (response.has_focus() || response.lost_focus()) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        hub.rearrange(now);
        if hub.query.is_empty() {
            hub.searching = false;
        } else {
            hub.query.clear();
            response.request_focus();
        }
    }
}

/// Upload, New folder and the view.
fn actions(app: &mut SolveApp, hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    ui.spacing_mut().item_spacing.x = t.space_6;
    let upload = ui_kit::button(ui, tr!("hub.upload"), ui_kit::Button::Primary);
    crate::scenario::publish_target("hub:upload", upload.rect);
    if upload.clicked()
        && let Some(active) = hub.hubs.get_mut(hub.active)
    {
        let id = active.upload(hub.folder, &app.session.doc.name, form_of(&app.session));
        if let Some(picture) = crate::home::thumbnail(&app.session) {
            let textures = ui_kit::PreviewTextures::load(ui.ctx(), &format!("hub:{}:{id}", hub.active), picture);
            hub.pictures.insert((hub.active, id), std::sync::Arc::new(textures));
        }
        hub.uploads.push((id, now));
        hub.rearrange(now);
        hub.reveal(id);
        hub.selected = Some(id);
    }
    upload.backing_on_hover_text(tr!("hub.upload_tip"));
    let new = ui_kit::button(ui, tr!("hub.new_folder"), ui_kit::Button::Normal);
    crate::scenario::publish_target("hub:new_folder", new.rect);
    if new.clicked() {
        hub.edit = Some(Edit { node: None, text: String::new(), error: None, focused: false });
    }
    let rect = ui.max_rect();
    let width = 4.0 * (t.control_height + t.space_4);
    let place = Rect::from_center_size(pos2(rect.right() - width / 2.0, rect.center().y), vec2(width, t.control_height));
    let mut views = ui.new_child(UiBuilder::new().id_salt("views").max_rect(place).layout(egui::Layout::top_down(egui::Align::Min)));
    let mut picked = View::ALL.iter().position(|v| *v == hub.view).unwrap_or(0);
    let labels = [tr!("hub.view_large"), tr!("hub.view_compact"), tr!("hub.view_grid"), tr!("hub.view_tree")];
    let segments = ui_kit::Segments {
        compact: true,
        targets: &["hub:view_large", "hub:view_compact", "hub:view_grid", "hub:view_tree"],
        glyphs: Some(&view_glyph),
        ..Default::default()
    };
    if ui_kit::segmented(&mut views, &mut picked, &labels, segments)
        && let Some(view) = View::ALL.get(picked)
    {
        hub.rearrange(now);
        hub.view = *view;
        let above = hub.hub().map(|h| h.path(hub.folder)).unwrap_or_default();
        hub.unfolded.extend(above);
    }
}

/// A view's symbol: pictures with lines, lines, four tiles, or an indented list.
fn view_glyph(painter: &egui::Painter, rect: Rect, view: usize, ink: Color32) {
    let c = rect.center();
    let line = |x0: f32, x1: f32, y: f32| {
        painter.hline(c.x + x0..=c.x + x1, c.y + y, Stroke::new(1.4, ink));
    };
    let tile = |x: f32, y: f32| {
        painter.rect_filled(Rect::from_center_size(c + vec2(x, y), Vec2::splat(5.0)), 1, ink);
    };
    match view {
        0 => {
            for y in [-3.5, 3.5] {
                tile(-4.0, y);
                line(0.5, 6.5, y - 1.2);
                line(0.5, 4.5, y + 1.6);
            }
        }
        1 => {
            for y in [-4.5, -1.5, 1.5, 4.5] {
                line(-6.5, -5.0, y);
                line(-3.0, 6.5, y);
            }
        }
        2 => {
            for (x, y) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                tile(x, y);
            }
        }
        _ => {
            painter.vline(c.x - 4.5, c.y - 5.0..=c.y + 4.5, Stroke::new(1.0, ink));
            line(-6.5, 5.0, -5.0);
            line(-4.5, 6.5, 0.0);
            line(-4.5, 6.5, 4.5);
        }
    }
}

/// The way from the top of the hub to the folder shown, each level a click away; what a search
/// found, while there is one.
fn path(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    let Some(active) = hub.hub() else { return };
    if let Some(query) = hub.query() {
        let n = active.search(query).len();
        let found = if n == 1 { tr!("hub.found_one", hub = active.name) } else { tr!("hub.found", n = &n.to_string(), hub = active.name) };
        ui.label(egui::RichText::new(found).size(t.font_small).color(t.text_dim));
        return;
    }
    ui.spacing_mut().item_spacing.x = t.space_2;
    let mut to = None;
    let side = t.control_height - t.space_4;
    let (top, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let ink = if hub.folder.is_none() { t.text } else { t.text_dim };
    if ui_kit::icon_button_colored(ui, top, "home", tr!("hub.top"), Some(ink)).clicked() {
        to = Some(None);
    }
    crate::scenario::publish_target("hub:path:top", top);
    let levels: Vec<(NodeId, String)> = active.path(hub.folder).into_iter().filter_map(|id| active.node(id).map(|n| (id, n.name.clone()))).collect();
    if levels.is_empty() {
        ui.label(egui::RichText::new(active.name).font(ui_kit::type_face::semibold(t.font_label)).color(t.text));
    }
    // The nearest levels that fit; an ellipsis stands for the ones above them.
    let natural =
        |ui: &Ui, name: &str| ui.painter().layout_no_wrap(name.to_string(), ui_kit::type_face::semibold(t.font_label), t.text).size().x + t.space_8;
    let step = 10.0 + 2.0 * t.space_2;
    let mut first = levels.len();
    let mut room = ui.available_width() - step - natural(ui, "…");
    while let Some((_, name)) = first.checked_sub(1).and_then(|i| levels.get(i)) {
        room -= natural(ui, name) + step;
        // The folder shown is always named, cut short if it must be.
        if room < 0.0 && first < levels.len() {
            break;
        }
        first -= 1;
    }
    let hidden = first.checked_sub(1).and_then(|i| levels.get(i)).map(|(id, _)| (*id, "…".to_string()));
    let shown: Vec<(NodeId, String)> = hidden.into_iter().chain(levels.into_iter().skip(first)).collect();
    for (id, name) in shown {
        let current = hub.folder == Some(id);
        let (chevron, _) = ui.allocate_exact_size(vec2(10.0, side), Sense::hover());
        crate::icons::paint_ink(ui.painter(), Rect::from_center_size(chevron.center(), Vec2::splat(10.0)), "chevron_right", t.text_dim);
        let width = natural(ui, &name).min(ui.available_width()).max(0.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, side), Sense::hover());
        let response = ui.interact(rect, Id::unique(("sc_hub_path", id)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.as_str()));
        crate::scenario::publish_target(&format!("hub:path:{name}"), rect);
        if response.hovered() && !current {
            ui.painter().rect_filled(rect, t.control_radius, t.hover);
        }
        let font = if current { ui_kit::type_face::semibold(t.font_label) } else { FontId::proportional(t.font_label) };
        ui_kit::paint_text(ui, rect.shrink2(vec2(t.space_4, 0.0)), &name, font, if current { t.text } else { t.text_dim }, false);
        if response.clicked() {
            to = Some(Some(id));
        }
    }
    if let Some(folder) = to {
        hub.show_folder(folder, now);
    }
}

/// A field for the name being typed, in `rect`. Enter keeps it, Esc gives it up, and so does a
/// click elsewhere when the name can't be kept.
fn name_field(hub: &mut HubState, ui: &mut Ui, rect: Rect, hint: &str, now: f64) {
    let Some(edit) = &mut hub.edit else { return };
    let mut field = ui.new_child(UiBuilder::new().id_salt("sc_hub_name_field").max_rect(rect));
    let before = edit.text.clone();
    let response = ui_kit::bounded_cell_editor(&mut field, name_id(), &mut edit.text, hint, edit.error.is_some(), mock::MAX_NAME);
    crate::scenario::publish_target("hub:name", response.rect);
    if !edit.focused {
        edit.focused = true;
        response.request_focus();
        return;
    }
    if edit.text != before {
        edit.error = None;
    }
    if (response.has_focus() || response.lost_focus()) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        hub.edit = None;
    } else if response.lost_focus() && !hub.commit(now) {
        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            response.request_focus();
        } else {
            hub.edit = None;
        }
    }
}

fn new_folder(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    let rect = ui.max_rect();
    let line = Rect::from_min_size(rect.min + vec2(0.0, t.space_4), vec2(rect.width(), t.control_height));
    let icon = Rect::from_center_size(pos2(line.left() + t.space_12, line.center().y), Vec2::splat(t.space_16));
    crate::icons::paint_ink(ui.painter(), icon, "folder", t.accent);
    // The band is closing: its name is kept or given up already.
    let Some(error) = hub.edit.as_ref().filter(|e| e.node.is_none()).map(|e| e.error) else { return };
    let left = icon.right() + t.space_8;
    if let Some(error) = error {
        let at = pos2(left, line.bottom() + t.space_4);
        ui.painter().text(at, Align2::LEFT_TOP, name_error(error), FontId::proportional(t.font_small), t.form_error);
    }
    name_field(hub, ui, line.with_min_x(left), tr!("hub.folder_name"), now);
}

fn name_error(error: NameError) -> &'static str {
    match error {
        NameError::Empty => tr!("hub.name_empty"),
        NameError::Taken => tr!("hub.name_taken"),
    }
}

/// What is left to send or receive, and the running synchronisation's progress.
fn footer(hub: &HubState, ui: &Ui, rect: Rect, now: f64) {
    let t = Tokens::get();
    let p = ui.painter();
    p.rect_filled(rect, 0, t.panel_header);
    p.hline(rect.x_range(), rect.top() + 0.5, t.primary_border(t.border));
    let waiting = hub.hub().map_or(0, |h| h.unsynced().len());
    let (ink, text) = if let Some(run) = &hub.sync {
        let done = ((now - run.start) / run.lasts).clamp(0.0, 1.0) as f32;
        p.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * done, 2.0)), 0, t.accent);
        (t.accent, tr!("hub.syncing").to_string())
    } else {
        match waiting {
            0 => (t.form_success, tr!("hub.all_synced").to_string()),
            1 => (t.warning, tr!("hub.waiting_one").to_string()),
            n => (t.warning, tr!("hub.waiting", n = &n.to_string())),
        }
    };
    p.circle_filled(pos2(rect.left() + t.space_16, rect.center().y), 3.5, ink);
    let line = Rect::from_min_max(pos2(rect.left() + t.space_24 + t.space_2, rect.top()), pos2(rect.right() - t.space_12, rect.bottom()));
    ui_kit::paint_text(ui, line, &text, FontId::proportional(t.font_small), t.text_dim, false);
    crate::scenario::publish_rect("hub:status", rect);
}

/// Move the simulated work on to `now`: designs arrive one after another, uploads end.
fn advance(hub: &mut HubState, now: f64) {
    let Some(active) = hub.hubs.get_mut(hub.active) else { return };
    if let Some(run) = &mut hub.sync {
        while !run.queue.is_empty() && now - run.start >= SETTLE_S * (run.done + 1) as f64 {
            active.settle(run.queue.remove(0));
            run.done += 1;
        }
        if run.queue.is_empty() && now - run.start >= run.lasts {
            hub.sync = None;
        }
    }
    let flash = &mut hub.flash;
    hub.uploads.retain(|(id, at)| {
        let going = now - at < UPLOAD_S;
        if !going {
            *flash = Some((*id, now));
        }
        going
    });
}

/// What the open design is made of: bodies of its own, components, or both.
fn form_of(session: &Session) -> Form {
    let placed = !session.doc.occurrences.is_empty();
    let own = session.model.state().bodies.iter().any(|b| session.doc.model_body_component(b) == ROOT);
    match (placed, own) {
        (true, true) => Form::Unified,
        (true, false) => Form::Assembly,
        (false, _) => Form::Part,
    }
}

/// Open a design or drawing. A design uploaded from this window is open already.
fn open(app: &mut SolveApp, hub: &mut HubState, id: NodeId) {
    let Some(node) = hub.hub().and_then(|h| h.node(id)) else { return };
    match node.kind {
        Kind::Design { sample: Some(_), .. } => build(app, hub, id, Purpose::Open),
        Kind::Drawing { sample: Some(_), .. } => build(app, hub, id, Purpose::Draw),
        Kind::Design { .. } | Kind::Drawing { .. } => app.home.open = false,
        Kind::Folder => {}
    }
}

/// Build the sample `id` stands for on a thread, for [`finish_opening`] to show or insert.
fn build(app: &SolveApp, hub: &mut HubState, id: NodeId, purpose: Purpose) {
    let Some(node) = hub.hub().and_then(|h| h.node(id)) else { return };
    let (Kind::Design { sample: Some(i), .. } | Kind::Drawing { sample: Some(i), .. }) = node.kind else { return };
    let opening = Opening { node: id, name: node.name.clone(), purpose, built: crate::home::build_sample(&app.home, i) };
    hub.selected = Some(id);
    hub.opening = Some(opening);
}

fn finish_opening(app: &mut SolveApp, ctx: &egui::Context) {
    use std::sync::mpsc::TryRecvError;
    let Some(opening) = &app.hub.opening else { return };
    let built = match opening.built.try_recv() {
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        Ok(built) => built,
        Err(TryRecvError::Disconnected) => None,
    };
    let Some(Opening { name, purpose, .. }) = app.hub.opening.take() else { return };
    let Some(mut session) = built else {
        app.set_status(tr!("hub.cannot_open", name = &name), true);
        return;
    };
    if purpose == Purpose::Insert {
        match insert(app, &session, &name) {
            Ok(()) => app.set_status(tr!("hub.inserted", name = &name), false),
            Err(error) => app.set_status(error, true),
        }
        return;
    }
    session.doc_mut().name.clone_from(&name);
    session.mark_saved();
    if !crate::documents::adopt(app, session) {
        return;
    }
    app.home.open = false;
    if purpose == Purpose::Draw {
        match app.run("drawing.create", json!({ "name": name, "standard_views": true })) {
            Ok(_) => app.session.mark_saved(),
            Err(error) => app.set_status(error, true),
        }
    }
}

/// Place `design` in the open one as a component of its own, beside what is there.
fn insert(app: &mut SolveApp, design: &Session, name: &str) -> Result<(), String> {
    let world = design.world_state().map_err(|e| e.to_string())?;
    let placements: Vec<Vec<u64>> = design.doc.occurrences.iter().filter(|o| o.parent == ROOT).map(|o| vec![o.id]).collect();
    let bodies = if placements.is_empty() { world.bodies.iter().map(|b| b.name.clone()).collect() } else { Vec::new() };
    let copy = solidcraft_engine::ForeignCopy::of(design, bodies, placements).map_err(|e| e.to_string())?;
    let there = app.session.world_state().map_err(|e| e.to_string())?;
    let right = there.bodies.iter().map(|b| b.mesh_bounds().max.x).reduce(f64::max);
    let left = world.bodies.iter().map(|b| b.mesh_bounds().min.x).reduce(f64::min);

    let made = app.run("component.create", json!({ "name": name, "parent": "root", "activate": false, "grounded": false }))?;
    app.session.foreign_copy = Some(std::sync::Arc::new(copy));
    let pasted = app.run("component.paste_from_design", json!({ "component": made["component"] }));
    app.session.foreign_copy = None;
    pasted?;
    if let (Some(right), Some(left)) = (right, left) {
        /// Millimetres between what was there and what came.
        const APART: f64 = 20.0;
        let by = [right + APART - left, 0.0, 0.0];
        app.run("occurrence.move", json!({ "occurrence": made["occurrence"], "space": "world", "translate": by }))?;
    }
    app.run("view.fit", json!({})).map(|_| ())
}

/// What is being copied or moved, and the button that puts it in the folder shown.
fn carried(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    // Nothing is carried while the band closes.
    let Some((id, moving)) = hub.carried.as_ref().map(|c| (c.node, c.moving)) else { return };
    let Some((active, node)) = hub.hub().and_then(|h| Some((h, h.node(id)?))) else { return };
    let refused = if moving { active.can_move(id, hub.folder).err() } else { None };
    let name = node.name.clone();
    let card = Rect::from_min_size(ui.max_rect().min, vec2(ui.max_rect().width(), t.control_height + t.space_10));
    ui.painter().rect(card, t.radius_md, t.accent_soft, t.control_border_stroke(t.accent), egui::StrokeKind::Inside);
    let icon = Rect::from_center_size(pos2(card.left() + t.space_16, card.center().y), Vec2::splat(t.space_16));
    crate::icons::paint_icon(ui.painter(), icon, if moving { "move" } else { "copy" }, 1.0);

    let close = Rect::from_center_size(pos2(card.right() - t.space_16, card.center().y), Vec2::splat(t.form_close_size));
    let room = Rect::from_min_max(card.min, pos2(close.left() - t.space_4, card.bottom()));
    let mut row = ui.new_child(UiBuilder::new().id_salt("put").max_rect(room).layout(egui::Layout::right_to_left(egui::Align::Center)));
    let label = if moving { tr!("hub.move_here") } else { tr!("hub.paste_here") };
    let kind = if refused.is_some() { ui_kit::Button::Enabled(false) } else { ui_kit::Button::Primary };
    let put = ui_kit::button(&mut row, label, kind);
    crate::scenario::publish_target("hub:put", put.rect);
    let text = Rect::from_min_max(pos2(icon.right() + t.space_8, card.top()), pos2(put.rect.left() - t.space_8, card.bottom()));
    ui_kit::paint_text(ui, text, &name, ui_kit::type_face::semibold(t.font_label), t.text, false);
    let clicked = put.clicked() && refused.is_none();
    let why = match refused {
        Some(MoveError::Here) => Some(tr!("hub.move_elsewhere")),
        Some(MoveError::Taken) => Some(tr!("hub.name_taken")),
        None => None,
    };
    if let Some(why) = why {
        put.backing_on_disabled_hover_text(why);
    }
    crate::scenario::publish_target("hub:put_cancel", close);
    if ui_kit::icon_button_at(ui, close, "close", tr!("hub.carry_cancel")).clicked() {
        hub.carried = None;
    } else if clicked {
        hub.put_down(now);
    }
}

/// Ask before deleting: the hub is shared.
fn confirm_delete(hub: &mut HubState, ctx: &egui::Context, now: f64) {
    let Some(id) = hub.deleting else { return };
    let Some((active, node)) = hub.hub().and_then(|h| Some((h, h.node(id)?))) else {
        hub.deleting = None;
        return;
    };
    let held = if node.is_folder() { active.files_in(id) } else { 0 };
    let question = match held {
        0 => tr!("hub.delete_one", name = &node.name, hub = active.name),
        1 => tr!("hub.delete_folder_one", name = &node.name, hub = active.name),
        n => tr!("hub.delete_folder", name = &node.name, n = &n.to_string(), hub = active.name),
    };
    let (closed, action) = ui_kit::Confirm::new(Id::unique("sc_hub_delete"), "delete", tr!("hub.delete"))
        .tone(ui_kit::Tone::Danger)
        .actions("Delete", "Cancel", None)
        .show(ctx, true, |ui| {
            ui_kit::text(ui, &question, ui_kit::Text::Report("hub:delete", false));
        });
    if matches!(action, ui_kit::Action::Ok) {
        hub.delete(id, now);
    }
    if closed || matches!(action, ui_kit::Action::Ok | ui_kit::Action::Cancel) {
        hub.deleting = None;
    }
}

#[cfg(test)]
mod tests;
