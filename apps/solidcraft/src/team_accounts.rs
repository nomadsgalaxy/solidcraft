//! Native Teams adapter. Browser authentication and all disk/network/keychain work run off-frame.
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use solidcraft_engine::schema::hub_git::note_query;
use solidcraft_ui_egui::agent_chat::backend::Secrets;
use solidcraft_ui_egui::{
    SolveApp,
    teams::{
        self, AccountAction,
        provider::{self, Failure, Intent, Payload, Request, Response, Sources},
    },
};
use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Serialize, Deserialize)]
struct Account {
    origin: String,
    user: String,
    device: String,
}
struct Credential {
    account: Account,
    access: String,
    expires: Instant,
    refresh: String,
}
#[derive(Default)]
struct Vault {
    credentials: HashMap<String, Credential>,
}
#[derive(Clone, Serialize, Deserialize)]
struct RemoteFile {
    origin: String,
    account: provider::AccountId,
    item: provider::Entry,
    source: provider::SourceId,
}
type RemoteFiles = Arc<Mutex<HashMap<String, RemoteFile>>>;
enum Event {
    Browser(String, Arc<AtomicBool>, bool),
    Status(&'static str),
    Error(String),
    AuthError(String, Arc<AtomicBool>),
    Sources(String, Sources, Option<(Arc<AtomicBool>, String)>),
    Response(Response),
    Preview { ticket: provider::Ticket, item: provider::Entry, target: u64, meshes: Vec<solidcraft_engine::doc::MeshData> },
    PreviewChoice(provider::Source, provider::Entry),
    Reopened(RemoteFile, u64, Result<String, Failure>),
    Configured(Account, Arc<AtomicBool>),
    RestoreFailed(Account, Failure, Arc<AtomicBool>),
    SignOutFailed(String, String),
    SignedOut(String),
    Expired(String, provider::AccountId),
    Picker(teams::picker::Picker),
}
fn acquire_job(jobs: &std::sync::atomic::AtomicUsize) -> bool {
    let mut current = jobs.load(Ordering::Acquire);
    for _ in 0..16 {
        if current >= 4 {
            return false;
        }
        match jobs.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => current = actual,
        }
    }
    false
}
pub struct Bridge {
    vault: Arc<Mutex<Vault>>,
    files: RemoteFiles,
    cache_root: Option<std::path::PathBuf>,
    sender: mpsc::Sender<Event>,
    receiver: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    browser: Option<String>,
    initialized: bool,
    signing_in: bool,
    auth_origin: Option<String>,
    accounts: HashMap<String, Account>,
    source_flags: HashMap<String, Arc<AtomicBool>>,
    signing_out: std::collections::HashSet<String>,
    team_mode: std::rc::Rc<std::cell::Cell<bool>>,
    jobs: Arc<std::sync::atomic::AtomicUsize>,
    queue: std::collections::VecDeque<(String, Request)>,
}
impl Default for Bridge {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            vault: Arc::default(),
            files: Arc::new(Mutex::new(load_files())),
            cache_root: crate::settings_dir().ok().flatten().map(|root| root.join("team-files")),
            sender,
            receiver,
            cancel: Arc::new(AtomicBool::new(false)),
            browser: None,
            initialized: false,
            signing_in: false,
            auth_origin: None,
            accounts: Default::default(),
            source_flags: Default::default(),
            signing_out: Default::default(),
            team_mode: Default::default(),
            jobs: Default::default(),
            queue: Default::default(),
        }
    }
}
pub(crate) fn origin(input: &str) -> Result<String, String> {
    let url = Url::parse(input.trim()).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_url"))?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    if (url.scheme() != "https" && !(url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(solidcraft_ui_egui::tr!("library.origin_required").into());
    }
    Ok(url.origin().ascii_serialization())
}
fn key(account: &Account) -> String {
    format!("{}|{}|{}", account.origin, provider::encode(&account.user), provider::encode(&account.device))
}
fn metadata_path() -> Result<std::path::PathBuf, String> {
    let dir = crate::settings_dir()?.ok_or(solidcraft_ui_egui::tr!("library.no_settings"))?;
    Ok(dir.join("team-accounts.json"))
}
fn bounded_file(path: &std::path::Path, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(limit.saturating_add(1) as u64).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}
fn remember(account: &Account, remove: bool) -> Result<(), String> {
    remember_at(&metadata_path()?, account, remove)
}
static ACCOUNT_SETTINGS: Mutex<()> = Mutex::new(());
fn remember_at(path: &std::path::Path, account: &Account, remove: bool) -> Result<(), String> {
    let _settings = ACCOUNT_SETTINGS.lock().map_err(|_| solidcraft_ui_egui::tr!("library.account_settings_failed"))?;
    let mut accounts: Vec<Account> = bounded_file(path, 64 * 1024).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    accounts.retain(|a| a.origin != account.origin || a.user != account.user || (remove && a.device != account.device));
    if !remove {
        accounts.push(account.clone());
    }
    let bytes = serde_json::to_vec(&accounts).map_err(|_| solidcraft_ui_egui::tr!("library.account_settings_failed"))?;
    solidcraft_engine::io::write_atomic(path, &bytes, false).map_err(|_| solidcraft_ui_egui::tr!("library.account_settings_failed").into())
}
// Cache paths retain their server identity across recovery and reopening. No credential is stored here.
fn files_path() -> Result<std::path::PathBuf, String> {
    Ok(metadata_path()?.with_file_name("team-file-bindings.json"))
}
fn load_files() -> HashMap<String, RemoteFile> {
    let Some(root) = crate::settings_dir().ok().flatten().map(|p| p.join("team-files")) else { return HashMap::new() };
    let loaded = files_path()
        .ok()
        .and_then(|path| std::fs::File::open(path).ok())
        .and_then(|file| {
            let mut bytes = Vec::new();
            file.take((4 << 20) + 1).read_to_end(&mut bytes).ok()?;
            (bytes.len() <= 4 << 20).then_some(bytes)
        })
        .and_then(|bytes| serde_json::from_slice::<HashMap<String, RemoteFile>>(&bytes).ok())
        .unwrap_or_default();
    loaded
        .into_iter()
        .filter(|(path, file)| std::path::Path::new(path).starts_with(&root) && origin(&file.origin).as_deref() == Ok(file.origin.as_str()))
        .take(2000)
        .collect()
}
fn register_file(files: &RemoteFiles, path: String, file: RemoteFile) -> Result<(), Failure> {
    let mut files = files.lock().map_err(|_| Failure::Unavailable)?;
    if files.len() >= 2000 && !files.contains_key(&path) {
        return Err(Failure::Unavailable);
    }
    files.insert(path, file);
    save_files(&files).map_err(|_| Failure::Unavailable)
}
fn save_files(files: &HashMap<String, RemoteFile>) -> Result<(), String> {
    save_files_at(files, &files_path()?)
}
fn save_files_at(files: &HashMap<String, RemoteFile>, path: &std::path::Path) -> Result<(), String> {
    let bytes = serde_json::to_vec(files).map_err(|_| solidcraft_ui_egui::tr!("library.binding_save_failed"))?;
    if bytes.len() > 4 << 20 {
        return Err(solidcraft_ui_egui::tr!("library.bindings_full").into());
    }
    solidcraft_engine::io::write_atomic(path, &bytes, false).map_err(|_| solidcraft_ui_egui::tr!("library.binding_save_failed").into())
}
fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .build()
        .into()
}
fn read_json(mut response: ureq::http::Response<ureq::Body>) -> Result<serde_json::Value, String> {
    if response.status() != 200 {
        return Err(solidcraft_ui_egui::tr!("library.request_refused").into());
    }
    let bytes =
        response.body_mut().with_config().limit(2 << 20).read_to_vec().map_err(|_| solidcraft_ui_egui::tr!("library.response_read_failed"))?;
    serde_json::from_slice(&bytes).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_response").into())
}
fn form(endpoint: &str, fields: &[(&str, &str)]) -> Result<serde_json::Value, String> {
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields.iter().copied()).finish();
    let response = agent()
        .post(endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body.as_bytes())
        .map_err(|e| request_failed(endpoint, &e, solidcraft_ui_egui::tr!("library.signin_unreachable")))?;
    read_json(response)
}
fn revoke(origin: &str, token: &str) -> bool {
    let body = url::form_urlencoded::Serializer::new(String::new()).append_pair("token", token).finish();
    agent()
        .post(format!("{origin}/oauth/revoke"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body.as_bytes())
        .is_ok_and(|r| r.status() == 200)
}
fn random() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| solidcraft_ui_egui::tr!("library.random_unavailable"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}
#[derive(Deserialize)]
struct Token {
    access_token: String,
    refresh_token: String,
    token_type: String,
    expires_in: u64,
    device_id: String,
    user: String,
}
fn credential(origin: String, value: serde_json::Value) -> Result<Credential, String> {
    let token: Token = serde_json::from_value(value).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_signin_response"))?;
    if token.token_type != "Bearer"
        || token.access_token.is_empty()
        || token.access_token.len() > 4096
        || token.refresh_token.is_empty()
        || token.refresh_token.len() > 4096
        || token.user.is_empty()
        || token.device_id.is_empty()
        || token.expires_in == 0
        || token.expires_in > 3600
    {
        return Err(solidcraft_ui_egui::tr!("library.invalid_signin_response").into());
    }
    Ok(Credential {
        account: Account { origin, user: token.user, device: token.device_id },
        access: token.access_token,
        refresh: token.refresh_token,
        expires: Instant::now() + Duration::from_secs(token.expires_in.saturating_sub(30)),
    })
}
/// The message for a request that never got an answer: a certificate this computer doesn't trust
/// says so and names the server, since "unreachable" or "unsupported" would hide what to fix.
fn request_failed(origin: &str, error: &ureq::Error, otherwise: &str) -> String {
    let tls = match error {
        ureq::Error::Rustls(e) => Some(e),
        ureq::Error::Io(e) => e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()),
        _ => None,
    };
    if !matches!(tls, Some(rustls::Error::InvalidCertificate(_))) {
        return otherwise.to_owned();
    }
    let host = Url::parse(origin).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| origin.to_owned());
    solidcraft_ui_egui::tr!("library.certificate_untrusted", host = &host)
}
fn discover(origin: &str) -> Result<(), String> {
    let value = read_json(
        agent()
            .get(format!("{origin}/.well-known/oauth-authorization-server"))
            .call()
            .map_err(|e| request_failed(origin, &e, solidcraft_ui_egui::tr!("library.native_signin_unsupported")))?,
    )?;
    if value["issuer"].as_str() != Some(origin) || value["client_id"] != "solidcraft-native" {
        return Err(solidcraft_ui_egui::tr!("library.native_signin_unsupported").into());
    }
    for (name, suffix) in
        [("authorization_endpoint", "/oauth/authorize"), ("token_endpoint", "/oauth/token"), ("revocation_endpoint", "/oauth/revoke")]
    {
        if value[name].as_str() != Some(format!("{origin}{suffix}").as_str()) {
            return Err(solidcraft_ui_egui::tr!("library.native_signin_unsupported").into());
        }
    }
    if !value["code_challenge_methods_supported"].as_array().is_some_and(|a| a.iter().any(|v| v == "S256")) {
        return Err(solidcraft_ui_egui::tr!("library.native_signin_unsupported").into());
    }
    Ok(())
}
fn callback(request: &str, state: &str) -> Result<Option<String>, String> {
    let first = request.lines().next().ok_or(solidcraft_ui_egui::tr!("library.invalid_callback"))?;
    let words: Vec<_> = first.split_whitespace().collect();
    let ["GET", target, "HTTP/1.1"] = words.as_slice() else {
        return Err(solidcraft_ui_egui::tr!("library.invalid_callback").into());
    };
    let url = Url::parse(&format!("http://127.0.0.1{target}")).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_callback"))?;
    if url.path() != "/oauth/callback" {
        return Err(solidcraft_ui_egui::tr!("library.invalid_callback").into());
    }
    let pairs: Vec<_> = url.query_pairs().collect();
    let one = |name: &str| -> Option<String> {
        let mut values = pairs.iter().filter(|(k, _)| k == name);
        let value = values.next()?.1.to_string();
        values.next().is_none().then_some(value)
    };
    if one("state").as_deref() != Some(state) {
        return Err(solidcraft_ui_egui::tr!("library.invalid_callback_state").into());
    }
    if one("error").is_some() {
        return Ok(None);
    }
    let code = one("code").filter(|c| !c.is_empty() && c.len() <= 512).ok_or(solidcraft_ui_egui::tr!("library.invalid_callback_code"))?;
    Ok(Some(code))
}
fn sign_in(origin: String, interactive: bool, cancel: Arc<AtomicBool>, sender: mpsc::Sender<Event>, vault: Arc<Mutex<Vault>>) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    discover(&origin)?;
    if cancel.load(Ordering::Acquire) {
        return Ok(());
    }
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| solidcraft_ui_egui::tr!("library.listener_failed"))?;
    listener.set_nonblocking(true).map_err(|_| solidcraft_ui_egui::tr!("library.listener_failed"))?;
    let address = listener.local_addr().map_err(|_| solidcraft_ui_egui::tr!("library.listener_failed"))?;
    let redirect = format!("http://127.0.0.1:{}/oauth/callback", address.port());
    let (state, verifier) = (random()?, random()?);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut authorize = Url::parse(&format!("{origin}/oauth/authorize")).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_origin"))?;
    authorize.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", "solidcraft-native"),
        ("redirect_uri", &redirect),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("device_name", "SolidCraft desktop"),
        ("scope", "files"),
    ]);
    let _ = sender.send(Event::Browser(authorize.into(), cancel.clone(), interactive));
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut attempts = 0;
    while Instant::now() < deadline && !cancel.load(Ordering::Acquire) && attempts < 32 {
        let (mut stream, peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(_) => return Err(solidcraft_ui_egui::tr!("library.listener_stopped").into()),
        };
        attempts += 1;
        if !peer.ip().is_loopback() {
            continue;
        }
        stream.set_read_timeout(Some(Duration::from_secs(1))).map_err(|_| solidcraft_ui_egui::tr!("library.callback_read_failed"))?;
        stream.set_write_timeout(Some(Duration::from_secs(1))).map_err(|_| solidcraft_ui_egui::tr!("library.callback_write_failed"))?;
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 1024];
        while bytes.len() < 8192 && Instant::now() < deadline && !cancel.load(Ordering::Acquire) {
            let room = (8192 - bytes.len()).min(buffer.len());
            let chunk = buffer.get_mut(..room).ok_or(solidcraft_ui_egui::tr!("library.invalid_callback"))?;
            match stream.read(chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => bytes.extend_from_slice(buffer.get(..n).ok_or(solidcraft_ui_egui::tr!("library.invalid_callback"))?),
            }
            if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let result =
            std::str::from_utf8(&bytes).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_callback").into()).and_then(|r| callback(r, &state));
        let (status, body) = if result.is_ok() {
            ("200 OK", solidcraft_ui_egui::tr!("library.callback_return"))
        } else {
            ("400 Bad Request", solidcraft_ui_egui::tr!("library.invalid_callback"))
        };
        let message = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(message.as_bytes());
        let code = match result {
            Ok(Some(code)) => code,
            Ok(None) => return Err(solidcraft_ui_egui::tr!("library.signin_declined").into()),
            Err(_) => continue,
        };
        drop(listener);
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let value = form(
            &format!("{origin}/oauth/token"),
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("client_id", "solidcraft-native"),
                ("code_verifier", &verifier),
            ],
        )?;
        let credential = credential(origin.clone(), value)?;
        if cancel.load(Ordering::Acquire) {
            revoke(&origin, &credential.refresh);
            return Ok(());
        }
        let sources = get_with_token(&origin, &credential.access, "/library", 2 << 20)
            .map_err(|_| solidcraft_ui_egui::tr!("library.sources_failed").to_owned())
            .and_then(|(bytes, _)| {
                serde_json::from_slice::<Sources>(&bytes).map_err(|_| solidcraft_ui_egui::tr!("library.invalid_sources").to_owned())
            });
        let sources = match sources {
            Ok(sources) if sources.account.id == credential.account.user => sources,
            result => {
                revoke(&origin, &credential.refresh);
                return Err(result.err().unwrap_or_else(|| solidcraft_ui_egui::tr!("library.invalid_sources").into()));
            }
        };
        let keychain = crate::Keychain("solidcraft.teams");
        let device = credential.account.device.clone();
        let installed_key = key(&credential.account);
        let previous = {
            let mut guard = vault.lock().map_err(|_| solidcraft_ui_egui::tr!("library.account_storage_unavailable"))?;
            if cancel.load(Ordering::Acquire) {
                drop(guard);
                revoke(&origin, &credential.refresh);
                return Ok(());
            }
            if keychain.set(&installed_key, &credential.refresh).is_err() {
                drop(guard);
                revoke(&origin, &credential.refresh);
                return Err(solidcraft_ui_egui::tr!("library.keychain_locked").into());
            }
            if let Err(error) = remember(&credential.account, false) {
                let _ = keychain.delete(&installed_key);
                drop(guard);
                revoke(&origin, &credential.refresh);
                return Err(error);
            }
            if cancel.load(Ordering::Acquire) {
                let _ = keychain.delete(&installed_key);
                let _ = remember(&credential.account, true);
                drop(guard);
                revoke(&origin, &credential.refresh);
                return Ok(());
            }
            guard.credentials.insert(origin.clone(), credential)
        };
        let _ = sender.send(Event::Sources(origin.clone(), sources, Some((cancel, device))));
        if let Some(previous) = previous.filter(|previous| key(&previous.account) != installed_key) {
            let _ = remember(&previous.account, true);
            let _ = keychain.delete(&key(&previous.account));
            revoke(&origin, &previous.refresh);
        }
        return Ok(());
    }
    Err(solidcraft_ui_egui::tr!("library.signin_timeout").into())
}
/// The mutex serializes refresh rotation across every request for this account.
fn access(vault: &Arc<Mutex<Vault>>, origin: &str, expected: Option<&provider::AccountId>) -> Result<String, Failure> {
    let mut vault = vault.lock().map_err(|_| Failure::Expired)?;
    let credential = vault.credentials.get_mut(origin).ok_or(Failure::Expired)?;
    if expected.is_some_and(|subject| subject.0 != credential.account.user) {
        return Err(Failure::Expired);
    }
    if Instant::now() >= credential.expires {
        if credential.refresh.is_empty() {
            return Err(Failure::Expired);
        }
        crate::Keychain("solidcraft.teams").delete(&key(&credential.account)).map_err(|_| Failure::Expired)?;
        let old = std::mem::take(&mut credential.refresh);
        // Never replay a refresh after an uncertain response. A fresh sign-in is required.
        let value =
            form(&format!("{origin}/oauth/token"), &[("grant_type", "refresh_token"), ("refresh_token", &old), ("client_id", "solidcraft-native")]);
        let new = value.and_then(|v| self::credential(origin.into(), v)).map_err(|_| Failure::Expired)?;
        if new.account.user != credential.account.user || new.account.device != credential.account.device {
            revoke(origin, &new.refresh);
            return Err(Failure::Expired);
        }
        if crate::Keychain("solidcraft.teams").set(&key(&new.account), &new.refresh).is_err() {
            revoke(origin, &new.refresh);
            return Err(Failure::Expired);
        }
        *credential = new;
    }
    Ok(credential.access.clone())
}
/// The team file a cached copy came from, as the server has it now: the item a reopen asks for
/// again, refused when the server answers about a different one.
fn reopened_item(vault: &Arc<Mutex<Vault>>, file: &RemoteFile) -> Result<provider::Entry, Failure> {
    let (bytes, _) = get(vault, &file.origin, Some(&file.account), &format!("/item/{}", provider::path(&file.item.locator)), 2 << 20)?;
    let item = provider::detail(serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?)?;
    if item.locator != file.item.locator || item.id != file.item.id {
        return Err(Failure::InvalidResponse);
    }
    Ok(item)
}
fn get(
    vault: &Arc<Mutex<Vault>>,
    origin: &str,
    expected: Option<&provider::AccountId>,
    endpoint: &str,
    limit: u64,
) -> Result<(Vec<u8>, Option<String>), Failure> {
    let token = access(vault, origin, expected)?;
    match get_with_token(origin, &token, endpoint, limit) {
        Err(Failure::Expired) if superseded(vault, origin, &token) => {
            let current = access(vault, origin, expected)?;
            match get_with_token(origin, &current, endpoint, limit) {
                Err(Failure::Expired) if superseded(vault, origin, &current) => Err(Failure::Disconnected),
                result => result,
            }
        }
        result => result,
    }
}
// Refresh rotation can invalidate a token already held by a concurrent request.
fn superseded(vault: &Arc<Mutex<Vault>>, origin: &str, token: &str) -> bool {
    vault
        .lock()
        .is_ok_and(|vault| vault.credentials.get(origin).is_some_and(|credential| !credential.access.is_empty() && credential.access != token))
}
fn get_with_token(origin: &str, token: &str, endpoint: &str, limit: u64) -> Result<(Vec<u8>, Option<String>), Failure> {
    let mut response = agent()
        .get(format!("{origin}/api/v1{endpoint}"))
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .map_err(|_| Failure::Disconnected)?;
    match response.status().as_u16() {
        200 => {}
        401 => return Err(Failure::Expired),
        403 | 404 => return Err(Failure::Unavailable),
        409 => return Err(Failure::CursorExpired),
        500..=599 => return Err(Failure::Disconnected),
        _ => return Err(Failure::InvalidResponse),
    }
    let etag = response.headers().get("ETag").and_then(|h| h.to_str().ok()).map(str::to_owned);
    let bytes = response.body_mut().with_config().limit(limit).read_to_vec().map_err(|_| Failure::InvalidResponse)?;
    Ok((bytes, etag))
}
fn load_sources(vault: &Arc<Mutex<Vault>>, account: &Account, flag: Arc<AtomicBool>, sender: &mpsc::Sender<Event>) -> Result<(), Failure> {
    let (bytes, _) = get(vault, &account.origin, Some(&provider::AccountId(account.user.clone())), "/library", 2 << 20)?;
    let sources: Sources = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?;
    if sources.account.id != account.user {
        return Err(Failure::InvalidResponse);
    }
    let _ = sender.send(Event::Sources(account.origin.clone(), sources, Some((flag, account.device.clone()))));
    Ok(())
}

