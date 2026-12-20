//! A full-height Hub panel beside the workspace. Backend adapters supply its read model.
pub(crate) mod compare;
pub(crate) mod details;
pub(crate) mod git;
mod items;
#[cfg(test)]
mod mock;
pub mod provider;
pub mod view_state;
use crate::SolveApp;
use crate::ui_kit::{self, BackingTooltipExt as _, Container, Edge, Item, Menu, PartCardSize, Surface};
use egui::{Align2, Color32, FontId, Id, Rect, Response, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2};
use provider::{Connection, Hub, NameError, NodeId, Request};
use solidcraft_theme::Tokens;
use std::collections::{HashMap, HashSet};
const WIDTH: f32 = 348.0;
const MIN_WIDTH: f32 = 300.0;
const MAX_WIDTH: f32 = 640.0;
const HEADER: f32 = 42.0;
const FOOTER: f32 = 32.0;
const LARGE_ROW: f32 = 66.0;
const OPEN_S: f32 = 0.22;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Large,
    Compact,
    Grid,
    Tree,
}
impl View {
    const ALL: [Self; 4] = [Self::Large, Self::Compact, Self::Grid, Self::Tree];
}
struct Edit {
    node: Option<NodeId>,
    text: String,
    error: Option<NameError>,
    focused: bool,
}
struct Motion {
    from: HashMap<NodeId, Rect>,
    shift: f32,
    start: f64,
}
struct Place {
    id: NodeId,
    rect: Rect,
    depth: usize,
}
#[derive(Default)]
pub struct HubState {
    pub open: bool,
    width: Option<f32>,
    pub(crate) hubs: Vec<Hub>,
    owners: HashMap<String, String>,
    pub(crate) active: usize,
    pub(crate) folder: Option<NodeId>,
    view: View,
    searching: bool,
    query: String,
    focus_search: bool,
    selected: Option<NodeId>,
    unfolded: HashSet<NodeId>,
    edit: Option<Edit>,
    pub(crate) pictures: HashMap<(String, String), ui_kit::PreviewArt>,
    flash: Option<(NodeId, f64)>,
    motion: Option<Motion>,
    places: HashMap<NodeId, Rect>,
    details: Option<details::Details>,
    deleting: Option<NodeId>,
    /// Someone else's reservation waiting for a confirmed Break.
    breaking: Option<NodeId>,
    ui_requests: Vec<Request>,
    pub(crate) requests: Vec<Request>,
    pub(crate) visible: HashSet<NodeId>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) more: bool,
    pub(crate) limited: bool,
    pub(crate) can_create_folder: bool,
    /// Where the panel was drawn last, so a design let go over it is not inserted.
    rect: Option<Rect>,
    /// Two versions compared, open in a tab of their own.
    pub(crate) compare: Option<compare::CompareView>,
    /// A compare the server is still working on.
    pub(crate) comparing: Option<compare::Progress>,
    /// Projects kept in Git repositories, and the reviews of their changes.
    pub(crate) git: git::State,
}

