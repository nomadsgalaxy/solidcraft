//! Team account, document and transport state, separate from either browsing surface.
pub use crate::parts_library::provider;
use crate::{SolveApp, ui_kit};
use serde_json::json;
use solidcraft_engine::schema::hub_git;
use solidcraft_theme::Tokens;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
mod hub;
pub mod notifications;
pub mod picker;

#[derive(Default)]
pub struct TeamsState {
    hub: hub::Adapter,
    catalog_revision: u64,
    pub provider: provider::Controller,
    pub picker: Option<picker::Picker>,
    pub(crate) folder_job:
        Option<(provider::SourceId, provider::AccountId, provider::LocationId, std::sync::mpsc::Receiver<Result<serde_json::Value, String>>)>,
    pub notifications: Option<notifications::Notifications>,
    pub notification_open: Option<(provider::Source, provider::ItemId, u64)>,
    pub attention_counts: HashMap<(String, provider::AccountId), usize>,
    attention_pending: Vec<(String, provider::AccountId, std::sync::mpsc::Receiver<Result<serde_json::Value, String>>)>,
    attention_at: f64,
    pub bindings: HashMap<u64, provider::DocumentBinding>,
    pub save_failed: HashSet<u64>,
    pub changed_accounts: HashSet<(String, provider::AccountId)>,
    pub(crate) team_sources: HashSet<provider::SourceId>,
    pub(crate) project_names: HashMap<(String, provider::AccountId, provider::LocationId), String>,
    /// Each project's Git repository, from the library's sources (`None`: not linked).
    pub(crate) project_git: HashMap<(String, provider::AccountId, provider::LocationId), Option<crate::hub::git::ItemGit>>,
    /// Notes for the version the next save of a team design makes, by the design's engine path.
    /// Shared with the host's save, which sends them as `?note=`.
    pub save_notes: std::sync::Arc<std::sync::Mutex<HashMap<String, String>>>,
    /// The note being typed in the File menu's "Note for the next save" prompt.
    pub note_prompt: Option<String>,
    /// Team files opened to edit, asking the server whether they may be (`?open=true`), by document.
    open_pending: Vec<(u64, provider::DocumentBinding, std::sync::mpsc::Receiver<Result<serde_json::Value, String>>)>,
    /// Team files reserved because they were opened to edit: released when their tab closes.
    pub(crate) held_on_open: HashMap<u64, provider::DocumentBinding>,
    pending_binding: Option<(String, provider::Source, provider::Entry)>,
    pub accounts_open: bool,
    pub settings_menu: Option<(egui::Rect, bool)>,
    pub account_status: Option<String>,
    pub authorization_url: Option<String>,
    pub devices_url: Option<String>,
    pub server_url: String,
    source_menu: bool,
    pub account_actions: Vec<AccountAction>,
    pub error: Option<String>,
    thumbs: HashMap<String, Option<ui_kit::PreviewTextures>>,
    thumb_revisions: HashMap<String, Option<String>>,
    /// Who else has each open team design open (by document), from the last heartbeat's answer.
    pub presence: HashMap<u64, (Vec<provider::Opener>, usize)>,
    /// The team designs this window said it has open, so it can say when they're closed.
    presence_sent: HashMap<u64, provider::DocumentBinding>,
    presence_pending: Vec<(u64, std::sync::mpsc::Receiver<Result<serde_json::Value, String>>)>,
    presence_at: f64,
    /// Documents whose next save also releases this account's reservation of their team file
    /// (File menu, "Release reservation when saving"; off until someone turns it on).
    pub release_on_save: HashSet<u64>,
    /// Releases sent after a save, waiting for the server, with the server and account they went to.
    release_pending: Vec<(String, String, std::sync::mpsc::Receiver<Result<serde_json::Value, String>>)>,
}

/// Seconds between saying again that a team design is still open; the server forgets after 90.
const PRESENCE_S: f64 = 30.0;
#[derive(Clone, Debug)]
pub enum AccountAction {
    Connect(String),
    ConnectInBrowser(String),
    Cancel,
    Refresh(provider::SourceId),
    ReopenBrowser,
    SignOut(provider::SourceId),
    Devices(provider::SourceId),
    DevicesInBrowser(provider::SourceId),
}

/// Whether this account holds the reservation of the open design's team file: from the Hub's
/// latest details of it when it has them, else from what it was opened with.
pub(crate) fn holds_reservation(app: &SolveApp) -> bool {
    let Some(binding) = app.teams.bindings.get(&app.session.uid).filter(|b| b.item.version.is_none() && b.matches_path(app.session.path.as_deref()))
    else {
        return false;
    };
    let same_source = app.teams.provider.source().is_some_and(|s| s.origin == binding.origin && s.account == binding.account);
    let item = app.teams.provider.detail.as_ref().filter(|d| same_source && d.locator == binding.item.locator).unwrap_or(&binding.item);
    item.kept.reserved_by.as_ref().is_some_and(|r| r.mine)
}

/// `hub.action release_on_save`: stays off unless this account holds the open design's reservation.
pub(crate) fn set_release_on_save(app: &mut SolveApp, on: bool) {
    let uid = app.session.uid;
    if on && holds_reservation(app) {
        app.teams.release_on_save.insert(uid);
    } else {
        app.teams.release_on_save.remove(&uid);
    }
}

/// The open team design the next save goes to, by its engine path, when it may be saved.
fn saving_path(app: &SolveApp) -> Option<String> {
    let binding = app.teams.bindings.get(&app.session.uid)?;
    (binding.item.version.is_none() && binding.item.can.edit && binding.matches_path(app.session.path.as_deref()) && !binding.engine_path.is_empty())
        .then(|| binding.engine_path.clone())
}

