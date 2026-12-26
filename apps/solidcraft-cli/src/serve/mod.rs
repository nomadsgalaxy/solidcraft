//! `solidcraft-cli serve`: the server edition (docs/server-edition.md). One process offers MCP
//! over the streamable-HTTP transport (`/mcp`), the data folder over a small HTTP API
//! (`/api/v1/files`) and, with `--web DIR`, the browser app from the same origin. Every request
//! but the app's files and `/api/v1/health` needs the token; every file call is confined to the
//! data folder. Plain HTTP on loopback by default: TLS is the reverse proxy's.

// Without Teams, the helpers only it calls (token and session revocation, query strings) sit unused.
#![cfg_attr(not(feature = "teams"), allow(dead_code))]

mod access;
#[cfg(test)]
mod api_spec_tests;
mod auth;
mod docs;
mod files;
mod host;
mod http;
mod mcp;
mod oauth;
#[cfg(feature = "teams")]
mod teams;
mod web;

use std::io::Write as _;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use solidcraft_engine::io::vfs::PathScope;

use auth::{Identity, Source, digest};
use http::{Head, HttpError, Response, Timed};

/// Where the server listens unless `--listen` says otherwise: this computer only.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
/// The token's environment variable.
pub const TOKEN_ENV: &str = "SOLIDCRAFT_SERVE_TOKEN";
/// The shortest token accepted.
pub const MIN_TOKEN: usize = 32;
const MAX_TOKEN: usize = 1024;
/// Connections served at once; more are told to come back.
const MAX_CONNECTIONS: usize = 64;
/// How long a client has for each read and write, and for a whole request head.
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// What a refused token costs the caller.
const REFUSAL_WAIT: Duration = Duration::from_millis(250);
const DEFAULT_MAX_UPLOAD: u64 = 256 << 20;
/// The largest JSON body of a token call.
const MAX_SMALL_BODY: u64 = 4096;

pub const USAGE: &str = "  solidcraft-cli serve --dir FOLDER|DESIGN.sc [--listen 127.0.0.1:8787] [--web DIR] [--token-file FILE | --no-token] [--max-sessions 4] [--session-idle 30]\n                      [--max-upload 256MB] [--allow-origin ORIGIN]... [--allow-plugins] [--param-check off|warn|strict] [--compact] [--all-tools]\n      (the server edition, docs/server-edition.md: MCP over HTTP at /mcp, the folder at /api/v1/ and, with --web,\n       the browser app; --dir is any folder (a git checkout too; saves go in place) or a design to open in it; the\n       token comes from SOLIDCRAFT_SERVE_TOKEN or --token-file, at least 32 characters, sent as `Authorization: Bearer\n       TOKEN`; --no-token only on 127.0.0.1; plain HTTP, so use a TLS reverse proxy or `tailscale serve` off this computer)\n  solidcraft-cli serve --pdm on --auth oidc --dir FOLDER --state DIR --public-origin URL --oidc-issuer URL --oidc-client-id ID\n                      [--oidc-client-secret-file FILE] [--oidc-scope SCOPE]... [--oidc-groups-claim groups] [--trusted-proxy IP]... ...\n      (the PDM with the built-in sign-in: serve signs people in itself through an OpenID Connect provider, which sends\n       them back to URL/auth/callback; people are kept in Teams, linked to who they are at the provider)\n  solidcraft-cli serve --pdm on --auth proxy --dir FOLDER --access FILE --state DIR --proxy-secret-file FILE [--user-header X-Forwarded-Email]\n                      [--groups-header X-Forwarded-Groups] [--trusted-proxy IP]... [--user-sessions 2] [--public-origin URL] ...\n      (the PDM, off unless --pdm on or SOLIDCRAFT_PDM=on: several people sign in at a reverse proxy (oauth2-proxy), which names them in --user-header and proves itself\n       with the secret; --access grants folders, each person writes users/<them>/; agents use personal access tokens a\n       signed-in person makes; SOLIDCRAFT_SERVE_TOKEN, if set, is an admin token)\n";

const OPTIONS: &[&str] = &[
    "--dir",
    "--data",
    "--listen",
    "--web",
    "--token-file",
    "--max-sessions",
    "--session-idle",
    "--max-upload",
    "--allow-origin",
    "--param-check",
    "--auth",
    "--access",
    "--state",
    "--proxy-secret-file",
    "--user-header",
    "--groups-header",
    "--trusted-proxy",
    "--user-sessions",
    "--pdm",
    "--public-origin",
    "--oidc-issuer",
    "--oidc-client-id",
    "--oidc-client-secret-file",
    "--oidc-scope",
    "--oidc-groups-claim",
];
/// The PDM switch's environment variable: `on` or `off`, like `--pdm`.
pub const PDM_ENV: &str = "SOLIDCRAFT_PDM";
const SWITCHES: &[&str] = &["--all-tools", "--allow-plugins", "--compact", "--no-token", "--teams", "--no-teams"];
/// The largest JSON body of a Teams call.
#[cfg(feature = "teams")]
const MAX_TEAMS_BODY: u64 = 1 << 20;

/// Several people (`--auth oidc` or `--auth proxy`).
struct People {
    /// `--auth proxy`: how the proxy in front is believed.
    proxy: Option<auth::Proxy>,
    /// `--auth oidc`: the provider serve signs people in with.
    #[cfg(feature = "teams")]
    oidc: Option<auth::oidc::Oidc>,
    /// `--trusted-proxy`: the reverse proxies whose `X-Forwarded-For` is believed.
    trusted: Vec<std::net::IpAddr>,
    access: access::Access,
    tokens: auth::Tokens,
    /// `--state DIR/audit.log`: one JSON line per change anyone makes.
    audit: std::path::PathBuf,
    /// `--access FILE`, if given.
    #[cfg_attr(not(feature = "teams"), allow(dead_code))]
    access_file: Option<String>,
    /// Desktop sign-in's pending approvals and codes.
    oauth: oauth::OAuth,
}

/// The audit log's name in `--state`.
const AUDIT_FILE: &str = "audit.log";

struct Config {
    /// `None`: `--no-token`, on loopback only (or, with `--auth proxy`, no admin token).
    token_digest: Option<[u8; 32]>,
    /// `Some`: `--auth proxy`.
    people: Option<People>,
    store: files::Store,
    site: Option<web::Site>,
    sessions: mcp::Sessions,
    session_config: mcp::SessionConfig,
    allow_origins: Vec<String>,
    /// `--public-origin`: where people and apps reach this server, the base of every sign-in URL.
    public_origin: Option<String>,
    max_upload: u64,
    /// [`IO_TIMEOUT`], shorter in a test.
    read_wait: Duration,
    /// The design `--dir` named, relative to the folder: the browser app opens it at start.
    open: Option<String>,
    /// SolidCraft Teams (`--auth proxy`, unless `--no-teams`).
    #[cfg(feature = "teams")]
    teams: Option<teams::Teams>,
    /// Presence and reservations when Teams is off.
    host: host::Host,
    /// `capabilities.server.id`: the same while the folder and the server's token stay the same, so
    /// a client can tell it's still talking to this server before it sends a token over plain http.
    server_id: String,
}

