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
    let Some(mut picker) = app.parts_library.picker.take() else { return };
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
                let connected = app.parts_library.provider.source().is_some_and(|source| source.connection == provider::Connection::Connected);
                ui.horizontal_wrapped(|ui| {
                    if ui_kit::button(ui, tr!("teams.refresh"), ui_kit::Button::Normal).clicked() {
                        acts.refresh = true;
                    }
                    let can_create = connected
                        && app.parts_library.provider.listing.as_ref().is_some_and(|listing| listing.can.create_folder)
                        && app.parts_library.folder_job.is_none();
                    if ui_kit::button(ui, tr!("teams.new_folder"), ui_kit::Button::Enabled(can_create)).clicked() {
                        picker.new_folder = Some(String::new());
                    }
                });
                if let Some(name) = picker.new_folder.as_mut() {
                    ui_kit::text_row(ui, tr!("teams.name"), name, "");
                    let create = ui_kit::button(
                        ui,
                        tr!("teams.create_folder"),
                        ui_kit::Button::Enabled(connected && valid_name(name) && app.parts_library.folder_job.is_none()),
                    );
                    if create.clicked() {
                        let _ = app.run("library.create_folder", json!({"name":name}));
                    }
                }
                let entries = app.parts_library.provider.listing.as_ref().map(|l| l.entries.clone()).unwrap_or_default();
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
                if let Some(error) = &app.parts_library.error {
                    ui.label(error);
                }
                if picker.save {
                    ui_kit::text_row(ui, tr!("teams.name"), &mut picker.name, "");
                    let can_save = connected && app.parts_library.provider.listing.as_ref().is_some_and(|l| l.can.save) && valid_name(&picker.name);
                    if ui_kit::button(ui, tr!("library.save_here"), ui_kit::Button::Enabled(can_save)).clicked()
                        && let (Some(source), Some(listing)) =
                            (app.parts_library.provider.source().cloned(), app.parts_library.provider.listing.as_ref())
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
                                size: None,
                                count: None,
                                etag: None,
                                thumbnail: false,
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
        && let Some(source) = app.parts_library.provider.source().cloned()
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
        app.parts_library.picker = Some(picker);
    }
}
fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.len() <= 240 && !name.starts_with('.') && !name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
}