/// What a Hub design carries while it is dragged to the open design.
#[derive(Clone, Debug)]
pub(crate) struct Dragged {
    hub: String,
    node: String,
    name: String,
}
enum Act {
    Show(Option<NodeId>),
    Fold(NodeId),
    Select(NodeId),
    Open(NodeId),
    Insert(NodeId),
    Drag(NodeId),
    Details(NodeId),
    Rename(NodeId),
    Delete(NodeId),
    /// Open a saved version read-only.
    OpenVersion(NodeId, String),
    /// Make a saved version current again.
    Promote(NodeId, String),
    /// Compare two versions.
    Compare(NodeId, String, String),
    Reserve(NodeId),
    /// Release this account's own reservation.
    Release(NodeId),
    /// Ask before ending someone else's reservation.
    Break(NodeId),
    /// Ask the hub's adapter for something as it stands.
    Request(Request),
    /// Open the window that links a project to a Git repository.
    LinkGit(NodeId),
    /// Unlink a project from its repository, keeping both.
    UnlinkGit(NodeId),
    /// Save the STEP kept beside a design (its data-folder path) where the person picks.
    StepDownload(NodeId, String),
}
impl HubState {
    pub(crate) fn is_searching(&self) -> bool {
        self.query().is_some()
    }
    pub(crate) fn tree_view(&self) -> bool {
        self.view == View::Tree && self.query().is_none()
    }
    fn hub(&self) -> Option<&Hub> {
        self.hubs.get(self.active)
    }
    /// What the hub shown offers (nothing when there's none).
    pub(crate) fn hub_capabilities(&self) -> provider::Capabilities {
        self.hub().map(|hub| hub.capabilities).unwrap_or_default()
    }
    pub(crate) fn identity(&self) -> Option<String> {
        self.hub().map(|hub| hub.id.clone())
    }
    fn item_key(&self, id: NodeId) -> Option<String> {
        self.hub()?.node(id).map(|node| node.key.clone())
    }
    fn query(&self) -> Option<&str> {
        Some(self.query.trim()).filter(|q| self.searching && !q.is_empty())
    }
    fn shown_view(&self) -> View {
        if self.view == View::Tree && self.query().is_some() { View::Compact } else { self.view }
    }
    fn rearrange(&mut self, now: f64) {
        self.motion = Some(Motion { from: self.places.clone(), shift: 0.0, start: now });
    }
    fn show_folder(&mut self, folder: Option<NodeId>, now: f64) {
        let Some(hub) = self.identity() else { return };
        self.query.clear();
        self.folder = folder;
        self.selected = None;
        self.details = None;
        self.edit = None;
        self.motion = Some(Motion { from: HashMap::new(), shift: 56.0, start: now });
        self.ui_requests.push(Request::Browse { hub, node: folder.and_then(|id| self.item_key(id)) });
    }
    fn switch(&mut self, index: usize, now: f64) {
        let Some(hub) = self.hubs.get(index).map(|hub| hub.id.clone()) else { return };
        self.active = index;
        self.folder = None;
        self.selected = None;
        self.details = None;
        self.deleting = None;
        self.breaking = None;
        self.edit = None;
        self.query.clear();
        self.unfolded.clear();
        self.deleting = None;
        self.breaking = None;
        self.rearrange(now);
        self.ui_requests.push(Request::Choose { hub });
    }
    fn commit(&mut self, _now: f64) -> bool {
        let Some(hub) = self.identity() else { return false };
        let Some(edit) = self.edit.as_mut() else { return true };
        let name = edit.text.trim().to_owned();
        if name.is_empty() {
            edit.error = Some(NameError::Empty);
            return false;
        }
        if name.len() > 240 || name.starts_with('.') || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')) {
            edit.error = Some(NameError::Invalid);
            return false;
        }
        let editing = edit.node;
        let request = match editing {
            Some(node) => Request::Rename { hub, node: self.item_key(node).unwrap_or_default(), name },
            None => Request::CreateFolder { hub, parent: self.folder.and_then(|id| self.item_key(id)), name },
        };
        self.ui_requests.push(request);
        self.edit = None;
        true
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
        let stride = cell + gap;
        let height = rows.len().div_ceil(columns) as f32 * stride.y;
        let place = |(i, (id, depth)): (usize, (NodeId, usize))| {
            let at = vec2((i % columns) as f32 * stride.x, (i / columns) as f32 * stride.y);
            Place { id, depth, rect: Rect::from_min_size(at.to_pos2(), cell) }
        };
        (rows.into_iter().enumerate().map(place).collect(), height)
    }
}

fn unfold(hub: &Hub, parent: Option<NodeId>, depth: usize, open: &HashSet<NodeId>, rows: &mut Vec<(NodeId, usize)>) {
    if depth >= 32 || rows.len() >= 2_000 {
        return;
    }
    for id in hub.children(parent) {
        if rows.len() >= 2_000 {
            break;
        }
        rows.push((id, depth));
        if open.contains(&id) {
            unfold(hub, Some(id), depth + 1, open, rows);
        }
    }
}
pub fn toggle(app: &mut SolveApp) {
    let _ = app.run("hub.action", serde_json::json!({"action":"toggle","visible":null}));
}
pub fn command(app: &mut SolveApp, value: &serde_json::Value) {
    let Ok(request) = serde_json::from_value::<Request>(value.clone()) else { return };
    match request {
        Request::Toggle { visible } => app.hub.open = visible.unwrap_or(!app.hub.open),
        Request::View { ref view } => {
            app.hub.view = match view.as_str() {
                "compact" => View::Compact,
                "grid" => View::Grid,
                "tree" => View::Tree,
                _ => View::Large,
            };
        }
        Request::Choose { hub } => {
            if let Some(index) = app.hub.hubs.iter().position(|item| item.id == hub) {
                app.hub.active = index;
                app.hub.folder = None;
                app.hub.selected = None;
                app.hub.details = None;
                app.hub.deleting = None;
                app.hub.breaking = None;
                app.hub.query.clear();
                app.hub.requests.push(Request::Choose { hub });
            }
        }
        Request::Browse { hub, node } => {
            if let Some(index) = app.hub.hubs.iter().position(|item| item.id == hub) {
                app.hub.active = index;
                app.hub.folder = node
                    .as_ref()
                    .and_then(|key| app.hub.hubs.get(index).and_then(|hub| hub.nodes.iter().find(|item| &item.key == key)))
                    .map(|item| item.id);
                app.hub.selected = None;
                app.hub.details = None;
                app.hub.query.clear();
                app.hub.requests.push(Request::Browse { hub, node });
            }
        }
        Request::ReleaseOnSave { on } => crate::teams::set_release_on_save(app, on),
        Request::SaveNote { note } => crate::teams::set_save_note(app, &note),
        Request::GitReviews { hub } => {
            app.hub.git.reviews_open = true;
            app.hub.details = None;
            app.hub.requests.push(Request::GitReviews { hub });
        }
        Request::Search { hub, query } => {
            app.hub.query = query.clone();
            app.hub.searching = !query.is_empty();
            app.hub.requests.push(Request::Search { hub, query });
        }
        request => app.hub.requests.push(request),
    }
}
fn search_id() -> Id {
    Id::unique("sc_hub_search")
}
fn name_id() -> Id {
    Id::unique("sc_hub_name")
}
pub(crate) fn takes_esc(hub: &HubState, ctx: &egui::Context) -> bool {
    (ctx.memory(|m| m.has_focus(search_id()) || m.has_focus(name_id())) || hub.details.is_some() || hub.deleting.is_some() || hub.breaking.is_some())
        && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}