impl Config {
    fn teams_on(&self) -> bool {
        #[cfg(feature = "teams")]
        return self.teams.is_some();
        #[cfg(not(feature = "teams"))]
        false
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("admin") {
        return admin(args.get(1..).unwrap_or(&[]));
    }
    let mut i = 0;
    while let Some(a) = args.get(i) {
        if OPTIONS.contains(&a.as_str()) {
            if args.get(i + 1).is_none_or(|v| v.starts_with("--")) {
                return Err(format!("serve: {a} needs a value"));
            }
            i += 2;
        } else if SWITCHES.contains(&a.as_str()) {
            i += 1;
        } else if a == "--token" {
            return Err(format!("serve: give the token in {TOKEN_ENV} or --token-file, not on the command line (every user can read it there)"));
        } else {
            return Err(format!("serve: unknown option `{a}`\nusage:\n{USAGE}"));
        }
    }
    let one = |name: &str| -> Result<Option<&str>, String> {
        let all = crate::flags(args, name);
        if all.len() > 1 {
            return Err(format!("serve: give {name} once"));
        }
        Ok(all.first().copied())
    };
    let dir = match (one("--dir")?, one("--data")?) {
        (Some(_), Some(_)) => return Err("serve: give --dir once (--data is another name for it)".into()),
        (Some(d), None) | (None, Some(d)) => d,
        (None, None) => return Err("serve: --dir is required: the folder the designs are kept in, or a design to open".into()),
    };
    let listen: SocketAddr = one("--listen")?
        .unwrap_or(DEFAULT_LISTEN)
        .parse()
        .map_err(|_| "serve: --listen wants ADDRESS:PORT, such as 127.0.0.1:8787 or 100.101.102.103:8787".to_string())?;
    // The PDM (docs/server-edition.md, "The PDM switch"): people signing in, Teams, versions,
    // reservations, presence and outside apps. Off unless `--pdm on` or SOLIDCRAFT_PDM=on.
    let env_pdm = std::env::var(PDM_ENV).ok().filter(|v| !v.trim().is_empty());
    let pdm = match one("--pdm")?.map(str::to_string).or(env_pdm).as_deref().map(str::trim) {
        None | Some("off") => false,
        Some("on") => true,
        Some(other) => return Err(format!("serve: --pdm {other}: `on` or `off` (or {PDM_ENV})")),
    };
    // Without --auth, the PDM signs people in through the provider --oidc-issuer names, else
    // behind the proxy, as before there was a choice.
    let oidc_flags = ["--oidc-issuer", "--oidc-client-id", "--oidc-client-secret-file", "--oidc-scope", "--oidc-groups-claim"];
    let given_oidc = oidc_flags.iter().find(|f| args.iter().any(|a| a == *f));
    let (proxy_mode, oidc_mode) = match (one("--auth")?, pdm) {
        (Some("token"), true) => return Err("serve: --pdm on is several people signing in: leave out --auth token".into()),
        (Some(a @ ("proxy" | "oidc")), false) => {
            return Err(format!("serve: the PDM is off: --auth {a} is part of it, so add --pdm on (or SOLIDCRAFT_PDM=on)"));
        }
        (Some("oidc"), true) => (true, true),
        (None, true) => (true, given_oidc.is_some()),
        (None | Some("token" | "proxy"), on) => (on, false),
        (Some(other), _) => {
            return Err(format!(
                "serve: --auth {other}: `token` (one token, the default), `oidc` (several people, signed in by serve) or `proxy` (several people, signed in by a proxy in front)"
            ));
        }
    };
    if let Some(f) = given_oidc
        && !oidc_mode
    {
        return Err(format!("serve: {f} is for --auth oidc (with --pdm on)"));
    }
    if pdm && !cfg!(feature = "teams") {
        return Err("serve: this build has no PDM (the `teams` cargo feature)".into());
    }
    if args.iter().any(|a| a == "--teams") && !proxy_mode {
        return Err("serve: --teams is part of the PDM: add --pdm on".into());
    }
    if args.iter().any(|a| a == "--teams") && args.iter().any(|a| a == "--no-teams") {
        return Err("serve: give --teams or --no-teams, not both".into());
    }
    let teams_on = cfg!(feature = "teams") && proxy_mode && !args.iter().any(|a| a == "--no-teams");
    if args.iter().any(|a| a == "--teams") && !cfg!(feature = "teams") {
        return Err("serve: this build has no Teams (the `teams` cargo feature)".into());
    }
    let people_flags = ["--access", "--state", "--proxy-secret-file", "--user-header", "--groups-header", "--trusted-proxy"];
    if !proxy_mode && let Some(f) = people_flags.iter().find(|f| args.iter().any(|a| a == *f)) {
        return Err(format!("serve: {f} is for several people, part of the PDM: add --pdm on"));
    }
    if oidc_mode {
        if let Some(f) = ["--proxy-secret-file", "--user-header", "--groups-header"].iter().find(|f| args.iter().any(|a| a == *f)) {
            return Err(format!("serve: {f} is for --auth proxy; with --auth oidc serve signs people in itself"));
        }
        if !teams_on {
            return Err("serve: --auth oidc keeps people in Teams: leave out --no-teams".into());
        }
    }
    let token = if proxy_mode {
        if args.iter().any(|a| a == "--no-token") {
            return Err("serve: --no-token with several people: they sign in, so there is no token to leave out".into());
        }
        // Optional here: an admin token for the operator's own agents.
        if one("--token-file")?.is_some() || std::env::var(TOKEN_ENV).is_ok_and(|t| !t.is_empty()) {
            Some(read_token(one("--token-file")?)?)
        } else {
            None
        }
    } else if args.iter().any(|a| a == "--no-token") {
        if !listen.ip().is_loopback() {
            return Err("serve: --no-token is only for --listen on 127.0.0.1 (this computer); anywhere else needs a token".into());
        }
        if one("--token-file")?.is_some() || std::env::var(TOKEN_ENV).is_ok_and(|t| !t.is_empty()) {
            return Err(format!("serve: --no-token with a token ({TOKEN_ENV} or --token-file): give one or the other"));
        }
        None
    } else {
        Some(read_token(one("--token-file")?)?)
    };
    // A design: its folder is served, and the design opens at start.
    let given = std::path::Path::new(dir);
    let (folder, open) = if given.is_file() {
        let name = given.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !solidcraft_engine::io::is_design_path(&name) {
            return Err(format!("serve: --dir {dir}: a folder, or a design (.{}) to open", solidcraft_engine::io::DESIGN_EXT));
        }
        let parent = given.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        (parent.to_path_buf(), Some(name))
    } else {
        (given.to_path_buf(), None)
    };
    let store = files::Store::new(&folder).map_err(|e| format!("serve: {e}"))?;
    let site = one("--web")?.map(|w| web::Site::new(std::path::Path::new(w))).transpose().map_err(|e| format!("serve: {e}"))?;
    // The app's files need no token, so no design may be among them, nor a client's upload.
    if let Some(site) = &site
        && (site.root().starts_with(store.root()) || store.root().starts_with(site.root()))
    {
        return Err(format!(
            "serve: --web {} and --dir {}: one is inside the other, so files would be served without the token; use two separate folders",
            site.root().display(),
            store.root().display()
        ));
    }
    let number = |name: &str, default: u64, max: u64| -> Result<u64, String> {
        match one(name)? {
            None => Ok(default),
            Some(v) => v.parse::<u64>().ok().filter(|n| (1..=max).contains(n)).ok_or_else(|| format!("serve: {name} wants a number from 1 to {max}")),
        }
    };
    let max_sessions = number("--max-sessions", 4, 256)? as usize;
    let per_user = if proxy_mode { number("--user-sessions", 2, 256)? as usize } else { max_sessions };
    let public_origin = one("--public-origin")?.map(public_origin_of).transpose()?;
    let people = if proxy_mode {
        let mode = if oidc_mode { "oidc" } else { "proxy" };
        let need = |name: &str| one(name)?.ok_or_else(|| format!("serve: --auth {mode} needs {name}"));
        let proxy_secret = if oidc_mode { None } else { Some(read_secret("--proxy-secret-file", need("--proxy-secret-file")?, MIN_TOKEN)?) };
        let trusted: Vec<std::net::IpAddr> = match crate::flags(args, "--trusted-proxy") {
            t if t.is_empty() => vec![std::net::Ipv4Addr::LOCALHOST.into(), std::net::Ipv6Addr::LOCALHOST.into()],
            t => t.iter().map(|ip| ip.parse().map_err(|_| format!("serve: --trusted-proxy {ip}: an IP address"))).collect::<Result<_, String>>()?,
        };
        let header = |name: &str, default: &str| -> Result<String, String> {
            let h = one(name)?.unwrap_or(default).to_ascii_lowercase();
            if h.is_empty() || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || h == "authorization" || h == auth::SECRET_HEADER {
                return Err(format!("serve: {name} {h}: a header name"));
            }
            Ok(h)
        };
        let state = std::path::PathBuf::from(need("--state")?);
        let access_file = if teams_on { one("--access")? } else { Some(need("--access")?) };
        let access = match access_file {
            Some(f) => access::Access::load(f).map_err(|e| format!("serve: {e}"))?,
            None => access::Access::default(),
        };
        if !teams_on {
            for a in access.group_admins() {
                solidcraft_engine::note!("solidcraft serve: the access file's admin `{a}` gives no one admin any more; list each admin by name");
            }
        }
        let tokens = auth::Tokens::open(&state).map_err(|e| format!("serve: {e}"))?;
        tokens.resolve_users(|user| access.resolve(user));
        let proxy = match proxy_secret {
            None => None,
            Some(secret) => Some(auth::Proxy {
                secret: digest(&secret),
                user_header: header("--user-header", auth::DEFAULT_USER_HEADER)?,
                groups_header: header("--groups-header", auth::DEFAULT_GROUPS_HEADER)?,
                trusted: trusted.clone(),
            }),
        };
        #[cfg(feature = "teams")]
        let oidc = if oidc_mode {
            let origin =
                public_origin.clone().ok_or("serve: --auth oidc needs --public-origin: the provider sends people back to <it>/auth/callback")?;
            let scopes: Vec<String> = match crate::flags(args, "--oidc-scope") {
                s if s.is_empty() => auth::oidc::DEFAULT_SCOPES.iter().map(|s| s.to_string()).collect(),
                s => s.iter().map(|s| s.to_string()).collect(),
            };
            let settings = auth::oidc::Settings {
                issuer: need("--oidc-issuer")?.to_string(),
                client_id: need("--oidc-client-id")?.to_string(),
                client_secret: one("--oidc-client-secret-file")?.map(|f| read_secret("--oidc-client-secret-file", f, 1)).transpose()?,
                origin,
                groups_claim: one("--oidc-groups-claim")?.unwrap_or(auth::oidc::DEFAULT_GROUPS_CLAIM).to_string(),
                scopes,
            };
            Some(auth::oidc::Oidc::new(settings, &state).map_err(|e| format!("serve: {e}"))?)
        } else {
            None
        };
        Some(People {
            proxy,
            #[cfg(feature = "teams")]
            oidc,
            trusted,
            access,
            tokens,
            audit: state.join(AUDIT_FILE),
            access_file: access_file.map(str::to_string),
            oauth: oauth::OAuth::default(),
        })
    } else {
        None
    };
    let idle = Duration::from_secs(number("--session-idle", 30, 7 * 24 * 60)? * 60);
    let max_upload = match one("--max-upload")? {
        None => DEFAULT_MAX_UPLOAD,
        Some(v) => solidcraft_engine::io::limits::parse_flag(v).map_err(|e| format!("serve: --max-upload: {e}"))?,
    };
    let allow_origins: Vec<String> = crate::flags(args, "--allow-origin").into_iter().map(|o| o.trim_end_matches('/').to_ascii_lowercase()).collect();
    let plugins = args.iter().any(|a| a == "--allow-plugins");
    if !plugins {
        // No plugins folder is read: none can load, from a design or a call.
        // A folder inside this run's private scratch folder that is never made.
        let none = solidcraft_mcp::scratch_dir().map(|d| d.join("no-plugins")).ok_or("serve: could not make a private temporary folder")?;
        solidcraft_engine::plugin::configure_process_plugins(Some(none), false)
            .map_err(|_| "serve: --plugins-dir and --keep-plugin-approvals need --allow-plugins".to_string())?;
    }
    let options = solidcraft_mcp::Options::from_args_and_env(args).map_err(|e| format!("serve: {e}"))?;
    let param_check = crate::parse_param_check("serve", args)?;
    crate::install_renderer();
    // The data folder and this session's scratch folder (screenshots without a path); no
    // recovery folder, no home folder, no `--allow-any-path`, and no hidden files (`.git`, `.env`).
    let scope = solidcraft_mcp::agent_scope_with(None, [store.root().to_path_buf()]).without_hidden();
    // Agents may name designs relative to the data folder.
    std::env::set_current_dir(store.root()).map_err(|e| format!("serve: {}: {e}", store.root().display()))?;
    let session_config =
        mcp::SessionConfig { scope, options, param_check, plugins, idle, max_sessions, per_user, open: open.as_ref().map(|n| store.root().join(n)) };
    if let Some(p) = &people
        && std::fs::canonicalize(p.tokens.dir()).is_ok_and(|state| state.starts_with(store.root()))
    {
        return Err("serve: --state must be outside --dir: the tokens would be in the data folder".into());
    }
    // Every kept version, the trash and the sign-ins are in there.
    if let (Some(p), Some(site)) = (&people, &site)
        && let Ok(state) = std::fs::canonicalize(p.tokens.dir())
        && (state.starts_with(site.root()) || site.root().starts_with(&state))
    {
        return Err(format!(
            "serve: --web {} and --state {}: one is inside the other, so the server's own files would be served; use two separate folders",
            site.root().display(),
            state.display()
        ));
    }
    #[cfg(feature = "teams")]
    let teams = match &people {
        Some(p) if teams_on => {
            let digest = match &p.access_file {
                Some(f) => {
                    let bytes = solidcraft_engine::io::vfs::read(f, 1 << 20).map_err(|e| format!("serve: --access {f}: {e}"))?;
                    Some(auth::digest(&String::from_utf8_lossy(&bytes)).iter().map(|b| format!("{b:02x}")).collect::<String>())
                }
                None => None,
            };
            let t = teams::Teams::open(p.tokens.dir(), digest.map(|d| (&p.access, d))).map_err(|e| format!("serve: {e}"))?;
            t.make_folders(store.root());
            Some(t)
        }
        _ => None,
    };
    let _ = teams_on;
    let server_id = server_id(token.as_deref(), store.root());
    let config = Arc::new(Config {
        #[cfg(feature = "teams")]
        teams,
        token_digest: token.as_deref().map(digest),
        people,
        open,
        sessions: mcp::Sessions::new(session_config.clone()),
        session_config,
        store,
        site,
        allow_origins,
        public_origin,
        max_upload,
        read_wait: IO_TIMEOUT,
        host: host::Host::default(),
        server_id,
    });
    let listener = TcpListener::bind(listen).map_err(|e| format!("serve: could not listen on {listen}: {e}"))?;
    let local = listener.local_addr().map_err(|e| format!("serve: {e}"))?;
    if !local.ip().is_loopback() {
        solidcraft_engine::note!(
            "solidcraft serve: listening beyond this computer; the server speaks plain HTTP, so reach it through a TLS reverse proxy"
        );
    }
    // Tests and scripts read this line for the port (`--listen 127.0.0.1:0`).
    solidcraft_engine::note!(
        "solidcraft serve: listening on http://{local} (folder {}{}{}{}{})",
        config.store.root().display(),
        config.open.as_deref().map(|n| format!(", opening {n}")).unwrap_or_default(),
        match (&config.people, config.token_digest) {
            (Some(p), _) if p.proxy.is_none() => ", several people (--auth oidc), Teams at /teams",
            (Some(_), _) if config.teams_on() => ", several people (--auth proxy), Teams at /teams",
            (Some(_), _) => ", several people (--auth proxy)",
            (None, None) => ", no token: this computer only",
            (None, Some(_)) => "",
        },
        if config.site.is_some() { ", browser app at /" } else { ", no browser app (--web DIR)" },
        if plugins { ", plugins on" } else { "" }
    );
    #[cfg(feature = "teams")]
    if let Some(code) = config.teams.as_ref().and_then(teams::Teams::first_admin_code) {
        solidcraft_engine::note!(
            "solidcraft serve: no one is an admin yet. The first admin signs in, opens /teams/first-admin and gives this one-time code: {code}\n  (or the operator runs `solidcraft-cli serve admin grant EMAIL` with this server's token)"
        );
    }
    let _ = std::io::stderr().flush();
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let full = open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS;
        let place = Place(Arc::clone(&open));
        if full {
            let mut stream = stream;
            let _ = Response::error(&HttpError::new(503, "too many connections; try again")).write_to(&mut stream, false);
            continue;
        }
        let config = Arc::clone(&config);
        // A thread that couldn't start drops its place with the rest of what it was given.
        let _ = std::thread::Builder::new().name("serve-connection".into()).spawn(move || {
            let _place = place;
            connection(&config, stream);
        });
    }
    Ok(())
}

/// The token from `--token-file` or the environment, checked.
fn read_token(file: Option<&str>) -> Result<String, String> {
    let env = std::env::var(TOKEN_ENV).ok().filter(|t| !t.is_empty());
    let token = match (file, env) {
        (Some(_), Some(_)) => return Err(format!("serve: give the token once, in {TOKEN_ENV} or --token-file, not both")),
        (Some(path), None) => {
            let bytes = solidcraft_engine::io::vfs::read(path, 64 << 10).map_err(|e| format!("serve: --token-file {path}: {e}"))?;
            String::from_utf8(bytes).map_err(|_| format!("serve: --token-file {path}: not text"))?.lines().next().unwrap_or("").trim().to_string()
        }
        (None, Some(t)) => t.trim().to_string(),
        (None, None) => {
            return Err(format!("serve: a token is required: set {TOKEN_ENV} or give --token-file FILE (make one with `openssl rand -hex 32`)"));
        }
    };
    if token.chars().count() < MIN_TOKEN {
        return Err(format!(
            "serve: the token is too short ({} characters); use at least {MIN_TOKEN}, such as `openssl rand -hex 32`",
            token.chars().count()
        ));
    }
    if token.len() > MAX_TOKEN || token.chars().any(|c| c.is_control() || c == ' ') {
        return Err(format!("serve: the token must be at most {MAX_TOKEN} bytes of visible characters"));
    }
    Ok(token)
}

