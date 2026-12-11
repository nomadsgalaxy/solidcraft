//! Provider-backed compositions inside the existing library panel.
use super::*;
use crate::ui_kit::{self, BackingTooltipExt as _};

#[derive(Clone, Debug)]
pub enum AccountAction {
    Connect(String),
    ConnectInBrowser(String),
    Cancel,
    ReopenBrowser,
    SignOut(provider::SourceId),
    Devices(provider::SourceId),
    DevicesInBrowser(provider::SourceId),
}

pub(super) fn remote_entry(app: &SolveApp, key: &Path) -> Option<provider::Entry> {
    if let Some(detail) = app.parts_library.provider.detail.as_ref().filter(|entry| Path::new(&entry.id.0) == key) {
        return Some(detail.clone());
    }
    app.parts_library.provider.listing.as_ref()?.entries.iter().find(|e| Path::new(&e.id.0) == key).cloned()
}
pub(super) fn remote_sort(app: &SolveApp) -> (String, bool) {
    use LibrarySort::*;
    let sort = app.preferences.library_sort;
    (if matches!(sort, NameAscending | NameDescending) { "name" } else { "modified" }.into(), matches!(sort, NameDescending | ModifiedDescending))
}
pub(super) fn remote_refresh(app: &mut SolveApp) {
    let Some(location) = app.parts_library.provider.location.clone().or_else(|| app.parts_library.provider.source().map(|s| s.location.clone()))
    else {
        return;
    };
    let (sort, descending) = remote_sort(app);
    app.parts_library.remote_refreshed_at = crate::now_ms();
    app.parts_library.provider.list(location, None, sort, descending);
}