/// Whether the File menu offers a note for the next save: the open design is a team file.
pub(crate) fn takes_save_note(app: &SolveApp) -> bool {
    saving_path(app).is_some()
}

/// The note the next save of the open team design carries, if one was written.
pub(crate) fn save_note(app: &SolveApp) -> Option<String> {
    let path = saving_path(app)?;
    app.teams.save_notes.lock().ok()?.get(&path).cloned()
}

/// `hub.action save_note`: the note on the version the next save of the open team design makes.
/// Empty forgets it; a design that isn't a team file keeps none.
pub(crate) fn set_save_note(app: &mut SolveApp, note: &str) {
    let Some(path) = saving_path(app) else { return };
    let Ok(mut notes) = app.teams.save_notes.lock() else { return };
    match crate::hub::view_state::save_note(note) {
        Some(note) => notes.insert(path, note),
        None => notes.remove(&path),
    };
}

/// A save went through: its note is on that version now.
pub(crate) fn forget_save_note(app: &mut SolveApp, path: Option<&str>) {
    if let (Some(path), Ok(mut notes)) = (path, app.teams.save_notes.lock()) {
        notes.remove(path);
    }
}

/// The prompt for the note on the next save, while it's open: Save keeps the note through
/// `hub.action save_note`, Cancel leaves it as it was.
fn note_prompt(app: &mut SolveApp, ctx: &egui::Context) {
    let Some(mut text) = app.teams.note_prompt.take() else { return };
    if !takes_save_note(app) {
        return;
    }
    let (closed, action) = ui_kit::Window::new(egui::Id::unique("sc_save_note"), "save", tr!("hub.save_note_title"))
        .actions(tr!("hub.save_note_keep"), tr!("ui.cancel"), None)
        .fields()
        .show(ctx, true, |ui| {
            ui_kit::text_row(ui, tr!("hub.save_note_label"), &mut text, tr!("hub.save_note_hint"));
            crate::hub::view_state::bound_note(&mut text);
            ui.add(
                egui::Label::new(egui::RichText::new(tr!("hub.save_note_help")).size(Tokens::get().font_small).color(Tokens::get().text_dim)).wrap(),
            );
            crate::scenario::publish_rect("hub:save_note", ui.min_rect());
        });
    if action == ui_kit::Action::Ok {
        if let Err(error) = app.run("hub.action", json!({"action": "save_note", "note": text})) {
            app.set_status(error, true);
        }
    } else if !closed && action == ui_kit::Action::None {
        app.teams.note_prompt = Some(text);
    }
}

/// Your own token for each Git host behind the hub shown, in account settings: who syncs as you,
/// and a field to keep a token or a button to forget it.
fn git_tokens(app: &mut SolveApp, ui: &mut egui::Ui) {
    let Some(hub) = app.hub.identity().filter(|_| app.hub.hub_capabilities().git) else { return };
    if !app.hub.git.hosts_asked {
        app.hub.git.hosts_asked = true;
        let _ = app.run("hub.action", json!({"action": "git_hosts", "hub": hub}));
    }
    let Some(hosts) = app.hub.git.hosts.clone().filter(|h| !h.is_empty()) else { return };
    ui_kit::section_heading(ui, tr!("hub.git_tokens"));
    for host in hosts {
        let state = crate::hub::view_state::token_state(&host);
        ui_kit::value_row(ui, host.label(), &state);
        let mut asked = None;
        ui.horizontal(|ui| {
            if host.token {
                if ui_kit::button(ui, tr!("hub.git_token_forget"), ui_kit::Button::Normal).clicked() {
                    asked = Some(true);
                }
            } else {
                let typing = app.hub.git.token_host.as_deref() == Some(host.id.as_str());
                let mut text = if typing { app.hub.git.token.clone() } else { String::new() };
                let field = ui_kit::password_field(ui, egui::Id::unique(("sc_git_token", host.id.as_str())), &mut text, tr!("hub.git_token_hint"));
                if field.changed() {
                    app.hub.git.token = text.chars().take(4096).collect();
                    app.hub.git.token_host = Some(host.id.clone());
                }
                if ui_kit::button(ui, tr!("hub.git_token_keep"), ui_kit::Button::Enabled(typing && !app.hub.git.token.is_empty())).clicked() {
                    asked = Some(false);
                }
            }
        });
        if let Some(forget) = asked
            && let Err(error) = app.run("hub.action", json!({"action": "git_token", "hub": hub, "host": host.id, "forget": forget}))
        {
            app.set_status(error, true);
        }
    }
}

/// After the server acknowledged a save of document `uid`: releases this account's reservation of
/// it when the person asked for that. Only their own: `?mine=true` never breaks anyone else's.
pub(crate) fn release_after_save(app: &mut SolveApp, uid: u64) {
    if !app.teams.release_on_save.remove(&uid) {
        return;
    }
    let (Some(binding), Some(transport)) = (app.teams.bindings.get(&uid), &app.services.team_http) else { return };
    let (sender, receiver) = std::sync::mpsc::channel();
    transport(
        crate::review_pins::server::Request {
            origin: binding.origin.clone(),
            account: binding.account.clone(),
            method: "DELETE",
            endpoint: format!("/reservations/{}?mine=true", provider::path(&binding.item.locator)),
            body: None,
        },
        sender,
    );
    let to = (binding.origin.clone(), binding.account.0.clone());
    app.teams.release_pending.push((to.0, to.1, receiver));
}

