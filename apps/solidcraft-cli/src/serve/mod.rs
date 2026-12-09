//! `solidcraft-cli serve`: the server edition (docs/server-edition.md). One process offers MCP
//! over the streamable-HTTP transport (`/mcp`), the data folder over a small HTTP API
//! (`/api/v1/files`) and, with `--web DIR`, the browser app from the same origin. Every request
//! but the app's files and `/api/v1/health` needs the token; every file call is confined to the
//! data folder. Plain HTTP on loopback by default: TLS is the reverse proxy's, or serve's own with
//! `--tls-cert`/`--acme-domain` (SolidCraft Server, docs/solidcraft-server.md).

// Without Teams, the helpers only it calls (token and session revocation, query strings) sit unused.
#![cfg_attr(not(feature = "teams"), allow(dead_code))]

mod access;
mod auth;
mod files;
mod http;
mod jobs;
mod mcp;
#[cfg(feature = "server")]
mod oidc;
mod settings;
#[cfg(feature = "teams")]
mod teams;
#[cfg(feature = "server")]
mod tls;
mod web;

use std::io::Write as _;
use std::net::{SocketAddr, TcpListener, TcpStream};

#[cfg(feature = "server")]
use tls::Stream;
/// A connection (plain HTTP only in a build without the `server` feature).
#[cfg(not(feature = "server"))]
type Stream = TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use solidcraft_engine::io::vfs::PathScope;

use auth::{Identity, Source, digest};
use http::{Head, HttpError, Response};

/// Where the server listens unless `--listen` says otherwise: this computer only.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
/// The token's environment variable.
pub const TOKEN_ENV: &str = "SOLIDCRAFT_SERVE_TOKEN";
/// The shortest token accepted.
pub const MIN_TOKEN: usize = 32;
const MAX_TOKEN: usize = 1024;
/// Connections served at once; more are told to come back.
const MAX_CONNECTIONS: usize = 64;
/// How long a client has for each read and write.
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// What a refused token costs the caller.
const REFUSAL_WAIT: Duration = Duration::from_millis(250);
const DEFAULT_MAX_UPLOAD: u64 = 256 << 20;
/// The largest JSON body of a token call.
const MAX_SMALL_BODY: u64 = 4096;

pub const USAGE: &str = "  solidcraft-cli serve --dir FOLDER|DESIGN.sc [--listen 127.0.0.1:8787] [--web DIR] [--token-file FILE | --no-token] [--max-sessions 4] [--session-idle 30]\n                      [--max-upload 256MB] [--allow-origin ORIGIN]... [--allow-plugins] [--param-check off|warn|strict] [--compact] [--all-tools]\n      (the server edition, docs/server-edition.md: MCP over HTTP at /mcp, the folder at /api/v1/ and, with --web,\n       the browser app; --dir is any folder (a git checkout too; saves go in place) or a design to open in it; the\n       token comes from SOLIDCRAFT_SERVE_TOKEN or --token-file, at least 32 characters, sent as `Authorization: Bearer\n       TOKEN`; --no-token only on 127.0.0.1; plain HTTP, so use a TLS reverse proxy or `tailscale serve` off this computer)\n  solidcraft-cli serve --auth proxy --dir FOLDER --access FILE --state DIR --proxy-secret-file FILE [--user-header X-Forwarded-Email]\n                      [--groups-header X-Forwarded-Groups] [--trusted-proxy IP]... [--user-sessions 2] ...\n      (several people: they sign in at a reverse proxy (oauth2-proxy), which names them in --user-header and proves itself\n       with the secret; --access grants folders, each person writes users/<them>/; agents use personal access tokens a\n       signed-in person makes; SOLIDCRAFT_SERVE_TOKEN, if set, is an admin token)\n  solidcraft-cli serve --auth oidc --dir FOLDER --state DIR --oidc-issuer URL --oidc-client-id ID [--oidc-client-secret-file FILE]\n                      --oidc-redirect-url https://HOST/auth/callback... --oidc-email-domain DOMAIN|*... [--oidc-groups-claim groups]\n                      [--oidc-scope S]... [--oidc-session-hours 12] [--signup-domain DOMAIN]... ...\n      (SolidCraft Server, docs/solidcraft-server.md: several people sign in here through an OpenID Connect provider,\n       no proxy needed; the rest as with --auth proxy)\n  ... [--tls-cert FILE --tls-key FILE | --acme-domain HOST... [--acme-directory URL] [--acme-contact EMAIL]... [--acme-ca-file FILE]]\n      (serve's own TLS: a certificate from files (read again when renewed), or from an ACME CA through TLS-ALPN-01 on\n       this port; --acme-domain keeps its account and certificates in --state)\n  ... [--history-every MINUTES [--history-author \"NAME <EMAIL>\"]] [--import-command PROGRAM [--import-arg ARG]... --import-ext EXT...\n       [--import-from DIR] [--import-to DIR] [--import-every 30] [--import-timeout 900]] [--jobs-lock FILE]\n      (background jobs: commit every change when --dir is a git checkout; convert other formats with an external program,\n       `{in}` and `{out}` in its arguments)\n  solidcraft-cli serve --config FILE [flags]   the settings in TOML (apps/solidcraft-cli/server/server.toml); flags override it\n  solidcraft-cli serve install                 this program, a systemd unit and /etc/solidcraft/server.toml (as root)\n  solidcraft-cli serve health [URL]            whether a server answers /api/v1/health (a container's health check)\n";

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
    "--config",
    "--oidc-issuer",
    "--oidc-client-id",
    "--oidc-client-secret-file",
    "--oidc-redirect-url",
    "--oidc-email-domain",
    "--oidc-groups-claim",
    "--oidc-scope",
    "--oidc-session-hours",
    "--tls-cert",
    "--tls-key",
    "--acme-domain",
    "--acme-directory",
    "--acme-contact",
    "--acme-ca-file",
    "--history-every",
    "--history-author",
    "--jobs-lock",
    "--import-command",
    "--import-arg",
    "--import-from",
    "--import-to",
    "--import-ext",
    "--import-every",
    "--import-timeout",
    "--signup-domain",
];
const SWITCHES: &[&str] = &["--all-tools", "--allow-plugins", "--compact", "--no-token", "--teams", "--no-teams"];
/// The largest JSON body of a Teams call.
#[cfg(feature = "teams")]
const MAX_TEAMS_BODY: u64 = 1 << 20;

