//! Designs in the folder of the SolidCraft server the page came from (`solidcraft-cli serve`,
//! docs/server-edition.md). When the page's origin answers `api/v1/health`, a folder browser
//! ("Files on this server") shows that folder one level at a time: open a design, make a folder,
//! and pick where Save As puts one, like a desktop file dialog backed by the server's folder.
//! To the engine such a design is the file `/server/<path>`; [`flush`](crate::files::flush)
//! forwards what it wrote there to the server, refused (412) when someone saved that file since it
//! was read, so a save never silently overwrites another. Without a server nothing changes.
//!
//! The token is asked once and kept in this browser's local storage for the page's origin. It is
//! only ever sent to that origin, and only over HTTPS or to this computer (loopback).
//!
//! The path logic is plain Rust and tested natively; the browser calls are wasm-only.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

/// Where a design on the server appears to the engine.
pub const PREFIX: &str = "/server/";
/// The local storage key of the server's token.
pub const TOKEN_KEY: &str = "solidcraft.server.token";

/// The server path of an engine path on the server.
pub fn parse(path: &str) -> Option<&str> {
    let relative = path.strip_prefix(PREFIX)?;
    let relative = if let Some(scoped) = relative.strip_prefix("@account:") {
        let relative = scoped.split_once('/')?.1;
        if let Some(opened) = relative.strip_prefix("@open:") { opened.split_once('/')?.1 } else { relative }
    } else {
        relative
    };
    (!relative.is_empty()).then_some(relative)
}

/// The engine path of the server file `rel`.
#[cfg(test)]
pub fn path(rel: &str) -> String {
    format!("{PREFIX}{rel}")
}

/// Separate engine paths prevent one browser account from reusing another account's tab or bytes.
#[cfg(test)]
pub fn scoped_path(subject: &str, rel: &str) -> String {
    if subject.is_empty() {
        path(rel)
    } else {
        format!("{PREFIX}@account:{}/{rel}", percent_encoding::utf8_percent_encode(subject, percent_encoding::NON_ALPHANUMERIC))
    }
}

/// Each resolved document owns its version metadata, including another tab of the same file.
fn scoped_open_path(subject: &str, nonce: &str, rel: &str) -> String {
    format!(
        "{PREFIX}@account:{}/@open:{}/{rel}",
        percent_encoding::utf8_percent_encode(subject, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(nonce, percent_encoding::NON_ALPHANUMERIC)
    )
}

/// The account pinned into a host-owned server path, when it has one.
pub fn subject(engine_path: &str) -> Option<String> {
    let encoded = engine_path.strip_prefix(PREFIX)?.strip_prefix("@account:")?.split_once('/')?.0;
    percent_encoding::percent_decode_str(encoded).decode_utf8().ok().map(|s| s.into_owned()).filter(|subject| !subject.is_empty())
}

/// `rel` percent-encoded name by name, the `/` between them kept.
fn encode(rel: &str) -> String {
    let parts: Vec<String> =
        rel.split('/').map(|s| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()).collect();
    parts.join("/")
}

/// The API address of the server file `rel`, relative to the page.
pub fn file_url(rel: &str) -> String {
    format!("api/v1/files/{}", encode(rel))
}

/// The API address of the server folder `rel` (`""`: the top), relative to the page.
pub fn folder_url(rel: &str) -> String {
    if rel.is_empty() { "api/v1/folder".into() } else { format!("api/v1/folder/{}", encode(rel)) }
}

/// `name` inside the folder `dir` (`""`: the top).
pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

/// The folder above `dir` (`""` stays the top).
pub fn parent(dir: &str) -> String {
    dir.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default()
}

/// The path bar: each folder from the top down to `dir`, as (name, path); the top is "".
pub fn crumbs(dir: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut at = String::new();
    for name in dir.split('/').filter(|n| !n.is_empty()) {
        at = join(&at, name);
        out.push((name.to_string(), at.clone()));
    }
    out
}

/// Whether a page served over `protocol` from `hostname` talks to its server in the clear: plain
/// HTTP to another computer. The page still connects (people reach servers by plain address and
/// port), and warns that the sign-in and designs travel unencrypted.
pub fn plain_http(protocol: &str, hostname: &str) -> bool {
    protocol != "https:" && !matches!(hostname, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

/// A design file in a server folder, as the folder browser lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub etag: String,
}

/// A folder's subfolders (name, path) and design files, from a `GET api/v1/folder` reply;
/// anything malformed is left out.
pub fn listing(reply: &serde_json::Value) -> (Vec<(String, String)>, Vec<Entry>) {
    let list = |key: &str| reply.get(key).and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).map(String::from);
    let folders = list("folders").iter().filter_map(|f| Some((text(f, "name")?, text(f, "path")?))).collect();
    let files = list("files")
        .iter()
        .filter_map(|f| Some(Entry { name: text(f, "name")?, path: text(f, "path")?, size: f.get("size")?.as_u64()?, etag: text(f, "etag")? }))
        .collect();
    (folders, files)
}

/// What a failed request says to the user, by its status.
pub fn status_text(status: u16, rel: &str, server_said: &str) -> String {
    match status {
        401 => "The server refused the token: enter it again in Files on this server.".into(),
        404 => format!("{rel} is not on the server any more."),
        412 => format!("{rel} was saved on the server by someone else since you opened it. Save As under another name to keep your changes."),
        413 => format!("{rel} is larger than the server accepts."),
        _ if server_said.is_empty() => format!("{rel}: the server answered {status}."),
        _ => format!("{rel}: {server_said}"),
    }
}

/// A file or folder name typed in the browser, as the server takes it: no folder parts, no
/// leading dots (hidden), no `:` or control characters. `None`: nothing usable is left.
pub fn clean_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim().trim_start_matches('.');
    let clean: String = base.chars().filter(|c| !c.is_control() && *c != ':').collect();
    let clean = clean.trim_end_matches([' ', '.']).to_string();
    (!clean.is_empty()).then_some(clean)
}