/// What came of the releases sent after a save.
fn released(app: &mut SolveApp, ctx: &egui::Context) {
    let mut pending = std::mem::take(&mut app.teams.release_pending);
    pending.retain(|(origin, account, receiver)| match receiver.try_recv() {
        Ok(Ok(value)) => {
            note_reservation(app, (origin.as_str(), account.as_str()), "/reservations/", &value);
            if value["reserved_by"].is_null() {
                app.set_status(tr!("hub.released_on_save").to_owned(), false);
            }
            // The card shows the reservation as it is now.
            if let Some(path) = value["path"].as_str()
                && let Some(detail) = app.teams.provider.detail.as_ref().filter(|d| d.locator == path)
            {
                let (item, locator) = (detail.id.clone(), detail.locator.clone());
                app.teams.provider.queue(provider::Intent::Describe { item, locator });
            }
            false
        }
        Ok(Err(error)) => {
            app.set_status(tr!("hub.release_after_save_failed", error = &error), true);
            false
        }
        Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        Err(std::sync::mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            true
        }
    });
    app.teams.release_pending.extend(pending);
}

pub(crate) fn can_open_bound(app: &SolveApp, path: &str) -> bool {
    app.services.remote_binding.as_ref().and_then(|resolve| resolve(path)).is_none_or(|binding| {
        app.teams.provider.sources.iter().any(|source| {
            source.origin == binding.origin
                && source.account == binding.account
                && matches!(source.connection, provider::Connection::Connected | provider::Connection::Disconnected)
        })
    })
}

/// A preview has display meshes, without permission to save or export a document copy.
pub(crate) fn preview_only(app: &SolveApp) -> bool {
    app.teams.bindings.get(&app.session.uid).is_some_and(|binding| !binding.item.can.download && binding.matches_path(app.session.path.as_deref()))
}
pub(crate) fn preview_blocks(app: &SolveApp, command: &str) -> bool {
    preview_only(app)
        && (matches!(command, "file.save" | "file.save_as" | "file.save_mesh" | "file.package" | "save" | "save_as" | "package" | "download")
            || command.starts_with("file.export"))
}

pub(crate) fn remote_entry(app: &SolveApp, key: &Path) -> Option<provider::Entry> {
    if let Some(detail) = app.teams.provider.detail.as_ref().filter(|entry| Path::new(&entry.id.0) == key) {
        return Some(detail.clone());
    }
    app.teams.provider.listing.as_ref()?.entries.iter().find(|e| Path::new(&e.id.0) == key).cloned()
}
pub(crate) fn remote_sort(_app: &SolveApp) -> (String, bool) {
    ("name".into(), false)
}
pub(crate) fn remote_refresh(app: &mut SolveApp) {
    let Some(location) = app.teams.provider.location.clone().or_else(|| app.teams.provider.source().map(|s| s.location.clone())) else {
        return;
    };
    let (sort, descending) = remote_sort(app);
    app.teams.provider.list(location, None, sort, descending);
}

