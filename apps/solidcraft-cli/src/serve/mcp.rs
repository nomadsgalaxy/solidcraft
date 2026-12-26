//! MCP over the streamable-HTTP transport (`/mcp`): each session is the stdio server's own
//! `solidcraft_mcp::Server` over a headless session, on a thread of its own (a session is not
//! shared between threads). HTTP connections hand it one message at a time and wait for its reply.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use solidcraft_engine::io::vfs::PathScope;
use solidcraft_engine::schema::ParamCheck;

use super::http::{HttpError, Response};

/// A message for a session and where its reply goes (`None`: a notification, no reply).
type Job = (String, Sender<Option<String>>);

/// What every session is made with.
#[derive(Clone)]
pub struct SessionConfig {
    pub scope: PathScope,
    pub options: solidcraft_mcp::Options,
    pub param_check: ParamCheck,
    pub plugins: bool,
    pub idle: Duration,
    pub max_sessions: usize,
    /// Sessions one person may have at once (`--user-sessions`).
    pub per_user: usize,
    /// The design `serve --dir DESIGN.sc` named: each session starts with it open.
    pub open: Option<std::path::PathBuf>,
}

/// A session that has a thread: whose it is, and where its messages go.
struct Live {
    owner: String,
    /// `None`: ended, but its thread is still at work.
    tx: Option<Sender<Job>>,
    /// When it last got a message.
    used: Instant,
    /// The person's reach when it started: a session whose person's reach changed since ends,
    /// so a revoked share or a lowered role stops an agent on its next call.
    scope: PathScope,
}

/// The sessions that have a thread, by id.
type Table = Arc<Mutex<HashMap<String, Live>>>;

/// How long a new session waits for one that just ended to give up its place.
const ENDING_WAIT: Duration = Duration::from_secs(1);

/// The MCP sessions of this server.
pub struct Sessions {
    config: SessionConfig,
    live: Table,
}

/// A session's place among `--max-sessions` and its person's `--user-sessions`, given up when its
/// thread is done, however it ends.
struct Place {
    live: Table,
    id: String,
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Ok(mut l) = self.live.lock() {
            l.remove(&self.id);
        }
    }
}

/// End the session `id`: it takes no more requests, and keeps its place while it works.
fn end(live: &Table, id: &str) -> bool {
    live.lock().ok().and_then(|mut l| l.get_mut(id)?.tx.take()).is_some()
}