/// Several people (`--auth proxy`).
/// How people sign in.
enum SignIn {
    /// At a reverse proxy, which names them in a header (`--auth proxy`).
    Proxy(auth::Proxy),
    /// Here, through an OpenID Connect provider (`--auth oidc`).
    #[cfg(feature = "server")]
    Oidc(Box<oidc::Oidc>),
}

struct People {
    sign_in: SignIn,
    access: access::Access,
    tokens: auth::Tokens,
    /// `--state DIR/audit.log`: one JSON line per change anyone makes.
    audit: std::path::PathBuf,
    /// `--access FILE`, if given.
    #[cfg_attr(not(feature = "teams"), allow(dead_code))]
    access_file: Option<String>,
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
    max_upload: u64,
    /// The design `--dir` named, relative to the folder: the browser app opens it at start.
    open: Option<String>,
    /// SolidCraft Teams (`--auth proxy`, unless `--no-teams`).
    #[cfg(feature = "teams")]
    teams: Option<teams::Teams>,
    /// Serve's own TLS (`--tls-cert` or `--acme-domain`).
    #[cfg(feature = "server")]
    tls: Option<tls::Tls>,
}

impl Config {
    /// People sign in here (`--auth oidc`).
    #[cfg(feature = "server")]
    fn oidc(&self) -> Option<&oidc::Oidc> {
        match &self.people.as_ref()?.sign_in {
            SignIn::Oidc(o) => Some(o),
            SignIn::Proxy(_) => None,
        }
    }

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
    if args.first().map(String::as_str) == Some("install") {
        return settings::install(args.get(1..).unwrap_or(&[]));
    }
    #[cfg(feature = "server")]
    if args.first().map(String::as_str) == Some("health") {
        return match args.get(1) {
            Some(url) => health(url),
            // The container's port, whether it speaks TLS or not. Plain HTTP first: a TLS server
            // refuses it at once, while a plain one would wait for a request a TLS hello never ends.
            None => health("http://127.0.0.1:8443").or_else(|_| health("https://127.0.0.1:8443")),
        };
    }
    let merged = settings::with_config_file(args, OPTIONS, SWITCHES)?;
    let args = merged.as_slice();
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
    let (proxy_mode, oidc_mode) = match one("--auth")? {
        None | Some("token") => (false, false),
        Some("proxy") => (true, false),
        Some("oidc") if cfg!(feature = "server") => (true, true),
        Some("oidc") => return Err("serve: --auth oidc: this build has no SolidCraft Server (the `server` cargo feature)".into()),
        Some(other) => {
            return Err(format!(
                "serve: --auth {other}: `token` (one token, the default), `proxy` (several people, signed in at a proxy) or `oidc` (several people, signed in here)"
            ));
        }
    };
    let only = |flags: &[&str], wanted: bool, mode: &str| -> Result<(), String> {
        match flags.iter().find(|f| !wanted && args.iter().any(|a| a == **f)) {
            Some(f) => Err(format!("serve: {f} is for --auth {mode}")),
            None => Ok(()),
        }
    };
    only(&["--proxy-secret-file", "--user-header", "--groups-header", "--trusted-proxy"], proxy_mode && !oidc_mode, "proxy")?;
    let oidc_flags = OPTIONS.iter().copied().filter(|o| o.starts_with("--oidc-")).collect::<Vec<_>>();
    only(&oidc_flags, oidc_mode, "oidc")?;
    if args.iter().any(|a| a == "--teams") && !proxy_mode {
        return Err("serve: --teams is for several people: add --auth proxy".into());
    }
    if args.iter().any(|a| a == "--teams") && args.iter().any(|a| a == "--no-teams") {
        return Err("serve: give --teams or --no-teams, not both".into());
    }
    let teams_on = cfg!(feature = "teams") && proxy_mode && !args.iter().any(|a| a == "--no-teams");
    if args.iter().any(|a| a == "--teams") && !cfg!(feature = "teams") {
        return Err("serve: this build has no Teams (the `teams` cargo feature)".into());
    }
    if !teams_on && args.iter().any(|a| a == "--signup-domain") {
        return Err("serve: --signup-domain is for Teams (--auth proxy or oidc, without --no-teams)".into());
    }
    let people_flags = ["--access"];
    if !proxy_mode && let Some(f) = people_flags.iter().find(|f| args.iter().any(|a| a == *f)) {
        return Err(format!("serve: {f} is for several people: add --auth proxy"));
    }
    let token = if proxy_mode {
        if args.iter().any(|a| a == "--no-token") {
            return Err("serve: --no-token and --auth proxy: people sign in at the proxy, so there is no token to leave out".into());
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
    let number = |name: &str, default: u64, max: u64| -> Result<u64, String> {
        match one(name)? {
            None => Ok(default),
            Some(v) => v.parse::<u64>().ok().filter(|n| (1..=max).contains(n)).ok_or_else(|| format!("serve: {name} wants a number from 1 to {max}")),
        }
    };
    let max_sessions = number("--max-sessions", 4, 256)? as usize;
    let per_user = if proxy_mode { number("--user-sessions", 2, 256)? as usize } else { max_sessions };
    let people = if proxy_mode {
        let mode = if oidc_mode { "oidc" } else { "proxy" };
        let need = |name: &str| one(name)?.ok_or_else(|| format!("serve: --auth {mode} needs {name}"));
        let sign_in = if oidc_mode {
            oidc_sign_in(args, std::path::Path::new(need("--state")?))?
        } else {
            let secret = read_secret(need("--proxy-secret-file")?)?;
            let trusted = match crate::flags(args, "--trusted-proxy") {
                t if t.is_empty() => vec![std::net::Ipv4Addr::LOCALHOST.into(), std::net::Ipv6Addr::LOCALHOST.into()],
                t => {
                    t.iter().map(|ip| ip.parse().map_err(|_| format!("serve: --trusted-proxy {ip}: an IP address"))).collect::<Result<_, String>>()?
                }
            };
            let header = |name: &str, default: &str| -> Result<String, String> {
                let h = one(name)?.unwrap_or(default).to_ascii_lowercase();
                if h.is_empty() || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || h == "authorization" || h == auth::SECRET_HEADER {
                    return Err(format!("serve: {name} {h}: a header name"));
                }
                Ok(h)
            };
            SignIn::Proxy(auth::Proxy {
                secret: digest(&secret),
                user_header: header("--user-header", auth::DEFAULT_USER_HEADER)?,
                groups_header: header("--groups-header", auth::DEFAULT_GROUPS_HEADER)?,
                trusted,
            })
        };
        let state = std::path::PathBuf::from(need("--state")?);
        let access_file = if teams_on { one("--access")? } else { Some(need("--access")?) };
        let access = match access_file {
            Some(f) => access::Access::load(f).map_err(|e| format!("serve: {e}"))?,
            None => access::Access::default(),
        };
        let tokens = auth::Tokens::open(&state).map_err(|e| format!("serve: {e}"))?;
        tokens.resolve_users(|user| access.resolve(user));
        Some(People { sign_in, access, tokens, audit: state.join(AUDIT_FILE), access_file: access_file.map(str::to_string) })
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
    // recovery folder, no home folder, no `--allow-any-path`.
    let scope = solidcraft_mcp::agent_scope_with(None, [store.root().to_path_buf()]);
    // Agents may name designs relative to the data folder.
    std::env::set_current_dir(store.root()).map_err(|e| format!("serve: {}: {e}", store.root().display()))?;
    let session_config =
        mcp::SessionConfig { scope, options, param_check, plugins, idle, max_sessions, per_user, open: open.as_ref().map(|n| store.root().join(n)) };
    if let Some(p) = &people
        && std::fs::canonicalize(p.tokens.dir()).is_ok_and(|state| state.starts_with(store.root()))
    {
        return Err("serve: --state must be outside --dir: the tokens would be in the data folder".into());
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
            let domains: Vec<String> = crate::flags(args, "--signup-domain").iter().map(|d| d.to_string()).collect();
            if !domains.is_empty() {
                t.set_signup_domains(&domains).map_err(|e| format!("serve: {e}"))?;
            }
            Some(t)
        }
        _ => None,
    };
    let _ = teams_on;
    #[cfg(feature = "server")]
    let tls = server_tls(args)?;
    #[cfg(not(feature = "server"))]
    if let Some(f) = ["--tls-cert", "--tls-key", "--acme-domain"].iter().find(|f| args.iter().any(|a| a == **f)) {
        return Err(format!("serve: {f} needs the `server` cargo feature"));
    }
    start_jobs(args, store.root())?;
    let site = match site {
        Some(s) => Some(s),
        None => web::Site::embedded(),
    };
    let config = Arc::new(Config {
        #[cfg(feature = "server")]
        tls,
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
        max_upload,
    });
    let listener = TcpListener::bind(listen).map_err(|e| format!("serve: could not listen on {listen}: {e}"))?;
    let local = listener.local_addr().map_err(|e| format!("serve: {e}"))?;
    #[cfg(feature = "server")]
    let scheme = if config.tls.is_some() { "https" } else { "http" };
    #[cfg(not(feature = "server"))]
    let scheme = "http";
    if !local.ip().is_loopback() && scheme == "http" {
        solidcraft_engine::note!(
            "solidcraft serve: listening beyond this computer; the server speaks plain HTTP, so reach it through a TLS reverse proxy"
        );
    }
    // Tests and scripts read this line for the port (`--listen 127.0.0.1:0`).
    solidcraft_engine::note!(
        "solidcraft serve: listening on {scheme}://{local} (folder {}{}{}{}{})",
        config.store.root().display(),
        config.open.as_deref().map(|n| format!(", opening {n}")).unwrap_or_default(),
        match (&config.people, config.token_digest) {
            (Some(p), _) if config.teams_on() && matches!(p.sign_in, SignIn::Proxy(_)) => ", several people (--auth proxy), Teams at /teams",
            (Some(p), _) if matches!(p.sign_in, SignIn::Proxy(_)) => ", several people (--auth proxy)",
            (Some(_), _) if config.teams_on() => ", several people (--auth oidc), Teams at /teams",
            (Some(_), _) => ", several people (--auth oidc)",
            (None, None) => ", no token: this computer only",
            (None, Some(_)) => "",
        },
        if config.site.is_some() { ", browser app at /" } else { ", no browser app (--web DIR)" },
        if plugins { ", plugins on" } else { "" }
    );
    let _ = std::io::stderr().flush();
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            let mut stream = stream;
            let _ = Response::error(&HttpError::new(503, "too many connections; try again")).write_to(&mut stream, false);
            continue;
        }
        let (config, done) = (Arc::clone(&config), Arc::clone(&open));
        let spawned = std::thread::Builder::new().name("serve-connection".into()).spawn(move || {
            connection(&config, stream);
            done.fetch_sub(1, Ordering::SeqCst);
        });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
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

/// The proxy's shared secret from `path`: its first line, at least [`MIN_TOKEN`] characters.
fn read_secret(path: &str) -> Result<String, String> {
    read_secret_file("--proxy-secret-file", path, MIN_TOKEN)
}

/// A secret from the file `flag` names: its first line, at least `min` visible characters.
fn read_secret_file(flag: &str, path: &str, min: usize) -> Result<String, String> {
    let bytes = solidcraft_engine::io::vfs::read(path, 64 << 10).map_err(|e| format!("serve: {flag} {path}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("serve: {flag} {path}: not text"))?;
    let secret = text.lines().next().unwrap_or("").trim().to_string();
    if secret.chars().count() < min || secret.len() > MAX_TOKEN || secret.chars().any(|c| c.is_control() || c == ' ') {
        return Err(format!("serve: {flag} {path}: at least {min} visible characters, such as `openssl rand -hex 32`"));
    }
    Ok(secret)
}

/// `--auth oidc`: the provider's settings, checked.
#[cfg(feature = "server")]
fn oidc_sign_in(args: &[String], state: &std::path::Path) -> Result<SignIn, String> {
    let all = |name: &str| crate::flags(args, name).iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let one = |name: &str| all(name).into_iter().next();
    let need = |name: &str| one(name).ok_or_else(|| format!("serve: --auth oidc needs {name}"));
    let hours = match one("--oidc-session-hours") {
        None => 12,
        Some(h) => h.parse::<u64>().ok().filter(|h| (1..=24 * 90).contains(h)).ok_or("serve: --oidc-session-hours wants 1 to 2160")?,
    };
    let scopes = match all("--oidc-scope") {
        s if s.is_empty() => vec!["email".to_string(), "profile".to_string(), "groups".to_string()],
        s => s,
    };
    let settings = oidc::Settings {
        issuer: need("--oidc-issuer")?,
        client_id: need("--oidc-client-id")?,
        client_secret: one("--oidc-client-secret-file").map(|f| read_secret_file("--oidc-client-secret-file", &f, 1)).transpose()?,
        redirect_urls: all("--oidc-redirect-url"),
        email_domains: all("--oidc-email-domain"),
        groups_claim: one("--oidc-groups-claim").unwrap_or_else(|| "groups".into()),
        scopes,
        session_hours: hours,
    };
    Ok(SignIn::Oidc(Box::new(oidc::Oidc::new(settings, state).map_err(|e| format!("serve: {e}"))?)))
}

#[cfg(not(feature = "server"))]
fn oidc_sign_in(_: &[String], _: &std::path::Path) -> Result<SignIn, String> {
    Err("serve: --auth oidc needs the `server` cargo feature".into())
}

/// Who `head` is from (`peer` the address it came from), or why it is refused. `mcp`: a call to
/// `/mcp`, which only a token opens (agents; a proxy may let it through without signing in).
fn identify(config: &Config, head: &Head, peer: std::net::IpAddr, mcp: bool) -> Result<Identity, HttpError> {
    let unauthorized = || HttpError::new(401, "send the server's token as `Authorization: Bearer TOKEN`");
    let bearer = auth::bearer(head).map_err(|()| unauthorized())?;
    let Some(people) = &config.people else {
        let Some(want) = &config.token_digest else {
            // `--no-token` listens on loopback only; a page that reached it through a rebound DNS
            // name still sends that name as Host, so only this computer's own names pass.
            return if head.header("host").is_some_and(loopback_host) { Ok(Identity::owner()) } else { Err(unauthorized()) };
        };
        return match bearer {
            Some(token) if auth::same(&digest(token), want) => Ok(Identity::owner()),
            _ => Err(unauthorized()),
        };
    };
    if let Some(token) = bearer {
        if config.token_digest.as_ref().is_some_and(|want| auth::same(&digest(token), want)) {
            return Ok(Identity { id: "admin".into(), email: None, source: Source::Token, groups: Vec::new() });
        }
        #[cfg_attr(not(feature = "teams"), allow(unused_mut))]
        let mut who = people.tokens.find(token).ok_or_else(|| HttpError::new(401, "that token is not one of this server's (or it expired)"))?;
        // With Teams a token's person is checked, and their roles resolved, on every request.
        #[cfg(feature = "teams")]
        if let Some(t) = &config.teams {
            who.groups = t.token_user(&who.id)?;
        }
        return Ok(who);
    }
    if mcp {
        return Err(HttpError::new(
            401,
            "agents send a personal access token as `Authorization: Bearer TOKEN` (make one in the app's Files on this server)",
        ));
    }
    let found = match &people.sign_in {
        SignIn::Proxy(p) => p.person(head, peer)?,
        #[cfg(feature = "server")]
        SignIn::Oidc(o) => o.person(head),
    };
    let mut who = found.ok_or_else(|| HttpError::new(401, "sign in through this server's address"))?;
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        who.id = t.sign_in(config.store.root(), &who.id, &who.groups)?;
        return Ok(who);
    }
    who.id = people.access.resolve(&who.id);
    Ok(who)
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

fn connection(config: &Config, tcp: TcpStream) {
    let _ = tcp.set_read_timeout(Some(IO_TIMEOUT));
    let _ = tcp.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(peer) = tcp.peer_addr().map(|a| a.ip()) else { return };
    #[cfg(feature = "server")]
    let mut stream = match &config.tls {
        None => Stream::Plain(tcp),
        Some(t) => match t.accept(tcp) {
            Ok(Some(s)) => s,
            // The CA's challenge was answered, or the handshake failed: nothing more to say.
            Ok(None) | Err(_) => return,
        },
    };
    #[cfg(not(feature = "server"))]
    let mut stream = tcp;
    let head = match http::read_head(&mut stream) {
        Ok(Some(head)) => head,
        Ok(None) => return,
        Err(e) => {
            let _ = Response::error(&e).write_to(&mut stream, false);
            return;
        }
    };
    let head_only = head.method == "HEAD";
    let response = route(config, &head, peer, &mut stream).unwrap_or_else(|e| Response::error(&e));
    let _ = response.write_to(&mut stream, head_only);
    #[cfg(feature = "server")]
    stream.finish();
    #[cfg(not(feature = "server"))]
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

/// `serve health [URL]`: whether the server at URL answers `/api/v1/health` (a container's health
/// check, with no curl in the image). The certificate isn't checked: it's this machine asking itself.
#[cfg(feature = "server")]
fn health(base: &str) -> Result<(), String> {
    let tls = ureq::tls::TlsConfig::builder()
        .disable_verification(true)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let agent: ureq::Agent =
        ureq::Agent::config_builder().tls_config(tls).http_status_as_error(false).timeout_global(Some(Duration::from_secs(2))).build().into();
    let url = format!("{}/api/v1/health", base.trim_end_matches('/'));
    match agent.get(&url).call() {
        Ok(r) if r.status() == 200 => Ok(()),
        Ok(r) => Err(format!("serve health: {url} answered {}", r.status())),
        Err(e) => Err(format!("serve health: {url}: {e}")),
    }
}

/// `--tls-cert`/`--tls-key` or `--acme-domain`: serve's own TLS.
#[cfg(feature = "server")]
fn server_tls(args: &[String]) -> Result<Option<tls::Tls>, String> {
    let one = |name: &str| crate::flags(args, name).first().copied();
    let acme_domains: Vec<String> = crate::flags(args, "--acme-domain").iter().map(|d| d.to_ascii_lowercase()).collect();
    match (one("--tls-cert"), one("--tls-key"), acme_domains.is_empty()) {
        (None, None, true) => {
            if let Some(f) = ["--acme-directory", "--acme-contact", "--acme-ca-file"].iter().find(|f| one(f).is_some()) {
                return Err(format!("serve: {f} is for --acme-domain"));
            }
            Ok(None)
        }
        (Some(c), Some(k), true) => tls::Tls::files(std::path::Path::new(c), std::path::Path::new(k)).map(Some).map_err(|e| format!("serve: {e}")),
        (None, None, false) => {
            let state = one("--state").ok_or("serve: --acme-domain needs --state DIR, where the account key and certificates are kept")?;
            let contact = crate::flags(args, "--acme-contact")
                .iter()
                .map(|c| if c.starts_with("mailto:") { c.to_string() } else { format!("mailto:{c}") })
                .collect();
            tls::Tls::acme(tls::Acme {
                domains: acme_domains,
                directory: one("--acme-directory").map(str::to_string),
                contact,
                ca_file: one("--acme-ca-file").map(str::to_string),
                cache: std::path::Path::new(state).join("acme"),
            })
            .map(Some)
            .map_err(|e| format!("serve: {e}"))
        }
        (_, _, false) => Err("serve: give --tls-cert and --tls-key, or --acme-domain, not both".into()),
        _ => Err("serve: --tls-cert and --tls-key go together".into()),
    }
}

/// The background jobs asked for (`--history-every`, `--import-command`).
fn start_jobs(args: &[String], root: &std::path::Path) -> Result<(), String> {
    let one = |name: &str| crate::flags(args, name).first().copied();
    let minutes = |name: &str, default: u64| -> Result<Duration, String> {
        let m = match one(name) {
            None => default,
            Some(v) => {
                v.parse::<u64>().ok().filter(|m| (1..=7 * 24 * 60).contains(m)).ok_or_else(|| format!("serve: {name} wants minutes, 1 to 10080"))?
            }
        };
        Ok(Duration::from_secs(m * 60))
    };
    let lock = one("--jobs-lock").map(std::path::PathBuf::from);
    if one("--history-every").is_some() {
        jobs::History {
            dir: root.to_path_buf(),
            every: minutes("--history-every", 5)?,
            author: one("--history-author").unwrap_or("SolidCraft server <solidcraft@localhost>").to_string(),
            lock: lock.clone(),
        }
        .start()
        .map_err(|e| format!("serve: {e}"))?;
    } else if one("--history-author").is_some() {
        return Err("serve: --history-author is for --history-every".into());
    }
    match one("--import-command") {
        Some(program) => {
            let state = one("--state").ok_or("serve: --import-command needs --state DIR, where what was converted is kept")?;
            let mut command = vec![program.to_string()];
            command.extend(crate::flags(args, "--import-arg").iter().map(|a| a.to_string()));
            if command.len() == 1 {
                command.extend(["{in}".to_string(), "{out}".to_string()]);
            }
            let from = one("--import-from").unwrap_or("").to_string();
            let timeout = match one("--import-timeout") {
                None => Duration::from_secs(900),
                Some(v) => Duration::from_secs(
                    v.parse::<u64>().ok().filter(|s| (1..=24 * 3600).contains(s)).ok_or("serve: --import-timeout wants seconds, 1 to 86400")?,
                ),
            };
            jobs::Import {
                root: root.to_path_buf(),
                to: one("--import-to").map_or_else(|| from.clone(), str::to_string),
                from,
                exts: crate::flags(args, "--import-ext").iter().map(|e| e.trim_start_matches('.').to_ascii_lowercase()).collect(),
                command,
                every: minutes("--import-every", 30)?,
                timeout,
                ledger: std::path::Path::new(state).join(jobs::LEDGER),
                lock,
            }
            .start()
            .map_err(|e| format!("serve: {e}"))
        }
        None => match ["--import-arg", "--import-from", "--import-to", "--import-ext", "--import-every", "--import-timeout"]
            .iter()
            .find(|f| one(f).is_some())
        {
            Some(f) => Err(format!("serve: {f} is for --import-command")),
            None => Ok(()),
        },
    }
}

fn route(config: &Config, head: &Head, peer: std::net::IpAddr, stream: &mut Stream) -> Result<Response, HttpError> {
    let path = head.path.as_str();
    let method = head.method.as_str();
    if path == "/api/v1/health" {
        // Says nothing else with one token; with several people, the app needs to know not to ask.
        // `proxy` tells the app people sign in in front of it (no token to ask for), whichever way.
        #[cfg(feature = "server")]
        let health = match (&config.people, config.oidc()) {
            (Some(_), Some(_)) => json!({"ok": true, "auth": "proxy", "sign_in": "oidc"}),
            (Some(_), None) => json!({"ok": true, "auth": "proxy"}),
            (None, _) => json!({"ok": true}),
        };
        #[cfg(not(feature = "server"))]
        let health = if config.people.is_some() { json!({"ok": true, "auth": "proxy"}) } else { json!({"ok": true}) };
        return match method {
            "GET" | "HEAD" => Ok(Response::json(200, &health)),
            _ => Err(HttpError::new(405, "GET only")),
        };
    }
    let api = path == "/mcp" || path.starts_with("/mcp/") || path == "/api" || path.starts_with("/api/");
    #[cfg(feature = "server")]
    if let Some(o) = config.oidc() {
        // The app's own sign-out link (oauth2-proxy's address) ends a session here too.
        if path == "/auth/logout" || path == "/oauth2/sign_out" {
            return o.logout(head);
        }
        if path == "/auth/login" || path == "/auth/callback" {
            if method != "GET" {
                return Err(HttpError::new(405, "GET only"));
            }
            let answer = if path == "/auth/login" { o.login(head) } else { o.callback(head) };
            if let (Err(e), Some(people)) = (&answer, &config.people) {
                let who = Identity { id: "-".into(), email: None, source: Source::Proxy, groups: Vec::new() };
                audit(&people.audit, &who, method, path, e.status);
            }
            return answer;
        }
        // The app's pages need a sign-in, as they do behind a sign-in proxy.
        if !api && o.person(head).is_none() {
            if method != "GET" && method != "HEAD" {
                return Err(HttpError::new(401, "sign in first"));
            }
            let mut back = percent_encode(&oidc::local_path(&head.path));
            if !head.query.is_empty() {
                let q: Vec<String> = head.query.iter().map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v))).collect();
                back = format!("{back}?{}", q.join("&"));
            }
            let to = format!("/auth/login?rd={}", percent_encode(&back));
            return Ok(Response::empty(302).with("Location", to).with("Cache-Control", "no-store"));
        }
    }
    if !api {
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
    let mcp_call = path == "/mcp" || path.starts_with("/mcp/");
    let who = match identify(config, head, peer, mcp_call) {
        Ok(who) => who,
        Err(e) => {
            std::thread::sleep(REFUSAL_WAIT);
            return Err(e);
        }
    };
    // With Teams, a browser's state-changing call must say where it came from: the proxy's cookie
    // is sent by the browser on its own, so a page elsewhere could otherwise post here.
    #[cfg(feature = "server")]
    let cookie_session = config.oidc().is_some();
    #[cfg(not(feature = "server"))]
    let cookie_session = false;
    if (config.teams_on() || cookie_session) && who.source == Source::Proxy && method != "GET" && method != "HEAD" {
        let same_site = head.header("sec-fetch-site") == Some("same-origin");
        if !(same_site || (head.header("origin").is_some() && origin_allowed(config, head))) {
            return Err(HttpError::new(403, "a change from a browser must come from this server's own pages (Origin)").with_code("origin"));
        }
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
                Source::Pat if mcp_call => "mcp",
                Source::Pat => "api",
                Source::Token => "token",
            },
            token: who.source == Source::Token,
            admin_tools: match who.source {
                Source::Pat => bearer.is_some_and(|b| config.people.as_ref().is_some_and(|p| p.tokens.has_admin_tools(b))),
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
                audit(&people.audit, &who, method, path, answer.as_ref().map_or_else(|e| e.status, |r| r.status));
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
        audit(&people.audit, &who, method, path, answer.as_ref().map_or_else(|e| e.status, |r| r.status));
    }
    answer
}

/// `s` with everything but unreserved characters and `/` percent-encoded, for a query value.
#[cfg(feature = "server")]
fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Appends who changed what to the audit log; a log that can't be written doesn't stop the change.
fn audit(file: &std::path::Path, who: &Identity, method: &str, path: &str, status: u16) {
    use std::io::Write;
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let line =
        json!({"time": time, "user": who.id, "email": who.email, "source": who.source.name(), "method": method, "path": path, "status": status});
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{line}");
    }
}

#[allow(clippy::too_many_arguments)]
fn answer(
    config: &Config,
    head: &Head,
    stream: &mut Stream,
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
                "user": {"id": who.id, "email": who.email, "name": display_name(config, &who.id), "source": who.source.name(), "admin": reach.admin, "home": reach.home, "write": reach.write, "read": reach.read, "view": reach.view},
            }),
        )),
        ("GET" | "HEAD", "/api/v1/files") => Ok(config.store.list(scope)),
        (_, p) if p == "/api/v1/tokens" || p.starts_with("/api/v1/tokens/") => tokens(config, who, head, stream),
        (_, p) if p == "/api/v1/folder" || p.starts_with("/api/v1/folder/") => {
            let rel = p.strip_prefix("/api/v1/folder").unwrap_or("").trim_start_matches('/');
            match method {
                "GET" | "HEAD" => config.store.folder(scope, rel),
                "PUT" => config.store.make_folder(scope, rel),
                _ => Err(HttpError::new(405, "GET to list, PUT to make a folder")),
            }
        }
        (_, p) if p.starts_with("/api/v1/files/") => {
            let rel = p.strip_prefix("/api/v1/files/").unwrap_or("");
            match method {
                "GET" | "HEAD" => config.store.get(scope, rel),
                "PUT" => config.store.put(scope, rel, head, stream, config.max_upload),
                "DELETE" => config.store.delete(scope, rel, head, None),
                _ => Err(HttpError::new(405, "GET, PUT or DELETE")),
            }
        }
        _ => Err(HttpError::new(404, "no such API call (see docs/server-edition.md)")),
    }
}