/// Called by a host after discovery. No implicit panel opening or document changes.
pub fn install_sources(app: &mut SolveApp, origin: &str, sources: provider::Sources) {
    app.teams.catalog_revision = app.teams.catalog_revision.wrapping_add(1);
    let account = provider::AccountId(sources.account.id);
    let reconnecting = app.teams.provider.source().is_some_and(|source| source.origin == origin && source.account == account);
    let previous: std::collections::HashSet<_> = app
        .teams
        .provider
        .sources
        .iter()
        .filter(|source| source.origin == origin && source.account != account)
        .map(|source| source.account.clone())
        .collect();
    for previous_account in &previous {
        app.teams.changed_accounts.insert((origin.into(), previous_account.clone()));
    }
    if !previous.is_empty() {
        sign_out_origin(app, origin);
    }
    app.teams.changed_accounts.remove(&(origin.into(), account.clone()));
    app.teams.attention_counts.insert((origin.into(), account.clone()), sources.unread);
    let switching = app.teams.provider.source().is_some_and(|s| s.origin == origin && s.account != account);
    if switching {
        switch_source(app, None);
    }
    let replaced: std::collections::HashSet<_> = app.teams.provider.sources.iter().filter(|s| s.origin == origin).map(|s| s.id.clone()).collect();
    app.teams.team_sources.retain(|id| !replaced.contains(id));
    app.teams.provider.sources.retain(|s| s.origin != origin);
    app.teams.project_names.retain(|(server, _, _), _| server != origin);
    app.teams.project_git.retain(|(server, _, _), _| server != origin);
    for source in sources.sources.into_iter().take(100) {
        for project in source.projects.into_iter().take(provider::MAX_ITEMS) {
            if source.kind == "team" {
                app.teams.project_git.insert((origin.to_owned(), account.clone(), project.location.clone()), project.git);
            }
            if let Some(name) = project.name {
                app.teams.project_names.insert((origin.to_owned(), account.clone(), project.location), name);
            }
        }
        let label = match (source.kind.as_str(), &source.name) {
            ("grant", Some(name)) if source.can.as_deref() == Some("write") => tr!("library.grant_write", name = name),
            ("grant", Some(name)) => tr!("library.grant_read", name = name),
            _ => source.name.unwrap_or_else(|| {
                match source.kind.as_str() {
                    "recent" => tr!("teams.recent"),
                    "shared" => tr!("library.shared_with_me"),
                    _ => tr!("ui.home"),
                }
                .to_owned()
            }),
        };
        let id = provider::SourceId(format!("{origin}|{}|{}", account.0, source.location.0));
        if source.kind == "team" {
            app.teams.team_sources.insert(id.clone());
        }
        app.teams.provider.sources.push(provider::Source {
            id,
            account: account.clone(),
            label,
            origin: origin.to_owned(),
            location: source.location,
            connection: provider::Connection::Connected,
            unread: sources.unread,
        });
    }
    for id in &replaced {
        if !app.teams.provider.sources.iter().any(|source| &source.id == id) {
            app.teams.provider.disconnect(id);
        }
    }
    if app.teams.provider.active.as_ref().is_some_and(|id| !app.teams.provider.sources.iter().any(|source| &source.id == id)) {
        switch_source(app, None);
    }
    app.teams.account_status = None;
    if reconnecting && app.teams.provider.source().is_some() {
        app.teams.folder_job = None;
        app.teams.error = None;
        remote_refresh(app);
    }
    // Browsers have no local folder provider. Pick a server source without showing its panel.
    if cfg!(target_arch = "wasm32") && app.teams.provider.active.is_none() {
        let first = app.teams.provider.sources.first().map(|s| s.id.clone());
        switch_source(app, first);
    }
}
fn switch_source(app: &mut SolveApp, id: Option<provider::SourceId>) {
    app.teams.folder_job = None;
    app.teams.provider.select_source(id);
    app.teams.thumbs.clear();
    app.teams.thumb_revisions.clear();
    app.teams.error = None;
    if app.teams.provider.active.is_some() {
        remote_refresh(app);
    }
}
/// Hosts deliver completed work through this single stale-response gate.
pub fn accept_response(app: &mut SolveApp, ctx: &egui::Context, response: provider::Response) {
    let expired = (app.teams.provider.is_current(&response.ticket) && matches!(&response.result, Err(provider::Failure::Expired)))
        .then(|| app.teams.provider.source().map(|source| (source.origin.clone(), source.account.clone())))
        .flatten();
    let payload = app.teams.provider.accept(response);
    if let Some((origin, account)) = expired {
        sign_out_origin(app, &origin);
        for source in &mut app.teams.provider.sources {
            if source.origin == origin && source.account == account {
                source.connection = provider::Connection::Expired;
            }
        }
        app.teams.provider.error = Some(provider::Failure::Expired);
    }
    let Some(payload) = payload else {
        if let Some(error) = &app.teams.provider.error {
            let message: String = match error {
                provider::Failure::Expired => tr!("library.session_expired").into(),
                provider::Failure::Disconnected => tr!("library.disconnected").into(),
                provider::Failure::CursorExpired => tr!("library.list_changed").into(),
                _ => tr!("library.unavailable").into(),
            };
            if matches!(error, provider::Failure::Unavailable) && app.teams.provider.listing.is_some() {
                app.set_status(message, true);
            } else {
                app.teams.error = Some(message);
            }
            if app.teams.provider.listing.is_none() {
                app.teams.thumbs.clear();
            }
        }
        return;
    };
    match payload {
        provider::Payload::Listing(_) => {
            app.teams.error = None;
            if let Some(listing) = &app.teams.provider.listing {
                for entry in &listing.entries {
                    let revision = Some(entry.etag.clone().unwrap_or_else(|| listing.listing_revision.clone()));
                    if app.teams.thumb_revisions.get(&entry.id.0) != Some(&revision) {
                        app.teams.thumbs.remove(&entry.id.0);
                    }
                    app.teams.thumb_revisions.insert(entry.id.0.clone(), revision);
                }
                let visible: std::collections::HashSet<_> = listing.entries.iter().map(|e| e.id.0.clone()).collect();
                app.teams.thumbs.retain(|id, _| visible.contains(id));
                app.teams.thumb_revisions.retain(|id, _| visible.contains(id));
            }
        }
        provider::Payload::Picture { item, bytes } => {
            let image = bytes.and_then(crate::home::decode_thumbnail);
            crate::home::install_texture(&mut app.teams.thumbs, ctx, &item.0, image);
        }
        provider::Payload::ReadyToInsert { item, design_data, target_document, at }
            if app.session.uid == target_document
                && item.can.download
                && !app.session.read_only
                && !app.file_picker_busy()
                && !app.file_load_holds() =>
        {
            if let Some(source) = app.teams.provider.source().cloned() {
                let same =
                    app.teams.bindings.get(&target_document).is_some_and(|binding| binding.origin == source.origin && binding.item.id == item.id);
                if !same {
                    let reference = json!({"backend":"solidcraft-server","source":source.origin,"item":item.locator,"revision":item.etag});
                    if let Err(error) = app.run(
                        "component.insert_design",
                        json!({"design_data":design_data,"name":item.name,"translate":at,"structure":false,"reference":reference}),
                    ) {
                        app.set_status(error, true);
                    }
                }
            }
        }
        provider::Payload::Opened { item, path, target_document }
            if app.session.uid == target_document && item.can.download && !app.file_picker_busy() && !app.file_load_holds() =>
        {
            if let Some(source) = app.teams.provider.source().cloned() {
                app.teams.pending_binding = Some((path.clone(), source, item));
            }
            app.open_chosen_file(&path);
        }
        _ => {}
    }
}
fn connection_label(connection: &provider::Connection) -> &'static str {
    match connection {
        provider::Connection::Connected => tr!("library.connected"),
        provider::Connection::Disconnected => tr!("library.disconnected_status"),
        provider::Connection::Expired => tr!("library.session_expired_status"),
        provider::Connection::SignedOut => tr!("library.signed_out"),
    }
}
/// Settings owns the accounts window; hosts implement the asynchronous connect actions.
pub fn accounts_window(app: &mut SolveApp, ctx: &egui::Context) {
    note_prompt(app, ctx);
    if let Some((rect, first)) = app.teams.settings_menu {
        let mut accounts = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for source in &app.teams.provider.sources {
            if !seen.insert((source.origin.clone(), source.account.clone())) {
                continue;
            }
            if !accounts.is_empty() {
                accounts.push(ui_kit::Item::sep());
            }
            accounts.push(ui_kit::Item::heading(&source.origin));
            accounts.push(ui_kit::Item::heading(&format!("{} · {}", source.account.0, connection_label(&source.connection))));
            accounts.push(ui_kit::Item::action("teams.devices", tr!("library.devices"), "settings").with(json!({"source":source.id.0})));
            accounts.push(ui_kit::Item::action("teams.sign_out", tr!("library.sign_out"), "settings").with(json!({"source":source.id.0})));
        }
        if !accounts.is_empty() {
            accounts.push(ui_kit::Item::sep());
        }
        accounts.push(ui_kit::Item::action("teams.accounts", tr!("library.connect"), "settings"));
        let mut team_menu = ui_kit::Item::submenu("teams.accounts.menu", tr!("library.team_accounts"), "settings", accounts);
        team_menu.submenu_action = true;
        let rows = [ui_kit::Item::action("settings", tr!("ui.preferences"), "settings"), team_menu];
        let menu = ui_kit::Menu::popup(ctx, egui::Id::unique("teams_settings_menu"), ui_kit::MenuAnchor::Rect(rect), &rows, first);
        app.teams.settings_menu = (!menu.close).then_some((rect, false));
        if let Some(item) = menu.picked {
            if item.id == "settings" {
                crate::prefs::open_at(app, 0);
            } else if matches!(item.id.as_str(), "teams.accounts" | "teams.accounts.menu") {
                app.start("teams.accounts");
            } else if matches!(item.id.as_str(), "teams.devices" | "teams.sign_out") {
                let value = item.params.unwrap_or_else(|| json!({}));
                if app.run(&item.id, value).is_ok()
                    && item.id == "teams.devices"
                    && let Some(AccountAction::Devices(source)) = app.teams.account_actions.pop()
                {
                    app.teams.account_actions.push(AccountAction::DevicesInBrowser(source));
                }
            }
        }
    }
    if !app.teams.accounts_open {
        return;
    }
    let (closed, action) = ui_kit::Window::new(egui::Id::unique("teams_accounts"), "settings", tr!("library.team_accounts")).show(ctx, true, |ui| {
        ui_kit::section_heading(ui, tr!("library.team_accounts"));
        let mut seen = std::collections::HashSet::new();
        for source in app.teams.provider.sources.clone() {
            if !seen.insert((source.origin.clone(), source.account.clone())) {
                continue;
            }
            let status = connection_label(&source.connection);
            ui_kit::value_row(ui, &source.origin, &format!("{} · {status}", source.account.0));
            ui.horizontal_wrapped(|ui| {
                if source.connection != provider::Connection::Connected
                    && ui_kit::button(ui, tr!("library.sign_in"), ui_kit::Button::Primary).clicked()
                {
                    app.teams.server_url.clone_from(&source.origin);
                    let _ = app.run("teams.connect", json!({"server":source.origin}));
                    if let Some(AccountAction::Connect(server)) = app.teams.account_actions.pop() {
                        app.teams.account_actions.push(AccountAction::ConnectInBrowser(server));
                    }
                }
                if ui_kit::button(ui, tr!("library.sign_out"), ui_kit::Button::Normal).clicked() {
                    let _ = app.run("teams.sign_out", json!({"source":source.id.0}));
                }
                if ui_kit::button(ui, tr!("library.devices"), ui_kit::Button::Normal).clicked()
                    && app.run("teams.devices", json!({"source":source.id.0})).is_ok()
                    && let Some(AccountAction::Devices(source)) = app.teams.account_actions.pop()
                {
                    app.teams.account_actions.push(AccountAction::DevicesInBrowser(source));
                }
            });
        }
        git_tokens(app, ui);
        if cfg!(target_arch = "wasm32") {
            ui.label(tr!("library.web_session"));
            if ui_kit::button(ui, tr!("library.continue_browser"), ui_kit::Button::Primary).clicked() {
                app.teams.account_actions.push(AccountAction::ReopenBrowser);
            }
        } else {
            ui_kit::text_row(ui, tr!("library.server_url"), &mut app.teams.server_url, "https://cad.example.com");
            let canonical = app.services.team_origin.and_then(|normalize| normalize(&app.teams.server_url));
            if let Some(origin) = &canonical {
                ui_kit::value_row(ui, tr!("library.server_origin"), origin);
            }
            if ui_kit::button(
                ui,
                tr!("library.continue_browser"),
                ui_kit::Button::Enabled(canonical.is_some() && app.teams.authorization_url.is_none()),
            )
            .clicked()
            {
                let _ = app.run("teams.connect", json!({"server":canonical}));
                if let Some(AccountAction::Connect(server)) = app.teams.account_actions.pop() {
                    app.teams.account_actions.push(AccountAction::ConnectInBrowser(server));
                }
            }
        }
        if let Some(status) = &app.teams.account_status {
            // Wrapped: a sign-in error ends with what to do, which a cut-off line would hide.
            ui.add(egui::Label::new(status).wrap());
        }
        ui.horizontal_wrapped(|ui| {
            if ui_kit::button(ui, tr!("library.open_browser"), ui_kit::Button::Enabled(app.teams.authorization_url.is_some())).clicked() {
                app.teams.account_actions.push(AccountAction::ReopenBrowser);
            }
            if ui_kit::button(ui, tr!("ui.cancel"), ui_kit::Button::Normal).clicked() {
                let _ = app.run("teams.cancel", json!({}));
            }
        });
    });
    app.teams.accounts_open = !closed && action == ui_kit::Action::None;
    if !app.teams.accounts_open {
        app.teams.account_actions.push(AccountAction::Cancel);
    }
}