impl Sessions {
    pub fn new(config: SessionConfig) -> Self {
        Sessions { config, live: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// `POST /mcp` with `body` from `owner`, for the session `id` names (none for `initialize`,
    /// which starts one confined to `scope`). A session answers only the person who started it.
    pub fn post(&self, owner: &str, scope: &PathScope, id: Option<&str>, body: &[u8]) -> Result<Response, HttpError> {
        let text = std::str::from_utf8(body).map_err(|_| HttpError::new(400, "the body is not UTF-8 text"))?;
        let msg: Value = serde_json::from_str(text).map_err(|e| HttpError::new(400, format!("the body is not JSON: {e}")))?;
        let initialize = msg.get("method").and_then(Value::as_str) == Some("initialize");
        let (id, tx) = if initialize {
            self.start(owner, scope)?
        } else {
            let id = id.ok_or_else(|| HttpError::new(400, "send the Mcp-Session-Id header from the initialize reply"))?;
            let changed = self.live.lock().ok().and_then(|l| l.get(id).filter(|l| l.owner == owner).map(|l| &l.scope != scope)).unwrap_or(false);
            if changed {
                end(&self.live, id);
                return Err(HttpError::new(404, "your access changed, so this session ended; initialize again"));
            }
            let tx =
                self.lookup(owner, id).ok_or_else(|| HttpError::new(404, "no such session (it ended or the server restarted); initialize again"))?;
            (id.to_string(), tx)
        };
        // One line, as on stdio: the server's own size and batch checks apply.
        let line = msg.to_string();
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx.send((line, reply_tx)).is_err() {
            end(&self.live, &id);
            return Err(HttpError::new(404, "the session ended; initialize again"));
        }
        let reply = reply_rx.recv().map_err(|_| HttpError::new(500, "the session stopped while answering"))?;
        let response = match reply {
            Some(reply) => Response::new(200, "application/json", reply.into_bytes()).with("Cache-Control", "no-store"),
            None => Response::empty(202),
        };
        Ok(response.with("Mcp-Session-Id", id))
    }

    /// `DELETE /mcp`: end `owner`'s session. A call it is working on still finishes.
    pub fn delete(&self, owner: &str, id: Option<&str>) -> Result<Response, HttpError> {
        let id = id.ok_or_else(|| HttpError::new(400, "send the Mcp-Session-Id header of the session to end"))?;
        if self.lookup(owner, id).is_some() && end(&self.live, id) { Ok(Response::empty(204)) } else { Err(HttpError::new(404, "no such session")) }
    }

    /// `owner`'s session `id`: another person's is no session at all to them.
    fn lookup(&self, owner: &str, id: &str) -> Option<Sender<Job>> {
        let mut live = self.live.lock().ok()?;
        let l = live.get_mut(id).filter(|l| l.owner == owner)?;
        let tx = l.tx.clone()?;
        l.used = Instant::now();
        Some(tx)
    }

    /// Whether `owner` has session `id`.
    pub fn has(&self, owner: &str, id: &str) -> bool {
        self.lookup(owner, id).is_some()
    }

    /// Every session that takes requests: id, owner, seconds since its last message.
    pub fn list(&self) -> Vec<(String, String, u64)> {
        let Ok(live) = self.live.lock() else { return Vec::new() };
        live.iter().filter(|(_, s)| s.tx.is_some()).map(|(id, s)| (id.clone(), s.owner.clone(), s.used.elapsed().as_secs())).collect()
    }

    /// End every session of `owner` now; answers how many. Their unsaved work is gone.
    pub fn end_user(&self, owner: &str) -> usize {
        self.live.lock().map(|mut l| l.values_mut().filter(|s| s.owner == owner).filter_map(|s| s.tx.take()).count()).unwrap_or(0)
    }

    /// End session `id`, whoever's it is; answers its owner.
    pub fn end_id(&self, id: &str) -> Option<String> {
        let mut live = self.live.lock().ok()?;
        let s = live.get_mut(id)?;
        s.tx.take()?;
        Some(s.owner.clone())
    }

    /// A place for `owner`'s session `id`, confined to `scope`, or why there is none.
    fn claim(&self, owner: &str, scope: &PathScope, id: &str, tx: Sender<Job>) -> Result<Place, HttpError> {
        let until = Instant::now() + ENDING_WAIT;
        loop {
            let mut live = self.live.lock().map_err(|_| HttpError::new(500, "the session table is broken"))?;
            let mine = live.values().filter(|l| l.owner == owner).count();
            let (full, mine_full) = (live.len() >= self.config.max_sessions, mine >= self.config.per_user);
            if !full && !mine_full {
                live.insert(id.to_string(), Live { owner: owner.to_string(), tx: Some(tx), used: Instant::now(), scope: scope.clone() });
                return Ok(Place { live: Arc::clone(&self.live), id: id.to_string() });
            }
            // One that ended with nothing left to do is gone in a moment.
            let ending = live.values().any(|l| l.tx.is_none() && (!mine_full || l.owner == owner));
            if !ending || Instant::now() >= until {
                return Err(HttpError::new(
                    503,
                    if full {
                        format!("{} MCP sessions are open or finishing a call, the most this server takes; end one first", live.len())
                    } else {
                        format!("you have {mine} MCP sessions open or finishing a call, the most one person may; end one first")
                    },
                ));
            }
            drop(live);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A new session for `owner`, confined to `scope`, on a thread of its own.
    fn start(&self, owner: &str, scope: &PathScope) -> Result<(String, Sender<Job>), HttpError> {
        let id = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers for a session id"))?;
        let (tx, rx) = mpsc::channel::<Job>();
        let place = self.claim(owner, scope, &id, tx.clone())?;
        let mut config = self.config.clone();
        config.scope = scope.clone();
        let spawned = std::thread::Builder::new().name("mcp-session".into()).spawn(move || {
            // Dropped last, once the session and its design are gone.
            let held = place;
            let start = config.open.as_ref().map(|p| {
                solidcraft_engine::io::vfs::scoped(Some(config.scope.clone()), || crate::load_checked(&p.to_string_lossy(), config.param_check))
            });
            let mut headless = match start {
                Some(Ok(session)) => solidcraft_mcp::Headless::new(session),
                Some(Err(e)) => {
                    solidcraft_engine::note!("solidcraft serve: a new MCP session starts empty: {e}");
                    solidcraft_mcp::Headless::default()
                }
                None => solidcraft_mcp::Headless::default(),
            };
            headless.session.param_check = config.param_check;
            let backend = ServeBackend { inner: headless, plugins: config.plugins };
            let mut server = solidcraft_mcp::Server::new(Box::new(backend)).with_path_scope(Some(config.scope)).with_options(config.options);
            loop {
                match rx.recv_timeout(config.idle) {
                    Ok((line, reply)) => {
                        let _ = reply.send(server.handle_line(&line));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        end(&held.live, &held.id);
                        solidcraft_engine::note!(
                            "solidcraft serve: an MCP session ended after {} minutes without a request",
                            config.idle.as_secs() / 60
                        );
                        return;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        if let Err(e) = spawned {
            return Err(HttpError::new(503, format!("could not start a session: {e}")));
        }
        Ok((id, tx))
    }
}

/// A headless session with plugins refused unless the server allows them.
struct ServeBackend {
    inner: solidcraft_mcp::Headless,
    plugins: bool,
}

/// Whether `id` runs a plugin command, looked up as the engine does: it takes `Plugin.List` too.
fn is_plugin_command(id: &str) -> bool {
    solidcraft_engine::find_command(id).map_or(id, |c| c.id).starts_with("plugin.")
}

/// Whether a control call runs a plugin command anywhere in it (`execute`, a batch, a script).
pub fn names_plugin_command(params: &Value, depth: usize) -> bool {
    // Deeper than a request's JSON can be: never let it by unchecked.
    if depth > 128 {
        return true;
    }
    match params {
        Value::Object(o) => o.iter().any(|(k, v)| {
            (matches!(k.as_str(), "command" | "id") && v.as_str().is_some_and(is_plugin_command)) || names_plugin_command(v, depth + 1)
        }),
        Value::Array(a) => a.iter().any(|v| names_plugin_command(v, depth + 1)),
        _ => false,
    }
}

impl solidcraft_mcp::Backend for ServeBackend {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        if !self.plugins && matches!(method, "engine.execute" | "command" | "engine.batch" | "engine.script") && names_plugin_command(&params, 0) {
            return Err("plugins are off on this server (its operator can start it with --allow-plugins)".into());
        }
        self.inner.call(method, params)
    }
    fn supports_plugin_tools(&mut self) -> bool {
        self.plugins && self.inner.supports_plugin_tools()
    }
    fn has_ui(&self) -> bool {
        self.inner.has_ui()
    }
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn design_path(&self) -> Option<String> {
        self.inner.design_path()
    }
    fn in_process(&self) -> bool {
        self.inner.in_process()
    }
    fn notice(&self) -> Option<String> {
        self.inner.notice()
    }
    fn param_check(&self) -> ParamCheck {
        self.inner.param_check()
    }
}

/// The `info` reply's MCP part.
pub fn info(config: &SessionConfig) -> Value {
    json!({"path": "/mcp", "max_sessions": config.max_sessions, "per_user": config.per_user, "plugins": config.plugins})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_commands_are_found_wherever_a_call_names_them() {
        assert!(names_plugin_command(&json!({"command": "plugin.run", "params": {}}), 0));
        assert!(names_plugin_command(&json!({"commands": [{"command": "solid.box"}, {"command": "plugin.install"}]}), 0));
        assert!(names_plugin_command(&json!([{"id": "plugin.list"}]), 0));
        // The engine finds a command in any letter case and with spaces around it.
        assert!(names_plugin_command(&json!({"command": "Plugin.Install"}), 0));
        assert!(names_plugin_command(&json!({"commands": [{"command": " PLUGIN.run "}]}), 0));
        let nested = (0..20).fold(json!({"command": "plugin.run"}), |inner, _| json!({"commands": [{"command": "engine.batch", "params": inner}]}));
        assert!(names_plugin_command(&nested, 0), "however deep");
        assert!(!names_plugin_command(&json!({"command": "solid.box", "params": {"body_name": "plugin.x"}}), 0));
    }

    fn sessions(idle: Duration, max_sessions: usize, per_user: usize) -> Sessions {
        Sessions::new(SessionConfig {
            scope: PathScope::new([std::env::temp_dir()]),
            options: solidcraft_mcp::Options::default(),
            param_check: ParamCheck::Off,
            plugins: false,
            idle,
            max_sessions,
            per_user,
            open: None,
        })
    }

    #[test]
    fn a_deleted_session_keeps_its_place_until_its_thread_is_done() {
        // The server's places, then one person's.
        for (max, mine) in [(1, 8), (8, 1)] {
            let sessions = sessions(Duration::from_secs(60), max, mine);
            let scope = sessions.config.scope.clone();
            let start = || sessions.start("ann", &scope).map_err(|e| e.status);
            // Deleted between two calls, it makes room at once.
            for _ in 0..20 {
                let (id, _) = start().unwrap();
                assert!(sessions.delete("bob", Some(&id)).is_err(), "another person's");
                assert!(sessions.delete("ann", Some(&id)).is_ok());
                assert!(!sessions.has("ann", &id) && sessions.list().is_empty(), "it takes no more requests");
            }
            // `at_work` is what a thread holds that is still working when its session is ended.
            let ends: [&dyn Fn(&str) -> bool; 3] = [&|id| sessions.delete("ann", Some(id)).is_ok(), &|_| sessions.end_user("ann") == 1, &|id| {
                sessions.end_id(id).as_deref() == Some("ann")
            }];
            for ended in ends {
                let (tx, _rx) = mpsc::channel();
                let at_work = sessions.claim("ann", &scope, "at work", tx).map_err(|e| e.message).unwrap();
                assert!(ended("at work"));
                assert!(!ended("at work"), "only once");
                assert_eq!(start().err(), Some(503), "it still counts");
                drop(at_work);
                let (id, _) = start().unwrap();
                assert!(sessions.delete("ann", Some(&id)).is_ok());
            }
        }
    }

    #[test]
    fn an_idle_session_ends_and_frees_its_place() {
        let sessions = sessions(Duration::from_millis(20), 1, 1);
        let scope = sessions.config.scope.clone();
        let (id, _tx) = sessions.start("ann", &scope).map_err(|e| e.status).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while sessions.has("ann", &id) {
            assert!(Instant::now() < until, "it never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(sessions.start("ann", &scope).is_ok(), "its place is free");
    }
}
