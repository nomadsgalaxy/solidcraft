//! Host-neutral Teams panel. Browser and desktop adapters own networking and file operations.
use crate::{tr, ui_kit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use solidcraft_theme::Tokens;

/// Server limits count Unicode scalars; HTML's maxlength counts UTF-16 code units.
pub fn link_password_valid(password: &str) -> bool {
    (8..=256).contains(&password.chars().take(257).count())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Can {
    pub view: bool,
    pub download: bool,
    pub edit: bool,
    pub share_view: bool,
    pub share_read: bool,
    pub share_write: bool,
    pub link_view: bool,
    pub link_download: bool,
    pub comment: bool,
    pub manage_comments: bool,
    pub share_needs_approval: bool,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Item {
    pub name: String,
    pub path: String,
    pub kind: String,
    #[serde(deserialize_with = "nullable_text")]
    pub team: String,
    #[serde(deserialize_with = "nullable_text")]
    pub owner: String,
    pub can: Can,
    pub links: Vec<Value>,
}
fn nullable_text<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Option::<String>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub guest: bool,
    pub project: Option<Project>,
    pub projects: std::collections::BTreeMap<String, Project>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub role: String,
}

#[derive(Clone, Debug)]
pub enum Action {
    Request { generation: u64, slot: &'static str, method: &'static str, endpoint: String, body: Option<Value> },
    Thumbnail { generation: u64, path: String },
    Open(Item),
    Save,
    SaveAs,
    Portal(String),
    CopyLink(String),
}
#[derive(Default)]
pub struct State {
    pub open: bool,
    pub connected: bool,
    pub error: Option<String>,
    pub loading: usize,
    pub teams: Vec<Team>,
    pub items: Vec<Item>,
    pub selected: Option<Item>,
    pub current_path: Option<String>,
    pub folder: String,
    pub comments: Vec<Value>,
    pub activity: Vec<Value>,
    pub notifications: Vec<Value>,
    pub members: Vec<Value>,
    pub shared: Vec<Item>,
    pub recent: Vec<Item>,
    pub unread: u64,
    pub share_open: bool,
    pub comment: String,
    pub comment_parent: Option<String>,
    edit_comment: Option<String>,
    edit_text: String,
    delete_comment: Option<String>,
    pub pin: Option<[f64; 3]>,
    pub pin_text: [String; 3],
    pub created_url: Option<String>,
    pub link_origin: String,
    pub password: String,
    pub download: bool,
    pub expiry_days: u16,
    pub now: Option<u64>,
    pub recipient: String,
    pub share_level: String,
    generation: u64,
    thumbnail_generation: u64,
    actions: Vec<Action>,
    tab: usize,
    loaded: bool,
    folder_details: bool,
    thumbnails: std::collections::HashMap<String, ui_kit::PreviewTextures>,
    thumbnail_requests: std::collections::HashSet<String>,
    guest_teams: std::collections::HashSet<String>,
    user: String,
    admin: bool,
    approver_teams: std::collections::HashSet<String>,
    guest_root: Option<String>,
    pub focus_pin: Option<[f64; 3]>,
}
fn segment(v: &str) -> String {
    url_encode(v)
}
fn url_encode(v: &str) -> String {
    // Percent-encoding is a byte transport operation, not a guess about a user's text.
    let mut out = String::new();
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}
fn path(v: &str) -> String {
    v.split('/').map(segment).collect::<Vec<_>>().join("/")
}
impl State {
    pub fn drain(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }
    fn request(&mut self, slot: &'static str, method: &'static str, endpoint: String, body: Option<Value>) {
        if method != "GET" && self.loading > 0 {
            return;
        }
        if method != "GET" {
            self.error = None;
        }
        self.loading = self.loading.saturating_add(1);
        self.actions.push(Action::Request { generation: self.generation, slot, method, endpoint, body });
    }
    fn get(&mut self, slot: &'static str, endpoint: String) {
        self.request(slot, "GET", endpoint, None);
    }
    pub fn browse(&mut self, folder: String) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = 0;
        self.error = None;
        self.selected = None;
        self.folder_details = false;
        self.edit_comment = None;
        self.delete_comment = None;
        self.share_open = false;
        self.created_url = None;
        self.items.clear();
        self.thumbnails.clear();
        self.thumbnail_requests.clear();
        self.thumbnail_generation = self.thumbnail_generation.wrapping_add(1);
        self.folder = folder;
        if self.folder.is_empty() {
            self.get("teams", "/teams".into());
        } else {
            self.get("folder", format!("/folder/{}?with=can", path(&self.folder)));
        }
    }
    pub fn select(&mut self, item: Item) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = 0;
        self.error = None;
        self.created_url = None;
        self.share_open = false;
        self.comment.clear();
        self.comment_parent = None;
        self.edit_comment = None;
        self.edit_text.clear();
        self.delete_comment = None;
        self.pin = None;
        self.focus_pin = None;
        self.pin_text = Default::default();
        self.comments.clear();
        self.activity.clear();
        self.members.clear();
        self.password.clear();
        self.recipient.clear();
        self.share_level.clear();
        self.download = false;
        self.expiry_days = 14;
        let p = path(&item.path);
        self.folder_details = item.kind == "folder";
        self.selected = Some(item);
        self.get("item", format!("/item/{p}"));
    }
    pub fn accept(&mut self, generation: u64, slot: &str, result: Result<Value, String>) {
        if generation != self.generation && !matches!(slot, "me" | "teams" | "notifications") {
            return;
        }
        self.loading = self.loading.saturating_sub(1);
        let value = match result {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        let records = |v: &Value| -> Vec<Value> { v.as_array().cloned().or_else(|| v["items"].as_array().cloned()).unwrap_or_default() };
        match slot {
            "teams" => {
                self.teams = serde_json::from_value(value).unwrap_or_default();
                self.guest_teams = self.teams.iter().filter(|t| t.guest).map(|t| t.id.clone()).collect();
            }
            "me" => {
                self.connected = true;
                self.user = value["id"].as_str().unwrap_or("").to_owned();
                self.admin = records(&value["roles"]).iter().any(|r| r == "admin");
                self.approver_teams = records(&value["teams"])
                    .iter()
                    .filter(|t| records(&t["can"]).iter().any(|a| a == "shares.approve"))
                    .filter_map(|t| t["id"].as_str().map(str::to_owned))
                    .collect();
                self.shared = records(&value["shared"])
                    .into_iter()
                    .filter_map(|mut v| {
                        if v["path"].as_str()?.is_empty() {
                            return None;
                        }
                        v.as_object_mut()?.insert("can".into(), json!({}));
                        serde_json::from_value(v).ok()
                    })
                    .collect();
            }
            "team" => {
                if let Ok(t) = serde_json::from_value::<Team>(value) {
                    if !t.guest {
                        self.get("folder", format!("/folder/{}?with=can", path(&self.folder)));
                    }
                    let project = t.project.unwrap_or_default();
                    self.guest_root = if t.guest { Some(format!("teams/{}/{}", t.id, project.id)) } else { None };
                    self.items = if t.guest {
                        vec![Item { name: project.name, path: format!("teams/{}/{}", t.id, project.id), kind: "folder".into(), ..Default::default() }]
                    } else {
                        t.projects
                            .into_iter()
                            .map(|(id, p)| Item { name: p.name, path: format!("teams/{}/{id}", t.id), kind: "folder".into(), ..Default::default() })
                            .collect()
                    };
                }
            }
            "folder" => {
                self.items = records(&value["folders"])
                    .into_iter()
                    .filter_map(|mut v| {
                        if v["path"].as_str()?.is_empty() {
                            return None;
                        }
                        v.as_object_mut()?.insert("kind".into(), json!("folder"));
                        serde_json::from_value(v).ok()
                    })
                    .chain(records(&value["files"]).into_iter().filter_map(|mut v| {
                        if v["path"].as_str()?.is_empty() {
                            return None;
                        }
                        v.as_object_mut()?.insert("kind".into(), json!("file"));
                        serde_json::from_value(v).ok()
                    }))
                    .collect();
            }
            "item" => match serde_json::from_value::<Item>(value) {
                Ok(item) if item.kind == "folder" && !self.folder_details => {
                    self.browse(item.path);
                    self.tab = 0;
                }
                Ok(item) if matches!(item.kind.as_str(), "file" | "folder") => {
                    let endpoint = path(&item.path);
                    let activity = format!("/activity?path={}", segment(&item.path));
                    let is_file = item.kind == "file";
                    self.selected = Some(item);
                    if is_file {
                        self.get("comments", format!("/comments/{endpoint}"));
                    }
                    self.get("activity", activity);
                }
                _ => self.error = Some(tr!("teams.the_server_returned_invalid_item_metadata").into()),
            },
            "comments" => self.comments = records(&value),
            "activity" => self.activity = records(&value),
            "members-team" => {
                if let Some(item) = &self.selected
                    && value["id"].as_str() == Some(item.team.as_str())
                {
                    let project = item
                        .path
                        .strip_prefix(&format!("teams/{}/", item.team))
                        .and_then(|p| p.split('/').next())
                        .filter(|id| value["projects"].get(*id).is_some());
                    let query = project.map(|id| format!("?project={}", segment(id))).unwrap_or_default();
                    self.get("members", format!("/teams/{}/members/effective{query}", segment(&item.team)));
                }
            }
            "members" => self.members = records(&value),
            "notifications" => {
                self.unread = value["unread"].as_u64().unwrap_or(0);
                self.notifications = records(&value["notifications"]);
            }
            "link" => {
                self.created_url = value["url"].as_str().filter(|v| v.starts_with("/s/")).map(str::to_owned);
                self.password.clear();
                if let Some(item) = &mut self.selected {
                    item.links.push(value["link"].clone());
                }
            }
            "comment" => {
                self.comment.clear();
                self.comment_parent = None;
                self.pin = None;
                self.pin_text = Default::default();
                if let Some(i) = &self.selected {
                    let comments = format!("/comments/{}", path(&i.path));
                    let activity = format!("/activity?path={}", segment(&i.path));
                    self.get("comments", comments);
                    self.get("activity", activity);
                }
            }
            "comments-changed" | "comment-edited" => {
                if slot == "comment-edited" {
                    self.edit_comment = None;
                    self.edit_text.clear();
                }
                if let Some(i) = &self.selected {
                    let comments = format!("/comments/{}", path(&i.path));
                    let activity = format!("/activity?path={}", segment(&i.path));
                    self.get("comments", comments);
                    self.get("activity", activity);
                }
            }
            "changed" => {
                if let Some(i) = &self.selected {
                    self.get("item", format!("/item/{}", path(&i.path)));
                }
            }
            _ => {}
        }
    }
    pub fn thumbnail(&mut self, generation: u64, ctx: &egui::Context, path: String, bytes: Vec<u8>) {
        if generation != self.thumbnail_generation || self.thumbnails.len() >= 128 {
            return;
        }
        if let Some(picture) = crate::home::decode_thumbnail(bytes) {
            self.thumbnails.insert(path.clone(), ui_kit::PreviewTextures::load(ctx, &format!("teams:{path}"), picture));
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let t = Tokens::get();
        let chrome = ui_kit::Container::new(ui.ctx(), ui_kit::Surface::Chrome);
        chrome.edge("teams_data_toggle", ui_kit::Edge::Top).resizable(false).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui_kit::button(ui, if self.open { tr!("teams.close_data") } else { tr!("teams.open_data") }, ui_kit::Button::Small).clicked() {
                    self.open = !self.open;
                }
                let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(t.control_height), egui::Sense::hover());
                if ui_kit::icon_button_at(ui, rect, "teams_notifications", &format!("{} ({})", tr!("teams.notifications"), self.unread)).clicked() {
                    self.open = true;
                    self.tab = 4;
                    self.get("notifications", "/notifications".into());
                }
            });
        });
        if !self.open {
            self.delete_comment = None;
            return;
        }
        if !self.loaded {
            self.loaded = true;
            if !self.connected {
                self.get("me", "/me".into());
            }
            self.get("teams", "/teams".into());
            self.get("notifications", "/notifications".into());
        }
        let width = if ui.available_width() < t.form_card_width * 2.0 { ui.available_width() } else { t.form_card_width };
        let host = ui_kit::Container::new(ui.ctx(), ui_kit::Surface::Panel);
        host.edge("teams_data_panel", ui_kit::Edge::Left).exact_size(width).resizable(false).show(ui, |ui| {
            ui.heading(tr!("teams.data"));
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in
                    [tr!("teams.teams"), tr!("teams.recent"), tr!("teams.shared_with_you"), tr!("teams.file"), tr!("teams.notifications")]
                        .into_iter()
                        .enumerate()
                {
                    if ui_kit::choice_chip(ui, &format!("teams_tab_{tab}"), label, self.tab == tab).clicked() {
                        self.tab = tab;
                    }
                }
            });
            if let Some(error) = &self.error {
                ui.colored_label(t.form_error, error);
            }
            if self.loading > 0 {
                ui.spinner();
            }
            if !self.connected {
                ui.label(tr!("teams.data_unavailable"));
            }
            egui::ScrollArea::vertical().id_salt("teams_data_scroll").show(ui, |ui| match self.tab {
                0 => self.browser(ui),
                1 => self.item_rows(ui, self.recent.clone()),
                2 => self.item_rows(ui, self.shared.clone()),
                3 => {
                    ui.add_enabled_ui(self.loading == 0, |ui| self.details(ui));
                }
                4 => {
                    for item in &self.notifications {
                        ui.label(activity_label(item["kind"].as_str().unwrap_or("")));
                        ui.label(item["path"].as_str().unwrap_or(""));
                    }
                    if ui_kit::button(ui, tr!("teams.mark_read"), ui_kit::Button::Normal).clicked() {
                        self.request("notifications", "POST", "/notifications:read".into(), Some(json!({})));
                    }
                }
                _ => {}
            });
        });
        if let Some(id) = self.delete_comment.clone() {
            let (closed, action) = ui_kit::Confirm::new(egui::Id::unique("teams_delete_comment"), "delete", tr!("ui.delete"))
                .tone(ui_kit::Tone::Danger)
                .actions(tr!("ui.delete"), tr!("ui.cancel"), None)
                .selected(ui_kit::Action::Cancel)
                .show(ui.ctx(), self.loading == 0, |ui| {
                    ui.label(tr!("teams.delete_comment_confirm"));
                });
            if closed {
                self.delete_comment = None;
                if action == ui_kit::Action::Ok
                    && let Some(item) = &self.selected
                {
                    self.request("comments-changed", "DELETE", format!("/comments/{}/{}", path(&item.path), segment(&id)), None);
                }
            }
        }
    }
    fn browser(&mut self, ui: &mut egui::Ui) {
        if ui_kit::button(ui, tr!("teams.teams"), ui_kit::Button::Small).clicked() {
            self.browse(String::new());
        }
        if !self.folder.is_empty() {
            ui.label(&self.folder);
            if self.guest_root.as_deref() != Some(self.folder.as_str())
                && ui_kit::button(ui, tr!("teams.parent_folder"), ui_kit::Button::Small).clicked()
            {
                let p = self.folder.rsplit_once('/').map(|(p, _)| p).unwrap_or("").to_owned();
                self.browse(p);
            }
        }
        if self.folder.is_empty() {
            for team in self.teams.clone() {
                if ui_kit::button(ui, &team.name, ui_kit::Button::Normal).clicked() {
                    self.generation = self.generation.wrapping_add(1);
                    self.loading = 0;
                    self.error = None;
                    self.items.clear();
                    self.thumbnails.clear();
                    self.thumbnail_requests.clear();
                    self.thumbnail_generation = self.thumbnail_generation.wrapping_add(1);
                    self.folder = format!("teams/{}", team.id);
                    self.get("team", format!("/teams/{}", segment(&team.id)));
                }
                if team.guest {
                    ui.weak(tr!("teams.guest_project"));
                }
            }
        } else {
            self.item_rows(ui, self.items.clone());
        }
        ui.horizontal_wrapped(|ui| {
            if ui_kit::button(ui, tr!("ui.save"), ui_kit::Button::Normal).clicked() {
                self.actions.push(Action::Save);
            }
            if ui_kit::button(ui, tr!("ui.save_as"), ui_kit::Button::Normal).clicked() {
                self.actions.push(Action::SaveAs);
            }
        });
    }
    fn item_rows(&mut self, ui: &mut egui::Ui, items: Vec<Item>) {
        for item in items {
            if item.kind != "folder" && self.thumbnail_requests.len() < 256 && self.thumbnail_requests.insert(item.path.clone()) {
                self.actions.push(Action::Thumbnail { generation: self.thumbnail_generation, path: item.path.clone() });
            }
            ui.horizontal_wrapped(|ui| {
                if item.kind != "folder" {
                    let t = Tokens::get();
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(t.control_height * 2.0, t.control_height * 1.5), egui::Sense::click());
                    ui_kit::file_preview(
                        ui,
                        response.id,
                        rect,
                        self.thumbnails.get(&item.path).map(ui_kit::PreviewTextures::art),
                        response.hovered(),
                        1.0,
                    );
                    if response.clicked() {
                        self.select(item.clone());
                        self.tab = 3;
                    }
                }
                if ui_kit::button(ui, if item.name.is_empty() { &item.path } else { &item.name }, ui_kit::Button::Normal).clicked() {
                    if item.kind == "folder" {
                        self.browse(item.path.clone());
                    } else {
                        self.select(item.clone());
                        self.tab = 3;
                    }
                }
                if (item.can.link_view || item.can.link_download || item.can.share_view || item.can.share_read || item.can.share_write)
                    && ui_kit::button(ui, tr!("teams.share"), ui_kit::Button::Small).clicked()
                {
                    self.select(item.clone());
                    self.tab = 3;
                    self.share_open = true;
                }
            });
        }
    }
    fn details(&mut self, ui: &mut egui::Ui) {
        let Some(item) = self.selected.clone() else {
            ui.label(tr!("teams.no_items"));
            return;
        };
        ui.label(&item.path);
        ui.weak(&item.owner);
        ui.horizontal_wrapped(|ui| {
            if item.can.view && ui_kit::button(ui, tr!("ui.open"), ui_kit::Button::Normal).clicked() {
                if item.kind == "folder" {
                    self.browse(item.path.clone());
                    self.tab = 0;
                } else {
                    self.actions.push(Action::Open(item.clone()));
                }
            }
            if (item.can.link_view || item.can.link_download || item.can.share_view || item.can.share_read || item.can.share_write)
                && ui_kit::button(ui, tr!("teams.share"), ui_kit::Button::Normal).clicked()
            {
                self.share_open = !self.share_open;
            }
            if !item.team.is_empty()
                && !self.guest_teams.contains(&item.team)
                && ui_kit::button(ui, tr!("teams.members"), ui_kit::Button::Small).clicked()
            {
                self.get("members-team", format!("/teams/{}", segment(&item.team)));
            }
        });
        for m in &self.members {
            ui.label(format!("{}: {}", m["user"].as_str().unwrap_or(""), role_label(m["role"].as_str().unwrap_or(""))));
            for source in m["from"].as_array().into_iter().flatten() {
                ui.weak(format!("{}: {}", origin_label(source["kind"].as_str().unwrap_or("")), role_label(source["role"].as_str().unwrap_or(""))));
            }
        }
        if !item.team.is_empty()
            && !self.guest_teams.contains(&item.team)
            && ui_kit::button(ui, tr!("teams.permissions"), ui_kit::Button::Small).clicked()
        {
            self.actions.push(Action::Portal(format!("/teams/permissions?team={}&path={}", segment(&item.team), segment(&item.path))));
        }
        if self.share_open {
            self.share(ui, &item);
        }
        if item.kind != "folder" {
            ui.heading(tr!("teams.comments"));
            for c in self.comments.clone() {
                ui.strong(c["author_name"].as_str().unwrap_or(""));
                ui.label(c["text"].as_str().unwrap_or(""));
                if self.current_path.as_deref() == Some(item.path.as_str())
                    && let Some(point) = comment_point(&c["pin"]["point"])
                    && ui_kit::button(ui, tr!("teams.show_pin"), ui_kit::Button::Small).clicked()
                {
                    self.focus_pin = Some(point);
                }
                if item.can.manage_comments || (item.can.comment && !self.user.is_empty() && c["author"] == self.user) {
                    let id = c["id"].as_str().unwrap_or("");
                    ui.horizontal_wrapped(|ui| {
                        if ui_kit::button(ui, tr!("ui.edit"), ui_kit::Button::Small).clicked() {
                            self.edit_comment = Some(id.to_owned());
                            self.edit_text = c["text"].as_str().unwrap_or("").to_owned();
                        }
                        if ui_kit::button(ui, tr!("ui.delete"), ui_kit::Button::Small).clicked() {
                            self.delete_comment = Some(id.to_owned());
                        }
                    });
                    if self.edit_comment.as_deref() == Some(id) {
                        ui.label(tr!("teams.comment_text"));
                        ui_kit::text_area(ui, tr!("teams.comment_text"), egui::Id::unique(("teams_edit_comment", id)), &mut self.edit_text, 3, 4000);
                        ui.horizontal_wrapped(|ui| {
                            if ui_kit::button(ui, tr!("ui.save"), ui_kit::Button::Normal).clicked() && !self.edit_text.trim().is_empty() {
                                self.request(
                                    "comment-edited",
                                    "PATCH",
                                    format!("/comments/{}/{}", path(&item.path), segment(id)),
                                    Some(json!({"text":self.edit_text})),
                                );
                            }
                            if ui_kit::button(ui, tr!("ui.cancel"), ui_kit::Button::Small).clicked() {
                                self.edit_comment = None;
                                self.edit_text.clear();
                            }
                        });
                    }
                }
                if item.can.comment && c["parent"].is_null() {
                    ui.horizontal_wrapped(|ui| {
                        if ui_kit::button(ui, tr!("teams.reply"), ui_kit::Button::Small).clicked() {
                            self.comment_parent = c["id"].as_str().map(str::to_owned);
                        }
                        let resolved = c["resolved"].as_bool() == Some(true);
                        if ui_kit::button(ui, if resolved { tr!("teams.reopen_thread") } else { tr!("teams.resolve_thread") }, ui_kit::Button::Small)
                            .clicked()
                        {
                            self.request(
                                "comments-changed",
                                "POST",
                                format!(
                                    "/comments/{}/{}:{}",
                                    path(&item.path),
                                    segment(c["id"].as_str().unwrap_or("")),
                                    if resolved { "reopen" } else { "resolve" }
                                ),
                                None,
                            );
                        }
                    });
                }
            }
            if item.can.comment {
                if self.pin.is_some() {
                    ui.label(tr!("teams.show_pin"));
                    if ui_kit::button(ui, tr!("teams.clear_pin"), ui_kit::Button::Small).clicked() {
                        self.pin = None;
                    }
                }
                ui.weak(tr!("teams.data_pin_help"));
                ui.label(tr!("teams.pin_coordinates"));
                for (label, coordinate) in ["X", "Y", "Z"].into_iter().zip(self.pin_text.iter_mut()) {
                    ui_kit::text_row(ui, label, coordinate, "");
                }
                ui.label(tr!("teams.comment_text"));
                ui_kit::text_area(ui, tr!("teams.comment_text"), egui::Id::unique("teams_comment_draft"), &mut self.comment, 3, 4000);
                if ui_kit::button(ui, tr!("teams.post_comment"), ui_kit::Button::Normal).clicked() && !self.comment.trim().is_empty() {
                    if self.pin_text.iter().any(|v| !v.trim().is_empty()) {
                        let coordinates = self.pin_text.each_ref().map(|v| v.parse::<f64>());
                        let [Ok(x), Ok(y), Ok(z)] = coordinates else {
                            self.error = Some(tr!("teams.pin_coordinates").into());
                            return;
                        };
                        let Some(pin) = comment_point(&json!([x, y, z])) else {
                            self.error = Some(tr!("teams.pin_coordinates").into());
                            return;
                        };
                        self.pin = Some(pin);
                    }
                    let mut body = json!({"text":self.comment});
                    if let Some(parent) = &self.comment_parent {
                        body["parent"] = json!(parent);
                    } else if let Some(pin) = self.pin {
                        body["pin"] = json!({"point":pin});
                    }
                    self.request("comment", "POST", format!("/comments/{}", path(&item.path)), Some(body));
                }
            }
        }
        ui.heading(tr!("teams.activity"));
        for event in &self.activity {
            ui.label(format!("{}: {}", event["actor"].as_str().unwrap_or(""), activity_label(event["kind"].as_str().unwrap_or(""))));
        }
    }
    fn share(&mut self, ui: &mut egui::Ui, item: &Item) {
        let choices = [
            ("view", item.can.share_view, tr!("teams.view")),
            ("read", item.can.share_read, tr!("teams.read")),
            ("write", item.can.share_write, tr!("teams.write")),
        ];
        if choices.iter().any(|(_, allowed, _)| *allowed) {
            ui_kit::text_row(ui, tr!("teams.recipient_user_id_or_team_id"), &mut self.recipient, "");
            if !choices.iter().any(|(id, allowed, _)| *allowed && self.share_level == *id) {
                self.share_level = choices.iter().find(|(_, allowed, _)| *allowed).map(|(id, _, _)| (*id).to_owned()).unwrap_or_default();
            }
            ui.horizontal_wrapped(|ui| {
                for (id, allowed, label) in choices {
                    if allowed && ui_kit::choice_chip(ui, id, label, self.share_level == id).clicked() {
                        self.share_level = id.into();
                    }
                }
            });
            if ui_kit::button(ui, tr!("teams.share_item"), ui_kit::Button::Normal).clicked() && !self.recipient.trim().is_empty() {
                self.request(
                    "changed",
                    "POST",
                    format!("/teams/{}/shares", segment(&item.team)),
                    Some(json!({"path":item.path,"to":self.recipient,"can":self.share_level})),
                );
            }
        }
        ui.label(tr!("teams.create_link_help"));
        if item.can.share_needs_approval {
            ui.weak(tr!("teams.this_request_needs_approval_before_it_grants_access"));
        }
        if item.can.link_view || item.can.link_download {
            if item.can.link_download && item.can.link_view {
                ui_kit::checkbox(ui, tr!("teams.allow_download"), &mut self.download);
            } else {
                self.download = !item.can.link_view;
            }
            if ![14, 30, 90].contains(&self.expiry_days) {
                self.expiry_days = 14;
            }
            ui.label(tr!("teams.link_duration"));
            ui.horizontal_wrapped(|ui| {
                for days in [14u16, 30, 90] {
                    if ui_kit::choice_chip(
                        ui,
                        &format!("link_days_{days}"),
                        &tr!("teams.days_count", days = &days.to_string()),
                        self.expiry_days == days,
                    )
                    .clicked()
                    {
                        self.expiry_days = days;
                    }
                }
            });
            ui_kit::password_field(ui, egui::Id::unique("teams_link_password"), &mut self.password, tr!("teams.link_password"));
            if ui_kit::button(ui, tr!("teams.create_link"), ui_kit::Button::Normal).clicked() {
                if !self.password.is_empty() && !link_password_valid(&self.password) {
                    self.error = Some(tr!("teams.link_password_length").into());
                    return;
                }
                let mut body = json!({"path":item.path,"mode":if self.download || !item.can.link_view{"download"}else{"view"}});
                if !self.password.is_empty() {
                    body["password"] = json!(self.password);
                }
                if let Some(now) = self.now {
                    let Some(expires) = now.checked_add(u64::from(self.expiry_days) * 86_400) else {
                        self.error = Some(tr!("teams.link_expiry").into());
                        return;
                    };
                    body["expires"] = json!(expires);
                } else if self.expiry_days != 14 {
                    self.error = Some(tr!("teams.link_expiry").into());
                    return;
                }
                self.request("link", "POST", format!("/teams/{}/links", segment(&item.team)), Some(body));
            }
        }
        if let Some(url) = &self.created_url {
            ui.label(tr!("teams.copy_link_now"));
            let absolute = format!("{}{url}", self.link_origin);
            ui.hyperlink_to(&absolute, &absolute);
            if ui_kit::button(ui, tr!("ui.copy"), ui_kit::Button::Small).clicked() {
                self.actions.push(Action::CopyLink(url.clone()));
            }
        }
        for link in &item.links {
            ui.label(format!(
                "{}: {}",
                if link["mode"] == "download" { tr!("teams.read") } else { tr!("teams.view") },
                share_state_label(link["state"].as_str().unwrap_or(""))
            ));
            if (self.admin || self.approver_teams.contains(&item.team) || (!self.user.is_empty() && link["by"] == self.user))
                && matches!(link["state"].as_str(), Some("active" | "pending"))
                && ui_kit::button(ui, tr!("teams.revoke"), ui_kit::Button::Small).clicked()
            {
                self.request(
                    "changed",
                    "DELETE",
                    format!("/teams/{}/links/{}", segment(&item.team), segment(link["id"].as_str().unwrap_or(""))),
                    None,
                );
            }
        }
    }
}

