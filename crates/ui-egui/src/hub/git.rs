//! The Git panels of the Hub: the status area of a linked project, the conflict card of a file,
//! the link window and the list of changes waiting for review. They only draw what
//! [`super::view_state`] works out and send its requests; the calls and replies are in
//! `solidcraft_engine::schema::hub_git`.
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Ui, Vec2, pos2, vec2};
use solidcraft_theme::Tokens;

use super::provider::{Node, Request};
use super::view_state::{self as view, Tone};
use super::{Act, HubState};
use crate::ui_kit::{self, BackingTooltipExt as _};

pub use solidcraft_engine::schema::hub_git::{Host, ItemGit, Repos, Reviews, Status};
pub(crate) use view::{Linking, State, outcome};

/// The folder shown when it's a project linked to a repository.
pub(super) fn linked(hub: &HubState) -> Option<&Node> {
    hub.hub()?.node(hub.folder?).filter(|node| node.is_folder() && node.git.is_some())
}

pub(super) fn ink(tone: Tone) -> Color32 {
    let t = Tokens::get();
    match tone {
        Tone::Dim => t.text_dim,
        Tone::Text => t.text,
        Tone::Warn => t.warning,
        Tone::Error => t.form_error,
        Tone::Good => t.form_success,
    }
}
fn view_of(hub: &HubState, node: &Node) -> view::StatusView {
    let link = node.git.clone().unwrap_or_default();
    view::status_view(&link, hub.git.statuses.get(&node.key), hub.git.results.get(&node.key), hub.git.busy.is_some())
}

/// How tall the status area of `node` is.
pub(super) fn height(hub: &HubState, node: &Node) -> f32 {
    let t = Tokens::get();
    let n = view_of(hub, node).lines.len() as f32;
    t.space_8 * 2.0 + 20.0 + n * (t.font_small + t.space_4) + t.space_6 + t.control_height + t.space_8
}

/// The small Git mark: a branch, two commits on it and one off it.
pub(crate) fn paint_mark(painter: &egui::Painter, centre: Pos2, size: f32, ink: Color32) {
    let s = size / 16.0;
    let at = |x: f32, y: f32| centre + vec2(x * s, y * s);
    let stroke = Stroke::new(1.4 * s.max(0.75), ink);
    painter.line_segment([at(-3.5, -5.0), at(-3.5, 5.0)], stroke);
    painter.add(egui::epaint::QuadraticBezierShape::from_points_stroke(
        [at(-3.5, 2.5), at(3.5, 2.5), at(3.5, -2.5)],
        false,
        Color32::TRANSPARENT,
        stroke,
    ));
    for (x, y) in [(-3.5, -5.0), (-3.5, 5.0), (3.5, -3.5)] {
        painter.circle(at(x, y), 1.9 * s, ink, Stroke::NONE);
    }
}