fn animated(ctx: &egui::Context) -> bool {
    ctx.global_style().animation_time > 0.0
}

/// How far open a band of the panel (or the panel itself) is, 0 to 1.
fn opened(ctx: &egui::Context, key: &str, open: bool) -> f32 {
    let time = if animated(ctx) { OPEN_S } else { 0.0 };
    ctx.animate_bool_with_time_and_easing(Id::unique(("sc_hub", key)), open, time, egui::emath::easing::cubic_out)
}

pub(crate) fn show(app: &mut SolveApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|i| i.time);
    browser_drop(app, &ctx);
    let progress = opened(&ctx, "open", app.hub.open);
    if progress <= 0.0 {
        app.hub.details = None;
        app.hub.deleting = None;
        app.hub.breaking = None;
        return;
    }
    let t = Tokens::get();
    let room = (ui.available_width() * 0.75).max(MIN_WIDTH).min(ui.available_width());
    let full = app.hub.width.unwrap_or(WIDTH).min(room);
    let container = Container::new(&ctx, Surface::ApplicationBar);
    let panel = container.edge("sc_hub", Edge::Left).resizable(false).exact_size((full * progress).max(1.0)).show_separator_line(false);
    let mut hub = std::mem::take(&mut app.hub);
    container.show_edge(ui, panel, container.edge_frame(t.panel), |ui| {
        let outer = ui.max_rect();
        ui.expand_to_include_rect(outer);
        let body = Rect::from_min_max(pos2(outer.right() - full, outer.top()), outer.max);
        let mut inner = ui.new_child(UiBuilder::new().id_salt("sc_hub_body").max_rect(body));
        inner.set_clip_rect(outer.intersect(ui.clip_rect()));
        crate::scenario::publish_rect("hub:panel", outer);
        hub.rect = Some(outer);
        contents(app, &mut hub, &mut inner, body, now);
        edge(&mut hub, &inner, body, room);
    });
    confirm_delete(&mut hub, &ctx);
    confirm_break(&mut hub, &ctx);
    git::link_window(&mut hub, &ctx);
    let requests = std::mem::take(&mut hub.ui_requests);
    hub.requests.append(&mut app.hub.requests);
    app.hub = hub;
    for request in requests {
        if matches!(request, Request::Connect) {
            app.start("hub.connect");
            continue;
        }
        if let Ok(value) = serde_json::to_value(request)
            && let Err(error) = app.run("hub.action", value)
        {
            app.set_status(error, true);
        }
    }
    if app.hub.motion.is_some() || app.hub.flash.is_some() {
        ctx.request_repaint();
    }
}
/// A design dragged from the Hub goes into the open design through the same insert as the item's
/// menu: dropped on the view, at the point under the pointer. Returns where it will land, for
/// the view's drop mark.
pub(crate) fn view_drop(app: &mut SolveApp, ui: &Ui, rect: Rect, proj: &crate::viewport::Proj) -> Option<egui::Pos2> {
    let ctx = ui.ctx();
    if !egui::DragAndDrop::has_payload_of_type::<Dragged>(ctx) {
        return None;
    }
    let over_hub = |p: &egui::Pos2| app.hub.rect.is_some_and(|r| r.contains(*p));
    let pos = ctx.pointer_hover_pos().filter(|p| rect.contains(*p) && !over_hub(p) && !crate::shell::covered(app, *p))?;
    let at = crate::parts_library::drop_point(app, proj, pos);
    if ctx.input(|i| i.pointer.primary_released())
        && let Some(dragged) = egui::DragAndDrop::take_payload::<Dragged>(ctx)
    {
        insert(app, &dragged, Some([at.x, at.y, at.z]));
    }
    proj.to_screen(at)
}