/// Bind only an acknowledged Open, never a library selection.
pub fn bind_document(app: &mut SolveApp, source: provider::Source, item: provider::Entry) {
    let Some(path) = app.session.path.clone().or_else(|| (!item.can.download).then(String::new)) else { return };
    app.session.read_only = !item.can.edit || !item.can.download;
    if !path.is_empty()
        && let Some(resolve) = &app.services.remote_binding
    {
        app.home.recent.retain(|candidate| {
            candidate == &path
                || resolve(candidate).is_none_or(|old| old.origin != source.origin || old.account != source.account || old.item.id != item.id)
        });
    }
    if let Some(transport) = &app.services.team_http {
        let (sender, _) = std::sync::mpsc::channel();
        transport(
            crate::review_pins::server::Request {
                origin: source.origin.clone(),
                account: source.account.clone(),
                method: "POST",
                endpoint: "/me/recent".into(),
                body: Some(json!({"path":item.locator})),
            },
            sender,
        );
    }
    let binding = provider::DocumentBinding { origin: source.origin, account: source.account, source: source.id, item, engine_path: path };
    // Opened to edit: a team that reserves files when they're opened says whether this one may be.
    if binding.item.can.edit && binding.item.can.download && binding.item.version.is_none() && !binding.engine_path.is_empty() {
        reserve_on_open(app, app.session.uid, &binding);
    }
    app.teams.bindings.insert(app.session.uid, binding);
}