/// Called by a host after discovery. No implicit panel opening or document changes.
pub fn install_sources(app: &mut SolveApp, origin: &str, sources: provider::Sources) {
    let account = provider::AccountId(sources.account.id);
    let reconnecting = app.parts_library.provider.source().is_some_and(|source| source.origin == origin && source.account == account);
    let previous: std::collections::HashSet<_> = app
        .parts_library
        .provider
        .sources
        .iter()
        .filter(|source| source.origin == origin && source.account != account)
        .map(|source| source.account.clone())
        .collect();
    for previous_account in &previous {
        app.parts_library.changed_accounts.insert((origin.into(), previous_account.clone()));
    }
    if !previous.is_empty() {
        sign_out_origin(app, origin);
    }
    app.parts_library.changed_accounts.remove(&(origin.into(), account.clone()));
    app.parts_library.attention_counts.insert((origin.into(), account.clone()), sources.unread);
    let switching = app.parts_library.provider.source().is_some_and(|s| s.origin == origin && s.account != account);
    if switching {
        switch_source(app, None);
    }
    let replaced: std::collections::HashSet<_> =
        app.parts_library.provider.sources.iter().filter(|s| s.origin == origin).map(|s| s.id.clone()).collect();
    app.parts_library.team_sources.retain(|id| !replaced.contains(id));
    app.parts_library.provider.sources.retain(|s| s.origin != origin);
    app.parts_library.project_names.retain(|(server, _, _), _| server != origin);
    for source in sources.sources.into_iter().take(100) {
        for project in source.projects.into_iter().take(provider::MAX_ITEMS) {
            if let Some(name) = project.name {
                app.parts_library.project_names.insert((origin.to_owned(), account.clone(), project.location), name);
            }
        }
        let label = source.name.unwrap_or_else(|| {
            match source.kind.as_str() {
                "recent" => tr!("teams.recent"),
                "shared" => tr!("library.shared_with_me"),
                _ => tr!("ui.home"),
            }
            .to_owned()
        });
        let id = provider::SourceId(format!("{origin}|{}|{}", account.0, source.location.0));
        if source.kind == "team" {
            app.parts_library.team_sources.insert(id.clone());
        }
        app.parts_library.provider.sources.push(provider::Source {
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
        if !app.parts_library.provider.sources.iter().any(|source| &source.id == id) {
            app.parts_library.provider.disconnect(id);
        }
    }
    if app.parts_library.provider.active.as_ref().is_some_and(|id| !app.parts_library.provider.sources.iter().any(|source| &source.id == id)) {
        switch_source(app, None);
    }
    app.parts_library.account_status = None;
    if reconnecting && app.parts_library.provider.source().is_some() {
        app.parts_library.folder_job = None;
        app.parts_library.error = None;
        remote_refresh(app);
    }
    // Browsers have no local folder provider. Pick a server source without showing its panel.
    if cfg!(target_arch = "wasm32") && app.parts_library.provider.active.is_none() {
        let first = app.parts_library.provider.sources.first().map(|s| s.id.clone());
        switch_source(app, first);
    }
}
fn switch_source(app: &mut SolveApp, id: Option<provider::SourceId>) {
    app.parts_library.folder_job = None;
    app.parts_library.provider.select_source(id);
    app.parts_library.entries.clear();
    app.parts_library.selected = None;
    app.parts_library.thumbs.clear();
    app.parts_library.thumb_revisions.clear();
    app.parts_library.queued.clear();
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.parts_library.local.clear();
    }
    app.parts_library.listed = None;
    app.parts_library.error = None;
    app.parts_library.filter.clone_from(&app.parts_library.provider.filter);
    if app.parts_library.provider.active.is_some() {
        remote_refresh(app);
    }
}
/// Hosts deliver completed work through this single stale-response gate.
pub fn accept_response(app: &mut SolveApp, ctx: &egui::Context, response: provider::Response) {
    let expired = (app.parts_library.provider.is_current(&response.ticket) && matches!(&response.result, Err(provider::Failure::Expired)))
        .then(|| app.parts_library.provider.source().map(|source| (source.origin.clone(), source.account.clone())))
        .flatten();
    let payload = app.parts_library.provider.accept(response);
    if let Some((origin, account)) = expired {
        sign_out_origin(app, &origin);
        for source in &mut app.parts_library.provider.sources {
            if source.origin == origin && source.account == account {
                source.connection = provider::Connection::Expired;
            }
        }
        app.parts_library.provider.error = Some(provider::Failure::Expired);
    }
    let Some(payload) = payload else {
        if let Some(error) = &app.parts_library.provider.error {
            let message: String = match error {
                provider::Failure::Expired => tr!("library.session_expired").into(),
                provider::Failure::Disconnected => tr!("library.disconnected").into(),
                provider::Failure::CursorExpired => tr!("library.list_changed").into(),
                _ => tr!("library.unavailable").into(),
            };
            if matches!(error, provider::Failure::Unavailable) && app.parts_library.provider.listing.is_some() {
                app.set_status(message, true);
            } else {
                app.parts_library.error = Some(message);
            }
            if app.parts_library.provider.listing.is_none() {
                app.parts_library.entries.clear();
                app.parts_library.thumbs.clear();
            }
        }
        return;
    };
    match payload {
        provider::Payload::Listing(_) => {
            app.parts_library.error = None;
            if let Some(listing) = &app.parts_library.provider.listing {
                for entry in &listing.entries {
                    let revision = Some(entry.etag.clone().unwrap_or_else(|| listing.listing_revision.clone()));
                    if app.parts_library.thumb_revisions.get(&entry.id.0) != Some(&revision) {
                        app.parts_library.thumbs.remove(&entry.id.0);
                    }
                    app.parts_library.thumb_revisions.insert(entry.id.0.clone(), revision);
                }
                let visible: std::collections::HashSet<_> = listing.entries.iter().map(|e| e.id.0.clone()).collect();
                app.parts_library.thumbs.retain(|id, _| visible.contains(id));
                app.parts_library.thumb_revisions.retain(|id, _| visible.contains(id));
            }
            app.parts_library.entries = app
                .parts_library
                .provider
                .listing
                .as_ref()
                .map(|l| {
                    l.entries
                        .iter()
                        .filter_map(|e| {
                            let kind = if e.kind == "folder" { Kind::Folder } else { Kind::of(Path::new(&e.locator))? };
                            let name = if kind == Kind::Folder {
                                app.parts_library
                                    .provider
                                    .source()
                                    .and_then(|source| {
                                        app.parts_library.project_names.get(&(
                                            source.origin.clone(),
                                            source.account.clone(),
                                            provider::LocationId(format!("path:{}", e.locator)),
                                        ))
                                    })
                                    .cloned()
                                    .unwrap_or_else(|| e.name.clone())
                            } else {
                                e.name.clone()
                            };
                            Some(Entry {
                                path: PathBuf::from(&e.id.0),
                                name,
                                kind,
                                count: e.count.unwrap_or(0),
                                modified: e.modified.and_then(|secs| std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs))),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let team_root = app.parts_library.provider.source().is_some_and(|source| {
                app.parts_library.team_sources.contains(&source.id)
                    && app.parts_library.provider.listing.as_ref().is_some_and(|listing| listing.location.id == source.location)
            });
            if team_root && app.parts_library.filter.is_empty() {
                for (id, label) in [("shared", tr!("library.shared_with_me")), ("recent", tr!("teams.recent"))] {
                    app.parts_library
                        .entries
                        .insert(0, Entry { path: PathBuf::from(id), name: label.into(), kind: Kind::Folder, count: 0, modified: None });
                }
            }
            if app.parts_library.selected.as_ref().is_some_and(|selected| !app.parts_library.entries.iter().any(|entry| &entry.path == selected)) {
                app.parts_library.selected = None;
            }
        }
        provider::Payload::Picture { item, bytes } => {
            let image = bytes.and_then(crate::home::decode_thumbnail);
            crate::home::install_texture(&mut app.parts_library.thumbs, ctx, &item.0, image);
        }
        provider::Payload::Opened { item, path, target_document }
            if app.session.uid == target_document && item.can.download && !app.file_picker_busy() && !app.file_load_holds() =>
        {
            if let Some(source) = app.parts_library.provider.source().cloned() {
                app.parts_library.pending_binding = Some((path.clone(), source, item));
            }
            app.open_chosen_file(&path);
        }
        _ => {}
    }
}
pub(super) fn source_control(app: &mut SolveApp, ui: &mut egui::Ui) {
    let source = app.parts_library.provider.source();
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
    if app.services.pick_folder.is_some() {
        rows.push(ui_kit::Item::action("library.source.local", tr!("library.this_computer"), "folder"));
        rows.push(ui_kit::Item::action("library.choose_folder", tr!("parts_library.choose"), "folder"));
    }
    let mut group = None;
    for source in &app.parts_library.provider.sources {
        let key = (source.origin.clone(), source.account.0.clone());
        if group.as_ref() != Some(&key) {
            rows.push(ui_kit::Item::heading(&format!("{} · {}", source.origin, source.account.0)));
            group = Some(key);
        }
        rows.push(
            ui_kit::Item::action("library.source", &source.label, "folder")
                .with(json!({"source":source.id.0}))
                .checked(app.parts_library.provider.active.as_ref() == Some(&source.id)),
        );
    }
    if app.parts_library.provider.source().is_some() {
        rows.push(ui_kit::Item::action("library.notifications", tr!("teams.notifications"), "document_browser"));
    }
    rows.push(ui_kit::Item::sep());
    rows.push(ui_kit::Item::action("teams.accounts", tr!("library.connect"), "settings"));
    let menu = ui_kit::Menu::button_items_triggered(&button, &rows, std::mem::take(&mut app.parts_library.source_menu));
    if let Some(item) = menu.picked {
        match item.id.as_str() {
            "library.source.local" => {
                let _ = app.run("library.source", json!({"source":null}));
            }
            "library.choose_folder" => {
                switch_source(app, None);
                choose_folder(app);
            }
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
    if let Some(source) = app.parts_library.provider.source() {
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
pub(super) fn remote_breadcrumb(app: &SolveApp, ui: &mut egui::Ui, acts: &mut Acts) {
    let Some(listing) = &app.parts_library.provider.listing else { return };
    ui.horizontal_wrapped(|ui| {
        for location in &listing.ancestors {
            let button = ui_kit::button(ui, location_label(location), ui_kit::Button::Small);
            if button.clicked() {
                acts.enter = Some(PathBuf::from(&location.id.0));
            }
        }
        ui.label(item_count(app));
    });
}
pub(super) fn detail_card(app: &SolveApp, ui: &mut egui::Ui, acts: &mut Acts, height: f32) {
    let Some(selected) = app.parts_library.selected.as_ref().and_then(|p| app.parts_library.entries.iter().find(|e| &e.path == p)) else { return };
    ui.separator();
    let remote = remote_entry(app, &selected.path);
    ui_kit::section_heading(ui, &selected.name);
    let metadata =
        egui::ScrollArea::vertical().id_salt("library_detail").max_height((height - Tokens::get().control_height * 2.0).max(0.0)).show(ui, |ui| {
            ui.label(match selected.kind {
                Kind::Design => tr!("library.design_file"),
                Kind::Folder => tr!("library.folder_kind"),
                Kind::Step => "STEP",
                Kind::Mesh => tr!("library.mesh_kind"),
            });
            if let Some(entry) = &remote {
                if let Some(author) = &entry.modified_by {
                    ui_kit::value_row(ui, tr!("library.modified_by"), author);
                }
                if let Some(modified) = entry.modified {
                    ui_kit::value_row(ui, tr!("library.modified"), &crate::home::recent_time_at(app, modified, (crate::now_ms() / 1000.0) as u64));
                }
                if let Some(listing) = app.parts_library.provider.listing.as_ref().filter(|listing| !listing.ancestors.is_empty()) {
                    let location =
                        ui_kit::value_row(ui, tr!("library.location"), &listing.ancestors.iter().map(location_label).collect::<Vec<_>>().join(" / "));
                    crate::scenario::publish_rect("library:detail_location", location.rect);
                }
                ui_kit::value_row(
                    ui,
                    tr!("library.access"),
                    if entry.can.edit {
                        tr!("library.writable")
                    } else if entry.can.download {
                        tr!("library.read_only")
                    } else {
                        tr!("library.preview_only")
                    },
                );
                if let Some(size) = entry.size {
                    ui_kit::value_row(ui, tr!("library.size"), &tr!("library.bytes", n = &size.to_string()));
                }
            } else if app.parts_library.provider.active.is_none() {
                ui_kit::value_row(ui, tr!("library.location"), &selected.path.to_string_lossy());
            }
        });
    crate::scenario::publish_rect("library:detail_metadata", metadata.inner_rect);
    ui.horizontal_wrapped(|ui| {
        let can_open = remote.as_ref().is_none_or(|e| e.can.view)
            && app.parts_library.provider.source().is_none_or(|source| source.connection == provider::Connection::Connected);
        if ui_kit::button(ui, tr!("parts_library.open"), ui_kit::Button::Enabled(can_open)).clicked() {
            acts.open = Some(selected.path.clone());
        }
        let insert = ui_kit::button(ui, tr!("parts_library.insert"), ui_kit::Button::Enabled(remote.is_none()));
        if insert.clicked() {
            acts.insert = Some(selected.path.clone());
        }
        if remote.is_some() {
            insert.backing_on_hover_text(tr!("library.remote_link_unavailable"));
        }
    });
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
    if let Some((rect, first)) = app.parts_library.settings_menu {
        let mut accounts = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for source in &app.parts_library.provider.sources {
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
        app.parts_library.settings_menu = (!menu.close).then_some((rect, false));
        if let Some(item) = menu.picked {
            if item.id == "settings" {
                crate::prefs::open_at(app, 0);
            } else if matches!(item.id.as_str(), "teams.accounts" | "teams.accounts.menu") {
                app.start("teams.accounts");
            } else if matches!(item.id.as_str(), "teams.devices" | "teams.sign_out") {
                let value = item.params.unwrap_or_else(|| json!({}));
                if app.run(&item.id, value).is_ok()
                    && item.id == "teams.devices"
                    && let Some(AccountAction::Devices(source)) = app.parts_library.account_actions.pop()
                {
                    app.parts_library.account_actions.push(AccountAction::DevicesInBrowser(source));
                }
            }
        }
    }
    if !app.parts_library.accounts_open {
        return;
    }
    let (closed, action) = ui_kit::Window::new(egui::Id::unique("teams_accounts"), "settings", tr!("library.team_accounts")).show(ctx, true, |ui| {
        ui_kit::section_heading(ui, tr!("library.team_accounts"));
        let mut seen = std::collections::HashSet::new();
        for source in app.parts_library.provider.sources.clone() {
            if !seen.insert((source.origin.clone(), source.account.clone())) {
                continue;
            }
            let status = connection_label(&source.connection);
            ui_kit::value_row(ui, &source.origin, &format!("{} · {status}", source.account.0));
            ui.horizontal_wrapped(|ui| {
                if source.connection != provider::Connection::Connected
                    && ui_kit::button(ui, tr!("library.sign_in"), ui_kit::Button::Primary).clicked()
                {
                    app.parts_library.server_url.clone_from(&source.origin);
                    let _ = app.run("teams.connect", json!({"server":source.origin}));
                    if let Some(AccountAction::Connect(server)) = app.parts_library.account_actions.pop() {
                        app.parts_library.account_actions.push(AccountAction::ConnectInBrowser(server));
                    }
                }
                if ui_kit::button(ui, tr!("library.sign_out"), ui_kit::Button::Normal).clicked() {
                    let _ = app.run("teams.sign_out", json!({"source":source.id.0}));
                }
                if ui_kit::button(ui, tr!("library.devices"), ui_kit::Button::Normal).clicked()
                    && app.run("teams.devices", json!({"source":source.id.0})).is_ok()
                    && let Some(AccountAction::Devices(source)) = app.parts_library.account_actions.pop()
                {
                    app.parts_library.account_actions.push(AccountAction::DevicesInBrowser(source));
                }
            });
        }
        if cfg!(target_arch = "wasm32") {
            ui.label(tr!("library.web_session"));
            if ui_kit::button(ui, tr!("library.continue_browser"), ui_kit::Button::Primary).clicked() {
                app.parts_library.account_actions.push(AccountAction::ReopenBrowser);
            }
        } else {
            ui_kit::text_row(ui, tr!("library.server_url"), &mut app.parts_library.server_url, "https://cad.example.com");
            let canonical = app.services.team_origin.and_then(|normalize| normalize(&app.parts_library.server_url));
            if let Some(origin) = &canonical {
                ui_kit::value_row(ui, tr!("library.server_origin"), origin);
            }
            if ui_kit::button(
                ui,
                tr!("library.continue_browser"),
                ui_kit::Button::Enabled(canonical.is_some() && app.parts_library.authorization_url.is_none()),
            )
            .clicked()
            {
                let _ = app.run("teams.connect", json!({"server":canonical}));
                if let Some(AccountAction::Connect(server)) = app.parts_library.account_actions.pop() {
                    app.parts_library.account_actions.push(AccountAction::ConnectInBrowser(server));
                }
            }
        }
        if let Some(status) = &app.parts_library.account_status {
            ui.label(status);
        }
        ui.horizontal_wrapped(|ui| {
            if ui_kit::button(ui, tr!("library.open_browser"), ui_kit::Button::Enabled(app.parts_library.authorization_url.is_some())).clicked() {
                app.parts_library.account_actions.push(AccountAction::ReopenBrowser);
            }
            if ui_kit::button(ui, tr!("ui.cancel"), ui_kit::Button::Normal).clicked() {
                let _ = app.run("teams.cancel", json!({}));
            }
        });
    });
    app.parts_library.accounts_open = !closed && action == ui_kit::Action::None;
    if !app.parts_library.accounts_open {
        app.parts_library.account_actions.push(AccountAction::Cancel);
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
    app.parts_library.bindings.insert(
        app.session.uid,
        provider::DocumentBinding { origin: source.origin, account: source.account, source: source.id, item, engine_path: path },
    );
}

/// Applied only after the engine validated an explicit command; never opens a dialog.
pub fn command(app: &mut SolveApp, id: &str, value: &serde_json::Value) {
    match id {
        "library.create_folder" => {
            let Some(source) = app.parts_library.provider.source().filter(|source| source.connection == provider::Connection::Connected).cloned()
            else {
                return;
            };
            let Some(listing) = app.parts_library.provider.listing.as_ref().filter(|listing| listing.can.create_folder) else { return };
            let Some(folder) = listing.location.id.0.strip_prefix("path:") else { return };
            if app.parts_library.folder_job.is_some() {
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
            app.parts_library.folder_job = Some((source.id, source.account, listing.location.id.clone(), receiver));
        }
        "library.source" => switch_source(app, value["source"].as_str().map(|s| provider::SourceId(s.into()))),
        "library.navigate" => {
            if let Some(location) = value["location"].as_str() {
                app.parts_library.provider.browse(provider::LocationId(location.into()));
                app.parts_library.selected = None;
                app.parts_library.entries.clear();
            }
        }
        "library.refresh" => {
            app.parts_library.listed = None;
            remote_refresh(app);
        }
        "library.open" => {
            if let Some(item) = value["item"].as_str().and_then(|id| remote_entry(app, Path::new(id))) {
                app.parts_library.provider.queue(provider::Intent::Open { item, target_document: app.session.uid });
            }
        }
        "teams.connect" => {
            if let Some(server) = value["server"].as_str() {
                app.parts_library.account_actions.push(AccountAction::Connect(server.into()));
            }
        }
        "teams.sign_out" | "teams.devices" => {
            if let Some(source) = value["source"].as_str() {
                let source = provider::SourceId(source.into());
                if id == "teams.sign_out" {
                    if let Some(origin) =
                        app.parts_library.provider.sources.iter().find(|current| current.id == source).map(|current| current.origin.clone())
                    {
                        sign_out_origin(app, &origin);
                        app.parts_library.account_status = Some(tr!("library.signing_out").into());
                    }
                    app.parts_library.account_actions.push(AccountAction::SignOut(source));
                } else {
                    app.parts_library.account_actions.push(AccountAction::Devices(source));
                }
            }
        }
        "teams.cancel" => app.parts_library.account_actions.push(AccountAction::Cancel),
        _ => {}
    }
}

pub(super) fn attention(app: &mut SolveApp, ctx: &egui::Context) {
    if let Some((source, account, location, receiver)) = app.parts_library.folder_job.take() {
        match receiver.try_recv() {
            Ok(result)
                if app.parts_library.provider.source().is_some_and(|current| current.id == source && current.account == account)
                    && app.parts_library.provider.location.as_ref() == Some(&location) =>
            {
                match result {
                    Ok(_) => {
                        if let Some(picker) = app.parts_library.picker.as_mut() {
                            picker.new_folder = None;
                        }
                        remote_refresh(app);
                    }
                    Err(error) => app.parts_library.error = Some(error),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                app.parts_library.folder_job = Some((source, account, location, receiver));
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            _ => {}
        }
    }
    let mut pending = std::mem::take(&mut app.parts_library.attention_pending);
    pending.retain_mut(|(origin, account, receiver)| match receiver.try_recv() {
        Ok(Ok(value)) => {
            if !app.parts_library.provider.sources.iter().any(|s| {
                s.origin == *origin
                    && s.account == *account
                    && matches!(s.connection, provider::Connection::Connected | provider::Connection::Disconnected)
            }) {
                return false;
            }
            if let Some(unread) = value["unread"].as_u64().and_then(|n| usize::try_from(n).ok()) {
                app.parts_library.attention_counts.insert((origin.clone(), account.clone()), unread);
            }
            for source in app.parts_library.provider.sources.iter_mut().filter(|s| s.origin == *origin && s.account == *account) {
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
    app.parts_library.attention_pending = pending;
    let now = crate::now_ms();
    if !app.parts_library.provider.sources.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_secs(if app.parts_library.attention_pending.is_empty() { 30 } else { 1 }));
    }
    if now - app.parts_library.attention_at < 30_000.0 || !app.parts_library.attention_pending.is_empty() {
        return;
    }
    let Some(transport) = &app.services.team_http else { return };
    app.parts_library.attention_at = now;
    let mut seen = std::collections::HashSet::new();
    for source in &app.parts_library.provider.sources {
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
        app.parts_library.attention_pending.push((source.origin.clone(), source.account.clone(), receiver));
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
    app.parts_library.account_status = Some(tr!("library.signed_out").into());
    let current = app.parts_library.provider.source().is_some_and(|s| s.origin == origin);
    let ids: Vec<_> = app.parts_library.provider.sources.iter().filter(|s| s.origin == origin).map(|s| s.id.clone()).collect();
    for id in ids {
        app.parts_library.provider.disconnect(&id);
    }
    app.parts_library.project_names.retain(|(server, _, _), _| server != origin);
    app.parts_library.attention_counts.retain(|(server, _), _| server != origin);
    app.parts_library.attention_pending.retain(|(server, _, _)| server != origin);
    if current {
        if let Some(picker) = app.parts_library.picker.take() {
            let _ = picker.answer.send(None);
        }
        app.parts_library.entries.clear();
        app.parts_library.selected = None;
        app.parts_library.thumbs.clear();
        app.parts_library.filter.clear();
        app.parts_library.provider.filter.clear();
        app.parts_library.pending_binding = None;
    }
}

fn location_label(location: &provider::Location) -> &str {
    location.name.as_deref().unwrap_or_else(|| match location.id.0.as_str() {
        "recent" => tr!("teams.recent"),
        "shared" => tr!("library.shared_with_me"),
        _ => tr!("ui.home"),
    })
}