/// While a Hub design is dragged: its name by the pointer, and the Browser lit when it would take
/// it. Let go over the Browser, it goes in at the origin.
fn browser_drop(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ctx) else { return };
    crate::parts_library::drag_chip(ctx, &dragged.name);
    let Some(browser) = app.shell.browser.filter(|_| app.ui.show_browser && !app.home.open) else { return };
    if !ctx.pointer_hover_pos().is_some_and(|p| browser.contains(p)) {
        return;
    }
    let t = Tokens::get();
    ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("sc_hub_drop"))).rect_stroke(
        browser,
        t.radius_md,
        Stroke::new(2.0, t.accent),
        egui::StrokeKind::Inside,
    );
    if ctx.input(|i| i.pointer.primary_released())
        && let Some(dragged) = egui::DragAndDrop::take_payload::<Dragged>(ctx)
    {
        insert(app, &dragged, None);
    }
}

fn insert(app: &mut SolveApp, dragged: &Dragged, at: Option<[f64; 3]>) {
    let request = Request::Insert { hub: dragged.hub.clone(), node: dragged.node.clone(), document: Some(app.session.uid), at };
    if let Ok(value) = serde_json::to_value(request)
        && let Err(error) = app.run("hub.action", value)
    {
        app.set_status(error, true);
    }
}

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
    footer(hub, ui, foot);
    rest.max.y = foot.top();
    rest = rest.shrink2(vec2(t.space_12, 0.0));
    if hub.hubs.is_empty() {
        let mut empty = ui.new_child(UiBuilder::new().max_rect(rest));
        ui_kit::text(&mut empty, tr!("hub.connect_hint"), ui_kit::Text::Inline);
        if ui_kit::button(&mut empty, tr!("library.connect"), ui_kit::Button::Primary).clicked() {
            app.start("hub.connect");
        }
        return;
    }
    let searching = opened(&ctx, "search", hub.searching);
    if searching > 0.0 {
        let mut row = band(ui, &mut rest, (t.control_height + t.space_12) * searching, "search");
        row.set_opacity(searching);
        search(hub, &mut row, now);
    }
    ui_kit::scope(&mut band(ui, &mut rest, t.control_height + t.space_14, "actions"), |ui| actions(hub, ui, now));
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
    if let Some(error) = &hub.error {
        let mut row = band(ui, &mut rest, t.control_height * 2.0, "error");
        row.label(error);
    }
    if hub.git.reviews_open {
        let mut view = ui.new_child(
            UiBuilder::new().id_salt("git_reviews").max_rect(rest.shrink2(vec2(0.0, t.space_4))).layout(egui::Layout::top_down(egui::Align::Min)),
        );
        git::reviews(hub, &mut view);
        return;
    }
    if let Some(project) = git::linked(hub).cloned() {
        if hub.git.asked.insert(project.key.clone())
            && let Some(id) = hub.identity()
        {
            hub.ui_requests.push(Request::GitStatus { hub: id, node: project.key.clone() });
        }
        rest.min.y += t.space_4;
        let height = git::height(hub, &project);
        let mut area = band(ui, &mut rest, height, "git_status");
        git::status_area(hub, &mut area, &project);
    }
    rest.min.y = (rest.min.y + t.space_4).min(rest.max.y);
    let mut list = ui.new_child(UiBuilder::new().id_salt("list").max_rect(rest.with_max_x(rest.max.x + items::SCROLL_BAR)));
    match items::show(app, hub, &mut list, now) {
        Some(Act::Show(folder)) => hub.show_folder(folder, now),
        Some(Act::Fold(node)) => {
            hub.folder = Some(node);
            hub.selected = Some(node);
            hub.rearrange(now);
            if !hub.unfolded.remove(&node) {
                hub.unfolded.insert(node);
                if let Some(hub_id) = hub.identity() {
                    hub.ui_requests.push(Request::Browse { hub: hub_id, node: hub.item_key(node) });
                }
            }
        }
        Some(Act::Select(node)) => hub.selected = Some(node),
        Some(Act::Open(node)) => {
            if let Some(hub_id) = hub.identity() {
                hub.ui_requests.push(Request::Open { hub: hub_id, node: hub.item_key(node).unwrap_or_default(), document: Some(app.session.uid) });
            }
        }
        Some(Act::Insert(node)) => {
            if let Some(hub_id) = hub.identity() {
                hub.ui_requests.push(Request::Insert {
                    hub: hub_id,
                    node: hub.item_key(node).unwrap_or_default(),
                    document: Some(app.session.uid),
                    at: None,
                });
            }
        }
        Some(Act::Drag(node)) => {
            if let (Some(hub_id), Some(item)) = (hub.identity(), hub.hub().and_then(|h| h.node(node))) {
                egui::DragAndDrop::set_payload(&ctx, Dragged { hub: hub_id, node: item.key.clone(), name: item.name.clone() });
            }
        }
        Some(Act::Details(node)) => {
            let shown = hub.details.take().is_some_and(|d| d.node == node);
            hub.selected = Some(node);
            hub.details = (!shown).then(|| details::Details { node, since: now, tab: details::Tab::default(), picked: Vec::new() });
            if let Some(hub_id) = hub.identity() {
                hub.ui_requests.push(Request::Details { hub: hub_id, node: hub.item_key(node).unwrap_or_default() });
            }
        }
        Some(Act::Rename(node)) => {
            let text = hub.hub().and_then(|h| h.node(node)).map(|n| n.name.clone()).unwrap_or_default();
            hub.selected = Some(node);
            hub.edit = Some(Edit { node: Some(node), text, error: None, focused: false });
        }
        Some(Act::Delete(node)) => hub.deleting = Some(node),
        Some(Act::Break(node)) => hub.breaking = Some(node),
        Some(Act::Request(request)) => hub.ui_requests.push(request),
        Some(Act::LinkGit(node)) => {
            hub.git.linking = Some(git::Linking { node, ..Default::default() });
            hub.git.repos = None;
            if let Some(id) = hub.identity() {
                hub.ui_requests.push(Request::GitHosts { hub: id });
            }
        }
        Some(Act::UnlinkGit(node)) => {
            if let (Some(id), Some(key)) = (hub.identity(), hub.item_key(node)) {
                hub.ui_requests.push(Request::GitUnlink { hub: id, node: key });
            }
        }
        Some(Act::StepDownload(node, step)) => {
            if let (Some(hub_id), Some(key)) = (hub.identity(), hub.item_key(node)) {
                let name = step.rsplit('/').next().unwrap_or(&step).to_owned();
                app.pick_save(&name, &["step"], move |app, path| {
                    let Some(path) = path else { return };
                    if let Ok(value) = serde_json::to_value(Request::StepDownload { hub: hub_id, node: key, path })
                        && let Err(error) = app.run("hub.action", value)
                    {
                        app.set_status(error, true);
                    }
                });
            }
        }
        Some(act @ (Act::OpenVersion(..) | Act::Promote(..) | Act::Compare(..) | Act::Reserve(_) | Act::Release(_))) => {
            if let Some(request) = version_request(hub, act, app.session.uid) {
                hub.ui_requests.push(request);
            }
        }
        None => {}
    }
}
/// What a version or reservation action on the card asks the hub's adapter to do.
fn version_request(hub: &HubState, act: Act, document: u64) -> Option<Request> {
    let id = hub.identity()?;
    let key = |node: NodeId| hub.item_key(node);
    Some(match act {
        Act::OpenVersion(node, version) => Request::OpenVersion { hub: id, node: key(node)?, version, document: Some(document) },
        Act::Promote(node, version) => Request::Promote { hub: id, node: key(node)?, version },
        Act::Compare(node, from, to) => Request::Compare { hub: id, node: key(node)?, from, to },
        Act::Reserve(node) => Request::Reserve { hub: id, node: key(node)? },
        Act::Release(node) => Request::Release { hub: id, node: key(node)? },
        _ => return None,
    })
}
fn header(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0, t.panel_header);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, t.primary_border(t.border));
    let side = t.form_close_size;
    let button =
        |n: f32| Rect::from_center_size(pos2(rect.right() - t.space_12 - side * (n + 0.5) - t.space_2 * n, rect.center().y), Vec2::splat(side));

    if ui_kit::icon_button_at(ui, button(0.0), "close", tr!("hub.close")).clicked() {
        hub.ui_requests.push(Request::Toggle { visible: Some(false) });
    }
    crate::scenario::publish_target("hub:close", button(0.0));
    if ui_kit::icon_button_colored(ui, button(1.0), "zoom", tr!("hub.search"), hub.searching.then_some(t.accent)).clicked() {
        hub.searching = !hub.searching;
        hub.rearrange(now);
        hub.focus_search = hub.searching;
    }
    crate::scenario::publish_target("hub:search_toggle", button(1.0));
    if refresh_button(ui, button(2.0), hub.loading.then_some(now)).clicked()
        && let Some(id) = hub.identity()
    {
        hub.git.asked.clear();
        hub.ui_requests.push(Request::Refresh { hub: id });
    }
    crate::scenario::publish_target("hub:refresh", button(2.0));
    crate::scenario::publish_target("hub:sync", button(2.0));

    let Some(name) = hub.hub().map(|h| h.name.clone()) else { return };
    let font = ui_kit::type_face::semibold(t.font_heading);
    let (icon, chevron) = (16.0, 12.0);
    let natural = ui.painter().layout_no_wrap(name.to_string(), font.clone(), t.text).size().x;
    let left = rect.left() + t.space_8;
    let width = (natural + icon + chevron + t.space_24 + t.space_2).min(button(2.0).left() - t.space_8 - left).max(0.0);
    let title = Rect::from_min_size(pos2(left, rect.center().y - 14.0), vec2(width, 28.0));
    let response = ui.interact(title, Id::unique("sc_hub_title"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    crate::scenario::publish_target("hub:switch", title);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(title, t.control_radius, t.hover);
    }
    let icon = Rect::from_center_size(pos2(title.left() + t.space_4 + icon / 2.0, title.center().y), Vec2::splat(icon));
    crate::icons::paint_ink(ui.painter(), icon, "hub", t.accent);
    if let Some(count) = hub.hub().map(|h| h.attention).filter(|n| *n > 0) {
        ui_kit::attention_mark(ui.painter(), icon, Some(count));
    }
    let chevron = Rect::from_center_size(pos2(title.right() - t.space_6 - chevron / 2.0, title.center().y), Vec2::splat(chevron));
    ui_kit::dropdown_indicator(ui.painter(), chevron, t.text_dim);
    let text = Rect::from_min_max(pos2(icon.right() + t.space_8, title.top()), pos2(chevron.left() - t.space_2, title.bottom()));
    ui_kit::paint_text(ui, text, &name, font, t.text, false);
    let entry = |(i, h): (usize, &Hub)| {
        let id = format!("hub:to:{i}");
        Item::action(&id, &h.name, "hub").checked(i == hub.active).alias(&id)
    };
    let mut hubs: Vec<Item> = hub.hubs.iter().enumerate().map(entry).collect();
    hubs.push(Item::sep());
    hubs.push(Item::action("hub:connect", tr!("library.connect"), "settings").alias("hub:connect"));
    if let Some(picked) = Menu::button_items(&response, &hubs) {
        if picked.id == "hub:connect" {
            hub.ui_requests.push(Request::Connect);
        } else if let Some(index) = hubs.iter().position(|item| item.id == picked.id) {
            hub.switch(index, now);
        }
    }
    response.backing_on_hover_text(tr!("hub.switch"));
}