/// `/api/v1/tokens`: a signed-in person's personal access tokens for their agents. `GET` lists
/// them, `POST {"name"}` makes one (its secret shown this once), `DELETE /api/v1/tokens/{id}`
/// revokes one. Only someone signed in at the proxy manages them: a token can't make another.
fn tokens(config: &Config, who: &Identity, head: &Head, stream: &mut Stream) -> Result<Response, HttpError> {
    let Some(people) = &config.people else {
        return Err(HttpError::new(404, "personal access tokens are for several people (serve --auth proxy)"));
    };
    if who.source != Source::Proxy {
        return Err(HttpError::new(403, "sign in through the app to manage tokens; a token can't make or revoke one"));
    }
    let rest = head.path.strip_prefix("/api/v1/tokens").unwrap_or("").trim_start_matches('/');
    match (head.method.as_str(), rest) {
        ("GET", "") => Ok(Response::json(200, &people.tokens.list(&who.id))),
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

/// A person's display name, from the Teams directory or the access file.
fn display_name(config: &Config, id: &str) -> Option<String> {
    #[cfg(feature = "teams")]
    if let Some(t) = &config.teams {
        return t.name(id);
    }
    config.people.as_ref().and_then(|p| p.access.name(id).map(str::to_string))
}

/// `solidcraft-cli serve admin verify-audit --state DIR`: walk the Teams audit log's chain.
fn admin(args: &[String]) -> Result<(), String> {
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
    Err("serve admin: `verify-audit --state DIR` (the Teams audit log)".into())
}

/// The Teams calls (docs/teams-api.md), or `None` when the request is for the rest of serve.
#[cfg(feature = "teams")]
fn teams_answer(
    config: &Config,
    t: &teams::Teams,
    head: &Head,
    stream: &mut Stream,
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
        return Some(config.store.folder(&c.reach.list_scope(config.store.root(), &c.scope), rel));
    }
    if let Some(rel) = rest.strip_prefix("files/") {
        match method {
            "DELETE" => {
                let trash = |p: &std::path::Path| t.trash_file(p, rel, &c.id);
                return Some(config.store.delete(&c.scope, rel, head, Some(&trash)));
            }
            "PUT" => {
                let new = config.store.resolve(&c.scope, rel, true, true).map(|p| !p.exists()).unwrap_or(false);
                let saved = config.store.put(&c.scope, rel, head, stream, config.max_upload);
                if new && saved.is_ok() {
                    t.set_owner_if_new(rel, &c.id);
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
    if let Some(v) = head.header("if-match").and_then(|v| v.trim_matches('"').parse::<u64>().ok()) {
        args["_if_match"] = json!(v);
    }
    Some(t.call(&env, c, op, &args).map(|(status, v)| if status == 204 { Response::empty(204) } else { Response::json(status, &v) }))
}

/// `POST /mcp` with Teams: its tools run here, as the session's person; `tools/list` gains them.
#[cfg(feature = "teams")]
#[allow(clippy::too_many_arguments)]
fn teams_mcp(
    config: &Config,
    t: &teams::Teams,
    env: &teams::Env,
    head: &Head,
    stream: &mut Stream,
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