/// A secret from file `path` (given as `flag`): its first line, at least `min` characters. The
/// proxy's secret is ours to choose; a provider's client secret is whatever the provider issued.
fn read_secret(flag: &str, path: &str, min: usize) -> Result<String, String> {
    let bytes = solidcraft_engine::io::vfs::read(path, 64 << 10).map_err(|e| format!("serve: {flag} {path}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("serve: {flag} {path}: not text"))?;
    let secret = text.lines().next().unwrap_or("").trim().to_string();
    if secret.chars().count() < min || secret.len() > MAX_TOKEN || secret.chars().any(|c| c.is_control() || c == ' ') {
        return Err(if min > 1 {
            format!("serve: {flag} {path}: at least {min} visible characters, such as `openssl rand -hex 32`")
        } else {
            format!("serve: {flag} {path}: one line of visible characters")
        });
    }
    Ok(secret)
}

/// Who `head` is from (`peer` the address it came from), or why it is refused. `mcp`: a call to
/// `/mcp`, which only a token opens (agents; a proxy may let it through without signing in).
/// Who a request is, and what its token was granted (everything its person may, but for an app's
/// device token).
fn identify(config: &Config, head: &Head, peer: std::net::IpAddr, mcp: bool) -> Result<(Identity, auth::Grant), HttpError> {
    let unauthorized = || HttpError::new(401, "send the server's token as `Authorization: Bearer TOKEN`");
    let bearer = auth::bearer(head).map_err(|()| unauthorized())?;
    let Some(people) = &config.people else {
        let Some(want) = &config.token_digest else {
            // `--no-token` listens on loopback only; a page that reached it through a rebound DNS
            // name still sends that name as Host, so only this computer's own names pass.
            return if head.header("host").is_some_and(loopback_host) {
                Ok((Identity::owner(), auth::Grant::default()))
            } else {
                Err(unauthorized())
            };
        };
        return match bearer {
            Some(token) if auth::same(&digest(token), want) => Ok((Identity::owner(), auth::Grant::default())),
            _ => Err(unauthorized()),
        };
    };
    // A request with any Authorization header is its token's: the proxy's identity headers are
    // never read for it (docs/teams-api.md, "Behind a sign-in proxy").
    if let Some(token) = bearer {
        if config.token_digest.as_ref().is_some_and(|want| auth::same(&digest(token), want)) {
            return Ok((Identity { id: "admin".into(), email: None, source: Source::Token, groups: Vec::new() }, auth::Grant::default()));
        }
        #[cfg_attr(not(feature = "teams"), allow(unused_mut))]
        let (mut who, grant) =
            people.tokens.find(token).ok_or_else(|| HttpError::new(401, "that token is not one of this server's (or it expired)"))?;
        // Only an app's device token is held to its grant.
        let grant = if who.source == Source::Device { grant } else { auth::Grant::default() };
        // With Teams a token's person is checked, and their roles resolved, on every request.
        #[cfg(feature = "teams")]
        if let Some(t) = &config.teams {
            who.groups = t.token_user(&who.id)?;
        }
        return Ok((who, grant));
    }
    if mcp {
        return Err(HttpError::new(
            401,
            "agents send a personal access token as `Authorization: Bearer TOKEN` (make one in the app's Files on this server)",
        ));
    }
    #[cfg(feature = "teams")]
    if let (Some(o), Some(t)) = (&people.oidc, &config.teams) {
        // A browser session: its person is who the provider sign-in is linked to, with the groups
        // last confirmed for them.
        let (id, email) = o.person(head).ok_or_else(|| HttpError::new(401, "sign in at /auth/login"))?;
        let groups = t.session_user(&id)?;
        return Ok((Identity { id, email, source: Source::Proxy, groups }, auth::Grant::default()));
    }
    let proxy = people.proxy.as_ref().ok_or_else(|| HttpError::new(401, "sign in through this server's address"))?;
    let mut who = proxy.person(head, peer)?.ok_or_else(|| HttpError::new(401, "sign in through this server's address"))?;
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        who.id = t.sign_in(config.store.root(), &who.id, &who.groups)?;
        return Ok((who, auth::Grant::default()));
    }
    who.id = people.access.resolve(&who.id);
    Ok((who, auth::Grant::default()))
}

/// What `who` may reach: the file API's scope and an MCP session's.
fn scopes(config: &Config, who: &Identity) -> (PathScope, PathScope, access::Reach) {
    match &config.people {
        Some(people) if !(who.source == Source::Token) => {
            #[cfg(feature = "teams")]
            let reach = match &config.teams {
                Some(t) => t.reach(&who.id, &who.groups),
                None => people.access.reach(&who.id, &who.groups),
            };
            #[cfg(not(feature = "teams"))]
            let reach = people.access.reach(&who.id, &who.groups);
            let (http, mcp) = reach.scopes(config.store.root());
            (http, mcp, reach)
        }
        // The server's own token: the whole folder.
        _ => (
            config.store.scope().clone(),
            config.session_config.scope.clone(),
            access::Reach { write: vec![String::new()], admin: true, ..access::Reach::default() },
        ),
    }
}

/// Whether a Host header names this computer (`localhost`, `127.0.0.1`, `[::1]`, any port).
fn loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.rsplit_once(':').map_or(host, |(h, p)| if p.bytes().all(|b| b.is_ascii_digit()) { h } else { host }),
    };
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether a request from a browser comes from this server's own origin or one allowed.
/// Requests without `Origin` (agents, curl) pass; the token still decides.
fn origin_allowed(config: &Config, head: &Head) -> bool {
    let Some(origin) = head.header("origin") else { return true };
    let origin = origin.trim_end_matches('/').to_ascii_lowercase();
    if config.allow_origins.contains(&origin) {
        return true;
    }
    let Some(host) = head.header("host").map(str::to_ascii_lowercase) else { return false };
    origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|o| o == host)
}

/// One of the [`MAX_CONNECTIONS`] places, given up when its connection is done, a panic included.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn connection(config: &Config, mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut request = Timed::new(&stream, config.read_wait);
    let head = match http::read_head(&mut request) {
        Ok(Some(head)) => head,
        Ok(None) => return,
        Err(e) => {
            let _ = Response::error(&e).write_to(&mut stream, false);
            return;
        }
    };
    let head_only = head.method == "HEAD";
    let Ok(peer) = stream.peer_addr().map(|a| a.ip()) else { return };
    // The body's time starts here, for every call: sign-in forms are read before anyone is known.
    request.body(&head, config.max_upload);
    let response = route(config, &head, peer, &mut request).unwrap_or_else(|e| Response::error(&e));
    let _ = response.write_to(&mut stream, head_only);
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn route(config: &Config, head: &Head, peer: std::net::IpAddr, stream: &mut Timed) -> Result<Response, HttpError> {
    let path = head.path.as_str();
    let method = head.method.as_str();
    if path == "/api/v1/health" {
        // Says nothing else with one token; with several people, the app needs to know not to ask.
        let health = match &config.people {
            Some(p) if p.proxy.is_none() => json!({"ok": true, "auth": "proxy", "sign_in": "oidc"}),
            Some(_) => json!({"ok": true, "auth": "proxy"}),
            None => json!({"ok": true}),
        };
        return match method {
            "GET" | "HEAD" => Ok(Response::json(200, &health)),
            _ => Err(HttpError::new(405, "GET only")),
        };
    }
    // What a plugin reads before it signs in (docs/writing-a-plugin.md).
    if let Some(r) = public_api(config, head) {
        return r;
    }
    // A share link's holder: anonymous, before any sign-in (docs/teams-api.md, "`/s/`").
    #[cfg(feature = "teams")]
    if let (Some(t), Some(rest)) = (&config.teams, path.strip_prefix("/s/"))
        && !rest.is_empty()
    {
        return Ok(share_link(config, t, head, peer, rest));
    }
    // Desktop sign-in (docs/teams-api.md, "Desktop sign-in").
    if let Some(people) = &config.people
        && (path == "/.well-known/oauth-authorization-server" || path.starts_with("/oauth/"))
    {
        return Ok(native_sign_in(config, people, head, peer, stream));
    }
    // The built-in sign-in's own pages (`--auth oidc`).
    #[cfg(feature = "teams")]
    if let Some(o) = oidc_of(config)
        && let Some(r) = oidc_pages(config, o, head)
    {
        return Ok(r);
    }
    let api = path == "/mcp" || path.starts_with("/mcp/") || path == "/api" || path.starts_with("/api/");
    if !api {
        // Pages need a sign-in, as they do behind a proxy; it comes back here after.
        #[cfg(feature = "teams")]
        if let Some(o) = oidc_of(config)
            && o.person(head).is_none()
        {
            return Ok(to_sign_in(head));
        }
        if config.teams_on() && (path == "/teams" || path.starts_with("/teams/")) {
            return match (method, &config.site) {
                ("GET" | "HEAD", Some(site)) => site.teams_index(),
                ("GET" | "HEAD", None) => Err(HttpError::new(404, "this server has no browser app (start it with --web DIR)")),
                _ => Err(HttpError::new(405, "GET only")),
            };
        }
        return match (method, &config.site) {
            ("GET" | "HEAD", Some(site)) => site.get(path),
            ("GET" | "HEAD", None) => Err(HttpError::new(404, "this server has no browser app (start it with --web DIR)")),
            _ => Err(HttpError::new(405, "GET only")),
        };
    }
    if !origin_allowed(config, head) {
        return Err(HttpError::new(403, "requests from that origin are not allowed (the server's --allow-origin adds one)").with_code("origin"));
    }
    #[cfg(feature = "teams")]
    if path == "/api/v1/first-admin" {
        return first_admin(config, head, peer, stream);
    }
    let mcp_call = path == "/mcp" || path.starts_with("/mcp/");
    let (who, grant) = match identify(config, head, peer, mcp_call) {
        Ok(found) => found,
        Err(e) => {
            std::thread::sleep(REFUSAL_WAIT);
            return Err(e);
        }
    };
    // With Teams, a browser's state-changing call must say where it came from: the proxy's cookie
    // is sent by the browser on its own, so a page elsewhere could otherwise post here.
    if config.teams_on() && who.source == Source::Proxy && method != "GET" && method != "HEAD" {
        let same_site = head.header("sec-fetch-site") == Some("same-origin");
        if !(same_site || (head.header("origin").is_some() && origin_allowed(config, head))) {
            return Err(HttpError::new(403, "a change from a browser must come from this server's own pages (Origin)").with_code("origin"));
        }
    }
    // A page that read `/me` as one person must not write as another after its sign-in changed
    // (docs/teams-api.md, "The account a call is for"). Checked before anything runs.
    if path.starts_with("/api/v1/")
        && let Some(want) = head.header("x-solidcraft-subject")
        && want.trim() != who.id
    {
        return Err(HttpError::new(409, "you're signed in as someone else now; reload to continue as them").with_code("account_changed"));
    }
    // An app's token does only what its scopes and its app's standing allow; the permissions
    // resolver still decides everything it does (docs/writing-a-plugin.md, "Scopes").
    if let Some(app) = &grant.client
        && !app_standing(config, app).0
    {
        return Err(HttpError::new(403, "this server's admins have blocked the app this token was made for")
            .with_code("app_blocked")
            .with_details(json!({"app": app})));
    }
    // MCP runs operations the scopes don't describe one by one yet, so an outside app's token
    // can't use it at all.
    if mcp_call && grant.client.as_deref().is_some_and(|c| c != oauth::CLIENT_ID) {
        return Err(HttpError::new(403, "an outside app's token can't use MCP; use the HTTP API").with_code("app_not_on_mcp"));
    }
    let needed = needed_scope(method, path);
    if !grant.allows(needed) {
        return Err(HttpError::new(403, format!("this token can't do that: it needs the `{needed}` scope; sign in again asking for it"))
            .with_code("insufficient_scope")
            .with_details(json!({"needed": needed, "granted": grant.scopes})));
    }
    let (scope, mcp_scope, reach) = scopes(config, &who);
    let session = head.header("mcp-session-id");
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        let bearer = auth::bearer(head).ok().flatten();
        let caller = teams::Caller {
            id: who.id.clone(),
            groups: who.groups.clone(),
            via: match who.source {
                Source::Proxy => "web",
                Source::Pat | Source::Device if mcp_call => "mcp",
                Source::Pat => "api",
                Source::Device => "app",
                Source::Token => "token",
            },
            token: who.source == Source::Token,
            admin_tools: match who.source {
                Source::Pat => bearer.is_some_and(|b| config.people.as_ref().is_some_and(|p| p.tokens.has_admin_tools(b))),
                // A device never changes access: not the desktop app's, and not an outside app's.
                Source::Device => false,
                Source::Proxy | Source::Token => true,
            },
            reach: reach.clone(),
            scope: scope.clone(),
        };
        if let Some(answer) = teams_answer(config, t, head, stream, &caller, &mcp_scope, session) {
            if let Some(people) = &config.people
                && method != "GET"
                && method != "HEAD"
                && path.starts_with("/api/")
            {
                let _ = audit(&people.audit, &who, method, path, answer.as_ref().map_or_else(|e| e.status, |r| r.status));
            }
            return answer;
        }
    }
    let answer = answer(config, head, stream, &who, &scope, &mcp_scope, &reach, session);
    if let Some(people) = &config.people
        && method != "GET"
        && method != "HEAD"
        && path.starts_with("/api/")
    {
        let _ = audit(&people.audit, &who, method, path, answer.as_ref().map_or_else(|e| e.status, |r| r.status));
    }
    answer
}