fn refresh_button(ui: &Ui, rect: Rect, running: Option<f64>) -> Response {
    let t = Tokens::get();
    let response = ui.interact(rect, Id::unique("sc_hub_sync"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, running.is_none(), tr!("hub.refresh")));
    if response.hovered() {
        ui.painter().rect_filled(rect, t.control_radius, t.hover);
    }
    let ink = match running {
        Some(_) => t.accent,
        None if response.hovered() || response.has_focus() => t.form_ink,
        None => t.form_dim,
    };
    turning_arrows(ui, rect.center(), rect.width() * 0.25, running, Stroke::new(1.5, ink));
    response.backing_on_hover_text(tr!("hub.refresh"))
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
    let response = ui_kit::bounded_search_field(ui, search_id(), &mut hub.query, tr!("hub.search_hint"), 256);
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
    if hub.query != before
        && let Some(id) = hub.identity()
    {
        hub.ui_requests.push(Request::Search { hub: id, query: hub.query.clone() });
    }
}

fn actions(hub: &mut HubState, ui: &mut Ui, now: f64) {
    let t = Tokens::get();
    ui.spacing_mut().item_spacing.x = t.space_6;
    if ui.available_width() > t.control_height * 12.0 {
        let upload = ui_kit::button(ui, tr!("hub.upload"), ui_kit::Button::Enabled(false));
        crate::scenario::publish_target("hub:upload", upload.rect);
        upload.backing_on_disabled_hover_text(tr!("hub.unsupported"));
    }
    let new = ui_kit::button(ui, tr!("hub.new_folder"), ui_kit::Button::Enabled(hub.can_create_folder && !hub.loading));
    crate::scenario::publish_target("hub:new_folder", new.rect);
    if new.clicked() {
        hub.edit = Some(Edit { node: None, text: String::new(), error: None, focused: false });
    }
    if hub.hub().is_some_and(|h| h.capabilities.git)
        && let Some(id) = hub.identity()
    {
        let reviews = ui_kit::button(ui, tr!("hub.git_reviews_button"), ui_kit::Button::Enabled(!hub.git.reviews_open))
            .backing_on_hover_text(tr!("hub.git_reviews_tip"));
        crate::scenario::publish_target("hub:git_reviews_open", reviews.rect);
        if reviews.clicked() {
            hub.ui_requests.push(Request::GitReviews { hub: id });
        }
    }
    ui.horizontal_wrapped(|ui| {
        let mut picked = View::ALL.iter().position(|view| *view == hub.view).unwrap_or(0);
        let labels = [tr!("hub.view_large"), tr!("hub.view_compact"), tr!("hub.view_grid"), tr!("hub.view_tree")];
        if ui_kit::segmented(
            ui,
            &mut picked,
            &labels,
            ui_kit::Segments {
                compact: true,
                targets: &["hub:view_large", "hub:view_compact", "hub:view_grid", "hub:view_tree"],
                glyphs: Some(&view_glyph),
                ..Default::default()
            },
        ) && let Some(view) = View::ALL.get(picked)
        {
            hub.view = *view;
            hub.rearrange(now);
            let view = match view {
                View::Large => "large",
                View::Compact => "compact",
                View::Grid => "grid",
                View::Tree => "tree",
            };
            hub.ui_requests.push(Request::View { view: view.into() });
        }
    });
}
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
        let found = if n == 1 { tr!("hub.found_one", hub = &active.name) } else { tr!("hub.found", n = &n.to_string(), hub = &active.name) };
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
        ui.label(egui::RichText::new(&active.name).font(ui_kit::type_face::semibold(t.font_label)).color(t.text));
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
        ui_kit::icons::glyphs::breadcrumb(ui.painter(), chevron.center(), t.text_dim);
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
    let response = ui_kit::bounded_cell_editor(&mut field, name_id(), &mut edit.text, hint, edit.error.is_some(), 240);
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
        NameError::Invalid => tr!("hub.name_invalid"),
    }
}