/// A `/reservations/…` reply: the file's path and who holds it now (`None` once it's released).
pub fn reservation_reply(endpoint: &str, reply: &serde_json::Value) -> Option<(String, Option<provider::Holder>)> {
    if !endpoint.starts_with("/reservations/") {
        return None;
    }
    let path = reply.get("path")?.as_str()?.to_owned();
    let holder = serde_json::from_value(reply.get("reserved_by")?.clone()).ok()?;
    Some((path, holder))
}

/// Keeps what an open team file says about its reservation as the server last said it, so the
/// File menu offers "Release reservation when saving" while it's yours (the binding is opened
/// with the reservation as it stood then). Only the current file (not a version) on the same
/// server and account.
pub fn take_reservation(
    binding: &mut provider::DocumentBinding,
    (origin, account): (&str, &str),
    path: &str,
    holder: &Option<provider::Holder>,
) -> bool {
    let same = binding.origin == origin && binding.account.0 == account && binding.item.locator == path && binding.item.version.is_none();
    if same {
        binding.item.kept.reserved_by.clone_from(holder);
    }
    same
}

/// Every open file a reservation reply is about takes the reservation as it is now.
pub(crate) fn note_reservation(app: &mut SolveApp, to: (&str, &str), endpoint: &str, reply: &serde_json::Value) {
    let Some((path, holder)) = reservation_reply(endpoint, reply) else { return };
    for binding in app.teams.bindings.values_mut() {
        take_reservation(binding, to, &path, &holder);
    }
}

