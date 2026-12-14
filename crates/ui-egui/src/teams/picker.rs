//! The task-oriented team picker reuses the library's provider, breadcrumbs and kit name list.
use super::*;
use crate::ui_kit::{self, Action};

#[derive(Clone)]
pub enum Choice {
    Local,
    Remote { source: provider::Source, item: Box<provider::Entry> },
}
pub struct Picker {
    pub save: bool,
    pub name: String,
    pub answer: std::sync::mpsc::Sender<Option<Choice>>,
    replacing: Option<(provider::Source, provider::Entry)>,
    pub(super) new_folder: Option<String>,
}
impl Picker {
    pub fn new(save: bool, name: String, answer: std::sync::mpsc::Sender<Option<Choice>>) -> Self {
        Self { save, name, answer, replacing: None, new_folder: None }
    }
}
pub fn show(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(mut picker) = app.teams.picker.take() else { return };
    let mut acts = Acts::default();
    let mut answer = None;
    let mut chosen = None;
    let mut from_computer = false;
    let title = if picker.save { tr!("ui.save_as") } else { tr!("parts_library.open") };
    let (closed, action) =
        ui_kit::Window::new(egui::Id::unique("library_file_picker"), "folder", title).actions("", tr!("ui.cancel"), None).fields().show_with_left(
            ctx,
            true,
            |ui| {
                source_control(app, ui);
                remote_breadcrumb(app, ui, &mut acts);
                let connected = app.teams.provider.source().is_some_and(|source| source.connection == provider::Connection::Connected);
                ui.horizontal_wrapped(|ui| {
                    if ui_kit::button(ui, tr!("teams.refresh"), ui_kit::Button::Normal).clicked() {
                        acts.refresh = true;
                    }
                    let can_create = connected
                        && app.teams.provider.listing.as_ref().is_some_and(|listing| listing.can.create_folder)
                        && app.teams.folder_job.is_none();
                    if ui_kit::button(ui, tr!("teams.new_folder"), ui_kit::Button::Enabled(can_create)).clicked() {
                        picker.new_folder = Some(String::new());
                    }
                });
                if let Some(name) = picker.new_folder.as_mut() {
                    ui_kit::text_row(ui, tr!("teams.name"), name, "");
                    let create = ui_kit::button(
                        ui,
                        tr!("teams.create_folder"),
                        ui_kit::Button::Enabled(connected && valid_name(name) && app.teams.folder_job.is_none()),
                    );
                    if create.clicked() {
                        let _ = app.run("library.create_folder", json!({"name":name}));
                    }
                }
                let entries = app.teams.provider.listing.as_ref().map(|l| l.entries.clone()).unwrap_or_default();
                ui_kit::name_list(
                    ui,
                    "team_picker",
                    &[tr!("teams.name"), tr!("library.size"), tr!("teams.actions")],
                    tr!("parts_library.empty"),
                    |list| {
                        for item in &entries {
                            list.row(&item.id.0, |row| {
                                row.name(&item.name);
                                row.cell(|ui| {
                                    if let Some(size) = item.size {
                                        ui.label(size.to_string());
                                    }
                                });
                                row.cell(|ui| {
                                    let label = if picker.save && item.kind != "folder" { tr!("teams.use_name") } else { tr!("parts_library.open") };
                                    if ui_kit::button(ui, label, ui_kit::Button::Enabled(connected && (item.kind == "folder" || item.can.view)))
                                        .clicked()
                                    {
                                        if item.kind == "folder" {
                                            acts.enter = Some(PathBuf::from(&item.id.0));
                                        } else if picker.save {
                                            picker.name.clone_from(&item.name);
                                        } else {
                                            chosen = Some(item.clone());
                                        }
                                    }
                                });
                            });
                        }
                    },
                );
                if let Some(error) = &app.teams.error {
                    ui.label(error);
                }
                if picker.save {
                    ui_kit::text_row(ui, tr!("teams.name"), &mut picker.name, "");
                    let can_save = connected && app.teams.provider.listing.as_ref().is_some_and(|l| l.can.save) && valid_name(&picker.name);
                    if ui_kit::button(ui, tr!("library.save_here"), ui_kit::Button::Enabled(can_save)).clicked()
                        && let (Some(source), Some(listing)) = (app.teams.provider.source().cloned(), app.teams.provider.listing.as_ref())
                    {
                        let mut name = picker.name.trim().to_string();
                        if !solidcraft_engine::io::is_design_path(&name) {
                            name.push_str(".solidcraft");
                        }
                        if let Some(item) = listing.entries.iter().find(|entry| entry.name == name).cloned() {
                            picker.replacing = Some((source, item));
                        } else if let Some(folder) = listing.location.id.0.strip_prefix("path:") {
                            let locator = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
                            chosen = Some(provider::Entry {
                                id: provider::ItemId(locator.clone()),
                                name,
                                kind: "file".into(),
                                locator,
                                modified: None,
                                modified_by: None,
                                owner: None,
                                size: None,
                                count: None,
                                etag: None,
                                thumbnail: false,
                                links: Default::default(),
                                kept: Default::default(),
                                version: None,
                                can: provider::Capabilities { view: true, download: true, edit: true, comment: true, ..Default::default() },
                            });
                        }
                    }
                }
            },
            |ui| {
                from_computer = ui_kit::button(ui, tr!("library.from_computer"), ui_kit::Button::Normal).clicked();
            },
        );
    if from_computer {
        answer = Some(Some(Choice::Local));
    }
    if let Some((source, item)) = picker.replacing.clone() {
        let (closed, action) = ui_kit::Confirm::new(egui::Id::unique("library_replace"), "save", tr!("library.replace"))
            .actions(tr!("library.replace"), tr!("ui.cancel"), None)
            .show(ctx, true, |ui| {
                ui.label(&item.name);
            });
        if action == Action::Ok {
            answer = Some(Some(Choice::Remote { source, item: Box::new(item) }));
        } else if closed || action == Action::Cancel {
            picker.replacing = None;
        }
    }
    if let Some(item) = chosen
        && let Some(source) = app.teams.provider.source().cloned()
    {
        answer = Some(Some(Choice::Remote { source, item: Box::new(item) }));
    }
    if closed || action == Action::Cancel {
        answer = Some(None);
    }
    take(app, ctx, acts);
    if let Some(answer) = answer {
        let _ = picker.answer.send(answer);
    } else {
        app.teams.picker = Some(picker);
    }
}
fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.len() <= 240 && !name.starts_with('.') && !name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
}