/// The status area of a linked project: where it stands with the repository, and Sync and Pull.
pub(super) fn status_area(hub: &mut HubState, ui: &mut Ui, node: &Node) {
    let t = Tokens::get();
    let Some(id) = hub.identity() else { return };
    let rect = ui.max_rect();
    crate::scenario::publish_rect("hub:git_status", rect);
    ui.painter().rect(rect, t.radius_md, t.card_fill, t.control_border_stroke(t.border), egui::StrokeKind::Inside);
    let inner = rect.shrink(t.space_8);
    let shown = view_of(hub, node);
    let mark = Rect::from_min_size(inner.min, Vec2::splat(18.0));
    paint_mark(ui.painter(), mark.center(), 16.0, t.accent);
    let right =
        ui.painter().text(pos2(inner.right(), mark.center().y), Align2::RIGHT_CENTER, &shown.host, FontId::proportional(t.font_small), t.text_dim);
    let head = Rect::from_min_max(pos2(mark.right() + t.space_6, mark.top()), pos2(right.left() - t.space_6, mark.bottom()));
    ui_kit::paint_text(ui, head, &shown.title, ui_kit::type_face::semibold(t.font_label), t.text, false);
    let mut y = mark.bottom() + t.space_2;
    for (text, tone) in &shown.lines {
        let line = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), t.font_small + t.space_4));
        ui_kit::paint_text(ui, line, text, FontId::proportional(t.font_small), ink(*tone), false);
        y = line.bottom();
    }
    let controls = Rect::from_min_max(pos2(inner.left(), y + t.space_6), pos2(inner.right(), y + t.space_6 + t.control_height));
    let mut row = ui
        .new_child(egui::UiBuilder::new().id_salt("sc_hub_git_controls").max_rect(controls).layout(egui::Layout::right_to_left(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = t.space_6;
    let pull = ui_kit::button(&mut row, tr!("hub.git_pull"), ui_kit::Button::Enabled(shown.can_pull)).backing_on_hover_text(tr!("hub.git_pull_tip"));
    crate::scenario::publish_target("hub:git_pull", pull.rect);
    if shown.can_pull && pull.clicked() {
        hub.ui_requests.push(Request::GitPull { hub: id.clone(), node: node.key.clone() });
    }
    let sync = ui_kit::button(&mut row, tr!("hub.git_sync"), if shown.can_sync { ui_kit::Button::Primary } else { ui_kit::Button::Enabled(false) })
        .backing_on_hover_text(tr!("hub.git_sync_tip"));
    crate::scenario::publish_target("hub:git_sync", sync.rect);
    if shown.can_sync {
        let (enter, _) = ui_kit::text_field(&mut row, &mut hub.git.message, tr!("hub.git_message_hint"));
        view::bound_note(&mut hub.git.message);
        if sync.clicked() || enter {
            hub.ui_requests.push(Request::GitSync { hub: id, node: node.key.clone(), message: view::save_note(&hub.git.message) });
        }
    }
}

/// A file's Git rows in its card: its conflict with what can settle it, its lock in Git, and what
/// isn't in Git yet.
pub(super) fn summary(hub: &HubState, ui: &mut Ui, node: &Node) -> Option<Act> {
    let t = Tokens::get();
    let mut act = None;
    if let Some(conflict) = view::conflict_view(node) {
        egui::Frame::new()
            .fill(t.warning.gamma_multiply(0.12))
            .stroke(Stroke::new(1.0, t.warning))
            .corner_radius(t.radius_md)
            .inner_margin(t.space_8)
            .show(ui, |ui| {
                crate::scenario::publish_rect("hub:git_conflict", ui.max_rect());
                ui.label(egui::RichText::new(conflict.title).font(ui_kit::type_face::semibold(t.font_label)).color(t.text));
                for line in conflict.theirs.iter().map(String::as_str).chain(conflict.deleted) {
                    ui.add(egui::Label::new(egui::RichText::new(line).size(t.font_small).color(t.text_dim)).wrap());
                }
                let Some(id) = hub.identity() else { return };
                ui.horizontal_wrapped(|ui| {
                    for choice in &conflict.choices {
                        let r = ui_kit::button(ui, choice.label, if choice.enabled { ui_kit::Button::Small } else { ui_kit::Button::Enabled(false) })
                            .backing_on_hover_text(choice.tip);
                        crate::scenario::publish_target(choice.handle, r.rect);
                        if choice.enabled && r.clicked() {
                            act = Some(Act::Request(view::resolve_request(&id, node, choice.choice)));
                        }
                    }
                    let r = ui_kit::button(
                        ui,
                        tr!("hub.git_compare"),
                        if conflict.compare.is_some() { ui_kit::Button::Small } else { ui_kit::Button::Enabled(false) },
                    )
                    .backing_on_hover_text(tr!("hub.git_compare_tip"));
                    crate::scenario::publish_target("hub:git_compare", r.rect);
                    if let Some(current) = &conflict.compare
                        && r.clicked()
                    {
                        act = Some(Act::Request(view::compare_theirs_request(&id, node, current)));
                    }
                });
            });
        ui.add_space(t.space_6);
    }
    for row in view::git_rows(node) {
        ui_kit::value_row(ui, tr!("hub.git_label"), &row);
    }
    act
}

/// The changes waiting for review: who, which files, since when, how it stands, and what this
/// account may do with each.
pub(super) fn reviews(hub: &mut HubState, ui: &mut Ui) {
    let t = Tokens::get();
    let Some(id) = hub.identity() else { return };
    crate::scenario::publish_rect("hub:git_reviews", ui.max_rect());
    ui.horizontal(|ui| {
        let back = ui_kit::button(ui, tr!("hub.git_reviews_back"), ui_kit::Button::Small);
        crate::scenario::publish_target("hub:git_reviews_back", back.rect);
        if back.clicked() {
            hub.git.reviews_open = false;
        }
        ui.label(egui::RichText::new(tr!("hub.git_reviews_title")).font(ui_kit::type_face::semibold(t.font_heading)).color(t.text));
    });
    ui.add_space(t.space_6);
    let Some(list) = hub.git.reviews.clone() else {
        ui.label(egui::RichText::new(tr!("hub.git_status_loading")).color(t.text_dim));
        return;
    };
    if list.is_empty() {
        ui.label(egui::RichText::new(tr!("hub.git_reviews_none")).color(t.text_dim));
        return;
    }
    egui::ScrollArea::vertical().id_salt("sc_hub_git_reviews").auto_shrink([false, false]).show(ui, |ui| {
        for review in &list {
            let shown = view::review_view(review);
            egui::Frame::new().fill(t.card_fill).stroke(t.control_border_stroke(t.border)).corner_radius(t.radius_md).inner_margin(t.space_8).show(
                ui,
                |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(egui::RichText::new(&shown.by).font(ui_kit::type_face::semibold(t.font_label)).color(t.text));
                    ui.label(egui::RichText::new(&shown.place).size(t.font_small).color(t.text_dim));
                    ui.add(egui::Label::new(egui::RichText::new(&shown.state.0).size(t.font_small).color(ink(shown.state.1))).wrap());
                    for (name, path) in &shown.files {
                        ui.horizontal(|ui| {
                            let r = ui_kit::button(ui, tr!("hub.git_compare"), ui_kit::Button::Small)
                                .backing_on_hover_text(tr!("hub.git_review_compare_tip"));
                            crate::scenario::publish_target(&format!("hub:git_review_compare:{name}"), r.rect);
                            if r.clicked() {
                                hub.ui_requests.push(Request::GitReviewCompare {
                                    hub: id.clone(),
                                    file: path.clone(),
                                    branch: review.branch.clone(),
                                });
                            }
                            ui.label(egui::RichText::new(name).size(t.font_label).color(t.text));
                        });
                    }
                    if let Some(blocked) = &shown.blocked {
                        ui.add(egui::Label::new(egui::RichText::new(blocked).size(t.font_small).color(t.warning)).wrap());
                    }
                    if shown.send_back {
                        let note = hub.git.notes.entry(review.branch.clone()).or_default();
                        ui_kit::text_field(ui, note, tr!("hub.git_send_back_hint"));
                    }
                    let note = hub.git.notes.get(&review.branch).cloned();
                    let sendable = view::review_request(&id, review, "send_back", note.as_deref()).is_some();
                    let mut decision = None;
                    ui.horizontal_wrapped(|ui| {
                        if let Some(ok) = shown.approve {
                            let r =
                                ui_kit::button(ui, tr!("hub.git_approve"), if ok { ui_kit::Button::Primary } else { ui_kit::Button::Enabled(false) })
                                    .backing_on_hover_text(tr!("hub.git_approve_tip"));
                            crate::scenario::publish_target("hub:git_approve", r.rect);
                            if r.clicked() {
                                decision = Some("approve");
                            }
                        }
                        if shown.send_back {
                            let r = ui_kit::button(ui, tr!("hub.git_send_back"), ui_kit::Button::Enabled(sendable))
                                .backing_on_hover_text(tr!("hub.git_send_back_tip"));
                            crate::scenario::publish_target("hub:git_send_back", r.rect);
                            if r.clicked() {
                                decision = Some("send_back");
                            }
                        }
                        if shown.withdraw {
                            let r = ui_kit::button(ui, tr!("hub.git_withdraw"), ui_kit::Button::DangerOutlined)
                                .backing_on_hover_text(tr!("hub.git_withdraw_tip"));
                            crate::scenario::publish_target("hub:git_withdraw", r.rect);
                            if r.clicked() {
                                decision = Some("withdraw");
                            }
                        }
                    });
                    if let Some(request) = decision.and_then(|d| view::review_request(&id, review, d, note.as_deref())) {
                        hub.ui_requests.push(request);
                    }
                },
            );
            ui.add_space(t.space_6);
        }
    });
}

/// The window that links a project to a repository: the host, its repositories, a branch.
pub(super) fn link_window(hub: &mut HubState, ctx: &egui::Context) {
    let Some(mut linking) = hub.git.linking.clone() else { return };
    let Some(id) = hub.identity() else {
        hub.git.linking = None;
        return;
    };
    let Some(project) = hub.hub().and_then(|h| h.node(linking.node)).map(|n| (n.key.clone(), n.name.clone())) else {
        hub.git.linking = None;
        return;
    };
    let t = Tokens::get();
    let title = tr!("hub.git_link_title", name = &project.1);
    let mut asked = None;
    let (closed, action) = ui_kit::Window::new(egui::Id::unique("sc_hub_git_link"), "hub", &title)
        .actions(tr!("hub.git_link"), tr!("ui.cancel"), None)
        .fields()
        .show(ctx, true, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(tr!("hub.git_link_intro")).size(t.font_small).color(t.text_dim)).wrap());
            ui.add_space(t.space_6);
            ui_kit::section_heading(ui, tr!("hub.git_host"));
            match &hub.git.hosts {
                None => {
                    ui.label(egui::RichText::new(tr!("hub.git_status_loading")).color(t.text_dim));
                }
                Some(hosts) if hosts.is_empty() => {
                    ui.label(egui::RichText::new(tr!("hub.git_no_hosts")).color(t.text_dim));
                }
                Some(hosts) => {
                    let labels: Vec<&str> = hosts.iter().map(Host::label).collect();
                    let current = linking.host.as_ref().and_then(|h| hosts.iter().position(|x| &x.id == h));
                    let mut shown = current.unwrap_or(0);
                    ui_kit::dropdown(ui, "sc_hub_git_host", &mut shown, &labels);
                    if current != Some(shown)
                        && let Some(host) = hosts.get(shown)
                    {
                        linking.host = Some(host.id.clone());
                        linking.repo = None;
                        asked = Some(Request::GitRepos { hub: id.clone(), node: project.0.clone(), host: host.id.clone() });
                    }
                }
            }
            ui.add_space(t.space_6);
            ui_kit::section_heading(ui, tr!("hub.git_repository"));
            let repos = hub.git.repos.as_ref().filter(|r| linking.host.as_deref() == Some(r.host.as_str()));
            match repos {
                None if linking.host.is_some() => {
                    ui.label(egui::RichText::new(tr!("hub.git_status_loading")).color(t.text_dim));
                }
                None => {}
                Some(r) if r.repos.is_empty() => {
                    ui.label(egui::RichText::new(tr!("hub.git_no_repos")).color(t.text_dim));
                }
                Some(r) => {
                    egui::ScrollArea::vertical().id_salt("sc_hub_git_repos").max_height(180.0).show(ui, |ui| {
                        for (name, line) in view::repo_rows(r) {
                            let chosen = linking.repo.as_deref() == Some(name.as_str());
                            let r = ui.selectable_label(chosen, egui::RichText::new(line).size(t.font_label));
                            crate::scenario::publish_target(&format!("hub:git_repo:{name}"), r.rect);
                            if r.clicked() {
                                linking.repo = Some(name);
                            }
                        }
                    });
                }
            }
            ui.add_space(t.space_6);
            ui_kit::text_row(ui, tr!("hub.git_branch"), &mut linking.branch, tr!("hub.git_branch_hint"));
            crate::scenario::publish_rect("hub:git_link", ui.min_rect());
        });
    if let Some(request) = asked {
        hub.ui_requests.push(request);
    }
    if action == ui_kit::Action::Ok {
        if let Some(request) = view::link_request(&id, &project.0, &linking) {
            hub.ui_requests.push(request);
            hub.git.linking = None;
        } else {
            hub.error = Some(tr!("hub.git_pick_repo").to_owned());
            hub.git.linking = Some(linking);
        }
        return;
    }
    hub.git.linking = if closed || action != ui_kit::Action::None { None } else { Some(linking) };
}