/// Appends who changed what to the audit log. It's written after a call answered, so a log that
/// can't be written doesn't stop that call; a new device is refused when it fails.
fn audit(file: &std::path::Path, who: &Identity, method: &str, path: &str, status: u16) -> std::io::Result<()> {
    use std::io::Write;
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line =
        json!({"time": time, "user": who.id, "email": who.email, "source": who.source.name(), "method": method, "path": path, "status": status});
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    writeln!(f, "{line}")
}

#[allow(clippy::too_many_arguments)]
fn answer(
    config: &Config,
    head: &Head,
    stream: &mut Timed,
    who: &Identity,
    scope: &PathScope,
    mcp_scope: &PathScope,
    reach: &access::Reach,
    session: Option<&str>,
) -> Result<Response, HttpError> {
    let (method, path) = (head.method.as_str(), head.path.as_str());
    match (method, path) {
        ("POST", "/mcp") => {
            let body = head.read_body(stream, solidcraft_engine::MAX_LINE as u64)?;
            config.sessions.post(&who.id, mcp_scope, session, &body)
        }
        ("DELETE", "/mcp") => config.sessions.delete(&who.id, session),
        (_, "/mcp") => Err(HttpError::new(405, "POST a JSON-RPC message, or DELETE to end the session; this server opens no event stream")),
        ("GET", "/api/v1/info") => Ok(Response::json(
            200,
            &json!({
                "version": env!("CARGO_PKG_VERSION"),
                "commit": solidcraft_engine::io::source_commit(),
                "mcp": mcp::info(&config.session_config),
                "max_upload": config.max_upload,
                "open": config.open,
                "extensions": files::EXTENSIONS,
                "auth": if config.people.is_some() { "proxy" } else { "token" },
                "teams": config.teams_on(),
                "mode": mode(config),
                "api": API_VERSION,
                "capabilities": capabilities(config),
                "user": {"id": who.id, "email": who.email, "name": display_name(config, &who.id), "source": who.source.name(), "admin": reach.admin, "home": reach.home, "write": reach.write, "read": reach.read, "view": reach.view},
            }),
        )),
        ("GET" | "HEAD", "/api/v1/files") => paged(Ok(config.store.list(scope)), &["files"], &head.query),
        (_, p) if p == "/api/v1/tokens" || p.starts_with("/api/v1/tokens/") => tokens(config, who, head, stream),
        (_, p) if p == "/api/v1/folder" || p.starts_with("/api/v1/folder/") => {
            let rel = p.strip_prefix("/api/v1/folder").unwrap_or("").trim_start_matches('/');
            match method {
                "GET" | "HEAD" => paged(config.store.folder(scope, rel), &["folders", "files"], &head.query),
                "PUT" => config.store.make_folder(scope, rel),
                _ => Err(HttpError::new(405, "GET to list, PUT to make a folder")),
            }
        }
        (_, p) if p.starts_with("/api/v1/files/") => {
            let rel = p.strip_prefix("/api/v1/files/").unwrap_or("");
            let name = |id: &str| display_name(config, id);
            match method {
                "GET" | "HEAD" => config.store.get(scope, rel),
                "PUT" | "DELETE" => {
                    // Nobody saves over or deletes a file someone else has reserved.
                    config.host.check(rel, &who.id, &name)?;
                    if method == "PUT" {
                        config.store.put(scope, rel, head, stream, config.max_upload, None)
                    } else {
                        config.store.delete(scope, rel, head, None)
                    }
                }
                _ => Err(HttpError::new(405, "GET, PUT or DELETE")),
            }
        }
        ("POST", "/api/v1/presence") => {
            let body = head.read_body(stream, MAX_SMALL_BODY)?;
            let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| HttpError::new(400, format!("the body is not JSON: {e}")))?;
            let rel = v.get("path").and_then(serde_json::Value::as_str).unwrap_or("").trim_matches('/');
            let open = v.get("open").and_then(serde_json::Value::as_bool).ok_or_else(|| HttpError::new(400, "`open` is true or false"))?;
            host_file(config, scope, rel)?;
            Ok(Response::json(200, &config.host.mark(rel, &who.id, open, auth::now(), &|id: &str| display_name(config, id))?))
        }
        (m @ ("POST" | "DELETE"), p) if p.starts_with("/api/v1/reservations/") => {
            let rel = p.strip_prefix("/api/v1/reservations/").unwrap_or("").trim_matches('/');
            let meta = host_file(config, scope, rel)?;
            let name = |id: &str| display_name(config, id);
            if let Some(want) = head.header("if-match") {
                files::if_match(want, Some(&meta))?;
            }
            if m == "POST" {
                // Reserving is for whoever may save the file.
                config.store.resolve(scope, rel, false, true)?;
                config.host.reserve(rel, &who.id, auth::now(), &name)?;
            } else {
                let mine = head.query.iter().any(|(k, v)| k == "mine" && v == "true");
                config.host.release(rel, &who.id, reach.admin, mine)?;
            }
            Ok(Response::json(200, &json!({"path": rel, "reserved_by": config.host.holder(rel, &who.id, &name)})))
        }
        _ => Err(HttpError::new(404, "no such API call (see docs/server-edition.md)")),
    }
}

/// `capabilities.server.id`: from the server's token and its folder, so it can't be worked back to
/// either and changes when the token does.
fn server_id(token: Option<&str>, folder: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"solidcraft-server-id\0");
    h.update(token.map(digest).unwrap_or_default());
    h.update(folder.to_string_lossy().as_bytes());
    h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// The file a presence or reservation call names, if the caller sees it (404 otherwise).
fn host_file(config: &Config, scope: &PathScope, rel: &str) -> Result<std::fs::Metadata, HttpError> {
    let gone = || HttpError::new(404, format!("{rel}: no such file"));
    let p = config.store.resolve(scope, rel, false, false).map_err(|e| if e.status == 400 { e } else { gone() })?;
    std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file).ok_or_else(gone)
}

/// `/api/v1/tokens`: a signed-in person's personal access tokens for their agents. `GET` lists
/// them, `POST {"name"}` makes one (its secret shown this once), `DELETE /api/v1/tokens/{id}`
/// revokes one. Only someone signed in at the proxy manages them: a token can't make another.
fn tokens(config: &Config, who: &Identity, head: &Head, stream: &mut Timed) -> Result<Response, HttpError> {
    let Some(people) = &config.people else {
        return Err(HttpError::new(404, "personal access tokens are for several people (serve --auth proxy)"));
    };
    if who.source != Source::Proxy {
        return Err(HttpError::new(403, "sign in through the app to manage tokens; a token can't make or revoke one"));
    }
    let rest = head.path.strip_prefix("/api/v1/tokens").unwrap_or("").trim_start_matches('/');
    match (head.method.as_str(), rest) {
        ("GET", "") => paged(Ok(Response::json(200, &people.tokens.list(&who.id))), &["tokens"], &head.query),
        ("POST", "") => {
            let body = head.read_body(stream, MAX_SMALL_BODY)?;
            let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| HttpError::new(400, format!("the body is not JSON: {e}")))?;
            let name = v.get("name").and_then(serde_json::Value::as_str).unwrap_or("");
            let admin_tools = v.get("admin_tools").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let made = people.tokens.create(who, name, admin_tools)?;
            #[cfg(feature = "teams")]
            if let Some(t) = &config.teams {
                let mut l = serde_json::Map::new();
                l.insert("action".into(), json!("token.create"));
                l.insert("target".into(), json!(who.id));
                l.insert("actor".into(), json!(who.id));
                l.insert("via".into(), json!("web"));
                l.insert("after".into(), json!({"token": made["id"], "admin_tools": admin_tools}));
                t.audit.append(l, teams::now()).map_err(|e| HttpError::new(500, e))?;
            }
            Ok(Response::json(201, &made))
        }
        ("DELETE", id) if !id.is_empty() => {
            people.tokens.revoke(&who.id, id)?;
            Ok(Response::empty(204))
        }
        _ => Err(HttpError::new(405, "GET to list, POST {\"name\"} to make one, DELETE /api/v1/tokens/{id} to revoke one")),
    }
}

/// The scope a call needs from an app's token. Reading is `read`,
/// and so is the presence heartbeat; reserving and releasing is `reserve`; any other change is
/// `write`. `admin` reaches the admin tools through `Caller::admin_tools`.
fn needed_scope(method: &str, path: &str) -> &'static str {
    let rest = path.strip_prefix("/api/v1/");
    match method {
        _ if rest.is_some_and(|r| r == "reservations" || r.starts_with("reservations/")) => "reserve",
        "POST" if rest == Some("presence") => "read",
        "GET" | "HEAD" => "read",
        _ => "write",
    }
}

/// Whether the app `client` may sign in and use its tokens, and the name an admin gave it.
fn app_standing(config: &Config, client: &str) -> (bool, Option<String>) {
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        return t.app(client);
    }
    // Without Teams there's no list to be on: the desktop app only.
    let _ = config;
    (client == oauth::CLIENT_ID, None)
}

/// The calls a plugin makes before it signs in: what the server supports, the API's description
/// and the plugin guide. `None`: not one of them.
fn public_api(config: &Config, head: &Head) -> Option<Result<Response, HttpError>> {
    let path = head.path.as_str();
    if !matches!(path, "/api/v1/capabilities" | "/api/v1/openapi.json" | "/api/docs" | "/api/docs/") {
        return None;
    }
    if head.method != "GET" && head.method != "HEAD" {
        return Some(Err(HttpError::new(405, "GET only")));
    }
    Some(Ok(match path {
        "/api/v1/capabilities" => Response::json(200, &public_capabilities(config, head)),
        "/api/v1/openapi.json" => Response::new(200, "application/json", OPENAPI.as_bytes().to_vec()).with("Cache-Control", "no-cache"),
        _ => docs::page(),
    }))
}

/// The API's description, checked into the repo and tested against the routes (`api_spec_tests`).
pub const OPENAPI: &str = include_str!("../../../../docs/api/openapi.json");

/// `GET /api/v1/capabilities`, before sign-in: the API's version, how to sign in and what this
/// server supports (docs/writing-a-plugin.md, "What a server supports").
fn public_capabilities(config: &Config, head: &Head) -> serde_json::Value {
    let auth = match (&config.people, issuer(config, head)) {
        (Some(_), Some(i)) => {
            #[cfg(feature = "teams")]
            let apps = config.teams.as_ref().map_or("listed", |t| t.app_policy());
            #[cfg(not(feature = "teams"))]
            let apps = "listed";
            json!({
                "methods": ["oauth_pkce", "device_code", "personal_token"],
                "issuer": i,
                "authorization_endpoint": format!("{i}/oauth/authorize"),
                "token_endpoint": format!("{i}/oauth/token"),
                "device_authorization_endpoint": format!("{i}/oauth/device_authorization"),
                "revocation_endpoint": format!("{i}/oauth/revoke"),
                "scopes": oauth::SCOPES,
                "apps": apps,
            })
        }
        (Some(_), None) => json!({"methods": ["oauth_pkce", "device_code", "personal_token"], "scopes": oauth::SCOPES}),
        (None, _) => json!({"methods": ["server_token"]}),
    };
    let mut features = capabilities(config);
    if let Some(f) = features.as_object_mut() {
        f.insert("pagination".into(), json!({"max_limit": MAX_PAGE}));
        f.insert("etags".into(), json!(true));
        f.insert("note_on_save".into(), json!(config.teams_on()));
        f.insert("presence".into(), json!(true));
        f.insert("where_used".into(), json!(config.teams_on()));
    }
    json!({
        "api": API_VERSION,
        "mode": mode(config),
        "versions": ["v1"],
        "server": {"id": config.server_id, "version": env!("CARGO_PKG_VERSION"), "commit": solidcraft_engine::io::source_commit()},
        "auth": auth,
        "features": features,
        "deprecations": [],
    })
}

/// The most rows one page of a list holds (`?limit=`).
const MAX_PAGE: usize = 200;

/// One page of the rows under `keys` (in that order, as one list) when the call asked for one
/// with `?limit=N[&cursor=C]`; the answer gains `next_cursor` (`null` on the last page). Without
/// `limit` the answer is whole, as before pages.
fn page_of(mut v: serde_json::Value, keys: &[&str], query: &[(String, String)]) -> Result<serde_json::Value, HttpError> {
    let Some((_, limit)) = query.iter().find(|(k, _)| k == "limit") else { return Ok(v) };
    let limit = limit
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=MAX_PAGE).contains(n))
        .ok_or_else(|| HttpError::new(400, format!("`limit` is 1 to {MAX_PAGE}")))?;
    // shortcut: an offset cursor, so a row added or removed between two pages shifts the next one; keyset cursors if plugins page busy folders.
    let start = match query.iter().find(|(k, _)| k == "cursor").map(|(_, c)| c.as_str()).filter(|c| !c.is_empty()) {
        None => 0,
        Some(c) => c
            .strip_prefix('o')
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| HttpError::new(400, "that `cursor` isn't one of this list's; start again without one").with_code("stale_cursor"))?,
    };
    let end = start.saturating_add(limit);
    let mut seen = 0usize;
    for key in keys {
        if let Some(rows) = v.get_mut(*key).and_then(serde_json::Value::as_array_mut) {
            let all = std::mem::take(rows);
            for row in all {
                if (start..end).contains(&seen) {
                    rows.push(row);
                }
                seen += 1;
            }
        }
    }
    v["next_cursor"] = if seen > end { json!(format!("o{end}")) } else { serde_json::Value::Null };
    Ok(v)
}