fn resolve(vault: &Arc<Mutex<Vault>>, files: &RemoteFiles, origin: &str, request: &Request) -> Result<Payload, Failure> {
    match &request.intent {
        Intent::Insert { item, target_document, at } => {
            if !item.can.download || !solidcraft_engine::io::is_design_path(&item.locator) {
                return Err(Failure::Unavailable);
            }
            let (bytes, etag) = get(vault, origin, Some(&request.ticket.account), &format!("/files/{}", provider::path(&item.locator)), 128 << 20)?;
            let mut item = item.clone();
            item.etag = Some(etag.ok_or(Failure::InvalidResponse)?);
            let design_data = solidcraft_engine::doc::canvas::base64_encode(&bytes);
            Ok(Payload::ReadyToInsert { item, design_data, target_document: *target_document, at: *at })
        }
        Intent::List { .. } => {
            let endpoint = provider::endpoint(&request.intent).ok_or(Failure::InvalidResponse)?;
            let (bytes, _) = get(vault, origin, Some(&request.ticket.account), &endpoint, 2 << 20)?;
            serde_json::from_slice(&bytes).map(Payload::Listing).map_err(|_| Failure::InvalidResponse)
        }
        Intent::Describe { .. } => {
            let endpoint = provider::endpoint(&request.intent).ok_or(Failure::InvalidResponse)?;
            let (bytes, _) = get(vault, origin, Some(&request.ticket.account), &endpoint, 2 << 20)?;
            let value = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?;
            provider::detail(value).map(Payload::Detail)
        }
        Intent::Thumbnail { item, .. } => {
            let endpoint = provider::endpoint(&request.intent).ok_or(Failure::InvalidResponse)?;
            // A missing picture is terminal for this revision.
            let bytes = match get(vault, origin, Some(&request.ticket.account), &endpoint, provider::MAX_PICTURE_BYTES as u64) {
                Ok((bytes, _)) => Some(bytes),
                Err(Failure::Expired) => return Err(Failure::Expired),
                Err(Failure::AccountChanged) => return Err(Failure::AccountChanged),
                Err(_) => None,
            };
            Ok(Payload::Picture { item: item.clone(), bytes })
        }
        Intent::Open { item, target_document } if item.can.download => {
            // A saved version opens read-only from its own bytes (`?version=N`).
            let query = item.version.map(|n| format!("?version={n}")).unwrap_or_default();
            let (bytes, etag) =
                get(vault, origin, Some(&request.ticket.account), &format!("/files/{}{query}", provider::path(&item.locator)), 128 << 20)?;
            let mut item = item.clone();
            item.etag = Some(etag.ok_or(Failure::InvalidResponse)?);
            let path = cache_file(origin, &request.ticket.account, &item)?;
            solidcraft_engine::io::write_atomic(&path, &bytes, false).map_err(|_| Failure::Unavailable)?;
            let path = path.to_string_lossy().into_owned();
            register_file(
                files,
                path.clone(),
                RemoteFile {
                    origin: origin.into(),
                    account: request.ticket.account.clone(),
                    item: item.clone(),
                    source: request.ticket.source.clone(),
                },
            )?;
            Ok(Payload::Opened { item, path, target_document: *target_document })
        }
        _ => Err(Failure::Unavailable),
    }
}
impl Bridge {
    pub fn tick(&mut self, app: &mut SolveApp, ctx: &egui::Context) {
        if !self.initialized {
            self.initialized = true;
            install_pickers(app, self.sender.clone(), self.team_mode.clone(), self.vault.clone(), self.files.clone(), ctx.clone());
            let binding_files = self.files.clone();
            app.services.remote_binding = Some(Box::new(move |path| {
                let file = binding_files.lock().ok()?.get(path)?.clone();
                Some(provider::DocumentBinding {
                    origin: file.origin,
                    account: file.account,
                    source: file.source,
                    item: file.item,
                    engine_path: path.into(),
                })
            }));
            let (reopen_files, reopen_vault, reopen_sender, reopen_jobs, reopen_ctx) =
                (self.files.clone(), self.vault.clone(), self.sender.clone(), self.jobs.clone(), ctx.clone());
            app.services.reopen_remote = Some(Box::new(move |path, target| {
                let Some(file) = reopen_files.lock().ok().and_then(|files| files.get(path).cloned()) else { return false };
                if !acquire_job(&reopen_jobs) {
                    let _ = reopen_sender.send(Event::Error(solidcraft_ui_egui::tr!("library.busy").into()));
                    return true;
                }
                let (vault, files, sender, jobs, ctx) =
                    (reopen_vault.clone(), reopen_files.clone(), reopen_sender.clone(), reopen_jobs.clone(), reopen_ctx.clone());
                let failed = reopen_jobs.clone();
                if std::thread::Builder::new()
                    .name("team-reopen".into())
                    .spawn(move || {
                        let result = (|| {
                            let item = reopened_item(&vault, &file)?;
                            let source = provider::Source {
                                id: file.source.clone(),
                                account: file.account.clone(),
                                origin: file.origin.clone(),
                                label: String::new(),
                                location: provider::LocationId("recent".into()),
                                connection: provider::Connection::Connected,
                                unread: 0,
                            };
                            prepare_picker(&vault, &files, source, item, false)
                        })();
                        let _ = sender.send(Event::Reopened(file, target, result));
                        jobs.fetch_sub(1, Ordering::AcqRel);
                        ctx.request_repaint();
                    })
                    .is_err()
                {
                    failed.fetch_sub(1, Ordering::AcqRel);
                }
                true
            }));
            let (vault, files) = (self.vault.clone(), self.files.clone());
            let transport_vault = self.vault.clone();
            let transport_events = self.sender.clone();
            app.services.team_http = Some(Box::new(move |request, sender| {
                let vault = transport_vault.clone();
                let events = transport_events.clone();
                let _ = std::thread::Builder::new().name("team-review".into()).spawn(move || {
                    let result = review_request(&vault, request, &events);
                    let _ = sender.send(result);
                });
            }));
            let save_ctx = ctx.clone();
            let save_events = self.sender.clone();
            let notes = app.teams.save_notes.clone();
            app.services.persist_remote = Some(Box::new(move |path, bytes| {
                let ctx = save_ctx.clone();
                let events = save_events.clone();
                let (done, receiver) = mpsc::channel();
                let (vault, files) = (vault.clone(), files.clone());
                // The note written for this save, if any; it's forgotten once the save went through.
                let note = notes.lock().ok().and_then(|notes| notes.get(&path).cloned());
                let _ = std::thread::Builder::new().name("team-save".into()).spawn(move || {
                    let result = persist(&vault, &files, &path, &bytes, &events, note.as_deref());
                    let _ = done.send(result);
                    ctx.request_repaint();
                });
                receiver
            }));
            let (vault, sender, ctx) = (self.vault.clone(), self.sender.clone(), ctx.clone());
            let _ = std::thread::Builder::new().name("team-restore".into()).spawn(move || {
                let accounts = metadata_path()
                    .ok()
                    .and_then(|p| bounded_file(&p, 64 * 1024))
                    .and_then(|b| serde_json::from_slice::<Vec<Account>>(&b).ok())
                    .unwrap_or_default();
                let mut origins = std::collections::HashSet::new();
                for account in accounts.into_iter().rev().filter(|account| origins.insert(account.origin.clone())).take(20) {
                    if self::origin(&account.origin).is_err() {
                        continue;
                    }
                    let flag = Arc::new(AtomicBool::new(false));
                    let _ = sender.send(Event::Configured(account.clone(), flag.clone()));
                    if let Ok(Some(refresh)) = crate::Keychain("solidcraft.teams").get(&key(&account)) {
                        let origin = account.origin.clone();
                        if self::origin(&origin).is_err() {
                            continue;
                        }
                        if let Ok(mut v) = vault.lock() {
                            if flag.load(Ordering::Acquire) {
                                drop(v);
                                let _ = crate::Keychain("solidcraft.teams").delete(&key(&account));
                                let _ = remember(&account, true);
                                revoke(&origin, &refresh);
                                continue;
                            }
                            v.credentials.insert(
                                origin.clone(),
                                Credential { account: account.clone(), refresh, access: String::new(), expires: Instant::now() },
                            );
                        }
                        if let Err(error) = load_sources(&vault, &account, flag.clone(), &sender) {
                            let _ = sender.send(Event::RestoreFailed(account, error, flag));
                        }
                        ctx.request_repaint();
                    }
                }
                ctx.request_repaint();
            });
        }
        let actions = std::mem::take(&mut app.teams.account_actions);
        for action in &actions {
            match action {
                AccountAction::Cancel if self.signing_in => self.cancel.store(true, Ordering::Release),
                AccountAction::Connect(input) | AccountAction::ConnectInBrowser(input) => {
                    if let Ok(origin) = origin(input)
                        && !self.signing_out.contains(&origin)
                    {
                        self.cancel.store(true, Ordering::Release);
                        if let Some(flag) = self.source_flags.get(&origin) {
                            flag.store(true, Ordering::Release);
                        }
                    }
                }
                AccountAction::SignOut(id) => {
                    if let Some(source) = app.teams.provider.sources.iter().find(|source| &source.id == id) {
                        if let Some(flag) = self.source_flags.get(&source.origin) {
                            flag.store(true, Ordering::Release);
                        }
                        if self.auth_origin.as_deref() == Some(source.origin.as_str()) {
                            self.cancel.store(true, Ordering::Release);
                        }
                    }
                }
                _ => {}
            }
        }
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                Event::Browser(url, transaction, interactive) => {
                    if !transaction.load(Ordering::Acquire) {
                        self.browser = Some(url.clone());
                        app.teams.authorization_url = Some(url.clone());
                        if interactive {
                            ctx.open_url(egui::OpenUrl::new_tab(url));
                        }
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.waiting").into());
                    }
                }
                Event::AuthError(error, flag) => {
                    if flag.load(Ordering::Acquire) {
                        continue;
                    }
                    self.signing_in = false;
                    self.browser = None;
                    app.teams.authorization_url = None;
                    app.teams.account_status = Some(error.clone());
                    app.set_status(error, true);
                }
                Event::Error(error) => {
                    app.teams.account_status = Some(error.clone());
                    app.set_status(error, true);
                }
                Event::Status(id) => app.teams.account_status = Some(solidcraft_ui_text::tr_by_id(id).into()),
                Event::Sources(origin, sources, transaction) => {
                    if transaction.as_ref().is_some_and(|(cancel, _)| cancel.load(Ordering::Acquire)) {
                        let vault = self.vault.clone();
                        let device = transaction.map(|(_, device)| device);
                        let _ = std::thread::Builder::new().name("team-cancel-issued".into()).spawn(move || {
                            let credential = vault.lock().ok().and_then(|mut v| {
                                if v.credentials.get(&origin).is_some_and(|c| Some(&c.account.device) == device.as_ref()) {
                                    v.credentials.remove(&origin)
                                } else {
                                    None
                                }
                            });
                            if let Some(credential) = credential {
                                let _ = crate::Keychain("solidcraft.teams").delete(&key(&credential.account));
                                let _ = remember(&credential.account, true);
                                revoke(&origin, &credential.refresh);
                            }
                        });
                    } else {
                        let current_auth = transaction.as_ref().is_some_and(|(flag, _)| Arc::ptr_eq(flag, &self.cancel));
                        if let Some((flag, device)) = transaction {
                            self.accounts.insert(origin.clone(), Account { origin: origin.clone(), user: sources.account.id.clone(), device });
                            self.source_flags.insert(origin.clone(), flag);
                        }
                        teams::install_sources(app, &origin, sources);
                        if current_auth {
                            self.signing_in = false;
                            self.auth_origin = None;
                            self.browser = None;
                            app.teams.authorization_url = None;
                            app.teams.account_status = None;
                        }
                    }
                }
                Event::Response(response) => teams::accept_response(app, ctx, response),
                Event::Preview { ticket, item, target, meshes } => {
                    if app.session.uid != target || app.file_picker_busy() || app.file_load_holds() || !app.teams.provider.is_current(&ticket) {
                        continue;
                    }
                    let source = app.teams.provider.source().cloned();
                    teams::accept_response(
                        app,
                        ctx,
                        Response { ticket, result: Ok(Payload::Opened { item: item.clone(), path: String::new(), target_document: target }) },
                    );
                    match (app.open_display_meshes(meshes, &item.name), source) {
                        (Ok(()), Some(source)) => teams::bind_document(app, source, item),
                        (Err(error), _) => app.set_status(error, true),
                        _ => {}
                    }
                }
                Event::Reopened(file, target, result) => match result {
                    Ok(path) if app.session.uid == target && !app.file_picker_busy() && !app.file_load_holds() => app.open_chosen_file(&path),
                    Err(error) => {
                        if error == Failure::Expired
                            && app.teams.provider.sources.iter().any(|source| {
                                source.origin == file.origin
                                    && source.account == file.account
                                    && matches!(source.connection, provider::Connection::Connected | provider::Connection::Disconnected)
                            })
                        {
                            teams::sign_out_origin(app, &file.origin);
                            for source in &mut app.teams.provider.sources {
                                if source.origin == file.origin && source.account == file.account {
                                    source.connection = provider::Connection::Expired;
                                }
                            }
                        }
                        app.set_status(solidcraft_ui_egui::tr!("library.unavailable").to_string(), true);
                    }
                    _ => {}
                },
                Event::PreviewChoice(source, item) => {
                    if app.teams.provider.source().is_some_and(|current| current.id == source.id && current.account == source.account) {
                        app.teams.provider.queue(Intent::Open { item, target_document: app.session.uid });
                    }
                }
                Event::Configured(account, flag) => {
                    if self.auth_origin.as_deref() == Some(account.origin.as_str()) || self.accounts.contains_key(&account.origin) {
                        flag.store(true, Ordering::Release);
                    } else {
                        self.accounts.insert(account.origin.clone(), account.clone());
                        self.source_flags.insert(account.origin.clone(), flag);
                    }
                    if !app.teams.provider.sources.iter().any(|source| source.origin == account.origin) {
                        app.teams.provider.sources.push(provider::Source {
                            id: provider::SourceId(format!("{}|{}|recent", account.origin, account.user)),
                            account: provider::AccountId(account.user),
                            label: solidcraft_ui_egui::tr!("teams.recent").into(),
                            origin: account.origin,
                            location: provider::LocationId("recent".into()),
                            connection: provider::Connection::SignedOut,
                            unread: 0,
                        });
                    }
                }
                Event::RestoreFailed(account, error, flag) => {
                    if flag.load(Ordering::Acquire)
                        || self.accounts.get(&account.origin).is_none_or(|current| current.user != account.user || current.device != account.device)
                    {
                        continue;
                    }
                    for source in &mut app.teams.provider.sources {
                        if source.origin == account.origin && source.account.0 == account.user && source.connection == provider::Connection::SignedOut
                        {
                            source.connection =
                                if error == Failure::Expired { provider::Connection::Expired } else { provider::Connection::Disconnected };
                        }
                    }
                }
                Event::Expired(origin, account) => {
                    if app.teams.provider.sources.iter().any(|source| {
                        source.origin == origin
                            && source.account == account
                            && matches!(source.connection, provider::Connection::Connected | provider::Connection::Disconnected)
                    }) {
                        teams::sign_out_origin(app, &origin);
                        for source in &mut app.teams.provider.sources {
                            if source.origin == origin && source.account == account {
                                source.connection = provider::Connection::Expired;
                            }
                        }
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.session_expired").into());
                    }
                }
                Event::SignedOut(origin) => {
                    self.signing_out.remove(&origin);
                    teams::sign_out_origin(app, &origin);
                }
                Event::SignOutFailed(origin, error) => {
                    self.signing_out.remove(&origin);
                    app.teams.account_status = Some(error.clone());
                    app.set_status(error, true);
                }
                Event::Picker(picker) => {
                    if app.teams.provider.active.is_none() {
                        let source = app
                            .teams
                            .bindings
                            .get(&app.session.uid)
                            .map(|b| b.source.clone())
                            .or_else(|| app.teams.provider.sources.first().map(|s| s.id.clone()));
                        if let Some(source) = source {
                            let _ = app.run("library.source", serde_json::json!({"source":source.0}));
                        }
                    }
                    app.teams.picker = Some(picker);
                }
            }
        }
        for action in actions {
            let interactive = matches!(&action, AccountAction::ConnectInBrowser(_) | AccountAction::DevicesInBrowser(_));
            match action {
                AccountAction::Refresh(id) => {
                    let source = app.teams.provider.sources.iter().find(|source| source.id == id).cloned();
                    let Some(source) = source else { continue };
                    if self.signing_out.contains(&source.origin) || !acquire_job(&self.jobs) {
                        continue;
                    }
                    let Some(account) = self
                        .vault
                        .lock()
                        .ok()
                        .and_then(|vault| vault.credentials.get(&source.origin).map(|credential| credential.account.clone()))
                        .filter(|account| account.user == source.account.0)
                    else {
                        self.jobs.fetch_sub(1, Ordering::AcqRel);
                        continue;
                    };
                    let flag = self.source_flags.entry(source.origin.clone()).or_insert_with(|| Arc::new(AtomicBool::new(false))).clone();
                    let (vault, sender, ctx, job) = (self.vault.clone(), self.sender.clone(), ctx.clone(), LibraryJob(self.jobs.clone()));
                    let _ = std::thread::Builder::new().name("hub-discovery".into()).spawn(move || {
                        let _job = job;
                        if let Err(failure) = load_sources(&vault, &account, flag.clone(), &sender)
                            && !flag.load(Ordering::Acquire)
                        {
                            let _ = sender.send(Event::RestoreFailed(account, failure, flag));
                        }
                        ctx.request_repaint();
                    });
                }
                AccountAction::Connect(input) | AccountAction::ConnectInBrowser(input) => {
                    let Ok(origin) = origin(&input) else {
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.sign_in_failed").into());
                        continue;
                    };
                    if self.signing_out.contains(&origin) {
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.signout_pending").into());
                        continue;
                    }
                    if !acquire_job(&self.jobs) {
                        self.signing_in = false;
                        self.auth_origin = None;
                        self.browser = None;
                        app.teams.authorization_url = None;
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.busy").into());
                        continue;
                    }
                    let job = LibraryJob(self.jobs.clone());
                    self.auth_origin = Some(origin.clone());
                    self.signing_in = true;
                    self.browser = None;
                    app.teams.authorization_url = None;
                    app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.waiting").into());
                    self.cancel.store(true, Ordering::Release);
                    self.cancel = Arc::new(AtomicBool::new(false));
                    let (cancel, sender, vault, ctx) = (self.cancel.clone(), self.sender.clone(), self.vault.clone(), ctx.clone());
                    let spawned = std::thread::Builder::new().name("team-sign-in".into()).spawn(move || {
                        let _job = job;
                        if let Err(error) = sign_in(origin, interactive, cancel.clone(), sender.clone(), vault)
                            && !cancel.load(Ordering::Acquire)
                        {
                            let _ = sender.send(Event::AuthError(error, cancel.clone()));
                        }
                        ctx.request_repaint();
                    });
                    if spawned.is_err() {
                        self.signing_in = false;
                        self.cancel.store(true, Ordering::Release);
                        app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.unavailable").into());
                    }
                }
                AccountAction::Cancel => {
                    if !self.signing_in {
                        continue;
                    }
                    self.signing_in = false;
                    self.auth_origin = None;
                    self.cancel.store(true, Ordering::Release);
                    self.browser = None;
                    app.teams.authorization_url = None;
                    app.teams.account_status = Some(solidcraft_ui_egui::tr!("library.cancelled").into());
                }
                AccountAction::ReopenBrowser => {
                    if let Some(url) = &self.browser {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                AccountAction::Devices(id) | AccountAction::DevicesInBrowser(id) => {
                    if let Some(source) = app.teams.provider.sources.iter().find(|s| s.id == id) {
                        let url = format!("{}/teams/tokens", source.origin);
                        app.teams.devices_url = Some(url.clone());
                        if interactive {
                            ctx.open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                }
                AccountAction::SignOut(id) => {
                    let Some(origin) = app.teams.provider.sources.iter().find(|s| s.id == id).map(|s| s.origin.clone()) else { continue };
                    if !self.signing_out.insert(origin.clone()) {
                        continue;
                    }
                    if self.auth_origin.as_deref() == Some(origin.as_str()) {
                        self.cancel.store(true, Ordering::Release);
                        self.signing_in = false;
                        self.auth_origin = None;
                        self.browser = None;
                        app.teams.authorization_url = None;
                    }
                    let fallback = self.accounts.get(&origin).cloned();
                    let (vault, sender, ctx) = (self.vault.clone(), self.sender.clone(), ctx.clone());
                    let _ = std::thread::Builder::new().name("team-sign-out".into()).spawn(move || {
                        let credential = vault.lock().ok().and_then(|mut v| v.credentials.remove(&origin));
                        let account = credential.as_ref().map(|credential| credential.account.clone()).or(fallback);
                        if let Some(account) = account {
                            let refresh = credential
                                .as_ref()
                                .map(|credential| credential.refresh.clone())
                                .or_else(|| crate::Keychain("solidcraft.teams").get(&key(&account)).ok().flatten());
                            if crate::Keychain("solidcraft.teams").delete(&key(&account)).is_err() {
                                if let Some(credential) = credential
                                    && let Ok(mut v) = vault.lock()
                                {
                                    v.credentials.insert(origin.clone(), credential);
                                }
                                let _ = sender.send(Event::SignOutFailed(origin, solidcraft_ui_egui::tr!("library.signout_keychain_locked").into()));
                                ctx.request_repaint();
                                return;
                            }
                            let _ = remember(&account, true);
                            let _ = sender.send(Event::SignedOut(origin.clone()));
                            ctx.request_repaint();
                            if !refresh.as_deref().is_some_and(|refresh| !refresh.is_empty() && revoke(&origin, refresh)) {
                                let _ = sender.send(Event::Status("library.offline_signout"));
                            }
                        } else {
                            let _ = sender.send(Event::SignedOut(origin));
                        }
                        ctx.request_repaint();
                    });
                }
            }
        }
        for request in app.teams.provider.drain() {
            let Some(source) = app.teams.provider.sources.iter().find(|s| s.id == request.ticket.source) else { continue };
            self.queue.push_back((source.origin.clone(), request));
        }
        self.queue.retain(|(_, request)| app.teams.provider.is_current(&request.ticket));
        while self.jobs.load(Ordering::Acquire) < 4 {
            let Some((origin, request)) = self.queue.pop_front() else { break };
            self.jobs.fetch_add(1, Ordering::AcqRel);
            let jobs = LibraryJob(self.jobs.clone());
            let failed = request.ticket.clone();
            let (vault, files, sender, repaint) = (self.vault.clone(), self.files.clone(), self.sender.clone(), ctx.clone());
            let spawned = std::thread::Builder::new().name("team-library".into()).spawn(move || {
                let _jobs = jobs;
                if let Intent::Open { item, target_document } = &request.intent
                    && item.can.view
                    && !item.can.download
                {
                    let result =
                        get(&vault, &origin, Some(&request.ticket.account), &format!("/preview/{}", provider::path(&item.locator)), 64 << 20)
                            .and_then(|(bytes, _)| {
                                #[derive(Deserialize)]
                                struct Preview {
                                    meshes: Vec<solidcraft_engine::doc::MeshData>,
                                }
                                let preview: Preview = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?;
                                solidcraft_ui_egui::read_only_meshes::validate(&preview.meshes).map_err(|_| Failure::InvalidResponse)?;
                                Ok(preview.meshes)
                            });
                    match result {
                        Ok(meshes) => {
                            let _ =
                                sender.send(Event::Preview { ticket: request.ticket.clone(), item: item.clone(), target: *target_document, meshes });
                        }
                        Err(error) => {
                            let _ = sender.send(Event::Response(Response { ticket: request.ticket.clone(), result: Err(error) }));
                        }
                    }
                } else {
                    let result = resolve(&vault, &files, &origin, &request);
                    let _ = sender.send(Event::Response(Response { ticket: request.ticket, result }));
                }
                repaint.request_repaint();
            });
            if spawned.is_err() {
                teams::accept_response(app, ctx, Response { ticket: failed, result: Err(Failure::Disconnected) });
            }
        }
        self.team_mode.set(
            app.teams.provider.active.is_some()
                || app.teams.bindings.get(&app.session.uid).is_some_and(|b| Some(b.engine_path.as_str()) == app.session.path.as_deref()),
        );
        if let Some(binding) = app.session.path.as_deref().and_then(|path| app.services.remote_binding.as_ref().and_then(|resolve| resolve(path)))
            && !app.teams.bindings.contains_key(&app.session.uid)
        {
            let source =
                app.teams.provider.sources.iter().find(|source| source.origin == binding.origin && source.account == binding.account).cloned();
            if let Some(source) = source {
                teams::bind_document(app, source, binding.item);
            } else {
                app.session.read_only = !binding.item.can.edit;
                app.teams.bindings.insert(app.session.uid, binding);
            }
        }
        if let Some(path) = app.session.path.as_deref()
            && self.cache_root.as_ref().is_some_and(|root| std::path::Path::new(path).starts_with(root))
            && !app.services.remote_binding.as_ref().is_some_and(|resolve| resolve(path).is_some())
        {
            app.session.read_only = true;
        }
        if self.signing_in || self.browser.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        for flag in self.source_flags.values() {
            flag.store(true, Ordering::Release);
        }
    }
}

fn persist(
    vault: &Arc<Mutex<Vault>>,
    files: &RemoteFiles,
    path: &str,
    bytes: &[u8],
    events: &mpsc::Sender<Event>,
    note: Option<&str>,
) -> Result<(), String> {
    persist_at(vault, files, path, bytes, &files_path()?, Some(events), note)
}
fn persist_at(
    vault: &Arc<Mutex<Vault>>,
    files: &RemoteFiles,
    path: &str,
    bytes: &[u8],
    manifest: &std::path::Path,
    events: Option<&mpsc::Sender<Event>>,
    note: Option<&str>,
) -> Result<(), String> {
    let file = files
        .lock()
        .map_err(|_| solidcraft_ui_egui::tr!("library.document_storage_unavailable"))?
        .get(path)
        .cloned()
        .ok_or(solidcraft_ui_egui::tr!("library.binding_missing"))?;
    if !file.item.can.edit {
        return Err(solidcraft_ui_egui::tr!("library.read_only_document").into());
    }
    let subject = vault
        .lock()
        .map_err(|_| solidcraft_ui_egui::tr!("library.account_storage_unavailable"))?
        .credentials
        .get(&file.origin)
        .map(|c| c.account.user.clone());
    if subject.as_deref() != Some(&file.account.0) {
        return Err(solidcraft_ui_egui::tr!("library.bound_account_required").into());
    }
    let token = access(vault, &file.origin, Some(&file.account)).map_err(|error| {
        if error == Failure::Expired
            && let Some(events) = events
        {
            let _ = events.send(Event::Expired(file.origin.clone(), file.account.clone()));
        }
        solidcraft_ui_egui::tr!("library.signin_save")
    })?;
    let condition = file.item.etag.as_deref().map(|etag| ("If-Match", etag)).unwrap_or(("If-None-Match", "*"));
    let response = agent()
        .put(format!("{}/api/v1/files/{}{}", file.origin, provider::path(&file.item.locator), note_query(note)))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/octet-stream")
        .header(condition.0, condition.1)
        .send(bytes)
        .map_err(|_| solidcraft_ui_egui::tr!("library.save_disconnected"))?;
    match response.status().as_u16() {
        200 | 201 | 204 => {}
        401 => {
            if superseded(vault, &file.origin, &token) {
                return Err(solidcraft_ui_egui::tr!("library.session_changed_retry").into());
            }
            if let Some(events) = events {
                let _ = events.send(Event::Expired(file.origin.clone(), file.account.clone()));
            }
            return Err(solidcraft_ui_egui::tr!("library.signin_save").into());
        }
        412 => return Err(solidcraft_ui_egui::tr!("library.save_conflict").into()),
        // Say whose reservation it is when the server lets this account see them.
        423 => {
            let holder = reopened_item(vault, &file).ok().and_then(|item| item.kept.reserved_by);
            return Err(solidcraft_ui_egui::hub::view_state::save_reserved(holder.as_ref()));
        }
        _ => return Err(solidcraft_ui_egui::tr!("library.save_refused").into()),
    }
    let etag = response.headers().get("ETag").and_then(|h| h.to_str().ok()).ok_or(solidcraft_ui_egui::tr!("library.save_unacknowledged"))?.to_owned();
    // Write acknowledged bytes before their ETag: a recovery copy must never pair old bytes with a newer version.
    solidcraft_engine::io::write_atomic(std::path::Path::new(path), bytes, false)
        .map_err(|_| solidcraft_ui_egui::tr!("library.cache_save_failed"))?;
    let mut files = files.lock().map_err(|_| solidcraft_ui_egui::tr!("library.document_storage_unavailable"))?;
    if let Some(binding) = files.get_mut(path) {
        binding.item.etag = Some(etag);
    }
    save_files_at(&files, manifest)
}

fn review_request(
    vault: &Arc<Mutex<Vault>>,
    request: solidcraft_ui_egui::review_pins::server::Request,
    events: &mpsc::Sender<Event>,
) -> Result<serde_json::Value, String> {
    if origin(&request.origin).as_deref() != Ok(request.origin.as_str())
        || !(request.endpoint.starts_with("/comments/")
            || request.endpoint.starts_with("/item/")
            || (request.method == "PUT" && request.endpoint.starts_with("/folder/"))
            || (request.method == "DELETE" && (request.endpoint.starts_with("/folder/") || request.endpoint.starts_with("/files/")))
            || (request.method == "POST" && request.endpoint.starts_with("/files/") && request.endpoint.ends_with(":move"))
            || (request.method == "POST" && request.endpoint == "/presence")
            || (request.method == "GET" && request.endpoint.starts_with("/versions/"))
            // A design's STEP, saved where the person chose.
            || step_destination(&request).is_some()
            || (request.method == "POST"
                && request.endpoint.starts_with("/versions/")
                && (request.endpoint.ends_with(":promote") || request.endpoint.ends_with(":compare")))
            || (matches!(request.method, "GET" | "DELETE") && request.endpoint.starts_with("/compare/"))
            || (matches!(request.method, "POST" | "DELETE") && request.endpoint.starts_with("/reservations/"))
            || matches!(request.endpoint.as_str(), "/attention" | "/me/recent" | "/notifications" | "/notifications:read")
            // Git behind the team server: status, pull, sync, resolve, reviews, hosts and tokens (never the webhook).
            || (request.endpoint.starts_with("/git/") && !request.endpoint.starts_with("/git/hook/"))
            || (matches!(request.method, "PUT" | "DELETE") && request.endpoint.starts_with("/teams/") && request.endpoint.ends_with("/git")))
    {
        return Err(solidcraft_ui_egui::tr!("library.local_request_refused").into());
    }
    let comments = request.endpoint.starts_with("/comments/");
    let git = request.endpoint.starts_with("/git/") || request.endpoint.ends_with("/git");
    let disconnected =
        if comments { solidcraft_ui_egui::tr!("library.review_disconnected") } else { solidcraft_ui_egui::tr!("library.disconnected") };
    let refused = if comments { solidcraft_ui_egui::tr!("library.review_refused") } else { solidcraft_ui_egui::tr!("library.request_refused") };
    let unreadable =
        if comments { solidcraft_ui_egui::tr!("library.review_read_failed") } else { solidcraft_ui_egui::tr!("library.response_read_failed") };
    let invalid =
        if comments { solidcraft_ui_egui::tr!("library.invalid_review_response") } else { solidcraft_ui_egui::tr!("library.invalid_response") };
    let token = access(vault, &request.origin, Some(&request.account)).map_err(|error| {
        if error == Failure::Expired {
            let _ = events.send(Event::Expired(request.origin.clone(), request.account.clone()));
        }
        solidcraft_ui_egui::tr!("library.signin_required")
    })?;
    let url = format!("{}/api/v1{}", request.origin, request.endpoint);
    let auth = format!("Bearer {token}");
    // Where a design's STEP goes: the body says, and isn't sent with the GET.
    let step_to = step_destination(&request).map(str::to_owned);
    let mut response = match request.method {
        "GET" => agent().get(&url).header("Authorization", &auth).call(),
        "POST" => agent()
            .post(&url)
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            // No body is an empty object: the server takes only an object, so `null` would be refused.
            .send(request.body.unwrap_or_else(|| serde_json::json!({})).to_string()),
        "DELETE" => agent().delete(&url).header("Authorization", &auth).call(),
        "PUT" => match request.body {
            Some(body) => agent().put(&url).header("Authorization", &auth).header("Content-Type", "application/json").send(body.to_string()),
            None => agent().put(&url).header("Authorization", &auth).send(&[][..]),
        },
        _ => return Err(solidcraft_ui_egui::tr!("library.local_request_refused").into()),
    }
    .map_err(|_| disconnected)?;
    if response.status() == 401 {
        if superseded(vault, &request.origin, &token) {
            return Err(solidcraft_ui_egui::tr!("library.session_changed_retry").into());
        }
        let _ = events.send(Event::Expired(request.origin.clone(), request.account.clone()));
    }
    if response.status() == 423 {
        return Err(solidcraft_ui_egui::tr!("hub.reserved_refused").into());
    }
    if response.status() == 503 && request.endpoint.ends_with(":compare") {
        return Err(solidcraft_ui_egui::tr!("hub.compare_busy").into());
    }
    if !response.status().is_success() {
        // Git calls say why in the server's own words (busy, both have files, the host failed).
        if git {
            let said = response.body_mut().with_config().limit(64 << 10).read_to_vec().ok().and_then(|bytes| server_error(&bytes));
            return Err(said.unwrap_or_else(|| refused.into()));
        }
        return Err(refused.into());
    }
    if response.status() == 204 {
        return Ok(serde_json::Value::Null);
    }
    if let Some(destination) = step_to {
        let bytes = response.body_mut().with_config().limit(512 << 20).read_to_vec().map_err(|_| unreadable)?;
        solidcraft_engine::io::write_atomic(std::path::Path::new(&destination), &bytes, false)
            .map_err(|_| solidcraft_ui_egui::tr!("hub.step_save_failed"))?;
        return Ok(serde_json::json!({"saved": destination}));
    }
    // A finished compare carries both versions' meshes.
    let limit = if request.method == "GET" && request.endpoint.starts_with("/compare/") { 96 << 20 } else { 8 << 20 };
    let bytes = response.body_mut().with_config().limit(limit).read_to_vec().map_err(|_| unreadable)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid.into())
}

/// Where a `GET /files/{name}.step` saves its bytes: the `.step` file the person picked
/// (`{"save_to": path}`). `None` for every other request.
fn step_destination(request: &solidcraft_ui_egui::review_pins::server::Request) -> Option<&str> {
    let step = |s: &str| s.to_ascii_lowercase().ends_with(".step");
    (request.method == "GET" && request.endpoint.starts_with("/files/") && step(&request.endpoint))
        .then(|| request.body.as_ref()?.get("save_to")?.as_str())
        .flatten()
        .filter(|path| step(path) && std::path::Path::new(path).is_absolute())
}

/// The words for a person in an error reply (`{"error": "...", "code": "..."}`), if there are any.
fn server_error(bytes: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    value["error"].as_str().map(str::trim).filter(|said| !said.is_empty()).map(|said| said.chars().take(500).collect())
}

async fn receive<T>(receiver: mpsc::Receiver<T>, ctx: egui::Context) -> Option<T> {
    std::future::poll_fn(move |_| match receiver.try_recv() {
        Ok(value) => std::task::Poll::Ready(Some(value)),
        Err(mpsc::TryRecvError::Disconnected) => std::task::Poll::Ready(None),
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(30));
            std::task::Poll::Pending
        }
    })
    .await
}
fn install_pickers(
    app: &mut SolveApp,
    events: mpsc::Sender<Event>,
    enabled: std::rc::Rc<std::cell::Cell<bool>>,
    vault: Arc<Mutex<Vault>>,
    files: RemoteFiles,
    ctx: egui::Context,
) {
    let native_open = std::rc::Rc::new(app.services.pick_open.take());
    let native_save = std::rc::Rc::new(app.services.pick_save.take());
    let (save_events, save_enabled, save_vault, save_files, save_ctx) = (events.clone(), enabled.clone(), vault.clone(), files.clone(), ctx.clone());
    app.services.pick_open = Some(Box::new(move |filters| {
        if !enabled.get() || !filters.is_empty() {
            return native_open.as_ref().as_ref().map(|pick| pick(filters)).unwrap_or_else(|| Box::pin(std::future::ready(None)));
        }
        let (answer, receiver) = mpsc::channel();
        let _ = events.send(Event::Picker(teams::picker::Picker::new(false, String::new(), answer)));
        let (native, vault, files, ctx, events) = (native_open.clone(), vault.clone(), files.clone(), ctx.clone(), events.clone());
        Box::pin(async move {
            match receive(receiver, ctx.clone()).await.flatten()? {
                teams::picker::Choice::Local => {
                    if let Some(pick) = native.as_ref() {
                        pick(&[]).await
                    } else {
                        None
                    }
                }
                teams::picker::Choice::Remote { source, item } => resolve_picker(vault, files, source, *item, false, ctx, events).await,
            }
        })
    }));
    app.services.pick_save = Some(Box::new(move |name, extensions| {
        if !save_enabled.get() || !extensions.contains(&"solidcraft") {
            return native_save.as_ref().as_ref().map(|pick| pick(name, extensions)).unwrap_or_else(|| Box::pin(std::future::ready(None)));
        }
        let (answer, receiver) = mpsc::channel();
        let _ = save_events.send(Event::Picker(teams::picker::Picker::new(true, name.into(), answer)));
        let (native, vault, files, ctx, name, events) =
            (native_save.clone(), save_vault.clone(), save_files.clone(), save_ctx.clone(), name.to_owned(), save_events.clone());
        Box::pin(async move {
            match receive(receiver, ctx.clone()).await.flatten()? {
                teams::picker::Choice::Local => {
                    if let Some(pick) = native.as_ref() {
                        pick(&name, &["solidcraft"]).await
                    } else {
                        None
                    }
                }
                teams::picker::Choice::Remote { source, item } => resolve_picker(vault, files, source, *item, true, ctx, events).await,
            }
        })
    }));
}
async fn resolve_picker(
    vault: Arc<Mutex<Vault>>,
    files: RemoteFiles,
    source: provider::Source,
    item: provider::Entry,
    save: bool,
    ctx: egui::Context,
    events: mpsc::Sender<Event>,
) -> Option<String> {
    if !save && !item.can.download {
        if item.can.view {
            let _ = events.send(Event::PreviewChoice(source, item));
            ctx.request_repaint();
        }
        return None;
    }
    let (done, receiver) = mpsc::channel();
    let repaint = ctx.clone();
    let _ = std::thread::Builder::new().name("team-picker-file".into()).spawn(move || {
        let result = prepare_picker(&vault, &files, source, item, save);
        if result.is_err() {
            let _ = events.send(Event::Error(solidcraft_ui_egui::tr!("library.unavailable").into()));
        }
        let _ = done.send(result.ok());
        repaint.request_repaint();
    });
    receive(receiver, ctx).await.flatten()
}
fn prepare_picker(
    vault: &Arc<Mutex<Vault>>,
    files: &RemoteFiles,
    source: provider::Source,
    mut item: provider::Entry,
    save: bool,
) -> Result<String, Failure> {
    if (!save && !item.can.download) || (save && !item.can.edit) {
        return Err(Failure::Unavailable);
    }
    let bytes = if save {
        None
    } else {
        let (bytes, etag) = get(vault, &source.origin, Some(&source.account), &format!("/files/{}", provider::path(&item.locator)), 128 << 20)?;
        item.etag = Some(etag.ok_or(Failure::InvalidResponse)?);
        Some(bytes)
    };
    let path = cache_file(&source.origin, &source.account, &item)?;
    if let Some(bytes) = bytes {
        solidcraft_engine::io::write_atomic(&path, &bytes, false).map_err(|_| Failure::Unavailable)?;
    }
    let path = path.to_string_lossy().into_owned();
    register_file(files, path.clone(), RemoteFile { origin: source.origin, account: source.account, source: source.id, item })?;
    Ok(path)
}