/// `POST /reservations/{path}?open=true` for a team file opened to edit: the server reserves it
/// when its team asks for that, or says it's held by someone else and must open read-only.
fn reserve_on_open(app: &mut SolveApp, uid: u64, binding: &provider::DocumentBinding) {
    let Some(transport) = &app.services.team_http else { return };
    if app.teams.held_on_open.get(&uid).is_some_and(|held| held.origin == binding.origin && held.item.locator == binding.item.locator) {
        return;
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let call = hub_git::reserve_on_open(&binding.item.locator);
    transport(
        crate::review_pins::server::Request {
            origin: binding.origin.clone(),
            account: binding.account.clone(),
            method: call.method,
            endpoint: call.endpoint,
            body: call.body,
        },
        sender,
    );
    app.teams.open_pending.push((uid, binding.clone(), receiver));
}

/// What the server said about files opened to edit, and the releases of those whose tab closed.
fn opened_for_edit(app: &mut SolveApp, ctx: &egui::Context) {
    let mut pending = std::mem::take(&mut app.teams.open_pending);
    pending.retain(|(uid, binding, receiver)| match receiver.try_recv() {
        Ok(Ok(value)) => {
            let still = app.teams.bindings.get(uid).is_some_and(|b| b.origin == binding.origin && b.item.locator == binding.item.locator);
            if still {
                note_reservation(app, (&binding.origin, &binding.account.0), &hub_git::reserve_on_open(&binding.item.locator).endpoint, &value);
            }
            let reply: hub_git::OpenReply = serde_json::from_value(value).unwrap_or_default();
            if !still {
                // Closed before the answer came: give back what it took.
                if reply.holds() {
                    release_held(app, binding);
                }
                return false;
            }
            if let Some(said) = crate::hub::view_state::opened_read_only(&reply) {
                if let Some(bound) = app.teams.bindings.get_mut(uid) {
                    bound.item.can.edit = false;
                }
                if app.session.uid == *uid {
                    app.session.read_only = true;
                }
                app.set_status(said, true);
            } else if reply.holds() {
                app.teams.held_on_open.insert(*uid, binding.clone());
            }
            false
        }
        // An older server or a refused request: the file opens as it did before.
        Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        Err(std::sync::mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            true
        }
    });
    app.teams.open_pending.extend(pending);
    let closed: Vec<u64> = app
        .teams
        .held_on_open
        .iter()
        .filter(|(uid, held)| {
            crate::documents::tab_for_uid(app, **uid).is_none()
                || app.teams.bindings.get(uid).is_none_or(|b| b.origin != held.origin || b.item.locator != held.item.locator)
        })
        .map(|(uid, _)| *uid)
        .collect();
    for uid in closed {
        if let Some(held) = app.teams.held_on_open.remove(&uid) {
            release_held(app, &held);
        }
    }
}

/// `DELETE /reservations/{path}?mine=true`: ends this account's own reservation only.
fn release_held(app: &SolveApp, binding: &provider::DocumentBinding) {
    let Some(transport) = &app.services.team_http else { return };
    let (sender, _) = std::sync::mpsc::channel();
    let call = hub_git::release_mine(&binding.item.locator);
    transport(
        crate::review_pins::server::Request {
            origin: binding.origin.clone(),
            account: binding.account.clone(),
            method: call.method,
            endpoint: call.endpoint,
            body: call.body,
        },
        sender,
    );
}

/// Applied only after the engine validated an explicit command; never opens a dialog.
pub fn command(app: &mut SolveApp, id: &str, value: &serde_json::Value) {
    match id {
        "library.create_folder" => {
            let Some(source) = app.teams.provider.source().filter(|source| source.connection == provider::Connection::Connected).cloned() else {
                return;
            };
            let Some(listing) = app.teams.provider.listing.as_ref().filter(|listing| listing.can.create_folder) else { return };
            let Some(folder) = listing.location.id.0.strip_prefix("path:") else { return };
            if app.teams.folder_job.is_some() {
                return;
            }
            let Some(name) = value["name"].as_str() else { return };
            let path = if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") };
            let Some(transport) = &app.services.team_http else { return };
            let (sender, receiver) = std::sync::mpsc::channel();
            transport(
                crate::review_pins::server::Request {
                    origin: source.origin,
                    account: source.account.clone(),
                    method: "PUT",
                    endpoint: format!("/folder/{}", provider::path(&path)),
                    body: None,
                },
                sender,
            );
            app.teams.folder_job = Some((source.id, source.account, listing.location.id.clone(), receiver));
        }
        "library.source" => switch_source(app, value["source"].as_str().map(|s| provider::SourceId(s.into()))),
        "library.navigate" => {
            if let Some(location) = value["location"].as_str() {
                app.teams.provider.browse(provider::LocationId(location.into()));
            }
        }
        "library.refresh" => {
            remote_refresh(app);
        }
        "library.open" => {
            if let Some(item) = value["item"].as_str().and_then(|id| remote_entry(app, Path::new(id))) {
                app.teams.provider.queue(provider::Intent::Open { item, target_document: app.session.uid });
            }
        }
        "teams.connect" => {
            if let Some(server) = value["server"].as_str() {
                app.teams.account_actions.push(AccountAction::Connect(server.into()));
            }
        }
        "teams.sign_out" | "teams.devices" => {
            if let Some(source) = value["source"].as_str() {
                let source = provider::SourceId(source.into());
                if id == "teams.sign_out" {
                    if let Some(origin) = app.teams.provider.sources.iter().find(|current| current.id == source).map(|current| current.origin.clone())
                    {
                        sign_out_origin(app, &origin);
                        app.teams.account_status = Some(tr!("library.signing_out").into());
                    }
                    app.teams.account_actions.push(AccountAction::SignOut(source));
                } else {
                    app.teams.account_actions.push(AccountAction::Devices(source));
                }
            }
        }
        "teams.cancel" => app.teams.account_actions.push(AccountAction::Cancel),
        _ => {}
    }
}

fn attention(app: &mut SolveApp, ctx: &egui::Context) {
    if let Some((source, account, location, receiver)) = app.teams.folder_job.take() {
        match receiver.try_recv() {
            Ok(result)
                if app.teams.provider.source().is_some_and(|current| current.id == source && current.account == account)
                    && app.teams.provider.location.as_ref() == Some(&location) =>
            {
                match result {
                    Ok(_) => {
                        if let Some(picker) = app.teams.picker.as_mut() {
                            picker.new_folder = None;
                        }
                        remote_refresh(app);
                    }
                    Err(error) => app.teams.error = Some(error),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                app.teams.folder_job = Some((source, account, location, receiver));
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            _ => {}
        }
    }
    let mut pending = std::mem::take(&mut app.teams.attention_pending);
    pending.retain_mut(|(origin, account, receiver)| match receiver.try_recv() {
        Ok(Ok(value)) => {
            if !app.teams.provider.sources.iter().any(|s| {
                s.origin == *origin
                    && s.account == *account
                    && matches!(s.connection, provider::Connection::Connected | provider::Connection::Disconnected)
            }) {
                return false;
            }
            if let Some(unread) = value["unread"].as_u64().and_then(|n| usize::try_from(n).ok()) {
                app.teams.attention_counts.insert((origin.clone(), account.clone()), unread);
            }
            for source in app.teams.provider.sources.iter_mut().filter(|s| s.origin == *origin && s.account == *account) {
                source.unread = value["locations"]
                    .as_array()
                    .and_then(|locations| locations.iter().find(|l| l["location"].as_str() == Some(source.location.0.as_str())))
                    .and_then(|l| l["unread"].as_u64())
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0);
            }
            false
        }
        Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        Err(std::sync::mpsc::TryRecvError::Empty) => true,
    });
    app.teams.attention_pending = pending;
    let now = crate::now_ms();
    if !app.teams.provider.sources.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_secs(if app.teams.attention_pending.is_empty() { 30 } else { 1 }));
    }
    if now - app.teams.attention_at < 30_000.0 || !app.teams.attention_pending.is_empty() {
        return;
    }
    let Some(transport) = &app.services.team_http else { return };
    app.teams.attention_at = now;
    let mut seen = std::collections::HashSet::new();
    for source in &app.teams.provider.sources {
        if source.connection != provider::Connection::Connected || !seen.insert((source.origin.clone(), source.account.clone())) {
            continue;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        transport(
            crate::review_pins::server::Request {
                origin: source.origin.clone(),
                account: source.account.clone(),
                method: "GET",
                endpoint: "/attention".into(),
                body: None,
            },
            sender,
        );
        app.teams.attention_pending.push((source.origin.clone(), source.account.clone(), receiver));
    }
    if !seen.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

/// Forget private browsing state while preserving every open design buffer and binding.
pub fn sign_out_origin(app: &mut SolveApp, origin: &str) {
    let private: Vec<_> = app
        .home
        .recent
        .iter()
        .filter(|path| app.services.remote_binding.as_ref().and_then(|resolve| resolve(path)).is_some_and(|binding| binding.origin == origin))
        .cloned()
        .collect();
    app.home.hide_private(&private);
    app.teams.account_status = Some(tr!("library.signed_out").into());
    let current = app.teams.provider.source().is_some_and(|s| s.origin == origin);
    let ids: Vec<_> = app.teams.provider.sources.iter().filter(|s| s.origin == origin).map(|s| s.id.clone()).collect();
    for id in ids {
        app.teams.provider.disconnect(&id);
    }
    app.teams.project_names.retain(|(server, _, _), _| server != origin);
    app.teams.attention_counts.retain(|(server, _), _| server != origin);
    app.teams.attention_pending.retain(|(server, _, _)| server != origin);
    if current {
        if let Some(picker) = app.teams.picker.take() {
            let _ = picker.answer.send(None);
        }
        app.teams.thumbs.clear();
        app.teams.provider.filter.clear();
        app.teams.pending_binding = None;
    }
}

pub fn tick(app: &mut SolveApp, ctx: &egui::Context) {
    attention(app, ctx);
    presence(app, ctx);
    released(app, ctx);
    opened_for_edit(app, ctx);
    let mut hub = std::mem::take(&mut app.teams.hub);
    hub.tick(app, ctx);
    app.teams.hub = hub;
    if app.teams.pending_binding.as_ref().is_some_and(|(path, _, _)| app.session.path.as_ref() == Some(path))
        && let Some((_, source, item)) = app.teams.pending_binding.take()
    {
        bind_document(app, source, item);
    }
}

/// Tell the server which team designs are open here (again every [`PRESENCE_S`]) and which were
/// closed, and keep its answer: who else has each one open. No lock: anyone may still open and
/// save it.
fn presence(app: &mut SolveApp, ctx: &egui::Context) {
    let mut pending = std::mem::take(&mut app.teams.presence_pending);
    pending.retain_mut(|(uid, receiver)| match receiver.try_recv() {
        Ok(Ok(value)) => {
            if app.teams.presence_sent.contains_key(uid) {
                let others = serde_json::from_value(value["opened_by"].clone()).unwrap_or_default();
                let hidden = value["opened_by_hidden"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                app.teams.presence.insert(*uid, (others, hidden));
            }
            false
        }
        Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        Err(std::sync::mpsc::TryRecvError::Empty) => true,
    });
    app.teams.presence_pending = pending;
    let Some(transport) = &app.services.team_http else { return };
    let send = |binding: &provider::DocumentBinding, open: bool| {
        let (sender, receiver) = std::sync::mpsc::channel();
        transport(
            crate::review_pins::server::Request {
                origin: binding.origin.clone(),
                account: binding.account.clone(),
                method: "POST",
                endpoint: "/presence".into(),
                body: Some(json!({"path": binding.item.locator, "open": open, "version": binding.item.version})),
            },
            sender,
        );
        receiver
    };
    let open: HashMap<u64, provider::DocumentBinding> = app
        .teams
        .bindings
        .iter()
        .filter(|(uid, binding)| !binding.engine_path.is_empty() && crate::documents::tab_for_uid(app, **uid).is_some())
        .map(|(uid, binding)| (*uid, binding.clone()))
        .collect();
    let closed: Vec<u64> = app.teams.presence_sent.keys().filter(|uid| !open.contains_key(uid)).copied().collect();
    for uid in closed {
        if let Some(binding) = app.teams.presence_sent.remove(&uid) {
            drop(send(&binding, false));
        }
        app.teams.presence.remove(&uid);
    }
    let now = ctx.input(|i| i.time);
    let due = now - app.teams.presence_at >= PRESENCE_S;
    let mut asked = Vec::new();
    for (uid, binding) in open {
        if due || !app.teams.presence_sent.contains_key(&uid) {
            asked.push((uid, send(&binding, true)));
            app.teams.presence_sent.insert(uid, binding);
        }
    }
    if due {
        app.teams.presence_at = now;
    }
    app.teams.presence_pending.extend(asked);
    if !app.teams.presence_sent.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(PRESENCE_S));
    }
}

/// The window's title for the active design when others have it open too: "Bracket (also opened by
/// Ann)". `None` when nobody else does.
pub(crate) fn title_with_presence(app: &SolveApp, design: &str) -> Option<String> {
    let (others, hidden) = app.teams.presence.get(&app.session.uid)?;
    let names: Vec<String> = others.iter().take(3).map(|o| o.name.clone().unwrap_or_else(|| o.id.clone())).collect();
    let more = others.len().saturating_sub(names.len()) + hidden;
    Some(match (names.is_empty(), more) {
        (true, 0) => return None,
        (true, n) => tr!("hub.title_opened_by_others", design = design, n = &n.to_string()),
        (false, 0) => tr!("hub.title_opened_by", design = design, who = &names.join(", ")),
        (false, n) => tr!("hub.title_opened_by", design = design, who = &format!("{} +{n}", names.join(", "))),
    })
}

pub(crate) fn thumbnail(state: &mut TeamsState, item: &provider::Entry) -> Option<ui_kit::PreviewArt> {
    match state.thumbs.get(&item.id.0) {
        Some(texture) => texture.as_ref().map(ui_kit::PreviewTextures::art),
        None => {
            state.provider.thumbnail(item);
            None
        }
    }
}