/// A JSON answer turned into one page of it (see [`page_of`]); other answers as they are.
fn paged(r: Result<Response, HttpError>, keys: &[&str], query: &[(String, String)]) -> Result<Response, HttpError> {
    let r = r?;
    let http::Body::Bytes(bytes) = &r.body else { return Ok(r) };
    if r.status != 200 || !query.iter().any(|(k, _)| k == "limit") {
        return Ok(r);
    }
    let v = serde_json::from_slice::<serde_json::Value>(bytes).map_err(|e| HttpError::new(500, e.to_string()))?;
    let mut out = Response::json(200, &page_of(v, keys, query)?);
    for (name, value) in r.headers.into_iter().filter(|(n, _)| *n != "Content-Type" && *n != "Cache-Control") {
        out = out.with(name, value);
    }
    Ok(out)
}

/// Which server this is (docs/server-edition.md, "The PDM switch"): `pdm` (people, Teams and all
/// that comes with them), `people` (several people with the access file only, `--no-teams`) or
/// `simple` (one token, the folder).
fn mode(config: &Config) -> &'static str {
    match (&config.people, config.teams_on()) {
        (Some(_), true) => "pdm",
        (Some(_), false) => "people",
        (None, _) => "simple",
    }
}

/// `info.api` and `capabilities.api`: 4 from plugins on (docs/writing-a-plugin.md).
const API_VERSION: u32 = 4;

/// What this server supports, for clients that adapt (docs/teams-api.md, "What the server supports").
fn capabilities(config: &Config) -> serde_json::Value {
    let teams = config.teams_on();
    json!({
        "native_sign_in": config.people.is_some(),
        "library": if teams { json!({"identity": "path", "max_limit": 200, "sorts": ["name", "modified"]}) } else { serde_json::Value::Null },
        "recent": teams,
        "attention": teams,
        // Every save keeps a version; reservations keep others from saving over a file.
        "versions": if teams { json!({"max_listed": 200, "open": true, "promote": true, "compare": true}) } else { serde_json::Value::Null },
        // With the PDM off too, kept in memory by the server (docs/writing-a-plugin.md).
        "reservations": true,
        "comments": if teams {
            json!({"max_text": 4000, "max_reply": 4000, "max_per_file": 1000, "states": ["open", "resolved"], "pins": true, "attachments": false})
        } else {
            serde_json::Value::Null
        },
    })
}

/// `--public-origin`, checked: `https://HOST[:PORT]`, or `http://` for this computer only.
fn public_origin_of(text: &str) -> Result<String, String> {
    let wrong = || format!("serve: --public-origin {text}: give the address people use, such as https://cad.example.org");
    let text = text.trim().trim_end_matches('/').to_ascii_lowercase();
    let (scheme, host) = text.split_once("://").ok_or_else(wrong)?;
    if !valid_host(host) || !(scheme == "https" || (scheme == "http" && loopback_host(host))) {
        return Err(wrong());
    }
    Ok(text)
}

fn valid_host(host: &str) -> bool {
    !host.is_empty() && host.len() <= 255 && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
}

/// The origin every sign-in URL is built on: `--public-origin`, or without it this computer's
/// own address when that's what the request came to. Never a Host header from elsewhere: a client
/// could name any server there and have the next one sent to it.
fn issuer(config: &Config, head: &Head) -> Option<String> {
    if let Some(o) = &config.public_origin {
        return Some(o.clone());
    }
    let host = head.header("host")?.trim().to_ascii_lowercase();
    (valid_host(&host) && loopback_host(&host)).then(|| format!("http://{host}"))
}

/// Whether a browser page came to the server's public origin (any, without one).
fn at_public_origin(config: &Config, head: &Head) -> bool {
    let Some(o) = &config.public_origin else { return true };
    let host = head.header("host").map(|h| h.trim().to_ascii_lowercase());
    o.split_once("://").is_some_and(|(_, h)| host.as_deref() == Some(h))
}

/// Why sign-in URLs can't be given.
const NO_ORIGIN: &str = "this server doesn't know its public address; its operator starts it with --public-origin";

/// Writes a device's audit line: in the Teams log with Teams, else serve's own. A revocation
/// stands whatever this answers; a new device that can't be written down is refused.
fn device_audit(config: &Config, people: &People, action: &str, user: &str, device: &str, via: &'static str) -> Result<(), String> {
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        let mut l = serde_json::Map::new();
        l.insert("action".into(), json!(action));
        l.insert("target".into(), json!(user));
        l.insert("actor".into(), json!(user));
        l.insert("via".into(), json!(via));
        l.insert("after".into(), json!({"device": device}));
        return t.audit.append(l, teams::now()).map(|_| ());
    }
    let _ = (config, via);
    let who = Identity { id: user.to_string(), email: None, source: Source::Device, groups: Vec::new() };
    audit(&people.audit, &who, "POST", &format!("{action} {device}"), 200).map_err(|e| format!("the audit log: {e}"))
}

/// `/.well-known/oauth-authorization-server` and `/oauth/*`: desktop sign-in. `authorize` is the
/// browser's, behind sign-in; `token` and `revoke` are the app's, with no sign-in.
fn native_sign_in(config: &Config, people: &People, head: &Head, peer: std::net::IpAddr, stream: &mut Timed) -> Response {
    let (method, path) = (head.method.as_str(), head.path.as_str());
    let client = client_address(head, peer, &people.trusted);
    // A blocked app, or under `listed` one an admin hasn't listed, can't start a sign-in.
    let refused_app = |client: &str| client != oauth::CLIENT_ID && !app_standing(config, client).0;
    match (method, path) {
        ("POST", "/oauth/device_authorization") => {
            if people.oauth.blocked(&client) {
                return oauth::error(429, "slow_down", "too many refused sign-ins from this address; wait ten minutes");
            }
            let Some(form) = head.read_body(stream, oauth::MAX_FORM).ok().and_then(|b| oauth::form(&b)) else {
                return oauth::error(400, "invalid_request", "the body is an application/x-www-form-urlencoded form of at most 4 KB");
            };
            let one = |n: &str| {
                let mut found = form.iter().filter(|(k, _)| k == n).map(|(_, v)| v.as_str());
                let first = found.next();
                if found.next().is_some() { Err(()) } else { Ok(first) }
            };
            let (Ok(Some(app)), Ok(scope), Ok(name)) = (one("client_id"), one("scope"), one("device_name")) else {
                return oauth::error(400, "invalid_request", "send client_id once, and scope and device_name at most once");
            };
            if app == oauth::CLIENT_ID || !oauth::client_ok(app) {
                return oauth::error(400, "invalid_client", "`client_id` is an outside app's id: 3 to 64 of a-z, 0-9, dot, dash and underscore");
            }
            if refused_app(app) {
                return oauth::error(400, "unauthorized_client", "this server's admins haven't allowed this app");
            }
            let scopes = match oauth::scopes_for(app, scope) {
                Ok(s) => s,
                Err(m) => return oauth::error(400, "invalid_scope", &m),
            };
            let name = match name.map(str::trim) {
                Some(n) if n.is_empty() || n.chars().count() > 64 || n.chars().any(char::is_control) => {
                    return oauth::error(400, "invalid_request", "`device_name` is 1 to 64 characters");
                }
                Some(n) => n.to_string(),
                None => app.to_string(),
            };
            let Some(i) = issuer(config, head) else { return oauth::error(400, "invalid_request", NO_ORIGIN) };
            match people.oauth.start_device(&client, app, scopes, name) {
                // No `verification_uri_complete`: the code stays out of every address.
                Ok((device_code, user_code)) => Response::json(
                    200,
                    &json!({
                        "device_code": device_code,
                        "user_code": user_code,
                        "verification_uri": format!("{i}/oauth/device"),
                        "expires_in": 600,
                        "interval": 5,
                    }),
                )
                .with("Pragma", "no-cache"),
                Err(e) => oauth::error(e.status, if e.status == 429 { "slow_down" } else { "temporarily_unavailable" }, &e.message),
            }
        }
        ("GET" | "POST", "/oauth/device" | "/oauth/authorize") if !at_public_origin(config, head) => {
            let o = config.public_origin.as_deref().unwrap_or("");
            oauth::refusal(&HttpError::new(400, format!("open this page at {o}")).with_code("origin"))
        }
        #[cfg(feature = "teams")]
        ("GET", "/oauth/device" | "/oauth/authorize") if people.oidc.as_ref().is_some_and(|o| o.person(head).is_none()) => to_sign_in(head),
        ("GET", "/oauth/device") => oauth::device_entry_page(200, ""),
        ("POST", "/oauth/device") => {
            let who = match identify(config, head, peer, false) {
                Ok((who, _)) if who.source == Source::Proxy => who,
                Ok(_) => return oauth::refusal(&HttpError::new(403, "open this page in your browser, signed in to this server")),
                Err(e) => {
                    std::thread::sleep(REFUSAL_WAIT);
                    return oauth::refusal(&e);
                }
            };
            // Typing a code is a browser's form post: it must come from this server's own page.
            let same_site = head.header("sec-fetch-site") == Some("same-origin");
            if !(same_site || (head.header("origin").is_some() && origin_allowed(config, head))) {
                return oauth::refusal(&HttpError::new(403, "the code must come from this server's own page").with_code("origin"));
            }
            let form = head.read_body(stream, oauth::MAX_FORM).ok().and_then(|b| oauth::form(&b)).unwrap_or_default();
            let typed = form.iter().find(|(k, _)| k == "user_code").map(|(_, v)| v.as_str());
            let Some(typed) = typed.filter(|t| !t.trim().is_empty()) else { return oauth::device_entry_page(200, "") };
            // Guessing codes costs the guesser: the same limit as refused token calls.
            let key = format!("device-code:{}", who.id);
            if people.oauth.blocked(&key) {
                return oauth::refusal(&HttpError::new(429, "too many wrong codes; wait ten minutes").with_code("rate_limited"));
            }
            let name = display_name(config, &who.id);
            let app_name = |app: &str| app_standing(config, app).1;
            match people.oauth.device_approval_page(&who, name.as_deref(), typed, &app_name) {
                Ok(page) => page,
                Err(e) if e.code == Some("bad_code") => {
                    people.oauth.refused(&key);
                    std::thread::sleep(REFUSAL_WAIT);
                    oauth::device_entry_page(400, &format!("<p>{}</p>", oauth::esc(&e.message)))
                }
                Err(e) => oauth::refusal(&e),
            }
        }
        (_, "/oauth/device") => Response::error(&HttpError::new(405, "GET or POST only")),
        (_, "/oauth/device_authorization") => Response::error(&HttpError::new(405, "POST only")),
        ("GET" | "HEAD", "/.well-known/oauth-authorization-server") => match issuer(config, head) {
            Some(i) => Response::json(200, &oauth::metadata(&i)),
            None => Response::error(&HttpError::new(400, NO_ORIGIN)),
        },
        ("GET" | "POST", "/oauth/authorize") => {
            let who = match identify(config, head, peer, false) {
                Ok((who, _)) if who.source == Source::Proxy => who,
                Ok(_) => return oauth::refusal(&HttpError::new(403, "open this page in your browser, signed in to this server")),
                Err(e) => {
                    std::thread::sleep(REFUSAL_WAIT);
                    return oauth::refusal(&e);
                }
            };
            if method == "GET" {
                return match oauth::ask(&head.query) {
                    Ok(ask) if refused_app(&ask.client) => oauth::see_other(&oauth::back_to_app(
                        &ask.redirect,
                        &[
                            ("error", "unauthorized_client"),
                            ("error_description", "this server's admins haven't allowed this app"),
                            ("state", &ask.state),
                        ],
                    )),
                    Ok(ask) => {
                        let app_name = app_standing(config, &ask.client).1;
                        people
                            .oauth
                            .approval_page(&who, display_name(config, &who.id).as_deref(), ask, app_name.as_deref())
                            .unwrap_or_else(|e| oauth::refusal(&e))
                    }
                    Err(oauth::AskError::Page(m)) => oauth::refusal(&HttpError::new(400, m)),
                    Err(oauth::AskError::Redirect { redirect, state, error, description }) => {
                        oauth::see_other(&oauth::back_to_app(&redirect, &[("error", error), ("error_description", &description), ("state", &state)]))
                    }
                };
            }
            // The approval is a change a browser sends: it must come from this server's own page.
            let same_site = head.header("sec-fetch-site") == Some("same-origin");
            if !(same_site || (head.header("origin").is_some() && origin_allowed(config, head))) {
                return oauth::refusal(&HttpError::new(403, "the answer must come from this server's own page").with_code("origin"));
            }
            let form = match head.read_body(stream, oauth::MAX_FORM).ok().and_then(|b| oauth::form(&b)) {
                Some(f) => f,
                None => return oauth::refusal(&HttpError::new(400, "a bad form")),
            };
            let field = |n: &str| form.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str()).unwrap_or("");
            let allow = match field("decision") {
                "allow" => true,
                "deny" => false,
                _ => return oauth::refusal(&HttpError::new(400, "choose Allow or Deny")),
            };
            match people.oauth.decide(&who, field("request"), allow) {
                Ok(oauth::Decided::Redirect(to)) => oauth::see_other(&to),
                Ok(oauth::Decided::Device(true)) => oauth::page(200, "Signed in", "<p>Done. Go back to the app: it's signed in now.</p>"),
                Ok(oauth::Decided::Device(false)) => oauth::page(200, "Not signed in", "<p>You said no, so the app isn't signed in.</p>"),
                Err(e) => oauth::refusal(&e),
            }
        }
        ("POST", "/oauth/token") => {
            let answer = oauth_token(config, people, head, &client, stream);
            let waiting = answer.headers.iter().any(|(n, _)| *n == "X-SolidCraft-Waiting");
            if answer.status >= 400 && !waiting {
                people.oauth.refused(&client);
                std::thread::sleep(REFUSAL_WAIT);
            }
            answer
        }
        ("POST", "/oauth/revoke") => {
            if let Some(token) = head.read_body(stream, oauth::MAX_FORM).ok().and_then(|b| oauth::form(&b)).and_then(|f| {
                let mut found = f.into_iter().filter(|(k, _)| k == "token");
                let one = found.next().map(|(_, v)| v);
                if found.next().is_some() { None } else { one }
            }) {
                match people.tokens.revoke_device_token(&token) {
                    Ok(Some((user, id))) => {
                        let _ = device_audit(config, people, "device.revoke", &user, &id, "app");
                    }
                    Ok(None) => {}
                    // Not kept: a restart would bring the device back, so the app must not think it's gone.
                    Err(e) => return oauth::error(500, "server_error", &e.message),
                }
            }
            Response::empty(200).with("Cache-Control", "no-store")
        }
        (_, "/.well-known/oauth-authorization-server") => Response::error(&HttpError::new(405, "GET only")),
        (_, "/oauth/authorize" | "/oauth/token" | "/oauth/revoke") => Response::error(&HttpError::new(405, "not with that method")),
        _ => Response::error(&HttpError::new(404, "no such sign-in call")),
    }
}