fn cache_file(origin: &str, account: &provider::AccountId, item: &provider::Entry) -> Result<std::path::PathBuf, Failure> {
    let name = std::path::Path::new(&item.name);
    if item.name.len() > 240
        || name.components().count() != 1
        || !matches!(name.components().next(), Some(std::path::Component::Normal(_)))
        || item.name.contains(['/', '\\'])
        || item.name.chars().any(char::is_control)
    {
        return Err(Failure::InvalidResponse);
    }
    let root = crate::settings_dir().map_err(|_| Failure::Unavailable)?.ok_or(Failure::Unavailable)?.join("team-files");
    let hash = format!("{:x}", Sha256::digest(format!("{origin}|{}|{}", account.0, item.id.0).as_bytes()));
    let directory = root.join(hash).join(random().map_err(|_| Failure::Unavailable)?);
    std::fs::create_dir_all(&directory).map_err(|_| Failure::Unavailable)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).map_err(|_| Failure::Unavailable)?;
    }
    Ok(directory.join(name))
}

struct LibraryJob(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for LibraryJob {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(clippy::field_reassign_with_default)] // Bridge implements Drop, so it cannot use a struct update.
    fn a_late_expiry_from_the_previous_account_does_not_disconnect_the_new_one() {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), solidcraft_ui_egui::Services::default());
        app.teams.provider.sources.push(provider::Source {
            id: provider::SourceId("new".into()),
            account: provider::AccountId("new-account".into()),
            origin: "https://cad.example".into(),
            label: "Example".into(),
            location: provider::LocationId("recent".into()),
            connection: provider::Connection::Connected,
            unread: 0,
        });
        let mut bridge = Bridge::default();
        bridge.initialized = true;
        bridge.sender.send(Event::Expired("https://cad.example".into(), provider::AccountId("old-account".into()))).unwrap();
        bridge.tick(&mut app, &egui::Context::default());
        assert_eq!(app.teams.provider.sources[0].connection, provider::Connection::Connected);
    }
    #[test]
    fn cancelled_or_unstarted_jobs_release_the_bounded_native_pool() {
        let jobs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let guards: Vec<_> = (0..4)
            .map(|_| {
                assert!(acquire_job(&jobs));
                LibraryJob(jobs.clone())
            })
            .collect();
        assert!(!acquire_job(&jobs));
        drop(guards);
        assert_eq!(jobs.load(Ordering::Acquire), 0);
        assert!(acquire_job(&jobs));
        drop(LibraryJob(jobs.clone()));
        assert_eq!(jobs.load(Ordering::Acquire), 0);
    }
    #[test]
    #[allow(clippy::field_reassign_with_default)] // Bridge owns a receiver and implements Drop.
    fn restored_accounts_distinguish_expiry_from_network_failure() {
        for (failure, expected) in [(Failure::Expired, provider::Connection::Expired), (Failure::Disconnected, provider::Connection::Disconnected)] {
            let mut bridge = Bridge::default();
            bridge.initialized = true;
            let mut app = SolveApp::new(solidcraft_engine::Session::default(), solidcraft_ui_egui::Services::default());
            let account = Account { origin: "https://cad.example".into(), user: "reviewer".into(), device: "test-device".into() };
            let flag = Arc::new(AtomicBool::new(false));
            bridge.sender.send(Event::Configured(account.clone(), flag.clone())).unwrap();
            bridge.sender.send(Event::RestoreFailed(account, failure, flag)).unwrap();
            bridge.tick(&mut app, &egui::Context::default());
            assert_eq!(app.teams.provider.sources[0].connection, expected);
            assert!(!app.preferences.library_open);
        }
    }
    #[test]
    #[allow(clippy::field_reassign_with_default)] // A struct update cannot move fields out of Bridge, which implements Drop.
    fn queued_cancel_wins_over_a_queued_successful_sign_in() {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), solidcraft_ui_egui::Services::default());
        let flag = Arc::new(AtomicBool::new(false));
        let mut bridge = Bridge::default();
        bridge.initialized = true;
        bridge.signing_in = true;
        bridge.cancel = flag.clone();
        let sources: provider::Sources = serde_json::from_value(serde_json::json!({
            "account":{"id":"reviewer","name":null}, "sources":[], "unread":0
        }))
        .unwrap();
        bridge.sender.send(Event::Sources("https://cad.example".into(), sources, Some((flag.clone(), "cancelled-device".into())))).unwrap();
        app.teams.account_actions.push(AccountAction::Cancel);
        bridge.tick(&mut app, &egui::Context::default());
        assert!(flag.load(Ordering::Acquire));
        assert!(app.teams.provider.sources.is_empty());
    }
    #[test]
    fn cleaning_up_an_old_device_does_not_forget_a_new_sign_in() {
        let dir = std::env::temp_dir().join(format!("solidcraft-team-account-{}", random().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        let old = Account { origin: "https://cad.example".into(), user: "reviewer".into(), device: "old-device".into() };
        let new = Account { device: "new-device".into(), ..old.clone() };
        remember_at(&path, &old, false).unwrap();
        remember_at(&path, &new, false).unwrap();
        remember_at(&path, &old, true).unwrap();
        let stored: Vec<Account> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].device, "new-device");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn an_untrusted_certificate_is_named_instead_of_unsupported_sign_in() {
        // A self-signed certificate for 127.0.0.1 made for this test only (no PEM armour, so it
        // isn't mistaken for a leaked key). Nothing trusts it, as with a company's own root.
        const CERT: &str = "MIIBeTCCASCgAwIBAgIURzBIiaRl6iE8VBBVk/ONxe9uFNQwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJbG9jYWxob3N0MCAXDTI2MTIxMjA1MzcxNFoYDzIxMjYxMTE4MDUzNzE0WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAASCADYbz83vltsFf4v46WfYJ6KBo+IiI9eT8x56okX/zN/u3ruTULvh7NZLNI2wjeO+IiXk8vQ027UnS8Kc2vj6o04wTDAdBgNVHQ4EFgQUyJLgRS9anuwpvDcqPQaDr1mfSKAwDwYDVR0TAQH/BAUwAwEB/zAaBgNVHREEEzARhwR/AAABgglsb2NhbGhvc3QwCgYIKoZIzj0EAwIDRwAwRAIgXPH14lBqwpT3Zy2SEJGtiBsQ+PxvK9+N0rFzQnv1kcACIAuY8180kpsge6C2X0IbPfTUPMtPteqN74yFuONeA6u3";
        const KEY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgh5Izg5Nsc9nG0oRh95T0dadv1eoZsUa/qTBL110OK96hRANCAASCADYbz83vltsFf4v46WfYJ6KBo+IiI9eT8x56okX/zN/u3ruTULvh7NZLNI2wjeO+IiXk8vQ027UnS8Kc2vj6";
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls::pki_types::CertificateDer::from(b64(CERT))],
                rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(b64(KEY))),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            let mut tls = rustls::ServerConnection::new(Arc::new(config)).unwrap();
            // The handshake ends when the app refuses the certificate.
            let _ = tls.complete_io(&mut tcp);
        });
        let message = discover(&origin).unwrap_err();
        server.join().unwrap();
        assert!(message.contains("127.0.0.1") && message.contains("certificate"), "{message}");
        assert!(!message.contains("does not support"), "{message}");
        // Any other failure keeps its own message.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("https://{}", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(discover(&origin).unwrap_err(), solidcraft_ui_egui::tr!("library.native_signin_unsupported"));
    }
    #[test]
    fn a_read_retries_a_token_rotated_while_the_request_was_in_flight() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account: Account { origin: origin.clone(), user: "reviewer".into(), device: "test-device".into() },
                    access: "before-refresh".into(),
                    refresh: "test-refresh".into(),
                    expires: Instant::now() + Duration::from_secs(300),
                },
            )]),
        }));
        let (server_vault, server_origin) = (vault.clone(), origin.clone());
        let server = std::thread::spawn(move || {
            for token in ["before-refresh", "after-refresh"] {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("request did not arrive: {error}"),
                    }
                };
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                for _ in 0..32 {
                    let mut buffer = [0; 1024];
                    let count = stream.read(&mut buffer).unwrap();
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|part| part == b"\r\n\r\n") {
                        break;
                    }
                }
                assert!(String::from_utf8_lossy(&request).to_ascii_lowercase().contains(&format!("authorization: bearer {token}\r\n")));
                if token == "before-refresh" {
                    server_vault.lock().unwrap().credentials.get_mut(&server_origin).unwrap().access = "after-refresh".into();
                    stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                }
            }
        });
        let (bytes, _) = get(&vault, &origin, Some(&provider::AccountId("reviewer".into())), "/library", 1024).unwrap();
        assert_eq!(bytes, b"{}");
        server.join().unwrap();
    }
    #[test]
    fn a_post_without_a_body_sends_an_empty_object() {
        // Reserving a file posts no body; the server refuses `null` with 400.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account: Account { origin: origin.clone(), user: "dan".into(), device: "test-device".into() },
                    access: "token".into(),
                    refresh: "test-refresh".into(),
                    expires: Instant::now() + Duration::from_secs(300),
                },
            )]),
        }));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"{}") && !request.ends_with(b"null") {
                let mut buffer = [0; 1024];
                let count = stream.read(&mut buffer).unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        let request = solidcraft_ui_egui::review_pins::server::Request {
            origin: origin.clone(),
            account: provider::AccountId("dan".into()),
            method: "POST",
            endpoint: "/reservations/teams/alpha/Plate.solidcraft".into(),
            body: None,
        };
        let (events, _) = mpsc::channel();
        assert_eq!(review_request(&vault, request, &events), Ok(serde_json::json!({})));
        let sent = server.join().unwrap();
        assert!(sent.ends_with("\r\n\r\n{}"), "{sent}");
    }
    #[test]
    fn git_calls_send_their_body_and_say_why_the_server_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account: Account { origin: origin.clone(), user: "dan".into(), device: "test-device".into() },
                    access: "token".into(),
                    refresh: "test-refresh".into(),
                    expires: Instant::now() + Duration::from_secs(300),
                },
            )]),
        }));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"}") {
                let mut buffer = [0; 1024];
                let count = stream.read(&mut buffer).unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
            }
            let reply = r#"{"error":"Another sync of this project is running","code":"busy"}"#;
            stream
                .write_all(format!("HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes())
                .unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        let request = |method: &'static str, endpoint: &str, body: Option<serde_json::Value>| solidcraft_ui_egui::review_pins::server::Request {
            origin: origin.clone(),
            account: provider::AccountId("dan".into()),
            method,
            endpoint: endpoint.into(),
            body,
        };
        let (events, _) = mpsc::channel();
        // The webhook is the host's, never the app's.
        assert!(review_request(&vault, request("POST", "/git/hook/cad", None), &events).is_err());
        let said = review_request(
            &vault,
            request("PUT", "/teams/research/projects/gearbox/git", Some(serde_json::json!({"repo":"research/gearbox"}))),
            &events,
        );
        assert_eq!(said, Err("Another sync of this project is running".into()));
        let sent = server.join().unwrap();
        assert!(sent.starts_with("PUT /api/v1/teams/research/projects/gearbox/git "), "{sent}");
        assert!(sent.to_ascii_lowercase().contains("content-type: application/json"), "{sent}");
        assert!(sent.ends_with(r#"{"repo":"research/gearbox"}"#), "{sent}");
        assert_eq!(note_query(Some("  ")), "");
        assert_eq!(note_query(Some("Thicker wall & lid")), "?note=Thicker%20wall%20%26%20lid");
        assert_eq!(note_query(Some(&"é".repeat(600))).matches("%C3%A9").count(), 500);
        // A design's STEP is fetched only to an absolute .step file the person picked.
        let save_to = if cfg!(windows) { "C:\\work\\Bracket.STEP" } else { "/work/Bracket.STEP" };
        let to = |json: serde_json::Value| Some(serde_json::json!({ "save_to": json }));
        assert_eq!(step_destination(&request("GET", "/files/teams/a/Bracket.step", to(save_to.into()))), Some(save_to));
        assert_eq!(step_destination(&request("GET", "/files/teams/a/Bracket.step", to("Bracket.step".into()))), None);
        assert_eq!(step_destination(&request("GET", "/files/teams/a/Bracket.step", to("/work/Bracket.sh".into()))), None);
        assert_eq!(step_destination(&request("GET", "/files/teams/a/Bracket.solidcraft", to(save_to.into()))), None);
        assert_eq!(step_destination(&request("DELETE", "/files/teams/a/Bracket.step", to(save_to.into()))), None);
        assert_eq!(step_destination(&request("GET", "/files/teams/a/Bracket.step", None)), None);
    }
    #[test]
    fn an_acknowledged_save_keeps_cached_bytes_and_version_together() {
        let dir = std::env::temp_dir().join(format!("solidcraft-team-save-{}", random().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        let cached = dir.join("part.solidcraft");
        let manifest = dir.join("bindings.json");
        std::fs::write(&cached, b"old bytes").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let body = b"acknowledged design bytes";
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            for _ in 0..64 {
                let mut buffer = [0; 4096];
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n")
                    && request.len() >= end + 4 + body.len()
                {
                    assert_eq!(&request[end + 4..], body);
                    break;
                }
            }
            let headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
            assert!(headers.starts_with("put /api/v1/files/teams/example/part.solidcraft "));
            assert!(headers.contains("if-match: \"old\"\r\n"));
            stream.write_all(b"HTTP/1.1 200 OK\r\nETag: \"new\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let account = Account { origin: origin.clone(), user: "reviewer".into(), device: "test-device".into() };
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account,
                    access: "test-access".into(),
                    refresh: "test-refresh".into(),
                    expires: Instant::now() + Duration::from_secs(300),
                },
            )]),
        }));
        let item: provider::Entry = serde_json::from_value(serde_json::json!({"id":"teams/example/part.solidcraft","name":"part.solidcraft","path":"teams/example/part.solidcraft","kind":"file","etag":"\"old\"","can":{"view":true,"download":true,"edit":true}})).unwrap();
        let cached = cached.to_string_lossy().into_owned();
        let files = Arc::new(Mutex::new(HashMap::from([(
            cached.clone(),
            RemoteFile { origin, account: provider::AccountId("reviewer".into()), source: provider::SourceId("example".into()), item },
        )])));
        persist_at(&vault, &files, &cached, body, &manifest, None, None).unwrap();
        server.join().unwrap();
        assert_eq!(std::fs::read(&cached).unwrap(), body);
        let metadata = std::fs::read(&manifest).unwrap();
        assert!(!String::from_utf8_lossy(&metadata).contains("test-access"));
        assert!(!String::from_utf8_lossy(&metadata).contains("test-refresh"));
        let stored: HashMap<String, RemoteFile> = serde_json::from_slice(&metadata).unwrap();
        assert_eq!(stored.get(&cached).unwrap().item.etag.as_deref(), Some("\"new\""));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_save_refused_by_a_reservation_names_its_holder() {
        // The server's real item reply for a file ANN has reserved.
        let reply = include_str!("../../../tests/fixtures/teams/item-reserved-reply.json");
        let dir = std::env::temp_dir().join(format!("solidcraft-team-reserved-{}", random().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cached, manifest) = (dir.join("bracket.solidcraft"), dir.join("bindings.json"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let body = b"design bytes";
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for answer in [None, Some(reply)] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                loop {
                    let mut buffer = [0; 4096];
                    let read = stream.read(&mut buffer).unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") else { continue };
                    if answer.is_some() || request.len() >= end + 4 + body.len() {
                        break;
                    }
                }
                asked.push(String::from_utf8_lossy(&request).lines().next().unwrap_or_default().to_owned());
                let text = match answer {
                    None => {
                        let refused = r#"{"error":"reserved","code":"reserved"}"#;
                        format!("HTTP/1.1 423 Locked\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{refused}", refused.len())
                    }
                    Some(item) => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{item}",
                        item.len()
                    ),
                };
                stream.write_all(text.as_bytes()).unwrap();
            }
            asked
        });
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account: Account { origin: origin.clone(), user: "dan".into(), device: "test-device".into() },
                    access: "test-access".into(),
                    refresh: "test-refresh".into(),
                    expires: Instant::now() + Duration::from_secs(300),
                },
            )]),
        }));
        let item: provider::Entry = serde_json::from_value(serde_json::json!({"id":"teams/alpha/bracket.solidcraft","name":"bracket.solidcraft","path":"teams/alpha/bracket.solidcraft","kind":"file","etag":"\"old\"","can":{"view":true,"download":true,"edit":true}})).unwrap();
        let cached = cached.to_string_lossy().into_owned();
        let files = Arc::new(Mutex::new(HashMap::from([(
            cached.clone(),
            RemoteFile { origin, account: provider::AccountId("dan".into()), source: provider::SourceId("alpha".into()), item },
        )])));
        solidcraft_ui_egui::i18n::install();
        let _language = solidcraft_ui_text::scope("en");
        let said = persist_at(&vault, &files, &cached, body, &manifest, None, None).unwrap_err();
        let asked = server.join().unwrap();
        assert!(
            asked[0].starts_with("PUT /api/v1/files/teams/alpha/bracket.solidcraft ")
                && asked[1].starts_with("GET /api/v1/item/teams/alpha/bracket.solidcraft "),
            "{asked:?}"
        );
        let recorded: serde_json::Value = serde_json::from_str(reply).unwrap();
        let since = solidcraft_ui_egui::hub::view_state::when(recorded["reserved_by"]["since"].as_u64().unwrap());
        assert!(said.contains("ANN") && said.contains(&since), "{said}");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_reopen_reads_the_servers_real_item_reply() {
        // What `solidcraft-cli serve` really answers for GET /item (pinned by its own test).
        let reply = include_str!("../../../tests/fixtures/teams/item-reply.json");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut buffer = [0; 1024];
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            assert!(String::from_utf8_lossy(&request).starts_with("GET /api/v1/item/teams/alpha/bracket.solidcraft "));
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reply.len());
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        });
        let account = Account { origin: origin.clone(), user: "cat".into(), device: "test-device".into() };
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account,
                    access: "test-access".into(),
                    refresh: "test-refresh".into(),
                    expires: Instant::now() + Duration::from_secs(300),
                },
            )]),
        }));
        let item = provider::detail(serde_json::from_str(reply).unwrap()).unwrap();
        let file = RemoteFile { origin, account: provider::AccountId("cat".into()), source: provider::SourceId("alpha".into()), item };
        let again = reopened_item(&vault, &file).unwrap();
        server.join().unwrap();
        assert_eq!((again.name.as_str(), again.locator.as_str()), ("bracket.solidcraft", "teams/alpha/bracket.solidcraft"));
        assert!(again.can.view && !again.can.download, "cat is a viewer");
    }
    #[test]
    fn a_forbidden_location_is_unavailable_without_expiring_the_account() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let vault = Arc::new(Mutex::new(Vault {
            credentials: HashMap::from([(
                origin.clone(),
                Credential {
                    account: Account { origin: origin.clone(), user: "member".into(), device: "test".into() },
                    access: "test-access".into(),
                    refresh: String::new(),
                    expires: Instant::now() + Duration::from_secs(30),
                },
            )]),
        }));
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => panic!("accept: {error}"),
                }
            };
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut input = [0u8; 2048];
            let _ = stream.read(&mut input).unwrap();
            stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        assert!(matches!(
            get(&vault, &origin, Some(&provider::AccountId("member".into())), "/library?location=path:hidden", 1024),
            Err(Failure::Unavailable)
        ));
        assert!(vault.lock().unwrap().credentials.contains_key(&origin));
        server.join().unwrap();
    }
    #[test]
    fn server_origin_refuses_credentials_paths_and_cleartext() {
        assert_eq!(origin("https://cad.example/"), Ok("https://cad.example".into()));
        assert!(origin("http://cad.example").is_err());
        assert!(origin("https://person:secret@cad.example").is_err());
        assert!(origin("https://cad.example/files").is_err());
    }
    #[test]
    fn callback_matches_path_state_and_single_code() {
        assert_eq!(callback("GET /oauth/callback?code=one&state=expected HTTP/1.1\r\n\r\n", "expected"), Ok(Some("one".into())));
        for target in [
            "/other?code=one&state=expected",
            "/oauth/callback?code=one&state=wrong",
            "/oauth/callback?code=one&code=two&state=expected",
            "/oauth/callback?code=one&state=expected&state=expected",
        ] {
            assert!(callback(&format!("GET {target} HTTP/1.1\r\n\r\n"), "expected").is_err());
        }
    }
    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn closing_account_settings_does_not_cancel_an_already_connected_source() {
        let mut app = SolveApp::new(solidcraft_engine::Session::default(), Default::default());
        let mut bridge = Bridge::default();
        bridge.initialized = true;
        let flag = Arc::new(AtomicBool::new(false));
        bridge.cancel = flag.clone();
        bridge.source_flags.insert("https://cad.example.org".into(), flag.clone());
        app.teams.account_actions.push(AccountAction::Cancel);
        bridge.tick(&mut app, &egui::Context::default());
        assert!(!flag.load(Ordering::Acquire));
    }
}

#[cfg(test)]
#[path = "team_accounts_live_tests.rs"]
mod live_tests;
