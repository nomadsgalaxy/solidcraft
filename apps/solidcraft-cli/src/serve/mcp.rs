//! MCP over the streamable-HTTP transport (`/mcp`): each session is the stdio server's own
//! `solidcraft_mcp::Server` over a headless session, on a thread of its own (a session is not
//! shared between threads). HTTP connections hand it one message at a time and wait for its reply.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// A live session: whose it is, and where its messages go.
struct Live {
    owner: String,
    tx: Sender<Job>,
    /// When it last got a message.
    used: std::time::Instant,
    /// The person's reach when it started: a session whose person's reach changed since ends,
    /// so a revoked share or a lowered role stops an agent on its next call.
    scope: PathScope,
}

/// The live sessions, by id.
pub struct Sessions {
    config: SessionConfig,
    live: Arc<Mutex<HashMap<String, Live>>>,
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
                self.end(id);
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
            self.end(&id);
            return Err(HttpError::new(404, "the session ended; initialize again"));
        }
        let reply = reply_rx.recv().map_err(|_| HttpError::new(500, "the session stopped while answering"))?;
        let response = match reply {
            Some(reply) => Response::new(200, "application/json", reply.into_bytes()).with("Cache-Control", "no-store"),
            None => Response::empty(202),
        };
        Ok(response.with("Mcp-Session-Id", id))
    }

    /// `DELETE /mcp`: end `owner`'s session now.
    pub fn delete(&self, owner: &str, id: Option<&str>) -> Result<Response, HttpError> {
        let id = id.ok_or_else(|| HttpError::new(400, "send the Mcp-Session-Id header of the session to end"))?;
        if self.lookup(owner, id).is_some() && self.end(id) { Ok(Response::empty(204)) } else { Err(HttpError::new(404, "no such session")) }
    }

    /// `owner`'s session `id`: another person's is no session at all to them.
    fn lookup(&self, owner: &str, id: &str) -> Option<Sender<Job>> {
        let mut live = self.live.lock().ok()?;
        let l = live.get_mut(id).filter(|l| l.owner == owner)?;
        l.used = std::time::Instant::now();
        Some(l.tx.clone())
    }

    /// Whether `owner` has session `id`.
    pub fn has(&self, owner: &str, id: &str) -> bool {
        self.lookup(owner, id).is_some()
    }

    /// Every live session: id, owner, seconds since its last message.
    pub fn list(&self) -> Vec<(String, String, u64)> {
        self.live.lock().map(|l| l.iter().map(|(id, s)| (id.clone(), s.owner.clone(), s.used.elapsed().as_secs())).collect()).unwrap_or_default()
    }

    /// End every session of `owner` now; answers how many. Their unsaved work is gone.
    pub fn end_user(&self, owner: &str) -> usize {
        self.live
            .lock()
            .map(|mut l| {
                let before = l.len();
                l.retain(|_, s| s.owner != owner);
                before - l.len()
            })
            .unwrap_or(0)
    }

    /// End session `id`, whoever's it is; answers its owner.
    pub fn end_id(&self, id: &str) -> Option<String> {
        self.live.lock().ok()?.remove(id).map(|s| s.owner)
    }

    fn end(&self, id: &str) -> bool {
        self.live.lock().ok().and_then(|mut l| l.remove(id)).is_some()
    }

    /// A new session for `owner`, confined to `scope`, on a thread of its own.
    fn start(&self, owner: &str, scope: &PathScope) -> Result<(String, Sender<Job>), HttpError> {
        let id = solidcraft_control::server::new_token().ok_or_else(|| HttpError::new(500, "no random numbers for a session id"))?;
        let (tx, rx) = mpsc::channel::<Job>();
        {
            let mut live = self.live.lock().map_err(|_| HttpError::new(500, "the session table is broken"))?;
            if live.len() >= self.config.max_sessions {
                return Err(HttpError::new(503, format!("{} MCP sessions are open, the most this server takes; end one first", live.len())));
            }
            let mine = live.values().filter(|l| l.owner == owner).count();
            if mine >= self.config.per_user {
                return Err(HttpError::new(503, format!("you have {mine} MCP sessions open, the most one person may; end one first")));
            }
            live.insert(id.clone(), Live { owner: owner.to_string(), tx: tx.clone(), used: std::time::Instant::now(), scope: scope.clone() });
        }
        let mut config = self.config.clone();
        config.scope = scope.clone();
        let live = Arc::clone(&self.live);
        let thread_id = id.clone();
        let spawned = std::thread::Builder::new().name("mcp-session".into()).spawn(move || {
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
                        if let Ok(mut l) = live.lock() {
                            l.remove(&thread_id);
                        }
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
            self.end(&id);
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
}