/// `POST /oauth/token`: a code or a refresh token for a device's tokens.
fn oauth_token(config: &Config, people: &People, head: &Head, client: &str, stream: &mut Timed) -> Response {
    if people.oauth.blocked(client) {
        return oauth::error(429, "slow_down", "too many refused sign-ins from this address; wait ten minutes");
    }
    let Some(form) = head.read_body(stream, oauth::MAX_FORM).ok().and_then(|b| oauth::form(&b)) else {
        return oauth::error(400, "invalid_request", "the body is an application/x-www-form-urlencoded form of at most 4 KB");
    };
    let one = |n: &str| {
        let mut found = form.iter().filter(|(k, _)| k == n).map(|(_, v)| v.as_str());
        let first = found.next();
        if found.next().is_some() { Err(()) } else { Ok(first) }
    };
    let Ok(grant) = one("grant_type") else { return oauth::error(400, "invalid_request", "`grant_type` was given more than once") };
    let active = |user: &str| {
        #[cfg(feature = "teams")]
        if let Some(t) = &config.teams {
            return t.token_user(user).is_ok();
        }
        let _ = user;
        true
    };
    let app_ok = |app: &str| app == oauth::CLIENT_ID || app_standing(config, app).0;
    // A new device for an approved sign-in: its tokens, or the error to answer.
    let make = |user: &str, device: &str, app: &str, scopes: Option<Vec<String>>| -> Result<auth::Issued, Response> {
        if !active(user) {
            return Err(oauth::error(400, "invalid_grant", "this account can't sign in"));
        }
        if !app_ok(app) {
            return Err(oauth::error(400, "unauthorized_client", "this server's admins haven't allowed this app"));
        }
        let who = Identity { id: user.to_string(), email: None, source: Source::Device, groups: Vec::new() };
        let d = people
            .tokens
            .create_device(&who, device, app, scopes)
            .map_err(|e| oauth::error(if e.status == 409 { 400 } else { e.status }, "invalid_request", &e.message))?;
        if let Err(e) = device_audit(config, people, "device.create", &d.user, &d.id, "web") {
            let _ = people.tokens.revoke_any(&d.id);
            return Err(oauth::error(500, "server_error", &e));
        }
        Ok(d)
    };
    match grant {
        Some("authorization_code") => match people.oauth.redeem(&form) {
            Ok(r) => match make(&r.user, &r.device, &r.client, r.scopes.clone()) {
                Ok(d) => {
                    // The code was replayed while this device was being made: it never works.
                    if !people.oauth.made(r.code(), &d.id) {
                        if people.tokens.revoke_any(&d.id).is_ok() {
                            let _ = device_audit(config, people, "device.revoke", &d.user, &d.id, "app");
                        }
                        return oauth::error(400, "invalid_grant", "that code was used twice; sign in again");
                    }
                    Response::json(200, &oauth::issued(&d.access, &d.refresh, &d.id, &d.user, r.nonce.as_deref(), d.scopes.as_deref()))
                        .with("Pragma", "no-cache")
                }
                Err(answer) => answer,
            },
            Err(oauth::Redeem::Replayed(user, device)) => {
                if !device.is_empty() && people.tokens.revoke_any(&device).is_ok() {
                    let _ = device_audit(config, people, "device.revoke", &user, &device, "app");
                }
                oauth::error(400, "invalid_grant", "that code was used already; its device is signed out")
            }
            Err(oauth::Redeem::Client) => {
                oauth::error(401, "invalid_client", "`client_id` is the app's id: 3 to 64 of a-z, 0-9, dot, dash and underscore")
            }
            Err(oauth::Redeem::Request) => oauth::error(400, "invalid_request", "send code, redirect_uri, client_id and code_verifier once each"),
            Err(oauth::Redeem::Grant) => oauth::error(400, "invalid_grant", "the code is unknown, expired or doesn't match"),
        },
        Some("refresh_token") => {
            let app = match one("client_id") {
                Ok(Some(app)) if app == oauth::CLIENT_ID || oauth::client_ok(app) => app,
                Ok(_) => return oauth::error(401, "invalid_client", "`client_id` is the app's id: 3 to 64 of a-z, 0-9, dot, dash and underscore"),
                Err(()) => return oauth::error(400, "invalid_request", "`client_id` was given more than once"),
            };
            let Ok(Some(refresh)) = one("refresh_token") else { return oauth::error(400, "invalid_request", "send refresh_token once") };
            match people.tokens.refresh(refresh, app, |user, app| active(user) && app_ok(app)) {
                Ok(d) if d.replayed => {
                    // The app lost the last answer and asked again: the same pair, written down.
                    let _ = device_audit(config, people, "refresh.replayed", &d.user, &d.id, "app");
                    Response::json(200, &oauth::issued(&d.access, &d.refresh, &d.id, &d.user, None, d.scopes.as_deref())).with("Pragma", "no-cache")
                }
                Ok(d) => {
                    // Every connect checks the person's groups again (docs/teams-api.md, "Groups
                    // at every connect"); the refresh stands whatever the provider says.
                    #[cfg(feature = "teams")]
                    recheck_groups(config, people, &d.user);
                    Response::json(200, &oauth::issued(&d.access, &d.refresh, &d.id, &d.user, None, d.scopes.as_deref())).with("Pragma", "no-cache")
                }
                Err(auth::Refused::Reused(user, id)) => {
                    let _ = device_audit(config, people, "device.revoke", &user, &id, "app");
                    oauth::error(400, "invalid_grant", "that refresh token was used already; this device is signed out")
                }
                Err(auth::Refused::Unknown) => oauth::error(400, "invalid_grant", "the refresh token is unknown or its device ended"),
            }
        }
        Some(oauth::DEVICE_GRANT) => {
            let (Ok(Some(app)), Ok(Some(code))) = (one("client_id"), one("device_code")) else {
                return oauth::error(400, "invalid_request", "send client_id and device_code once each");
            };
            match people.oauth.poll_device(code, app) {
                Ok(g) => match make(&g.user, &g.device, &g.client, g.scopes) {
                    Ok(d) => Response::json(200, &oauth::issued(&d.access, &d.refresh, &d.id, &d.user, None, d.scopes.as_deref()))
                        .with("Pragma", "no-cache"),
                    Err(answer) => answer,
                },
                Err(word @ ("authorization_pending" | "slow_down")) => {
                    // Waiting isn't a refusal: it doesn't count towards the address's limit.
                    oauth::error(
                        400,
                        word,
                        if word == "slow_down" { "ask less often: wait 5 seconds more between asks" } else { "the person hasn't answered yet" },
                    )
                    .with("X-SolidCraft-Waiting", "1")
                }
                Err("access_denied") => oauth::error(400, "access_denied", "the person said no"),
                Err("expired_token") => oauth::error(400, "expired_token", "the code expired; start again"),
                Err("invalid_client") => oauth::error(401, "invalid_client", "that device code is another app's"),
                Err(_) => oauth::error(400, "invalid_grant", "the device code is unknown or was used already"),
            }
        }
        Some(_) => oauth::error(
            400,
            "unsupported_grant_type",
            "`grant_type` is authorization_code, refresh_token or urn:ietf:params:oauth:grant-type:device_code",
        ),
        None => oauth::error(400, "invalid_request", "`grant_type` is required"),
    }
}

/// `user`'s groups, asked of the provider again with `--auth oidc`: the ones it gives become the
/// last confirmed, and when it can't answer the last confirmed ones stand and admins are told.
#[cfg(feature = "teams")]
fn recheck_groups(config: &Config, people: &People, user: &str) {
    let (Some(o), Some(t)) = (&people.oidc, &config.teams) else { return };
    match o.recheck(user) {
        Ok(groups) => t.groups_confirmed(user, &groups),
        Err(why) => t.groups_unconfirmed(user, why),
    }
}

/// A person's display name, from the Teams directory or the access file.
fn display_name(config: &Config, id: &str) -> Option<String> {
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        return t.name(id);
    }
    config.people.as_ref().and_then(|p| p.access.name(id).map(str::to_string))
}

/// `solidcraft-cli serve admin verify-audit --state DIR`: walk the Teams audit log's chain.
/// `solidcraft-cli serve admin grant PERSON [--listen ADDRESS:PORT]`: make someone an admin.
fn admin(args: &[String]) -> Result<(), String> {
    #[cfg(feature = "teams")]
    if args.first().map(String::as_str) == Some("grant") {
        return admin_grant(args.get(1..).unwrap_or(&[]));
    }
    #[cfg(feature = "teams")]
    if args.first().map(String::as_str) == Some("verify-audit") {
        let state = crate::flags(args, "--state").first().copied().ok_or("serve admin verify-audit: --state DIR is required")?;
        let file = std::path::Path::new(state).join(teams::audit::FILE);
        return match teams::audit::verify_file(&file)? {
            Ok(n) => {
                println!("the audit log is whole: {n} lines");
                Ok(())
            }
            Err(seq) => Err(format!("the audit log was changed: line {seq} doesn't follow the one before it")),
        };
    }
    let _ = args;
    Err("serve admin: `verify-audit --state DIR` (the Teams audit log) or `grant PERSON [--listen ADDRESS:PORT]` (a new admin)".into())
}

/// Asks the running server on this computer, with its own token, to make `PERSON` (an id or an
/// email) an admin. Loopback only: the token goes in plain HTTP.
#[cfg(feature = "teams")]
fn admin_grant(args: &[String]) -> Result<(), String> {
    use std::io::Read;
    let usage = "usage: solidcraft-cli serve admin grant PERSON [--listen ADDRESS:PORT] [--token-file FILE]";
    let person = args.first().filter(|p| !p.starts_with("--")).ok_or(usage)?;
    let listen = crate::flags(args, "--listen").first().copied().unwrap_or(DEFAULT_LISTEN);
    let addr: SocketAddr = listen.parse().map_err(|_| format!("serve admin grant: --listen wants ADDRESS:PORT, such as {DEFAULT_LISTEN}"))?;
    if !addr.ip().is_loopback() {
        return Err("serve admin grant: run it on the server's own computer, at its loopback --listen address (the token goes in plain HTTP)".into());
    }
    let token = read_token(crate::flags(args, "--token-file").first().copied())?;
    let body = json!({"person": person}).to_string();
    let request = format!(
        "POST /api/v1/admin/admins HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| format!("serve admin grant: {addr}: {e} (is serve running there?)"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    stream.write_all(request.as_bytes()).map_err(|e| format!("serve admin grant: {e}"))?;
    let mut answer = Vec::new();
    stream.take(1 << 16).read_to_end(&mut answer).map_err(|e| format!("serve admin grant: {e}"))?;
    let answer = String::from_utf8_lossy(&answer);
    let status = answer.split(' ').nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let reply: serde_json::Value = answer.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str(b).ok()).unwrap_or_default();
    if status != 200 {
        let why = reply.get("error").and_then(serde_json::Value::as_str).unwrap_or("no answer it could read");
        return Err(format!("serve admin grant: the server said {status}: {why}"));
    }
    println!("{} is an admin", reply.get("id").and_then(serde_json::Value::as_str).unwrap_or(person));
    Ok(())
}