/// The name a design gets: `name`, cleaned, with the design extension unless it has one.
pub fn design_name(name: &str) -> String {
    let ext = solidcraft_engine::io::DESIGN_EXT;
    match clean_name(name) {
        Some(n) if solidcraft_engine::io::is_design_path(&n) => n,
        Some(n) => format!("{n}.{ext}"),
        None => format!("Untitled.{ext}"),
    }
}

/// Whether people sign in at this server (`--auth proxy` or `oidc`), from its `health` reply. Only
/// such a server can have Teams, and every version with Teams says so here; one with a single
/// token or none says nothing.
pub fn people_sign_in(health: &serde_json::Value) -> bool {
    health.get("auth").and_then(serde_json::Value::as_str) == Some("proxy")
}

// A bound team request uses the browser session, never a legacy standalone-server token.
fn legacy_token_allowed(headers: &[(&str, &str)]) -> bool {
    !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("X-SolidCraft-Subject"))
}

#[cfg(target_arch = "wasm32")]
pub use web::*;

#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::rc::Rc;

    use js_sys::{Function, Promise, Uint8Array};
    use solidcraft_engine::io::vfs;
    use wasm_bindgen::{JsCast as _, JsValue};
    use wasm_bindgen_futures::{JsFuture, spawn_local};

    use super::{Entry, PREFIX, TOKEN_KEY, file_url, folder_url, listing, parse, plain_http, status_text};
    use crate::files::{Files, SaveOutcome, err};

    /// A Save waiting for the server's answer: the design as it was saved, and where to answer.
    pub type Ack = (vfs::Snapshot, std::sync::mpsc::Sender<SaveOutcome>);

    thread_local! {
        /// Writes waiting for their turn, latest per path: one at a time, so a save's `If-Match`
        /// is always the version the previous save made.
        static QUEUE: RefCell<VecDeque<(String, Vec<u8>, Option<Ack>, u64)>> = const { RefCell::new(VecDeque::new()) };
        static BUSY: Cell<bool> = const { Cell::new(false) };
        static PROXY_AUTH: Cell<bool> = const { Cell::new(false) };
    }

    /// A Save As waiting for the folder browser: the name to save under, and how to answer.
    pub struct SaveAs {
        pub name: String,
        /// The name in the field already names a file there; the next click replaces it.
        pub confirm: bool,
        resolve: Function,
    }

    /// The server, as the page knows it.
    #[derive(Default)]
    pub struct Server {
        /// The page's origin is a SolidCraft server (`None`: not asked yet).
        pub present: Cell<Option<bool>>,
        /// The server refused the token, or there is none yet.
        pub needs_token: Cell<bool>,
        /// The folder shown (`""`: the top of the server's folder).
        pub dir: RefCell<String>,
        /// Its subfolders (name, path) and design files, as last listed.
        pub folders: RefCell<Vec<(String, String)>>,
        pub entries: RefCell<Vec<Entry>>,
        /// A listing is under way.
        pub listing: Cell<bool>,
        pub browsing_generation: Cell<u64>,
        pub library_location: RefCell<Option<String>>,
        /// The window is open.
        pub panel: Cell<bool>,
        /// What the token field holds.
        pub token_input: RefCell<String>,
        /// What the new folder field holds (`None`: not shown).
        pub new_folder: RefCell<Option<String>>,
        /// A Save As choosing its place here.
        pub save_as: RefCell<Option<SaveAs>>,
        /// The version of each server file this page read or wrote, by its server path.
        pub etags: RefCell<HashMap<String, String>>,
        /// The authenticated subject that opened each bound team document.
        pub subjects: RefCell<HashMap<String, String>>,
        pub account_changed: RefCell<HashSet<(String, u64)>>,
        pub session_expired: RefCell<HashSet<(String, u64)>>,
        pub library_account: RefCell<Option<String>>,
        pub library_epoch: Cell<u64>,
        pub items: RefCell<HashMap<String, solidcraft_ui_egui::parts_library::provider::Entry>>,
        pub preview_choices: RefCell<Vec<(String, solidcraft_ui_egui::parts_library::provider::Entry)>>,
        /// The design `serve --dir DESIGN.sc` named was asked for (once per page).
        pub opened_start: Cell<bool>,
        /// People sign in at the server's proxy (`serve --auth proxy`): no token to ask for.
        pub proxy: Cell<bool>,
        /// Who is signed in, and their own folder (with a proxy).
        pub user: RefCell<String>,
        pub home: RefCell<String>,
        /// The "Tokens for agents" part is shown, the person's tokens, the name field, and a
        /// token just made (shown this once).
        pub tokens_open: Cell<bool>,
        pub tokens: RefCell<Vec<TokenRow>>,
        pub token_name: RefCell<String>,
        pub made_token: RefCell<Option<String>>,
    }

    /// One personal access token, as listed (never its secret).
    #[derive(Clone)]
    pub struct TokenRow {
        pub id: String,
        pub name: String,
        /// When it stops working, in seconds since 1970.
        pub expires: u64,
    }

    impl Server {
        pub fn available(&self) -> bool {
            self.present.get() == Some(true)
        }
    }

    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok().flatten()
    }

    fn token() -> Option<String> {
        storage()?.get_item(TOKEN_KEY).ok().flatten().filter(|t| !t.is_empty())
    }

    /// Keep `token` for this origin, or forget it (`None`).
    pub fn set_token(token: Option<&str>) {
        if let Some(s) = storage() {
            let _ = match token {
                Some(t) => s.set_item(TOKEN_KEY, t.trim()),
                None => s.remove_item(TOKEN_KEY),
            };
        }
    }

    /// This page reaches its server over plain HTTP from another computer.
    pub fn plain_http_page() -> bool {
        let Some(location) = web_sys::window().map(|w| w.location()) else { return false };
        plain_http(&location.protocol().unwrap_or_default(), &location.hostname().unwrap_or_default())
    }

    struct Reply {
        status: u16,
        etag: Option<String>,
        bytes: Vec<u8>,
    }

    impl Reply {
        fn json(&self) -> serde_json::Value {
            serde_json::from_slice(&self.bytes).unwrap_or_default()
        }
        fn said(&self) -> String {
            self.json().get("error").and_then(|e| e.as_str()).map(String::from).unwrap_or_default()
        }
    }

    pub fn fresh_path(subject: &str, rel: &str) -> Result<String, String> {
        let mut bytes = [0u8; 16];
        web_sys::window()
            .ok_or(solidcraft_ui_egui::tr!("library.random_unavailable"))?
            .crypto()
            .map_err(|_| solidcraft_ui_egui::tr!("library.random_unavailable"))?
            .get_random_values_with_u8_array(&mut bytes)
            .map_err(|_| solidcraft_ui_egui::tr!("library.random_unavailable"))?;
        let nonce: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(super::scoped_open_path(subject, &nonce, rel))
    }

    async fn request(method: &str, url: &str, body: Option<&[u8]>, extra: &[(&str, &str)]) -> Result<Reply, String> {
        let window = web_sys::window().ok_or("no window")?;
        let headers = web_sys::Headers::new().map_err(err)?;
        if url != "api/v1/health" {
            // Without one the server answers 401 (or serves it, started with --no-token).
            if !PROXY_AUTH.with(Cell::get)
                && super::legacy_token_allowed(extra)
                && let Some(token) = token()
            {
                headers.set("Authorization", &format!("Bearer {token}")).map_err(err)?;
            }
        }
        for (n, v) in extra {
            headers.set(n, v).map_err(err)?;
        }
        let init = web_sys::RequestInit::new();
        init.set_method(method);
        init.set_headers(&headers);
        init.set_cache(web_sys::RequestCache::NoStore);
        init.set_redirect(web_sys::RequestRedirect::Error);
        // serve sets no cookies; a sign-in proxy in front (`serve --auth proxy`) needs its own.
        init.set_credentials(web_sys::RequestCredentials::SameOrigin);
        let array;
        if let Some(b) = body {
            array = Uint8Array::from(b);
            init.set_body(&array);
        }
        let response = JsFuture::from(window.fetch_with_str_and_init(url, &init)).await.map_err(|_| "the server could not be reached".to_string())?;
        let response: web_sys::Response = response.dyn_into().map_err(|_| "no response".to_string())?;
        let etag = response.headers().get("ETag").ok().flatten();
        let limit = if url.starts_with("api/v1/files/") && response.status() == 200 { 128 << 20 } else { 2 << 20 };
        let bytes = crate::http_body::read(&response, limit).await?;
        Ok(Reply { status: response.status(), etag, bytes })
    }

    /// Ask the page's origin whether it is a SolidCraft server; on one, show its folder.
    pub fn detect(files: &Rc<Files>) {
        let files = files.clone();
        spawn_local(async move {
            let health = request("GET", "api/v1/health", None, &[]).await.ok().filter(|r| r.status == 200).map(|r| r.json());
            let present = health.as_ref().is_some_and(|h| h.get("ok").and_then(serde_json::Value::as_bool) == Some(true));
            files.server.present.set(Some(present));
            if present && health.as_ref().is_some_and(super::people_sign_in) {
                files.server.proxy.set(true);
                PROXY_AUTH.with(|proxy| proxy.set(true));
                // Signed in already (the proxy let the page through): start in their own folder.
                if let Ok(info) = request("GET", "api/v1/info", None, &[]).await
                    && info.status == 200
                {
                    let user = info.json().get("user").cloned().unwrap_or_default();
                    let text = |k: &str| user.get(k).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                    *files.server.user.borrow_mut() = text("id");
                    *files.server.home.borrow_mut() = text("home");
                    *files.server.dir.borrow_mut() = text("home");
                }
            }
            if present {
                if !files.server.proxy.get() {
                    files.server.panel.set(true);
                }
                refresh(&files);
            }
            files.wake();
        });
    }

    pub fn clear_account_views(files: &Rc<Files>) {
        files.server.browsing_generation.set(files.server.browsing_generation.get().wrapping_add(1));
        files.server.listing.set(false);
        files.server.entries.borrow_mut().clear();
        files.server.folders.borrow_mut().clear();
        files.server.dir.borrow_mut().clear();
        files.server.home.borrow_mut().clear();
        files.server.library_location.borrow_mut().take();
        finish_save(files, None);
        files.server.panel.set(false);
    }
    pub fn prepare_picker(files: &Rc<Files>) {
        let location = files.server.library_location.borrow().clone();
        if let Some(location) = location {
            go(files, &location);
        } else {
            refresh(files);
        }
    }

    /// Show the folder `dir`.
    pub fn go(files: &Rc<Files>, dir: &str) {
        files.server.browsing_generation.set(files.server.browsing_generation.get().wrapping_add(1));
        files.server.listing.set(false);
        *files.server.dir.borrow_mut() = dir.to_string();
        if let Some(save) = files.server.save_as.borrow_mut().as_mut() {
            save.confirm = false;
        }
        files.server.folders.borrow_mut().clear();
        files.server.entries.borrow_mut().clear();
        refresh(files);
    }

    /// List the folder shown again; the first time the token works, open the design
    /// `serve --dir DESIGN.sc` named.
    pub fn refresh(files: &Rc<Files>) {
        if files.server.listing.replace(true) {
            return;
        }
        let generation = files.server.browsing_generation.get();
        let files = files.clone();
        spawn_local(async move {
            let dir = files.server.dir.borrow().clone();
            let subject = files.server.user.borrow().clone();
            let epoch = files.server.library_epoch.get();
            let headers: Vec<_> = if subject.is_empty() { Vec::new() } else { vec![("X-SolidCraft-Subject", subject.as_str())] };
            if !subject.is_empty() && files.server.library_account.borrow().as_deref() != Some(subject.as_str()) {
                files.server.listing.set(false);
                files.wake();
                return;
            }
            let result = request("GET", &folder_url(&dir), None, &headers).await;
            if files.server.browsing_generation.get() != generation
                || (!subject.is_empty() && files.server.library_account.borrow().as_deref() != Some(subject.as_str()))
            {
                return;
            }
            match result {
                Ok(r) if r.status == 200 => {
                    let (folders, entries) = listing(&r.json());
                    *files.server.folders.borrow_mut() = folders;
                    *files.server.entries.borrow_mut() = entries;
                    files.server.needs_token.set(false);
                    if !files.server.opened_start.replace(true)
                        && let Ok(info) = request("GET", "api/v1/info", None, &[]).await
                        && let Some(start) = info.json().get("open").and_then(serde_json::Value::as_str).map(String::from)
                    {
                        open(&files, &start);
                    }
                }
                Ok(r) if r.status == 401 && files.server.proxy.get() => {
                    if !subject.is_empty() {
                        files.server.session_expired.borrow_mut().insert((subject.clone(), epoch));
                    }
                    files.say("Your sign-in has ended. Reload the page to sign in again.".to_string(), true);
                }
                Ok(r) if r.status == 401 => files.server.needs_token.set(true),
                // The folder went away: back to the top.
                Ok(r) if r.status == 404 && !dir.is_empty() => {
                    files.server.listing.set(false);
                    go(&files, "");
                    return;
                }
                Ok(r) => {
                    if r.status == 409 && r.json()["code"] == "account_changed" {
                        files.server.account_changed.borrow_mut().insert((subject.clone(), epoch));
                    }
                    files.say(status_text(r.status, "The folder", &r.said()), true);
                }
                Err(e) => files.say(e, true),
            }
            files.server.listing.set(false);
            files.wake();
        });
    }

    /// List the signed-in person's tokens for agents.
    pub fn load_tokens(files: &Rc<Files>) {
        let files = files.clone();
        spawn_local(async move {
            match request("GET", "api/v1/tokens", None, &[]).await {
                Ok(r) if r.status == 200 => {
                    let rows = r.json().get("tokens").and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
                    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                    *files.server.tokens.borrow_mut() = rows
                        .iter()
                        .map(|t| TokenRow {
                            id: text(t, "id"),
                            name: text(t, "name"),
                            expires: t.get("expires").and_then(serde_json::Value::as_u64).unwrap_or(0),
                        })
                        .collect();
                }
                Ok(r) => files.say(status_text(r.status, "Tokens", &r.said()), true),
                Err(e) => files.say(e, true),
            }
            files.wake();
        });
    }

    /// Make a token for an agent, named `name`; its secret is shown once.
    pub fn make_token(files: &Rc<Files>, name: &str) {
        let (files, body) = (files.clone(), serde_json::json!({"name": name.trim()}).to_string());
        spawn_local(async move {
            match request("POST", "api/v1/tokens", Some(body.as_bytes()), &[("Content-Type", "application/json")]).await {
                Ok(r) if r.status == 201 => {
                    *files.server.made_token.borrow_mut() = r.json().get("token").and_then(serde_json::Value::as_str).map(String::from);
                    files.server.token_name.borrow_mut().clear();
                    load_tokens(&files);
                }
                Ok(r) => files.say(status_text(r.status, "The token", &r.said()), true),
                Err(e) => files.say(e, true),
            }
            files.wake();
        });
    }

    /// Revoke the token `id`: agents using it are refused from now on.
    pub fn revoke_token(files: &Rc<Files>, id: &str) {
        let (files, url) = (files.clone(), format!("api/v1/tokens/{}", super::encode(id)));
        spawn_local(async move {
            match request("DELETE", &url, None, &[]).await {
                Ok(r) if r.status == 204 => load_tokens(&files),
                Ok(r) => files.say(status_text(r.status, "The token", &r.said()), true),
                Err(e) => files.say(e, true),
            }
            files.wake();
        });
    }

    /// Sign out at the proxy (oauth2-proxy's own address for it).
    pub fn sign_out() {
        if let Some(w) = web_sys::window() {
            let _ = w.location().set_href("/oauth2/sign_out");
        }
    }

    fn picker_current(files: &Files, generation: u64, epoch: u64, subject: &str) -> bool {
        files.server.browsing_generation.get() == generation
            && files.server.library_epoch.get() == epoch
            && (subject.is_empty() || files.server.library_account.borrow().as_deref() == Some(subject))
    }

    /// Make the folder `name` in the folder shown.
    pub fn make_folder(files: &Rc<Files>, name: &str) {
        let Some(name) = super::clean_name(name) else { return };
        let rel = super::join(&files.server.dir.borrow(), &name);
        let generation = files.server.browsing_generation.get();
        let files = files.clone();
        spawn_local(async move {
            let subject = files.server.user.borrow().clone();
            let epoch = files.server.library_epoch.get();
            if !subject.is_empty() && files.server.library_account.borrow().as_deref() != Some(subject.as_str()) {
                files.say(solidcraft_ui_egui::tr!("library.signin_required"), true);
                files.wake();
                return;
            }
            let headers: Vec<_> = if subject.is_empty() { Vec::new() } else { vec![("X-SolidCraft-Subject", subject.as_str())] };
            let result = request("PUT", &folder_url(&rel), None, &headers).await;
            if !picker_current(&files, generation, epoch, &subject) {
                return;
            }
            match result {
                Ok(r) if r.status == 200 || r.status == 201 => go(&files, &rel),
                Ok(r) => {
                    if r.status == 409 && r.json()["code"] == "account_changed" {
                        files.server.account_changed.borrow_mut().insert((subject.clone(), epoch));
                    }
                    if r.status == 401 && !subject.is_empty() {
                        files.server.session_expired.borrow_mut().insert((subject.clone(), epoch));
                    }
                    files.say(status_text(r.status, &rel, &r.said()), true);
                }
                Err(e) => files.say(e, true),
            }
            files.wake();
        });
    }

    /// Download once; the host checks the request's document/account before adopting it.
    /// The server file `rel` (or its saved `version`) and its tag.
    pub async fn fetch_file(rel: &str, subject: &str, version: Option<u64>) -> Result<(Vec<u8>, String), String> {
        let url = match version {
            Some(n) => format!("{}?version={n}", file_url(rel)),
            None => file_url(rel),
        };
        let reply = request("GET", &url, None, &[("X-SolidCraft-Subject", subject)]).await?;
        if reply.status == 409 && reply.json()["code"] == "account_changed" {
            return Err("account_changed".into());
        }
        if reply.status == 401 {
            return Err("session_expired".into());
        }
        if reply.status != 200 {
            return Err(status_text(reply.status, rel, &reply.said()));
        }
        Ok((reply.bytes, reply.etag.ok_or("The server did not send a file version")?))
    }

    /// Read the server file `rel` into the engine's files and open it.
    pub fn open(files: &Rc<Files>, rel: &str) {
        let generation = files.server.browsing_generation.get();
        let (files, rel) = (files.clone(), rel.to_string());
        spawn_local(async move {
            let subject = files.server.user.borrow().clone();
            let epoch = files.server.library_epoch.get();
            let headers: Vec<_> = if subject.is_empty() { Vec::new() } else { vec![("X-SolidCraft-Subject", subject.as_str())] };
            if !subject.is_empty() && files.server.library_account.borrow().as_deref() != Some(subject.as_str()) {
                files.say(solidcraft_ui_egui::tr!("library.signin_required"), true);
                files.wake();
                return;
            }
            let item = if subject.is_empty() {
                None
            } else {
                match crate::teams::browser::bound_request("GET", &format!("/item/{}", super::encode(&rel)), None, &subject)
                    .await
                    .map_err(|error| {
                        if error == crate::teams::browser::ACCOUNT_CHANGED {
                            files.server.account_changed.borrow_mut().insert((subject.clone(), epoch));
                        }
                        if error == "session_expired" {
                            files.server.session_expired.borrow_mut().insert((subject.clone(), epoch));
                            return solidcraft_ui_egui::tr!("library.session_expired").into();
                        }
                        error
                    })
                    .and_then(|value| solidcraft_ui_egui::parts_library::provider::detail(value).map_err(|_| "Invalid file details".into()))
                {
                    Ok(item) => Some(item),
                    Err(error) => {
                        if picker_current(&files, generation, epoch, &subject) {
                            files.say(error, true);
                            files.wake();
                        }
                        return;
                    }
                }
            };
            if !picker_current(&files, generation, epoch, &subject) {
                files.wake();
                return;
            }
            if let Some(item) = item.as_ref().filter(|item| !item.can.download) {
                if item.can.view {
                    files.server.preview_choices.borrow_mut().push((subject.clone(), item.clone()));
                    files.server.panel.set(false);
                }
                files.wake();
                return;
            }
            let result = request("GET", &file_url(&rel), None, &headers).await;
            if !picker_current(&files, generation, epoch, &subject) {
                return;
            }
            match result {
                Ok(r) if r.status == 200 => {
                    if !subject.is_empty() && files.server.library_account.borrow().as_deref() != Some(subject.as_str()) {
                        files.wake();
                        return;
                    }
                    let p = match fresh_path(&subject, &rel) {
                        Ok(path) => path,
                        Err(error) => {
                            files.say(error, true);
                            files.wake();
                            return;
                        }
                    };
                    if let Some(tag) = r.etag {
                        files.server.etags.borrow_mut().insert(p.clone(), tag);
                    }
                    if !subject.is_empty() {
                        files.server.subjects.borrow_mut().insert(p.clone(), subject);
                    }
                    if let Some(mut item) = item {
                        item.etag = files.server.etags.borrow().get(&p).cloned();
                        files.server.items.borrow_mut().insert(p.clone(), item);
                    }
                    vfs::insert(&p, r.bytes);
                    files.opened.borrow_mut().push(p);
                    files.server.panel.set(false);
                }
                Ok(r) => {
                    if r.status == 409 && r.json()["code"] == "account_changed" {
                        files.server.account_changed.borrow_mut().insert((subject.clone(), epoch));
                    }
                    if r.status == 401 {
                        if subject.is_empty() {
                            files.server.needs_token.set(true);
                        } else {
                            files.server.session_expired.borrow_mut().insert((subject.clone(), epoch));
                        }
                    }
                    files.say(status_text(r.status, &rel, &r.said()), true);
                }
                Err(e) => files.say(e, true),
            }
            files.wake();
        });
    }

    /// Save As, step one, on a server: show the folder browser to choose the folder and the name.
    /// The answer is the engine path to save to, `None` when the window was closed.
    pub fn pick_save(files: &Rc<Files>, name: &str) -> impl std::future::Future<Output = Option<String>> + use<> {
        let mut resolve = None;
        let promise = Promise::new(&mut |ok, _| resolve = Some(ok));
        if let Some(resolve) = resolve {
            // A Save As still waiting is answered "closed" first.
            if let Some(old) = files.server.save_as.borrow_mut().replace(SaveAs { name: super::design_name(name), confirm: false, resolve }) {
                let _ = old.resolve.call1(&JsValue::NULL, &JsValue::NULL);
            }
        }
        files.server.panel.set(true);
        prepare_picker(files);
        files.wake();
        async move { JsFuture::from(promise).await.ok().and_then(|v| v.as_string()) }
    }

    /// Answer the Save As waiting here: with the server file `rel`, or `None` (closed).
    pub fn finish_save(files: &Rc<Files>, rel: Option<&str>) {
        let Some(waiting) = files.server.save_as.borrow_mut().take() else { return };
        let answer = rel.map_or(JsValue::NULL, JsValue::from_str);
        let _ = waiting.resolve.call1(&JsValue::NULL, &answer);
        if rel.is_some() {
            files.server.panel.set(false);
        }
    }

    /// Queue what a command wrote to a server path. Writes go one at a time; a newer write of the
    /// same file replaces one still waiting, unless a Save waits for that one's answer. A Save
    /// (`done`) is answered once the server has stored it or refused it.
    pub fn enqueue(files: &Rc<Files>, engine_path: &str, bytes: Vec<u8>, done: Option<Ack>) {
        QUEUE.with(|q| {
            let mut q = q.borrow_mut();
            q.retain(|(p, _, ack, _)| p != engine_path || ack.is_some());
            q.push_back((engine_path.to_string(), bytes, done, files.server.library_epoch.get()));
        });
        if BUSY.with(|b| b.replace(true)) {
            return;
        }
        let files = files.clone();
        spawn_local(async move {
            while let Some((engine_path, bytes, done, epoch)) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
                let Some(rel) = parse(&engine_path).map(String::from) else {
                    if let Some((_, done)) = done {
                        let _ = done.send(Err(format!("{engine_path}: not a file on the server")));
                    }
                    continue;
                };
                // The version this page last saw, or, for a new name, only if no file has it.
                let known = files.server.etags.borrow().get(&engine_path).cloned();
                let condition = match &known {
                    Some(tag) => ("If-Match", tag.clone()),
                    None => ("If-None-Match", "*".to_string()),
                };
                let subject = files.server.subjects.borrow().get(&engine_path).cloned().or_else(|| super::subject(&engine_path));
                let mut headers = vec![(condition.0, condition.1.as_str())];
                if let Some(subject) = subject.as_deref() {
                    headers.push(("X-SolidCraft-Subject", subject));
                }
                let result = {
                    if epoch != files.server.library_epoch.get()
                        || subject.as_deref().is_some_and(|subject| files.server.library_account.borrow().as_deref() != Some(subject))
                    {
                        Err(solidcraft_ui_egui::tr!("library.signin_save").into())
                    } else {
                        match request("PUT", &file_url(&rel), Some(&bytes), &headers).await {
                            Ok(r) if r.status == 200 => {
                                if let Some(tag) = r.etag {
                                    if let Some(item) = files.server.items.borrow_mut().get_mut(&engine_path) {
                                        item.etag = Some(tag.clone());
                                    }
                                    files.server.etags.borrow_mut().insert(engine_path.clone(), tag);
                                }
                                files.say(format!("Saved {rel} on the server."), false);
                                refresh(&files);
                                Ok(())
                            }
                            Ok(r) => {
                                if r.status == 409
                                    && r.json()["code"] == "account_changed"
                                    && let Some(subject) = &subject
                                {
                                    files.server.account_changed.borrow_mut().insert((subject.clone(), epoch));
                                }
                                if r.status == 401 {
                                    if let Some(subject) = &subject {
                                        files.server.session_expired.borrow_mut().insert((subject.clone(), epoch));
                                    } else {
                                        files.server.needs_token.set(true);
                                    }
                                }
                                Err(if r.status == 412 && known.is_none() {
                                    format!("{rel} already exists on the server. Save As and choose it to replace it, or use another name.")
                                } else {
                                    status_text(r.status, &rel, &r.said())
                                })
                            }
                            Err(e) => Err(e),
                        }
                    }
                };
                match (result, done) {
                    // A Save hears the answer itself: stored, the engine's copy is this version.
                    (Ok(()), Some((snapshot, done))) => {
                        vfs::insert_if_unchanged(&engine_path, snapshot, bytes);
                        files.unsaved.borrow_mut().retain(|failed| failed != &engine_path);
                        let _ = done.send(Ok(()));
                    }
                    (Err(e), Some((_, done))) => {
                        let _ = done.send(Err(format!("Not saved to the server: {e}")));
                    }
                    (Ok(()), None) => {}
                    (Err(e), None) => files.failed_server(&engine_path, &e),
                }
            }
            BUSY.with(|b| b.set(false));
            files.wake();
        });
    }

    /// Whether an engine path is a server file.
    pub fn is_server_path(p: &str) -> bool {
        p.starts_with(PREFIX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_paths_and_urls() {
        assert_eq!(parse("/server/Parts/a b.sc"), Some("Parts/a b.sc"));
        assert_eq!(parse("/server/"), None);
        assert_eq!(parse("/opfs/a.sc"), None);
        assert_eq!(path("a.sc"), "/server/a.sc");
        assert_eq!(file_url("Parts/a b#1.sc"), "api/v1/files/Parts/a%20b%231%2Esc");
        assert_eq!(folder_url(""), "api/v1/folder");
        assert_eq!(folder_url("mechanical/old"), "api/v1/folder/mechanical/old");
        assert_eq!(join("", "a.sc"), "a.sc");
        assert_eq!(join("m", "a.sc"), "m/a.sc");
        assert_eq!(parent("m/old"), "m");
        assert_eq!(parent("m"), "");
        assert_eq!(crumbs("m/old"), vec![("m".to_string(), "m".to_string()), ("old".to_string(), "m/old".to_string())]);
        assert!(crumbs("").is_empty());
    }

    #[test]
    fn plain_http_is_only_http_to_another_computer() {
        assert!(!plain_http("https:", "cad.example"));
        assert!(!plain_http("http:", "localhost"));
        assert!(!plain_http("http:", "127.0.0.1"));
        assert!(!plain_http("http:", "[::1]"));
        assert!(plain_http("http:", "cad.example"));
        assert!(plain_http("http:", "100.101.102.103"));
    }

    #[test]
    fn people_sign_in_only_where_health_says_so() {
        let health = |v: serde_json::Value| people_sign_in(&v);
        assert!(health(serde_json::json!({"ok": true, "auth": "proxy"})));
        assert!(health(serde_json::json!({"ok": true, "auth": "proxy", "sign_in": "oidc"})));
        assert!(!health(serde_json::json!({"ok": true})), "--token-file and --no-token");
        assert!(!health(serde_json::json!({"ok": true, "auth": "token"})), "an older server with one token");
        assert!(!health(serde_json::Value::Null));
    }

    #[test]
    fn listings_and_names() {
        let reply = serde_json::json!({
            "folders": [{"name": "old", "path": "m/old"}, {"name": 1}],
            "files": [{"name": "a.sc", "path": "m/a.sc", "size": 10, "modified": 5, "etag": "\"a-1\""}, {"path": 3}],
        });
        let (folders, files) = listing(&reply);
        assert_eq!(folders, vec![("old".to_string(), "m/old".to_string())]);
        assert_eq!(files, vec![Entry { name: "a.sc".into(), path: "m/a.sc".into(), size: 10, etag: "\"a-1\"".into() }]);
        assert_eq!(listing(&serde_json::json!({})), (vec![], vec![]));
        assert_eq!(design_name("Bracket"), "Bracket.sc");
        assert_eq!(design_name("Bracket.sc"), "Bracket.sc");
        assert_eq!(design_name("../x/.hidden.sc"), "hidden.sc");
        assert_eq!(design_name(" "), "Untitled.sc");
        assert_eq!(clean_name("v2/"), None);
        assert_eq!(clean_name("New folder. "), Some("New folder".into()));
        assert!(status_text(412, "a.sc", "").contains("someone else"));
    }
}

#[cfg(test)]
mod account_path_tests {
    use super::*;
    #[test]
    fn a_bound_browser_session_never_uses_a_stored_standalone_token() {
        assert!(legacy_token_allowed(&[]));
        assert!(legacy_token_allowed(&[("If-Match", "version")]));
        assert!(!legacy_token_allowed(&[("X-SolidCraft-Subject", "reviewer")]));
        assert!(!legacy_token_allowed(&[("x-solidcraft-subject", "reviewer")]));
    }
    #[test]
    fn separate_resolutions_keep_their_own_versions_for_the_same_account_and_file() {
        let first = scoped_open_path("reviewer", "first-open", "teams/example/part.solidcraft");
        let second = scoped_open_path("reviewer", "second-open", "teams/example/part.solidcraft");
        assert_ne!(first, second);
        assert_eq!(parse(&first), Some("teams/example/part.solidcraft"));
        assert_eq!(parse(&second), parse(&first));
        assert_eq!(subject(&first), subject(&second));
        let standalone = scoped_open_path("", "standalone-open", "part.solidcraft");
        assert_eq!(parse(&standalone), Some("part.solidcraft"));
        assert!(subject(&standalone).is_none());
    }
    #[test]
    fn accounts_never_share_an_engine_path_even_for_the_same_file() {
        let first = scoped_path("first", "teams/example/part.solidcraft");
        let second = scoped_path("second", "teams/example/part.solidcraft");
        assert_ne!(first, second);
        assert_eq!(parse(&first), parse(&second));
        assert_eq!(subject(&first).as_deref(), Some("first"));
        assert_eq!(parse(&first), Some("teams/example/part.solidcraft"));
    }
    #[test]
    fn account_encoding_is_lossless_and_cannot_create_folders() {
        let engine = scoped_path("person@example.com/another", "part.solidcraft");
        assert_eq!(subject(&engine).as_deref(), Some("person@example.com/another"));
        assert_eq!(parse(&engine), Some("part.solidcraft"));
        assert_eq!(scoped_path("", "part.solidcraft"), path("part.solidcraft"));
    }
}