fn footer(hub: &mut HubState, ui: &mut Ui, rect: Rect) {
    let t = Tokens::get();
    ui.painter().rect_filled(rect, 0, t.panel_header);
    ui.painter().hline(rect.x_range(), rect.top() + 0.5, t.primary_border(t.border));
    let (text, unread) = hub
        .hub()
        .map(|active| {
            let label = if hub.loading {
                tr!("hub.loading")
            } else {
                match active.connection {
                    Connection::Connected => tr!("hub.connected"),
                    Connection::Disconnected => tr!("library.disconnected_status"),
                    Connection::Expired => tr!("library.session_expired_status"),
                    Connection::SignedOut => tr!("library.signed_out"),
                }
            };
            (label, active.attention)
        })
        .unwrap_or((tr!("hub.connect_hint"), 0));
    let mut row =
        ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(t.space_8, t.space_2))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.label(egui::RichText::new(text).size(t.font_small));
    if hub.hub().is_some_and(|hub| matches!(hub.connection, Connection::SignedOut | Connection::Expired))
        && ui_kit::button(&mut row, tr!("library.sign_in"), ui_kit::Button::Small).clicked()
    {
        hub.ui_requests.push(Request::Connect);
    }
    if unread > 0
        && ui_kit::button(&mut row, tr!("hub.unread", n = &unread.to_string()), ui_kit::Button::Small).clicked()
        && let Some(id) = hub.identity()
    {
        hub.ui_requests.push(Request::Notifications { hub: id });
    }
    if hub.more
        && ui_kit::button(&mut row, tr!("library.load_more"), ui_kit::Button::Enabled(!hub.loading)).clicked()
        && let Some(id) = hub.identity()
    {
        hub.ui_requests.push(Request::More { hub: id });
    }
    if hub.limited {
        row.label(tr!("hub.limit"));
    }
    crate::scenario::publish_rect("hub:status", rect);
}
fn confirm_delete(hub: &mut HubState, ctx: &egui::Context) {
    let Some(node_id) = hub.deleting else { return };
    let Some((id, name)) = hub.hub().and_then(|h| h.node(node_id).map(|n| (h.id.clone(), n.name.clone()))) else {
        hub.deleting = None;
        return;
    };
    let (closed, action) = ui_kit::Confirm::new(Id::unique("sc_hub_delete"), "delete", tr!("hub.delete"))
        .tone(ui_kit::Tone::Danger)
        .actions(tr!("hub.delete"), tr!("ui.cancel"), None)
        .show(ctx, true, |ui| {
            ui.label(&name);
        });
    if action == ui_kit::Action::Ok {
        hub.ui_requests.push(Request::Delete { hub: id, node: hub.item_key(node_id).unwrap_or_default() });
    }
    if closed || action != ui_kit::Action::None {
        hub.deleting = None;
    }
}
/// Breaking someone else's reservation says whose it is and what follows before it's sent.
fn confirm_break(hub: &mut HubState, ctx: &egui::Context) {
    let Some(node_id) = hub.breaking else { return };
    let Some((id, prompt)) = hub.hub().and_then(|h| h.node(node_id).and_then(view_state::break_prompt).map(|p| (h.id.clone(), p))) else {
        hub.breaking = None;
        return;
    };
    let (closed, action) = ui_kit::Confirm::new(Id::unique("sc_hub_break"), "close", &prompt.title)
        .tone(ui_kit::Tone::Danger)
        .actions(tr!("hub.break_reservation"), tr!("ui.cancel"), None)
        .show(ctx, true, |ui| {
            ui.add(egui::Label::new(&prompt.body).wrap());
            crate::scenario::publish_rect("hub:break_confirm", ui.min_rect());
        });
    if action == ui_kit::Action::Ok
        && let Some(node) = hub.item_key(node_id)
    {
        hub.ui_requests.push(Request::Release { hub: id, node });
    }
    if closed || action != ui_kit::Action::None {
        hub.breaking = None;
    }
}
#[cfg(test)]
mod tests;