/// `POST /api/v1/first-admin {"code"}`: the person signed in at the proxy becomes the first admin
/// with the code `serve` printed at start. Before the usual sign-in, since that refuses someone
/// still waiting for approval, and on a new server everyone is.
#[cfg(feature = "teams")]
fn first_admin(config: &Config, head: &Head, peer: std::net::IpAddr, stream: &mut Timed) -> Result<Response, HttpError> {
    let (Some(t), Some(people)) = (&config.teams, &config.people) else { return Err(HttpError::new(404, "this server has no Teams")) };
    if head.method != "POST" {
        return Err(HttpError::new(405, "POST only"));
    }
    if head.header("authorization").is_some() {
        return Err(HttpError::new(400, "sign in in a browser; with the operator's token, use `serve admin grant`"));
    }
    let same_site = head.header("sec-fetch-site") == Some("same-origin");
    if !(same_site || head.header("origin").is_some()) {
        return Err(HttpError::new(403, "a change from a browser must come from this server's own pages (Origin)").with_code("origin"));
    }
    let signed_out = || HttpError::new(401, "sign in through this server's address");
    // The session's person, or the proxy's: someone waiting for approval counts.
    let session = people.oidc.as_ref().map(|o| o.person(head).map(|(id, _)| id).ok_or_else(signed_out)).transpose()?;
    let proxied = match (&session, &people.proxy) {
        (None, Some(proxy)) => Some(proxy.person(head, peer)?.ok_or_else(signed_out)?),
        _ => None,
    };
    let body = head.read_body(stream, MAX_SMALL_BODY)?;
    let code = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("code").and_then(serde_json::Value::as_str).map(str::to_string))
        .ok_or_else(|| HttpError::new(400, "send {\"code\": \"…\"}"))?;
    let person = || match (session, proxied) {
        (Some(id), _) => Ok(id),
        (None, Some(who)) => t.proxy_person(config.store.root(), &who.id, &who.groups),
        (None, None) => Err(signed_out()),
    };
    let id = match t.claim_first_admin(&code, person) {
        Ok(id) => id,
        Err(e) => {
            std::thread::sleep(REFUSAL_WAIT);
            return Err(e);
        }
    };
    Ok(Response::json(200, &json!({"id": id, "roles": ["admin"]})))
}

/// The Teams calls (docs/teams-api.md), or `None` when the request is for the rest of serve.
#[cfg(feature = "teams")]
fn teams_answer(
    config: &Config,
    t: &teams::Teams,
    head: &Head,
    stream: &mut Timed,
    c: &teams::Caller,
    mcp_scope: &PathScope,
    session: Option<&str>,
) -> Option<Result<Response, HttpError>> {
    let (method, path) = (head.method.as_str(), head.path.as_str());
    let people = config.people.as_ref()?;
    let env = teams::Env { root: config.store.root(), tokens: &people.tokens, sessions: &config.sessions, store: &config.store };
    if path == "/mcp" && method == "POST" {
        return teams_mcp(config, t, &env, head, stream, c, mcp_scope, session);
    }
    let rest = path.strip_prefix("/api/v1/")?;
    if let Some(rel) = rest.strip_prefix("thumbnail/") {
        if method != "GET" && method != "HEAD" {
            return Some(Err(HttpError::new(405, "GET only")));
        }
        return Some(teams::thumbnail(&env, c, rel).map(|png| Response::new(200, "image/png", png).with("Cache-Control", "no-store")));
    }
    // Folders seen only (viewers, view shares) list too.
    if (rest == "folder" || rest.starts_with("folder/")) && (method == "GET" || method == "HEAD") {
        let rel = rest.strip_prefix("folder").unwrap_or("").trim_start_matches('/');
        // Someone who hasn't saved anything yet has no folder on disk: theirs lists empty, not 404.
        if !rel.is_empty() && rel == c.reach.home {
            let _ = std::fs::create_dir_all(config.store.root().join(rel));
        }
        let listed = config.store.folder(&c.reach.list_scope(config.store.root(), &c.scope), rel);
        let with_can = head.query.iter().any(|(k, v)| k == "with" && v == "can");
        return Some(listed.map(|r| {
            let http::Body::Bytes(bytes) = &r.body else { return r };
            let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(bytes) else { return r };
            // A private project the caller isn't on stays out, even with a share inside it.
            if let Some(folders) = v.get_mut("folders").and_then(serde_json::Value::as_array_mut) {
                folders.retain(|e| e["path"].as_str().is_none_or(|p| !teams::dead_end(&c.reach, p)));
            }
            // One page (`?limit=`), after what the caller can't see is gone.
            let mut v = match page_of(v, &["folders", "files"], &head.query) {
                Ok(v) => v,
                Err(e) => return Response::error(&e),
            };
            if !with_can {
                return Response::json(r.status, &v);
            }
            // `?with=can`: each row's owner and abilities, from the same checks as `GET /item`.
            for key in ["folders", "files"] {
                for e in v.get_mut(key).and_then(serde_json::Value::as_array_mut).into_iter().flatten() {
                    if let Some(item) = e["path"].as_str().and_then(|p| t.item(&env, c, p).ok()) {
                        e["owner"] = item["owner"].clone();
                        e["can"] = item["can"].clone();
                    }
                }
            }
            Response::json(r.status, &v)
        }));
    }
    if let Some(rel) = rest.strip_prefix("files/") {
        match method {
            "GET" | "HEAD" => {
                // `?version=N`: one kept version's bytes instead of the current file.
                if let Some((_, n)) = head.query.iter().find(|(k, _)| k == "version") {
                    return Some(t.version_file(&env, c, rel, n));
                }
            }
            "DELETE" => {
                // Nobody deletes a file someone else has reserved.
                if let Err(e) = t.check_reservation(c, rel) {
                    return Some(Err(e));
                }
                let trash = |p: &std::path::Path| t.trash_file(p, rel, &c.id);
                let deleted = config.store.delete(&c.scope, rel, head, Some(&trash));
                if deleted.is_ok() {
                    t.file_changed(c, "delete", rel);
                }
                return Some(deleted);
            }
            "PUT" => {
                // `?note=`: the version this save makes carries it, checked before anything is written.
                let note = match teams::check_note(head.query.iter().find(|(k, _)| k == "note").map_or("", |(_, v)| v.as_str())) {
                    Ok(n) => n,
                    Err(e) => return Some(Err(e)),
                };
                let new = config.store.resolve(&c.scope, rel, true, true).map(|p| !p.exists()).unwrap_or(false);
                // Every save here is one someone asked for (autosave stays on their computer), so
                // each keeps a version; a file someone else has reserved is refused under the lock.
                let staged = std::cell::RefCell::new(None);
                let hook = |tmp: &std::path::Path, old: Option<&std::path::Path>| -> Result<(), HttpError> {
                    *staged.borrow_mut() = Some(t.before_save(c, rel, tmp, old)?);
                    Ok(())
                };
                let saved = config.store.put(&c.scope, rel, head, stream, config.max_upload, Some(&hook));
                if new && saved.is_ok() {
                    t.set_owner_if_new(rel, &c.id);
                }
                let release = head.query.iter().any(|(k, v)| k == "release" && v == "true");
                let saved = match (saved, staged.into_inner()) {
                    (Ok(r), Some(s)) => {
                        match t.after_save(env.root, c, rel, &s, r.headers.iter().find(|(k, _)| *k == "ETag").map(|(_, v)| v.clone()), release, note)
                        {
                            Ok(Some(n)) => Ok(r.with("X-SolidCraft-Version", n.to_string())),
                            Ok(None) => Ok(r),
                            // Saved, but its version wasn't kept: say so rather than lose it quietly.
                            Err(e) => Err(HttpError::new(500, format!("{rel}: saved, but its version was not kept: {}", e.message))),
                        }
                    }
                    (saved, _) => saved,
                };
                if saved.is_ok() {
                    t.file_changed(c, if new { "upload" } else { "save" }, rel);
                }
                return Some(saved);
            }
            _ => {}
        }
    }
    teams::route(method, rest, &[], json!({}))?;
    let body = if method == "GET" || method == "HEAD" {
        json!({})
    } else {
        match head.read_body(stream, MAX_TEAMS_BODY) {
            Ok(b) if b.iter().all(u8::is_ascii_whitespace) => json!({}),
            Ok(b) => match serde_json::from_slice::<serde_json::Value>(&b) {
                Ok(v @ serde_json::Value::Object(_)) => v,
                Ok(_) => return Some(Err(HttpError::new(400, "the body is a JSON object"))),
                Err(e) => return Some(Err(HttpError::new(400, format!("the body is not JSON: {e}")))),
            },
            Err(e) => return Some(Err(e)),
        }
    };
    let (op, mut args) = teams::route(method, rest, &head.query, body)?;
    let if_match = head.header("if-match");
    if let Some(v) = if_match.and_then(|v| v.trim_matches('"').parse::<u64>().ok()) {
        args["_if_match"] = json!(v);
    }
    // The file a path call is about: a write there may carry the ETag the client read (412 if the
    // file moved on), and a read answers the ETag it has now.
    let file_etag = || {
        let rel = args.get("path").or_else(|| args.get("from")).and_then(serde_json::Value::as_str)?;
        let p = config.store.resolve(&c.reach.list_scope(config.store.root(), &c.scope), rel, false, false).ok()?;
        std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file)
    };
    if matches!(op, "reservations.reserve" | "reservations.release" | "versions.promote" | "files.move" | "owners.set")
        && let Some(want) = if_match.filter(|v| v.trim_matches('"').parse::<u64>().is_err())
        && let Err(e) = files::if_match(want, file_etag().as_ref())
    {
        return Some(Err(e));
    }
    // Read before the answer is put together: a save meanwhile leaves the older ETag, which a later
    // `If-Match` refuses, never a newer one on older rows.
    let read_at = if matches!(op, "versions.list" | "item") { file_etag() } else { None };
    let answer = t.call(&env, c, op, &args).map(|(status, v)| if status == 204 { Response::empty(204) } else { Response::json(status, &v) });
    let answer = match op {
        "versions.list" => paged(answer, &["versions"], &head.query),
        "users.list" => paged(answer, &["users"], &head.query),
        "notifications" => paged(answer, &["notifications"], &head.query),
        _ => answer,
    };
    if let Some(meta) = read_at {
        let tag = files::etag(&meta);
        return Some(answer.map(|r| {
            let http::Body::Bytes(bytes) = &r.body else { return r };
            match serde_json::from_slice::<serde_json::Value>(bytes) {
                Ok(mut v) if r.status == 200 && v.is_object() => {
                    v["etag"] = json!(tag);
                    Response::json(200, &v).with("ETag", tag)
                }
                _ => r.with("ETag", tag),
            }
        }));
    }
    if !matches!(op, "library" | "attention") {
        return Some(answer);
    }
    // A cheap poll: the same answer as last time is 304 (a page after the first has no tag).
    Some(answer.map(|r| {
        let http::Body::Bytes(bytes) = &r.body else { return r };
        if r.status != 200 || head.query.iter().any(|(k, v)| k == "cursor" && !v.is_empty()) {
            return r;
        }
        let revision = serde_json::from_slice::<serde_json::Value>(bytes).ok().and_then(|v| v["revision"].as_str().map(str::to_string));
        let tag = format!("\"{}\"", revision.unwrap_or_else(|| digest_hex16(bytes)));
        if head.header("if-none-match").is_some_and(|h| h.split(',').any(|t| t.trim().trim_start_matches("W/") == tag)) {
            return Response::empty(304).with("ETag", tag).with("Cache-Control", "no-store");
        }
        r.with("ETag", tag)
    }))
}

/// The first 8 bytes of `bytes`' SHA-256, in hex.
#[cfg(feature = "teams")]
fn digest_hex16(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// `/s/<rest>`: a share link's page, the app's files under `/s/_app/`, or a link's data. Every
/// answer is `no-store`, and refusals wait like a refused token.
#[cfg(feature = "teams")]
fn share_link(config: &Config, t: &teams::Teams, head: &Head, peer: std::net::IpAddr, rest: &str) -> Response {
    let (token, what) = rest.split_once('/').unwrap_or((rest, ""));
    let answer = match (&config.site, token, what) {
        (Some(site), "_app", file) if !file.is_empty() => site.get(&format!("/{file}")).unwrap_or_else(|e| Response::error(&e)),
        // The page never looks the token up: a valid and an unknown one get the same answer.
        (Some(site), _, "") if head.method == "GET" || head.method == "HEAD" => site.index_at("/s/_app/").unwrap_or_else(|e| Response::error(&e)),
        (_, _, "") => Response::error(&HttpError::new(404, "this server has no browser app (start it with --web DIR)")),
        (_, _, what) => {
            let trusted = config.people.as_ref().map(|p| p.trusted.as_slice()).unwrap_or(&[]);
            t.public(config.store.root(), &config.store, head, token, what, &client_address(head, peer, trusted))
        }
    };
    if answer.status >= 400 && !(token == "_app" && answer.status == 404) {
        std::thread::sleep(REFUSAL_WAIT);
    }
    let mut answer = answer;
    answer.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("cache-control"));
    answer.with("Cache-Control", "no-store")
}