fn share_state_label(state: &str) -> &str {
    match state {
        "active" => tr!("teams.state_active"),
        "pending" => tr!("teams.state_pending"),
        "denied" => tr!("teams.state_denied"),
        "revoked" => tr!("teams.state_revoked"),
        "expired" => tr!("teams.state_expired"),
        _ => tr!("teams.state"),
    }
}

fn comment_point(value: &Value) -> Option<[f64; 3]> {
    let a = value.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let point = [a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?];
    point.iter().all(|n| n.is_finite() && n.abs() <= 1e7).then_some(point)
}

/// The same event names on the portal and in the CAD panel, from the offline catalogs.
pub fn activity_label(kind: &str) -> &str {
    match kind {
        "save" => tr!("ui.save"),
        "upload" => tr!("teams.upload_files"),
        "delete" => tr!("ui.delete"),
        "restore" => tr!("teams.restore"),
        "move" => tr!("teams.rename_or_move"),
        "comment" => tr!("teams.comment_text"),
        "comment.resolve" => tr!("teams.resolve_thread"),
        "comment.delete" => tr!("ui.delete"),
        "link.create" => tr!("teams.create_link"),
        "link.revoke" => tr!("teams.revoke"),
        "link.decide" | "share.decide" => tr!("teams.share_approvals"),
        _ => tr!("teams.activity"),
    }
}
fn role_label(role: &str) -> &str {
    match role {
        "creator" => tr!("teams.creator"),
        "worker" => tr!("teams.worker"),
        "viewer" => tr!("teams.viewer"),
        "manager" => tr!("teams.manager"),
        "admin" => tr!("teams.admin"),
        "auditor" => tr!("teams.auditor"),
        _ => role,
    }
}
fn origin_label(origin: &str) -> &str {
    match origin {
        "direct" => tr!("teams.direct_role"),
        "group" => tr!("teams.group_link"),
        "project" => tr!("teams.project_override"),
        "global" => tr!("teams.global_role"),
        _ => tr!("teams.not_assigned"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_share_never_queues_a_create_and_unlisted_flags_deny() {
        let mut state = State::default();
        state.select(Item { path: "teams/fixtures/part.sc".into(), ..Default::default() });
        state.share_open = true;
        state.open = true;
        state.connected = true;
        state.tab = 3;
        state.loading = 0;
        state.loaded = true;
        if let Some(item) = &mut state.selected {
            item.can.link_view = true;
            item.team = "fixtures".into();
        }
        let ctx = egui::Context::default();
        crate::fonts::setup_bundled_fonts(&ctx);
        ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0))), ..Default::default() },
            |ui| state.show(ui),
        )
        .textures_delta
        .clear();
        assert!(state.drain().iter().all(|a| matches!(a, Action::Request { method: "GET", .. })));
        let can: Can = serde_json::from_value(json!({})).unwrap();
        assert!(!can.link_view && !can.link_download && !can.comment);
    }
    #[test]
    fn malformed_listing_rows_are_ignored_without_indexing_panics() {
        let mut state = State::default();
        state.accept(0, "folder", Ok(json!({"folders":[null,42,false,{}],"files":[true,"invalid"]})));
        assert!(state.items.is_empty());
    }
    #[test]
    fn link_password_limits_count_unicode_characters_instead_of_utf16_units() {
        assert!(!link_password_valid("1234567"));
        assert!(link_password_valid("12345678"));
        assert!(link_password_valid(&"🔒".repeat(256)));
        assert!(!link_password_valid(&"🔒".repeat(257)));
        assert!(!link_password_valid(&"a".repeat(257)));
    }
    #[test]
    fn member_summary_uses_a_project_only_when_team_metadata_lists_it() {
        for (file, suffix) in [("Root.sc", ""), ("jigs/Plate.sc", "?project=jigs")] {
            let mut state = State {
                selected: Some(Item { path: format!("teams/fixtures/{file}"), team: "fixtures".into(), ..Default::default() }),
                ..Default::default()
            };
            state.accept(0, "members-team", Ok(json!({"id":"fixtures","projects":{"jigs":{"name":"Assembly jigs"}}})));
            let actions = state.drain();
            assert!(
                matches!(actions.as_slice(), [Action::Request { method:"GET",endpoint,.. }] if endpoint == &format!("/teams/fixtures/members/effective{suffix}"))
            );
        }
    }
    #[test]
    fn server_null_ownership_and_notification_envelopes_are_supported() {
        let item: Item = serde_json::from_value(json!({"path":"teams/fixtures/part.sc","team":"fixtures","owner":null,"can":{"view":true}})).unwrap();
        assert!(item.owner.is_empty());
        assert!(item.can.view);
        let home: Item = serde_json::from_value(json!({"path":"users/alice/part.sc","team":null,"owner":null})).unwrap();
        assert!(home.team.is_empty());
        let mut state = State::default();
        state.accept(0, "notifications", Ok(json!({"notifications":[{"seq":1,"path":"teams/fixtures/part.sc"}],"unread":1})));
        assert_eq!(state.notifications.len(), 1);
        assert_eq!(state.unread, 1);
    }
    #[test]
    fn a_shared_folder_browses_after_metadata_without_requesting_file_comments() {
        let mut state = State::default();
        state.select(Item { path: "teams/fixtures/jigs".into(), ..Default::default() });
        let requested = state.drain();
        assert_eq!(requested.len(), 1);
        assert!(matches!(&requested[0], Action::Request { endpoint, .. } if endpoint.starts_with("/item/")));
        state.accept(
            state.generation,
            "item",
            Ok(json!({"path":"teams/fixtures/jigs","kind":"folder","owner":null,"team":"fixtures","can":{"view":true}})),
        );
        assert_eq!(state.folder, "teams/fixtures/jigs");
        assert!(state.selected.is_none());
        assert!(
            state
                .drain()
                .iter()
                .all(|a| matches!(a, Action::Request { endpoint, .. } if endpoint.starts_with("/folder/") && endpoint.ends_with("?with=can")))
        );
    }
    #[test]
    fn folder_share_keeps_details_and_uses_only_reads_until_create_is_clicked() {
        let mut state = State::default();
        state.select(Item { path: "teams/fixtures/jigs".into(), kind: "folder".into(), ..Default::default() });
        state.share_open = true;
        state.accept(
            state.generation,
            "item",
            Ok(json!({"path":"teams/fixtures/jigs","kind":"folder","owner":null,"team":"fixtures","can":{"view":true,"link_view":true}})),
        );
        assert!(state.share_open);
        assert_eq!(state.selected.as_ref().map(|i| i.kind.as_str()), Some("folder"));
        assert!(state.drain().iter().all(|a| matches!(a, Action::Request { method:"GET",endpoint,.. } if !endpoint.starts_with("/comments/"))));
    }
    #[test]
    fn editing_failure_keeps_text_and_success_preserves_a_different_comment_draft() {
        let mut state = State::default();
        state.select(Item { path: "teams/fixtures/part.sc".into(), kind: "file".into(), ..Default::default() });
        state.edit_comment = Some("c1".into());
        state.edit_text = "First line\nSecond line".into();
        state.comment = "A different draft".into();
        state.accept(state.generation, "comment-edited", Err("refused".into()));
        assert_eq!(state.edit_text, "First line\nSecond line");
        assert_eq!(state.edit_comment.as_deref(), Some("c1"));
        state.accept(state.generation, "comment-edited", Ok(Value::Null));
        assert!(state.edit_comment.is_none());
        assert_eq!(state.comment, "A different draft");
    }
    #[test]
    fn stale_folder_response_cannot_replace_the_current_project() {
        let mut state = State::default();
        state.browse("teams/fixtures/a".into());
        let old = state.generation;
        state.browse("teams/fixtures/b".into());
        state.accept(old, "folder", Ok(json!({"files":[{"name":"old","path":"a"}]})));
        assert!(state.items.is_empty());
    }
}