#[derive(Default)]
struct Acts {
    refresh: bool,
    enter: Option<PathBuf>,
}
fn take(app: &mut SolveApp, _ctx: &egui::Context, acts: Acts) {
    if acts.refresh {
        remote_refresh(app);
    }
    if let Some(path) = acts.enter {
        let location = remote_entry(app, &path).map(|entry| format!("path:{}", entry.locator)).unwrap_or_else(|| path.to_string_lossy().into_owned());
        app.teams.provider.browse(provider::LocationId(location));
    }
}
fn source_control(app: &mut SolveApp, ui: &mut egui::Ui) {
    let source = app.teams.provider.source();
    let label = source
        .map(|s| s.label.clone())
        .unwrap_or_else(|| if cfg!(target_arch = "wasm32") { tr!("library.choose_source").into() } else { tr!("library.this_computer").into() });
    let label = match source.map(|source| &source.connection) {
        Some(provider::Connection::Disconnected) => format!("{} · {}", label, tr!("library.disconnected_status")),
        Some(provider::Connection::Expired) => format!("{} · {}", label, tr!("library.session_expired_status")),
        Some(provider::Connection::SignedOut) => format!("{} · {}", label, tr!("library.signed_out")),
        _ => label,
    };
    let unread = source.map_or(0, |s| s.unread);
    let button = ui_kit::folder_button(ui, &label, ui.available_width(), crate::workspace::tab_accent(&Tokens::get(), "MODEL"));
    crate::scenario::publish_target("library:source", button.rect);
    if unread > 0 {
        ui_kit::attention_mark(ui.painter(), button.rect, Some(unread));
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tr!("library.unread_status", name = &label, count = &unread.to_string()))
        });
    }
    let mut rows = Vec::new();
    let mut group = None;
    for source in &app.teams.provider.sources {
        let key = (source.origin.clone(), source.account.0.clone());
        if group.as_ref() != Some(&key) {
            rows.push(ui_kit::Item::heading(&format!("{} · {}", source.origin, source.account.0)));
            group = Some(key);
        }
        rows.push(
            ui_kit::Item::action("library.source", &source.label, "folder")
                .with(json!({"source":source.id.0}))
                .checked(app.teams.provider.active.as_ref() == Some(&source.id)),
        );
    }
    if app.teams.provider.source().is_some() {
        rows.push(ui_kit::Item::action("library.notifications", tr!("teams.notifications"), "document_browser"));
    }
    rows.push(ui_kit::Item::sep());
    rows.push(ui_kit::Item::action("teams.accounts", tr!("library.connect"), "settings"));
    let menu = ui_kit::Menu::button_items_triggered(&button, &rows, std::mem::take(&mut app.teams.source_menu));
    if let Some(item) = menu.picked {
        match item.id.as_str() {
            "library.source" => {
                if let Some(id) = item.params.as_ref().and_then(|p| p.get("source")).and_then(serde_json::Value::as_str) {
                    let _ = app.run("library.source", json!({"source":id}));
                }
            }
            "library.notifications" => notifications::begin(app),
            "teams.accounts" => app.start("teams.accounts"),
            _ => {}
        }
    }
    if let Some(source) = app.teams.provider.source() {
        let status = match source.connection {
            provider::Connection::Connected => None,
            provider::Connection::SignedOut => Some(tr!("library.signed_out")),
            provider::Connection::Expired => Some(tr!("library.session_expired")),
            provider::Connection::Disconnected => Some(tr!("library.disconnected")),
        };
        if let Some(status) = status {
            ui.label(status);
        }
    }
}
fn remote_breadcrumb(app: &SolveApp, ui: &mut egui::Ui, acts: &mut Acts) {
    let Some(listing) = &app.teams.provider.listing else { return };
    ui.horizontal_wrapped(|ui| {
        for location in &listing.ancestors {
            let button = ui_kit::button(ui, location_label(location), ui_kit::Button::Small);
            if button.clicked() {
                acts.enter = Some(PathBuf::from(&location.id.0));
            }
        }
        ui.label(listing.entries.len().to_string());
    });
}
fn location_label(location: &provider::Location) -> &str {
    location.name.as_deref().unwrap_or_else(|| match location.id.0.as_str() {
        "recent" => tr!("teams.recent"),
        "shared" => tr!("library.shared_with_me"),
        _ => tr!("ui.home"),
    })
}