/// The built-in sign-in, with `--auth oidc`.
#[cfg(feature = "teams")]
fn oidc_of(config: &Config) -> Option<&auth::oidc::Oidc> {
    config.people.as_ref().and_then(|p| p.oidc.as_ref())
}

/// Off to sign in, then back to the page asked for.
#[cfg(feature = "teams")]
fn to_sign_in(head: &Head) -> Response {
    let mut back = head.path.clone();
    if !head.query.is_empty() {
        let q: Vec<String> = head.query.iter().map(|(k, v)| format!("{}={}", oauth::query_value(k), oauth::query_value(v))).collect();
        back = format!("{back}?{}", q.join("&"));
    }
    Response::empty(302).with("Location", format!("/auth/login?rd={}", oauth::query_value(&back))).with("Cache-Control", "no-store")
}

/// `/auth/*`: the built-in sign-in's pages (`None`: not one of them). `/oauth2/sign_out`, where the
/// browser app sends people to sign out at a proxy, asks the same as `/auth/logout`.
#[cfg(feature = "teams")]
fn oidc_pages(config: &Config, o: &auth::oidc::Oidc, head: &Head) -> Option<Response> {
    let not_in = |e: &HttpError| oauth::page(e.status, "Not signed in", &format!("<p>{}</p>", oauth::esc(&e.message)));
    let answer = match (head.method.as_str(), head.path.as_str()) {
        ("GET", "/auth/login") => o.login(head).unwrap_or_else(|e| not_in(&e)),
        ("GET", "/auth/callback") => {
            let t = config.teams.as_ref()?;
            let started = o.callback(head).and_then(|s| {
                let login = teams::directory::Login { issuer: s.issuer.clone(), sub: s.sub.clone() };
                let id = t.login(config.store.root(), &login, s.email.as_deref(), s.email_verified, &s.groups)?;
                // Kept for checking their groups at every device refresh; a provider that sends no
                // new one this time leaves the one before.
                if let Some(refresh) = &s.refresh {
                    o.keep_refresh(&id, &s.sub, refresh);
                }
                o.start_session(&id, s.email, &s.back)
            });
            started.unwrap_or_else(|e| {
                std::thread::sleep(REFUSAL_WAIT);
                not_in(&e)
            })
        }
        ("GET", "/auth/logout" | "/oauth2/sign_out") => oauth::page(
            200,
            "Sign out",
            "<form method=\"post\" action=\"/auth/logout\"><p>Sign out of SolidCraft on this server?</p>\
             <button type=\"submit\">Sign out</button></form>",
        ),
        ("POST", "/auth/logout") => {
            // Only this server's own page signs someone out.
            let same_site = head.header("sec-fetch-site") == Some("same-origin");
            if !(same_site || (head.header("origin").is_some() && origin_allowed(config, head))) {
                return Some(oauth::page(403, "Not signed out", "<p>Signing out must come from this server's own page.</p>"));
            }
            o.logout(head).unwrap_or_else(|e| Response::error(&e))
        }
        (_, "/auth/login" | "/auth/callback" | "/auth/logout" | "/oauth2/sign_out") => Response::error(&HttpError::new(405, "not with that method")),
        _ => return None,
    };
    Some(answer)
}

/// Who a request is from, for rate limits: the connection's address, or behind `trusted`
/// proxies the first `X-Forwarded-For` entry from the right that isn't one of them.
fn client_address(head: &Head, peer: std::net::IpAddr, trusted: &[std::net::IpAddr]) -> String {
    // An IPv6 visitor usually holds a whole /64: counted as one.
    let key = |ip: std::net::IpAddr| match ip {
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        v4 => v4.to_string(),
    };
    if !trusted.contains(&peer) {
        return key(peer);
    }
    for part in head.header("x-forwarded-for").unwrap_or("").rsplit(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.parse::<std::net::IpAddr>() {
            Ok(ip) if trusted.contains(&ip) => continue,
            Ok(ip) => return key(ip),
            Err(_) => return part.chars().take(64).collect(),
        }
    }
    key(peer)
}

/// `POST /mcp` with Teams: its tools run here, as the session's person; `tools/list` gains them.
#[cfg(feature = "teams")]
#[allow(clippy::too_many_arguments)]
fn teams_mcp(
    config: &Config,
    t: &teams::Teams,
    env: &teams::Env,
    head: &Head,
    stream: &mut Timed,
    c: &teams::Caller,
    mcp_scope: &PathScope,
    session: Option<&str>,
) -> Option<Result<Response, HttpError>> {
    let body = match head.read_body(stream, solidcraft_engine::MAX_LINE as u64) {
        Ok(b) => b,
        Err(e) => return Some(Err(e)),
    };
    let msg: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    let method = msg.get("method").and_then(serde_json::Value::as_str).unwrap_or("");
    let tool = msg.get("params").and_then(|p| p.get("name")).and_then(serde_json::Value::as_str).unwrap_or("");
    if method == "tools/call"
        && let Some((_, op, _)) = teams::TOOLS.iter().find(|(name, _, _)| *name == tool)
    {
        let Some(sid) = session.filter(|s| config.sessions.has(&c.id, s)) else {
            return Some(Err(HttpError::new(404, "no such session (it ended or the server restarted); initialize again")));
        };
        let args = msg.get("params").and_then(|p| p.get("arguments")).cloned().unwrap_or(json!({}));
        let (text, is_error) = match t.call(env, c, op, &args) {
            Ok((_, v)) => (v.to_string(), false),
            Err(e) => (
                match e.code {
                    Some(code) => format!("{code}: {}", e.message),
                    None => e.message,
                },
                true,
            ),
        };
        let reply = json!({"jsonrpc": "2.0", "id": msg.get("id"), "result": {"content": [{"type": "text", "text": text}], "isError": is_error}});
        return Some(Ok(Response::json(200, &reply).with("Mcp-Session-Id", sid)));
    }
    let answer = config.sessions.post(&c.id, mcp_scope, session, &body);
    if method != "tools/list" {
        return Some(answer);
    }
    Some(answer.map(|r| {
        let http::Body::Bytes(bytes) = &r.body else { return r };
        let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(bytes) else { return r };
        if let Some(tools) = v.pointer_mut("/result/tools").and_then(serde_json::Value::as_array_mut) {
            tools.extend(teams::tool_definitions());
        }
        let mut out = Response::new(r.status, "application/json", v.to_string().into_bytes());
        for (name, value) in r.headers.into_iter().filter(|(n, _)| *n != "Content-Type") {
            out = out.with(name, value);
        }
        out
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn pages_walk_several_lists_as_one_and_end_with_null() {
        let v = json!({"folders": [1, 2], "files": [3, 4, 5], "other": true});
        assert_eq!(page_of(v.clone(), &["folders", "files"], &[]).unwrap(), v, "no limit: the whole answer, unchanged");
        let first = page_of(v.clone(), &["folders", "files"], &q(&[("limit", "3")])).unwrap();
        assert_eq!(first, json!({"folders": [1, 2], "files": [3], "other": true, "next_cursor": "o3"}));
        let last = page_of(v.clone(), &["folders", "files"], &q(&[("limit", "3"), ("cursor", "o3")])).unwrap();
        assert_eq!(last, json!({"folders": [], "files": [4, 5], "other": true, "next_cursor": null}));
        assert_eq!(page_of(v.clone(), &["files"], &q(&[("limit", "0")])).unwrap_err().status, 400);
        assert_eq!(page_of(v.clone(), &["files"], &q(&[("limit", "201")])).unwrap_err().status, 400);
        assert_eq!(page_of(v, &["files"], &q(&[("limit", "1"), ("cursor", "nope")])).unwrap_err().code, Some("stale_cursor"));
    }

    #[test]
    fn each_call_needs_the_scope_it_says() {
        assert_eq!(needed_scope("GET", "/api/v1/files/"), "read");
        assert_eq!(needed_scope("POST", "/api/v1/presence"), "read");
        assert_eq!(needed_scope("POST", "/api/v1/reservations/"), "reserve");
        assert_eq!(needed_scope("DELETE", "/api/v1/reservations/"), "reserve");
        assert_eq!(needed_scope("PUT", "/api/v1/files/"), "write");
        assert_eq!(needed_scope("POST", "/mcp"), "write");
    }
}

/// Slow and broken connections, against the server's own connection code.
#[cfg(test)]
mod connection_tests {
    use super::*;
    use std::io::Read as _;

    /// What a server that waits 300 ms answers a client that sends `pieces`, `gap` apart.
    fn answer(config: &Config, pieces: &[&[u8]], gap: Duration) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        std::thread::scope(|s| {
            let served = s.spawn(move || connection(config, stream));
            for piece in pieces {
                if served.is_finished() || client.write_all(piece).is_err() {
                    break;
                }
                std::thread::sleep(gap);
            }
            let mut out = Vec::new();
            let _ = client.read_to_end(&mut out);
            String::from_utf8_lossy(&out).lines().next().unwrap_or("").to_string()
        })
    }

    #[test]
    fn a_trickled_request_is_cut_off_but_a_slow_upload_gets_through() {
        let base = std::env::temp_dir().join(format!("solidcraft-serve-slow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (dir, state) = (base.join("data"), base.join("state"));
        for d in [&dir, &state] {
            std::fs::create_dir_all(d).unwrap();
        }
        let session_config = mcp::SessionConfig {
            scope: PathScope::new([dir.clone()]),
            options: solidcraft_mcp::Options::default(),
            param_check: crate::parse_param_check("serve", &[]).unwrap(),
            plugins: false,
            idle: Duration::from_secs(60),
            max_sessions: 1,
            per_user: 1,
            open: None,
        };
        let mut config = Config {
            token_digest: Some(digest("the token")),
            people: None,
            store: files::Store::new(&dir).unwrap(),
            site: None,
            sessions: mcp::Sessions::new(session_config.clone()),
            session_config,
            allow_origins: Vec::new(),
            public_origin: None,
            max_upload: 1 << 20,
            read_wait: Duration::from_millis(300),
            open: None,
            #[cfg(feature = "teams")]
            teams: None,
            host: host::Host::default(),
            server_id: String::new(),
        };
        let gap = Duration::from_millis(50);
        let put =
            |name: &str, len: usize| format!("PUT /api/v1/files/{name} HTTP/1.1\r\nAuthorization: Bearer the token\r\nContent-Length: {len}\r\n\r\n");
        // One byte every 50 ms: no single read waits long, and the request would take 2 s.
        let head: Vec<&[u8]> = b"GET /api/v1/health HTTP/1.1\r\nA: bcd\r\n\r\n".chunks(1).collect();
        assert_eq!(answer(&config, &head, gap), "HTTP/1.1 408 Request Timeout");
        let small = put("small.sc", 40);
        let body: Vec<&[u8]> = std::iter::once(small.as_bytes()).chain([b"x".as_slice(); 40]).collect();
        assert_eq!(answer(&config, &body, gap), "HTTP/1.1 408 Request Timeout");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing of it is kept");
        // 256 KiB in 0.8 s is over the slowest rate, so it may take longer than the 300 ms.
        let (large, piece) = (put("large.sc", 16 * (16 << 10)), vec![b'x'; 16 << 10]);
        let body: Vec<&[u8]> = std::iter::once(large.as_bytes()).chain([piece.as_slice(); 16]).collect();
        assert_eq!(answer(&config, &body, gap), "HTTP/1.1 200 OK");
        assert_eq!(std::fs::metadata(dir.join("large.sc")).unwrap().len(), 256 << 10);

        // The sign-in forms are read before anyone is known: no trickling there either.
        config.people = Some(People {
            proxy: None,
            #[cfg(feature = "teams")]
            oidc: None,
            trusted: Vec::new(),
            access: access::Access::default(),
            tokens: auth::Tokens::open(&state).unwrap(),
            audit: state.join(AUDIT_FILE),
            access_file: None,
            oauth: oauth::OAuth::default(),
        });
        for path in ["/oauth/token", "/oauth/revoke", "/oauth/device_authorization"] {
            let form = format!("POST {path} HTTP/1.1\r\nHost: h\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 200\r\n\r\n");
            let body: Vec<&[u8]> = std::iter::once(form.as_bytes()).chain([b"x".as_slice(); 200]).collect();
            let started = std::time::Instant::now();
            let got = answer(&config, &body, gap);
            assert!(started.elapsed() < Duration::from_secs(5), "{path} waited for all of it: {got}");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_connection_that_panics_gives_its_place_back() {
        let open = Arc::new(AtomicUsize::new(1));
        let place = Place(Arc::clone(&open));
        let died = std::thread::spawn(move || {
            let _place = place;
            std::panic::resume_unwind(Box::new("a bug"));
        });
        assert!(died.join().is_err());
        assert_eq!(open.load(Ordering::SeqCst), 0);
    }
}