/// Replace one provider's catalog without borrowing another provider's navigation or requests.
pub(crate) fn install_provider(state: &mut HubState, provider: &str, hubs: Vec<Hub>, active: Option<&str>) {
    state.pictures.retain(|(hub, _), _| state.owners.get(hub).is_some_and(|owner| owner != provider));
    let previous = state.identity();
    let old_keys = state.hub().map(|hub| hub.nodes.iter().map(|node| (node.id, node.key.clone())).collect::<HashMap<_, _>>()).unwrap_or_default();
    let previous_owner = previous.as_ref().and_then(|id| state.owners.get(id)).cloned();
    state.hubs.retain(|hub| state.owners.get(&hub.id).is_none_or(|owner| owner != provider));
    state.owners.retain(|_, owner| owner != provider);
    for hub in hubs {
        if state.owners.get(&hub.id).is_some_and(|owner| owner != provider) {
            continue;
        }
        state.owners.insert(hub.id.clone(), provider.into());
        state.hubs.push(hub);
    }
    let wanted = if previous_owner.as_deref().is_some_and(|owner| owner != provider) { previous.as_deref() } else { active.or(previous.as_deref()) };
    state.active = wanted.and_then(|id| state.hubs.iter().position(|hub| hub.id == id)).unwrap_or(0);
    if previous != state.identity() {
        state.selected = None;
        state.details = None;
        state.deleting = None;
        state.breaking = None;
        state.folder = None;
        state.unfolded.clear();
        state.edit = None;
        state.git = git::State::default();
    }
    let visible = state
        .hub()
        .map(|hub| hub.nodes.iter().filter(|node| old_keys.get(&node.id) == Some(&node.key)).map(|node| node.id).collect::<HashSet<_>>())
        .unwrap_or_default();
    state.deleting = state.deleting.filter(|id| visible.contains(id));
    state.breaking = state.breaking.filter(|id| visible.contains(id));
    if state.edit.as_ref().and_then(|edit| edit.node).is_some_and(|id| !visible.contains(&id)) {
        state.edit = None;
    }
    state.selected = state.selected.filter(|id| visible.contains(id));
    state.folder = state.folder.filter(|id| visible.contains(id));
    state.details = state.details.take().filter(|details| visible.contains(&details.node));
}
pub(crate) fn take_requests(state: &mut HubState, provider: &str) -> Vec<Request> {
    let mut picked = Vec::new();
    for request in std::mem::take(&mut state.requests) {
        match request.hub().and_then(|id| state.owners.get(id)) {
            Some(owner) if owner == provider => picked.push(request),
            Some(_) => state.requests.push(request),
            None => {}
        }
    }
    picked
}

