//! Same-origin host for the server provider used by Hub. The browser keeps its HttpOnly session.
use solidcraft_ui_egui::{
    SolveApp,
    teams::{
        self,
        provider::{self, Failure, Intent, Payload, Response, Sources},
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use wasm_bindgen::JsCast as _;
use wasm_bindgen_futures::{JsFuture, spawn_local};

type DownloadReply = (provider::Request, Result<(Vec<u8>, String), String>);
type RecentReply = (u64, String, u64, Result<(provider::Entry, Vec<u8>, String), String>);
type ReservationReply = (String, String, String, Option<provider::Holder>);
type PreviewReply = (provider::Request, Result<Vec<solidcraft_engine::doc::MeshData>, Failure>);

#[derive(Default)]
pub(crate) struct Bridge {
    replies: Rc<RefCell<Vec<Response>>>,
    previews: Rc<RefCell<Vec<PreviewReply>>>,
    sources: Rc<RefCell<Option<Result<Sources, Failure>>>>,
    initialized: bool,
    reconnect_requested: bool,
    discovery_at: f64,
    discovery_generation: Rc<Cell<u64>>,
    account_changed: Rc<RefCell<std::collections::HashSet<(String, u64)>>>,
    session_expired: Rc<RefCell<std::collections::HashSet<(String, u64)>>>,
    jobs: Rc<Cell<usize>>,
    queue: std::collections::VecDeque<provider::Request>,
    downloads: Rc<RefCell<Vec<DownloadReply>>>,
    recents: Rc<RefCell<Vec<RecentReply>>>,
    /// What reservation replies said, by server, account and file, for the open designs' bindings.
    reservations: Rc<RefCell<Vec<ReservationReply>>>,
}
impl Bridge {
    pub fn tick(&mut self, app: &mut SolveApp, ctx: &egui::Context, files: &Rc<crate::files::Files>) {
        let actions = std::mem::take(&mut app.teams.account_actions);
        if actions.iter().any(|action| matches!(action, teams::AccountAction::SignOut(_))) {
            self.discovery_generation.set(self.discovery_generation.get().wrapping_add(1));
            self.sources.borrow_mut().take();
            files.server.library_account.replace(None);
            crate::server::clear_account_views(files);
            self.reconnect_requested = false;
            self.initialized = true;
        }
        if !self.initialized || (self.reconnect_requested && js_sys::Date::now() - self.discovery_at >= 10_000.0) {
            self.initialized = true;
            self.discovery_at = js_sys::Date::now();
            let binding_files = files.clone();
            app.services.remote_binding = Some(Box::new(move |path| {
                let account = crate::server::subject(path)?;
                let origin = web_sys::window()?.location().origin().ok()?;
                let item = binding_files.server.items.borrow().get(path).cloned().or_else(|| {
                    let rel = crate::server::parse(path)?;
                    Some(provider::Entry {
                        id: provider::ItemId(rel.into()),
                        name: rel.rsplit('/').next().unwrap_or(rel).into(),
                        locator: rel.into(),
                        kind: "file".into(),
                        modified: None,
                        modified_by: None,
                        owner: None,
                        size: None,
                        count: None,
                        etag: binding_files.server.etags.borrow().get(path).cloned(),
                        thumbnail: false,
                        links: Default::default(),
                        kept: Default::default(),
                        version: None,
                        can: provider::Capabilities { view: true, download: true, edit: true, ..Default::default() },
                    })
                })?;
                Some(provider::DocumentBinding {
                    origin: origin.clone(),
                    account: provider::AccountId(account.clone()),
                    source: provider::SourceId(format!("{origin}|{account}|recent")),
                    item,
                    engine_path: path.into(),
                })
            }));
            let (recent_files, recents, recent_jobs, recent_ctx) = (files.clone(), self.recents.clone(), self.jobs.clone(), ctx.clone());
            app.services.reopen_remote = Some(Box::new(move |path, target| {
                let (Some(account), Some(rel)) = (crate::server::subject(path), crate::server::parse(path)) else { return false };
                if recent_files.server.library_account.borrow().as_deref() != Some(account.as_str()) {
                    recent_files.say(solidcraft_ui_egui::tr!("library.signin_required"), true);
                    recent_files.wake();
                    return true;
                }
                if recent_jobs.get() >= 4 {
                    recent_files.say(solidcraft_ui_egui::tr!("library.busy"), true);
                    recent_files.wake();
                    return true;
                }
                recent_jobs.set(recent_jobs.get() + 1);
                let epoch = recent_files.server.library_epoch.get();
                let (rel, recents, job, ctx) = (rel.to_owned(), recents.clone(), LibraryJob(recent_jobs.clone()), recent_ctx.clone());
                spawn_local(async move {
                    let _job = job;
                    let result = async {
                        let value = super::browser::bound_request("GET", &format!("/item/{}", provider::path(&rel)), None, &account).await?;
                        let item = provider::detail(value).map_err(|_| solidcraft_ui_egui::tr!("library.unavailable").to_owned())?;
                        if item.locator != rel || item.id.0 != rel || !item.can.download {
                            return Err(solidcraft_ui_egui::tr!("library.unavailable").to_owned());
                        }
                        let (bytes, etag) = crate::server::fetch_file(&rel, &account, None).await?;
                        Ok((item, bytes, etag))
                    }
                    .await;
                    recents.borrow_mut().push((target, account, epoch, result));
                    ctx.request_repaint();
                });
                true
            }));
            let changed = self.account_changed.clone();
            let expired = self.session_expired.clone();
            let session_files = files.clone();
            let reservations = self.reservations.clone();
            let reservation_ctx = ctx.clone();
            app.services.team_http = Some(Box::new(move |request, sender| {
                let changed = changed.clone();
                let expired = expired.clone();
                let (reservations, reservation_ctx) = (reservations.clone(), reservation_ctx.clone());
                let epoch = session_files.server.library_epoch.get();
                spawn_local(async move {
                    let current = web_sys::window().and_then(|w| w.location().origin().ok());
                    let result = if current.as_deref() == Some(request.origin.as_str()) {
                        super::browser::bound_request(request.method, &request.endpoint, request.body.as_ref(), &request.account.0).await
                    } else {
                        Err(solidcraft_ui_egui::tr!("library.other_server").into())
                    };
                    if let Some((path, holder)) = result.as_ref().ok().and_then(|reply| super::reservation_reply(&request.endpoint, reply)) {
                        reservations.borrow_mut().push((request.origin.clone(), request.account.0.clone(), path, holder));
                        reservation_ctx.request_repaint();
                    }
                    let result = result.map_err(|error| {
                        if error == super::browser::ACCOUNT_CHANGED {
                            changed.borrow_mut().insert((request.account.0.clone(), epoch));
                            solidcraft_ui_egui::tr!("library.account_changed").to_owned()
                        } else if error == "session_expired" {
                            expired.borrow_mut().insert((request.account.0.clone(), epoch));
                            solidcraft_ui_egui::tr!("library.session_expired").to_owned()
                        } else {
                            error
                        }
                    });
                    let _ = sender.send(result);
                });
            }));
            let (inbox, ctx) = (self.sources.clone(), ctx.clone());
            let generations = self.discovery_generation.clone();
            let generation = generations.get().wrapping_add(1);
            generations.set(generation);
            spawn_local(async move {
                let result =
                    get("/library", 2 << 20, None).await.and_then(|bytes| serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse));
                if generations.get() == generation {
                    *inbox.borrow_mut() = Some(result);
                }
                ctx.request_repaint();
            });
        }
        if let Some(result) = self.sources.borrow_mut().take() {
            let origin = web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default();
            match result {
                Ok(sources) => {
                    files.server.library_epoch.set(files.server.library_epoch.get().wrapping_add(1));
                    files.server.browsing_generation.set(files.server.browsing_generation.get().wrapping_add(1));
                    files.server.listing.set(false);
                    files.server.entries.borrow_mut().clear();
                    files.server.folders.borrow_mut().clear();
                    if !files.server.user.borrow().is_empty() && *files.server.user.borrow() != sources.account.id {
                        crate::server::clear_account_views(files);
                    }
                    if let Some(home) =
                        sources.sources.iter().find(|source| source.kind == "home").and_then(|source| source.location.0.strip_prefix("path:"))
                    {
                        files.server.home.replace(home.to_owned());
                        if files.server.dir.borrow().is_empty() {
                            files.server.dir.replace(home.to_owned());
                        }
                    }
                    self.reconnect_requested = false;
                    files.server.user.replace(sources.account.id.clone());
                    files.server.library_account.replace(Some(sources.account.id.clone()));
                    teams::install_sources(app, &origin, sources);
                    if files.server.panel.get() {
                        crate::server::refresh(files);
                    }
                }
                Err(Failure::Expired) => {
                    files.server.library_account.replace(None);
                    crate::server::clear_account_views(files);
                    teams::sign_out_origin(app, &origin);
                    for source in app.teams.provider.sources.iter_mut().filter(|source| source.origin == origin) {
                        source.connection = provider::Connection::Expired;
                    }
                    app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.session_expired").into());
                    app.teams.error = Some(solidcraft_ui_egui::tr!("library.session_expired").into());
                }
                Err(error) => {
                    app.teams.error = Some(
                        match error {
                            Failure::Unavailable => solidcraft_ui_egui::tr!("library.web_library_unavailable"),
                            Failure::Disconnected => solidcraft_ui_egui::tr!("library.disconnected"),
                            _ => solidcraft_ui_egui::tr!("library.unavailable"),
                        }
                        .into(),
                    )
                }
            }
        }
        for response in self.replies.borrow_mut().drain(..) {
            if !app.teams.provider.is_current(&response.ticket) {
                continue;
            }
            if matches!(&response.result, Err(Failure::AccountChanged)) {
                self.account_changed.borrow_mut().insert((response.ticket.account.0.clone(), files.server.library_epoch.get()));
            }
            if matches!(&response.result, Err(Failure::Expired)) {
                self.session_expired.borrow_mut().insert((response.ticket.account.0.clone(), files.server.library_epoch.get()));
            }
            teams::accept_response(app, ctx, response);
        }
        for (request, result) in self.previews.borrow_mut().drain(..) {
            if !app.teams.provider.is_current(&request.ticket) {
                continue;
            }
            let Intent::Open { item, target_document } = request.intent else { continue };
            if app.session.uid != target_document || app.file_picker_busy() || app.file_load_holds() {
                continue;
            }
            match result {
                Ok(meshes) => {
                    let source = app.teams.provider.source().cloned();
                    teams::accept_response(
                        app,
                        ctx,
                        Response { ticket: request.ticket, result: Ok(Payload::Opened { item: item.clone(), path: String::new(), target_document }) },
                    );
                    match (app.open_display_meshes(meshes, &item.name), source) {
                        (Ok(()), Some(source)) => teams::bind_document(app, source, item),
                        (Err(error), _) => app.set_status(error, true),
                        _ => {}
                    }
                }
                Err(error) => {
                    if error == Failure::AccountChanged {
                        self.account_changed.borrow_mut().insert((request.ticket.account.0.clone(), files.server.library_epoch.get()));
                    }
                    if error == Failure::Expired {
                        self.session_expired.borrow_mut().insert((request.ticket.account.0.clone(), files.server.library_epoch.get()));
                    }
                    teams::accept_response(app, ctx, Response { ticket: request.ticket, result: Err(error) });
                }
            }
        }
        for (request, result) in self.downloads.borrow_mut().drain(..) {
            if !app.teams.provider.is_current(&request.ticket) {
                continue;
            }
            if let Intent::Open { mut item, target_document } = request.intent {
                if app.session.uid != target_document {
                    continue;
                }
                match result {
                    Ok((bytes, etag)) => {
                        // A saved version gets its own name (`Bracket (version 3)`) beside the file's.
                        let shown = match (item.version, item.locator.rsplit_once('/')) {
                            (Some(_), Some((folder, _))) => format!("{folder}/{}", item.name),
                            (Some(_), None) => item.name.clone(),
                            (None, _) => item.locator.clone(),
                        };
                        let path = match crate::server::fresh_path(&request.ticket.account.0, &shown) {
                            Ok(path) => path,
                            Err(error) => {
                                app.set_status(error, true);
                                continue;
                            }
                        };
                        files.server.etags.borrow_mut().insert(path.clone(), etag.clone());
                        files.server.subjects.borrow_mut().insert(path.clone(), request.ticket.account.0.clone());
                        solidcraft_engine::io::vfs::insert(&path, bytes);
                        item.etag = Some(etag);
                        files.server.items.borrow_mut().insert(path.clone(), item.clone());
                        teams::accept_response(
                            app,
                            ctx,
                            Response { ticket: request.ticket, result: Ok(Payload::Opened { item, path, target_document }) },
                        );
                    }
                    Err(error) => {
                        if error == "account_changed" {
                            self.account_changed.borrow_mut().insert((request.ticket.account.0.clone(), files.server.library_epoch.get()));
                        }
                        let failure = if error == "session_expired" {
                            self.session_expired.borrow_mut().insert((request.ticket.account.0.clone(), files.server.library_epoch.get()));
                            Failure::Expired
                        } else if error == "account_changed" {
                            Failure::AccountChanged
                        } else {
                            Failure::Unavailable
                        };
                        teams::accept_response(app, ctx, Response { ticket: request.ticket, result: Err(failure) });
                    }
                }
            }
        }
        for (target, account, epoch, result) in self.recents.borrow_mut().drain(..) {
            if files.server.library_epoch.get() != epoch
                || app.session.uid != target
                || app.file_picker_busy()
                || app.file_load_holds()
                || files.server.library_account.borrow().as_deref() != Some(account.as_str())
            {
                continue;
            }
            match result {
                Ok((mut item, bytes, etag)) => match crate::server::fresh_path(&account, &item.locator) {
                    Ok(path) => {
                        files.server.etags.borrow_mut().insert(path.clone(), etag.clone());
                        files.server.subjects.borrow_mut().insert(path.clone(), account);
                        item.etag = Some(etag);
                        files.server.items.borrow_mut().insert(path.clone(), item);
                        solidcraft_engine::io::vfs::insert(&path, bytes);
                        app.open_chosen_file(&path);
                    }
                    Err(error) => app.set_status(error, true),
                },
                Err(error) => {
                    if error == "account_changed" {
                        self.account_changed.borrow_mut().insert((account.clone(), epoch));
                    }
                    if error == "session_expired" {
                        self.session_expired.borrow_mut().insert((account.clone(), epoch));
                    }
                    app.set_status(solidcraft_ui_egui::tr!("library.unavailable"), true);
                }
            }
        }
        if let Some(binding) = app.session.path.as_deref().and_then(|path| app.services.remote_binding.as_ref().and_then(|resolve| resolve(path)))
            && app.teams.bindings.get(&app.session.uid).is_none_or(|previous| previous.engine_path != binding.engine_path)
        {
            if let Some(source) = app
                .teams
                .provider
                .sources
                .iter()
                .find(|source| {
                    source.origin == binding.origin && source.account == binding.account && source.connection == provider::Connection::Connected
                })
                .cloned()
            {
                teams::bind_document(app, source, binding.item);
            } else {
                if app.teams.provider.sources.iter().any(|source| source.origin == binding.origin && source.account != binding.account) {
                    app.teams.changed_accounts.insert((binding.origin.clone(), binding.account.clone()));
                }
                app.teams.bindings.insert(app.session.uid, binding);
            }
        }
        for (origin, account, path, holder) in self.reservations.borrow_mut().drain(..) {
            for binding in app.teams.bindings.values_mut() {
                super::take_reservation(binding, (&origin, &account), &path, &holder);
            }
        }
        files
            .server
            .library_location
            .replace(app.teams.provider.location.as_ref().and_then(|location| location.0.strip_prefix("path:")).map(str::to_owned));
        self.queue.extend(app.teams.provider.drain());
        self.queue.retain(|request| app.teams.provider.is_current(&request.ticket));
        while self.jobs.get() < 4 {
            let Some(request) = self.queue.pop_front() else { break };
            self.jobs.set(self.jobs.get() + 1);
            let job = LibraryJob(self.jobs.clone());
            match request.intent.clone() {
                Intent::List { .. } | Intent::Describe { .. } => {
                    let (inbox, ctx) = (self.replies.clone(), ctx.clone());
                    spawn_local(async move {
                        let _job = job;
                        let result = match provider::endpoint(&request.intent) {
                            Some(endpoint) => get(&endpoint, 2 << 20, Some(&request.ticket.account.0)).await.and_then(|bytes| {
                                if matches!(request.intent, Intent::Describe { .. }) {
                                    serde_json::from_slice(&bytes)
                                        .map_err(|_| Failure::InvalidResponse)
                                        .and_then(provider::detail)
                                        .map(Payload::Detail)
                                } else {
                                    serde_json::from_slice(&bytes).map(Payload::Listing).map_err(|_| Failure::InvalidResponse)
                                }
                            }),
                            None => Err(Failure::InvalidResponse),
                        };
                        inbox.borrow_mut().push(Response { ticket: request.ticket, result });
                        ctx.request_repaint();
                    });
                }
                Intent::Thumbnail { item, .. } => {
                    let (inbox, ctx) = (self.replies.clone(), ctx.clone());
                    spawn_local(async move {
                        let _job = job;
                        let result = match provider::endpoint(&request.intent) {
                            Some(endpoint) => match get(&endpoint, provider::MAX_PICTURE_BYTES, Some(&request.ticket.account.0)).await {
                                Err(Failure::AccountChanged) => Err(Failure::AccountChanged),
                                Err(Failure::Expired) => Err(Failure::Expired),
                                value => Ok(Payload::Picture { item, bytes: value.ok() }),
                            },
                            None => Err(Failure::InvalidResponse),
                        };
                        inbox.borrow_mut().push(Response { ticket: request.ticket, result });
                        ctx.request_repaint();
                    });
                }
                Intent::Insert { mut item, target_document, at } => {
                    if !item.can.download || !solidcraft_engine::io::is_design_path(&item.locator) {
                        continue;
                    }
                    let (inbox, ctx) = (self.replies.clone(), ctx.clone());
                    spawn_local(async move {
                        let _job = job;
                        let result = match crate::server::fetch_file(&item.locator, &request.ticket.account.0, None).await {
                            Ok((bytes, etag)) => {
                                item.etag = Some(etag);
                                let design_data = solidcraft_engine::doc::canvas::base64_encode(&bytes);
                                Ok(Payload::ReadyToInsert { item, design_data, target_document, at })
                            }
                            Err(error) => Err(match error.as_str() {
                                "account_changed" => Failure::AccountChanged,
                                "session_expired" => Failure::Expired,
                                _ => Failure::Unavailable,
                            }),
                        };
                        inbox.borrow_mut().push(Response { ticket: request.ticket, result });
                        ctx.request_repaint();
                    });
                }
                Intent::Open { item, .. } => {
                    if item.can.download {
                        let (inbox, ctx) = (self.downloads.clone(), ctx.clone());
                        spawn_local(async move {
                            let _job = job;
                            let result = crate::server::fetch_file(&item.locator, &request.ticket.account.0, item.version).await;
                            inbox.borrow_mut().push((request, result));
                            ctx.request_repaint();
                        });
                    } else if item.can.view {
                        let (inbox, ctx) = (self.previews.clone(), ctx.clone());
                        spawn_local(async move {
                            let _job = job;
                            let result = get(&format!("/preview/{}", provider::path(&item.locator)), 64 << 20, Some(&request.ticket.account.0))
                                .await
                                .and_then(|bytes| {
                                    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?;
                                    let meshes: Vec<solidcraft_engine::doc::MeshData> =
                                        serde_json::from_value(value.get("meshes").cloned().ok_or(Failure::InvalidResponse)?)
                                            .map_err(|_| Failure::InvalidResponse)?;
                                    solidcraft_ui_egui::read_only_meshes::validate(&meshes).map_err(|_| Failure::InvalidResponse)?;
                                    Ok(meshes)
                                });
                            inbox.borrow_mut().push((request, result));
                            ctx.request_repaint();
                        });
                    }
                }
                _ => {}
            }
        }
        self.session_expired.borrow_mut().extend(files.server.session_expired.borrow_mut().drain());
        let expired = std::mem::take(&mut *self.session_expired.borrow_mut());
        for (account, epoch) in expired {
            if files.server.library_epoch.get() != epoch || files.server.library_account.borrow().as_deref() != Some(account.as_str()) {
                continue;
            }
            files.server.library_account.replace(None);
            crate::server::clear_account_views(files);
            self.discovery_generation.set(self.discovery_generation.get().wrapping_add(1));
            self.sources.borrow_mut().take();
            let origin = web_sys::window().and_then(|window| window.location().origin().ok()).unwrap_or_default();
            teams::sign_out_origin(app, &origin);
            for source in &mut app.teams.provider.sources {
                if source.origin == origin && source.account.0 == account {
                    source.connection = provider::Connection::Expired;
                }
            }
            app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.session_expired").into());
        }
        self.account_changed.borrow_mut().extend(files.server.account_changed.borrow_mut().drain());
        let changed = std::mem::take(&mut *self.account_changed.borrow_mut());
        for (account, epoch) in changed {
            if files.server.library_epoch.get() != epoch {
                continue;
            }
            let origin = web_sys::window().and_then(|window| window.location().origin().ok()).unwrap_or_default();
            app.teams.changed_accounts.insert((origin.clone(), provider::AccountId(account.clone())));
            if files.server.library_account.borrow().as_deref() != Some(account.as_str()) {
                continue;
            }
            files.server.library_account.replace(None);
            crate::server::clear_account_views(files);
            self.discovery_generation.set(self.discovery_generation.get().wrapping_add(1));
            self.sources.borrow_mut().take();
            teams::sign_out_origin(app, &origin);
            let _ = app.run("library.source", serde_json::json!({"source":null}));
            app.teams.provider.sources.retain(|source| source.origin != origin);
            app.set_status(solidcraft_ui_egui::tr!("library.account_changed"), true);
            self.initialized = false;
        }
        if self.reconnect_requested {
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
        }
        for action in actions {
            use teams::AccountAction;
            let interactive = matches!(&action, AccountAction::DevicesInBrowser(_));
            match action {
                AccountAction::Refresh(_) => {
                    self.reconnect_requested = true;
                    self.initialized = false;
                }
                AccountAction::Devices(_) | AccountAction::DevicesInBrowser(_) => {
                    let origin = web_sys::window().and_then(|window| window.location().origin().ok()).unwrap_or_default();
                    let url = format!("{origin}/teams/tokens");
                    app.teams.devices_url = Some(url.clone());
                    if interactive {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                AccountAction::SignOut(id) => {
                    let origin = app.teams.provider.sources.iter().find(|s| s.id == id).map(|s| s.origin.clone());
                    if let Some(origin) = origin {
                        files.server.library_account.replace(None);
                        teams::sign_out_origin(app, &origin);
                        ctx.open_url(egui::OpenUrl::new_tab(format!("{origin}/oauth2/sign_out")));
                    }
                    self.reconnect_requested = false;
                }
                AccountAction::Connect(server) => {
                    let current = web_sys::window().and_then(|window| window.location().origin().ok());
                    let requested = web_sys::Url::new(&server)
                        .ok()
                        .filter(|url| {
                            url.username().is_empty()
                                && url.password().is_empty()
                                && url.pathname() == "/"
                                && url.search().is_empty()
                                && url.hash().is_empty()
                        })
                        .map(|url| url.origin());
                    if current.is_some() && requested == current {
                        self.reconnect_requested = true;
                        self.initialized = false;
                    } else {
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.other_server").into());
                    }
                }
                AccountAction::ConnectInBrowser(_) | AccountAction::ReopenBrowser => {
                    self.reconnect_requested = true;
                    self.initialized = false;
                    ctx.open_url(egui::OpenUrl::new_tab("/teams"));
                }
                AccountAction::Cancel => {
                    self.reconnect_requested = false;
                    app.teams.account_status = None;
                }
            }
        }
    }
}
async fn get(endpoint: &str, limit: usize, subject: Option<&str>) -> Result<Vec<u8>, Failure> {
    let init = web_sys::RequestInit::new();
    init.set_credentials(web_sys::RequestCredentials::SameOrigin);
    init.set_redirect(web_sys::RequestRedirect::Error);
    init.set_cache(web_sys::RequestCache::NoStore);
    let headers = web_sys::Headers::new().map_err(|_| Failure::InvalidResponse)?;
    if let Some(subject) = subject {
        headers.set("X-SolidCraft-Subject", subject).map_err(|_| Failure::InvalidResponse)?;
    }
    init.set_headers(headers.as_ref());
    let window = web_sys::window().ok_or(Failure::Disconnected)?;
    let response = JsFuture::from(window.fetch_with_str_and_init(&format!("/api/v1{endpoint}"), &init))
        .await
        .map_err(|_| Failure::Disconnected)?
        .dyn_into::<web_sys::Response>()
        .map_err(|_| Failure::InvalidResponse)?;
    let status = response.status();
    match status {
        200 | 409 => {}
        401 => return Err(Failure::Expired),
        403 | 404 => return Err(Failure::Unavailable),
        500..=599 => return Err(Failure::Disconnected),
        _ => return Err(Failure::InvalidResponse),
    }
    let bytes = crate::http_body::read(&response, limit).await.map_err(|_| Failure::InvalidResponse)?;
    if status == 409 {
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?;
        return Err(if value["code"] == "account_changed" { Failure::AccountChanged } else { Failure::CursorExpired });
    }
    Ok(bytes)
}

struct LibraryJob(Rc<Cell<usize>>);
impl Drop for LibraryJob {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}
