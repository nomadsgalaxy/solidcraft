//! Attention belongs to the existing library entry and source, with explicit read actions.
use super::*;
use crate::ui_kit::{self, Action};
use std::sync::mpsc::{self, Receiver};

enum Pending {
    List,
    Read(u64),
    Open { path: String, seq: u64 },
}
pub struct Notifications {
    source: provider::Source,
    entries: Vec<serde_json::Value>,
    pending: Option<(Pending, Receiver<Result<serde_json::Value, String>>)>,
    error: Option<String>,
}
pub fn begin(app: &mut SolveApp) {
    let Some(source) = app.parts_library.provider.source().cloned() else { return };
    let mut state = Notifications { source, entries: Vec::new(), pending: None, error: None };
    request(app, &mut state, Pending::List);
    app.parts_library.notifications = Some(state);
}
fn request(app: &SolveApp, state: &mut Notifications, intent: Pending) {
    if state.pending.is_some() {
        return;
    }
    let Some(transport) = &app.services.team_http else { return };
    let (method, endpoint, body) = match &intent {
        Pending::List => ("GET", "/notifications".into(), None),
        Pending::Read(seq) => ("POST", "/notifications:read".into(), Some(json!({"seq":seq}))),
        Pending::Open { path, .. } => ("GET", format!("/item/{}", provider::path(path)), None),
    };
    let (sender, receiver) = mpsc::channel();
    transport(
        crate::review_pins::server::Request { origin: state.source.origin.clone(), account: state.source.account.clone(), method, endpoint, body },
        sender,
    );
    state.pending = Some((intent, receiver));
}
pub fn show(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(mut state) = app.parts_library.notifications.take() else { return };
    if !app
        .parts_library
        .provider
        .sources
        .iter()
        .any(|s| s.origin == state.source.origin && s.account == state.source.account && s.connection == provider::Connection::Connected)
    {
        return;
    }
    if let Some((intent, receiver)) = state.pending.take() {
        match receiver.try_recv() {
            Ok(Ok(mut value)) => {
                state.error = None;
                match intent {
                    Pending::List => {
                        state.entries = value["notifications"].as_array().map(|a| a.iter().take(500).cloned().collect()).unwrap_or_default()
                    }
                    Pending::Read(seq) => {
                        state.entries.retain(|v| v["seq"].as_u64().is_none_or(|n| n > seq));
                        app.parts_library.attention_at = 0.0;
                    }
                    Pending::Open { path, seq } => {
                        if let Some(object) = value.as_object_mut() {
                            object.insert("id".into(), json!(path));
                        }
                        match serde_json::from_value::<provider::Entry>(value) {
                            Ok(item) if item.can.view => {
                                app.run("library.source", json!({"source":state.source.id.0})).ok();
                                app.parts_library.provider.queue(provider::Intent::Open { item: item.clone(), target_document: app.session.uid });
                                app.parts_library.notification_open = Some((state.source.clone(), item.id, seq));
                            }
                            _ => state.error = Some(tr!("library.unavailable").into()),
                        }
                    }
                }
            }
            Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => state.error = Some(tr!("library.unavailable").into()),
            Err(mpsc::TryRecvError::Empty) => state.pending = Some((intent, receiver)),
        }
    }
    let mut next = None;
    let (closed, action) = ui_kit::Window::new(egui::Id::unique("library_notifications"), "document_browser", tr!("teams.notifications"))
        .actions("", tr!("install.done"), None)
        .show(ctx, true, |ui| {
            if let Some(error) = &state.error {
                ui.label(error);
            }
            egui::ScrollArea::vertical().id_salt("library_notifications_list").max_height(Tokens::get().control_height * 12.0).show(ui, |ui| {
                for item in &state.entries {
                    let Some(seq) = item["seq"].as_u64() else { continue };
                    let path = item["path"].as_str().unwrap_or("");
                    let name = path.rsplit('/').next().unwrap_or("");
                    ui_kit::section_heading(ui, name);
                    ui.label(crate::team_protocol::activity_label(item["kind"].as_str().unwrap_or("")));
                    ui.horizontal_wrapped(|ui| {
                        if ui_kit::button(ui, tr!("parts_library.open"), ui_kit::Button::Enabled(state.pending.is_none())).clicked() {
                            next = Some(Pending::Open { path: path.into(), seq });
                        }
                        if ui_kit::button(ui, tr!("library.mark_read"), ui_kit::Button::Enabled(state.pending.is_none())).clicked() {
                            next = Some(Pending::Read(seq));
                        }
                    });
                }
            });
            let seq = state.entries.iter().filter_map(|i| i["seq"].as_u64()).max();
            if ui_kit::button(ui, tr!("library.mark_all_read"), ui_kit::Button::Enabled(seq.is_some() && state.pending.is_none())).clicked()
                && let Some(seq) = seq
            {
                next = Some(Pending::Read(seq));
            }
        });
    if let Some(intent) = next {
        request(app, &mut state, intent);
    }
    if state.pending.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    if !closed && action == Action::None {
        app.parts_library.notifications = Some(state);
    }
}