/// The same catalog and keys the panel uses, without a backend operation or credential.
pub(crate) fn inspect(state: &HubState) -> serde_json::Value {
    let hubs=state.hubs.iter().map(|hub|{
        let items=hub.nodes.iter().map(|node|serde_json::json!({
            "id":node.key,"parent":node.parent.and_then(|id|hub.node(id)).map(|parent|&parent.key),"name":node.name,
            "kind":match node.kind{provider::Kind::Folder=>"folder",provider::Kind::Design{..}=>"design",provider::Kind::Drawing=>"drawing",provider::Kind::File=>"file"},
            "can":node.abilities,"owner":node.owner,"modified":node.modified.map(|provider::Saved::Timestamp(time)|time),"size":node.size,"location":node.location,
        })).collect::<Vec<_>>();
        serde_json::json!({"id":hub.id,"name":hub.name,"connection":match hub.connection{Connection::Connected=>"connected",Connection::Disconnected=>"disconnected",Connection::SignedOut=>"signed_out",Connection::Expired=>"expired"},"attention":hub.attention,"capabilities":hub.capabilities,"items":items})
    }).collect();
    serde_json::to_value(solidcraft_engine::schema::hub::Inspection {
        visible: state.open,
        active: state.identity(),
        folder: state.folder.and_then(|id| state.item_key(id)),
        view: match state.view {
            View::Large => "large",
            View::Compact => "compact",
            View::Grid => "grid",
            View::Tree => "tree",
        }
        .into(),
        loading: state.loading,
        more: state.more,
        limited: state.limited,
        error: state.error.clone(),
        hubs,
    })
    .unwrap_or_else(|_| serde_json::json!({"hubs":[]}))
}
