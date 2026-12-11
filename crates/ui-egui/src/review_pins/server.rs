//! Server review store, scoped to the active document binding rather than library selection.
use super::*;
use crate::parts_library::provider::{AccountId, DocumentBinding};
use std::sync::mpsc::{self, Receiver};

#[derive(Clone)]
pub struct Request {
    pub origin: String,
    pub account: AccountId,
    pub method: &'static str,
    pub endpoint: String,
    pub body: Option<Value>,
}
pub type Transport = Box<dyn Fn(Request, mpsc::Sender<Result<Value, String>>)>;
struct Pending {
    receiver: Receiver<Result<Value, String>>,
    command: String,
    sent_text: Option<String>,
    thread: Option<u64>,
}
pub(super) struct Store {
    pub binding: DocumentBinding,
    document: u64,
    ids: HashMap<String, u64>,
    next_id: u64,
    pending: Option<Pending>,
    listed: f64,
    pub replies: HashMap<u64, String>,
}
pub(super) struct Resume {
    store: Store,
    chosen: Option<u64>,
    draft: Option<Draft>,
    reply: String,
}
fn bound(app: &SolveApp) -> Option<DocumentBinding> {
    app.teams.bindings.get(&app.session.uid).filter(|b| b.matches_path(app.session.path.as_deref())).cloned()
}
fn prepare(app: &mut SolveApp) {
    let binding = bound(app);
    let same = match (&app.review.server, &binding) {
        (Some(store), Some(binding)) => {
            store.document == app.session.uid
                && store.binding.origin == binding.origin
                && store.binding.account == binding.account
                && store.binding.item.id == binding.item.id
        }
        (None, None) => true,
        _ => false,
    };
    if !same {
        if let Some(store) = app.review.server.take() {
            app.review.server_replies.insert(
                store.document,
                Resume { store, chosen: app.review.chosen.take(), draft: app.review.draft.take(), reply: std::mem::take(&mut app.review.reply) },
            );
        }
        app.review.listing = None;
        app.review.chosen = None;
        app.review.ask = None;
        app.review.draft = None;
        app.review.error = None;
        app.review.key = None;
        if let Some(binding) = binding {
            if let Some(resume) = app.review.server_replies.remove(&app.session.uid).filter(|resume| {
                resume.store.binding.origin == binding.origin
                    && resume.store.binding.account == binding.account
                    && resume.store.binding.item.id == binding.item.id
            }) {
                app.review.reply = resume.reply;
                app.review.chosen = resume.chosen;
                app.review.draft = resume.draft;
                app.review.server = Some(resume.store);
            } else {
                app.review.reply.clear();
                app.review.server = Some(Store {
                    binding,
                    document: app.session.uid,
                    ids: HashMap::new(),
                    next_id: 0,
                    pending: None,
                    listed: f64::NEG_INFINITY,
                    replies: HashMap::new(),
                });
            }
        }
    }
}
pub(super) fn poll(app: &mut SolveApp, ctx: &egui::Context) -> bool {
    prepare(app);
    let Some(mut store) = app.review.server.take() else { return false };
    if !app.teams.provider.sources.iter().any(|s| {
        s.origin == store.binding.origin
            && s.account == store.binding.account
            && s.connection == crate::parts_library::provider::Connection::Connected
    }) {
        store.pending = None;
        app.review.listing = None;
        app.review.chosen = None;
        app.review.error = Some(tr!("library.signed_out").into());
        app.review.server = Some(store);
        return true;
    }
    if let Some(pending) = store.pending.take() {
        match pending.receiver.try_recv() {
            Ok(Ok(value)) => {
                app.review.error = None;
                if pending.command == "list" {
                    install(app, &mut store, value);
                } else {
                    if pending.command == "markup.reply"
                        && pending.thread == app.review.chosen
                        && pending.sent_text.as_ref() == Some(&app.review.reply)
                    {
                        app.review.reply.clear();
                    }
                    if pending.command == "markup.reply"
                        && let Some(thread) = pending.thread
                        && store.replies.get(&thread) == pending.sent_text.as_ref()
                    {
                        store.replies.remove(&thread);
                    }
                    if pending.command == "markup.add" && app.review.draft.as_ref().map(|draft| &draft.text) == pending.sent_text.as_ref() {
                        app.review.draft = None;
                    }
                    app.review.ask = None;
                    store.listed = f64::NEG_INFINITY;
                }
            }
            Ok(Err(error)) => {
                app.review.error = Some(error);
                store.listed = ctx.input(|i| i.time);
            }
            Err(mpsc::TryRecvError::Empty) => store.pending = Some(pending),
            Err(mpsc::TryRecvError::Disconnected) => {
                app.review.error = Some(tr!("library.disconnected").into());
                store.listed = ctx.input(|i| i.time);
            }
        }
    }
    let now = ctx.input(|i| i.time);
    if app.review.open
        && store.pending.is_none()
        && now - store.listed >= BROWSER_POLL
        && let Some(transport) = &app.services.team_http
    {
        let (sender, receiver) = mpsc::channel();
        transport(
            Request {
                origin: store.binding.origin.clone(),
                account: store.binding.account.clone(),
                method: "GET",
                endpoint: format!("/comments/{}", crate::parts_library::provider::path(&store.binding.item.locator)),
                body: None,
            },
            sender,
        );
        store.pending = Some(Pending { receiver, command: "list".into(), sent_text: None, thread: None });
        store.listed = now;
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(if store.pending.is_some() { 100 } else { 2000 }));
    app.review.server = Some(store);
    true
}
fn install(app: &mut SolveApp, store: &mut Store, value: Value) {
    let Some(comments) = value.as_array().filter(|v| v.len() <= 1000) else {
        app.review.error = Some(tr!("library.unavailable").into());
        return;
    };
    let mut rows = Vec::new();
    for comment in comments.iter().filter(|c| c["parent"].is_null()) {
        let Some(server_id) = comment["id"].as_str() else { continue };
        let id = *store.ids.entry(server_id.to_owned()).or_insert_with(|| {
            store.next_id = store.next_id.saturating_add(1);
            store.next_id
        });
        let at = comment["pin"].get("point").and_then(point).filter(|a| a.iter().all(|v| v.is_finite() && v.abs() <= 1e7));
        let thread = std::iter::once(comment)
            .chain(comments.iter().filter(|c| c["parent"].as_str() == Some(server_id)))
            .map(|c| Said {
                by: c["author_name"].as_str().or_else(|| c["author"].as_str()).unwrap_or("").into(),
                at: c["time"].as_u64().unwrap_or(0),
                text: c["text"].as_str().unwrap_or("").into(),
                reviewer: false,
            })
            .collect();
        rows.push(Row {
            id,
            status: if comment["resolved"] == true { "resolved" } else { "open" }.into(),
            note: comment["text"].as_str().unwrap_or("").into(),
            thread,
            anchor: json!({"kind":"point","at":at}),
            found: Found { state: "ok".into(), at, ..Default::default() },
            by: comment["author_name"].as_str().or_else(|| comment["author"].as_str()).unwrap_or("").into(),
            made: comment["time"].as_u64().unwrap_or(0),
            ..Default::default()
        });
    }
    let live: std::collections::HashSet<_> = comments.iter().filter_map(|c| c["id"].as_str()).collect();
    store.ids.retain(|id, _| live.contains(id.as_str()));
    rows.reverse();
    app.review.listing = Some(Listing { set: String::new(), markups: rows });
}
pub(crate) fn command(app: &mut SolveApp, params: &Value) -> Result<Value, String> {
    prepare(app);
    let action = params["action"].as_str().ok_or_else(|| tr!("library.unavailable").to_owned())?;
    write(app, &format!("markup.{action}"), params).ok_or_else(|| tr!("library.unavailable").to_owned())
}
pub(super) fn write(app: &mut SolveApp, id: &str, params: &Value) -> Option<Value> {
    let store = app.review.server.as_mut()?;
    if !app.teams.provider.sources.iter().any(|source| {
        source.origin == store.binding.origin
            && source.account == store.binding.account
            && source.connection == crate::parts_library::provider::Connection::Connected
    }) || store.pending.is_some()
        || (id != "markup.list" && !store.binding.item.can.comment)
    {
        return None;
    }
    let base = format!("/comments/{}", crate::parts_library::provider::path(&store.binding.item.locator));
    let server_id = params["markup"].as_u64().and_then(|id| store.ids.iter().find_map(|(key, value)| (*value == id).then_some(key.clone())));
    let (method, endpoint, body) = match id {
        "markup.list" => ("GET", base, None),
        "markup.add" => {
            let mut body = json!({"text":params["text"]});
            if let Some(at) = params.get("at") {
                body["pin"] = json!({"point":at});
            }
            ("POST", base, Some(body))
        }
        "markup.reply" => ("POST", base, Some(json!({"text":params["text"], "parent":server_id?}))),
        "markup.resolve" | "markup.reopen" => (
            "POST",
            format!("{}/{}:{}", base, crate::parts_library::provider::encode(&server_id?), if id == "markup.resolve" { "resolve" } else { "reopen" }),
            Some(json!({})),
        ),
        "markup.delete" => ("DELETE", format!("{}/{}", base, crate::parts_library::provider::encode(&server_id?)), None),
        _ => {
            app.review.error = Some(tr!("library.unavailable").into());
            return None;
        }
    };
    let transport = app.services.team_http.as_ref()?;
    let (sender, receiver) = mpsc::channel();
    transport(Request { origin: store.binding.origin.clone(), account: store.binding.account.clone(), method, endpoint, body }, sender);
    let sent_text = params["text"].as_str().map(str::to_owned);
    store.pending = Some(Pending {
        receiver,
        command: if id == "markup.list" { "list".into() } else { id.into() },
        sent_text,
        thread: params["markup"].as_u64(),
    });
    Some(json!({"pending":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_server_reply_retains_its_draft_and_does_not_write_a_sidecar() {
        let mut app = crate::test_support::sample_app();
        let ctx = crate::fonts::test_context();
        app.session.path = Some("/server/teams/example/part.solidcraft".into());
        let source = crate::parts_library::provider::Source {
            id: crate::parts_library::provider::SourceId("example".into()),
            account: AccountId("reviewer".into()),
            label: "Example".into(),
            origin: "https://cad.example.com".into(),
            location: crate::parts_library::provider::LocationId("shared".into()),
            connection: crate::parts_library::provider::Connection::Connected,
            unread: 0,
        };
        let item = serde_json::from_value(json!({"id":"part","name":"part.solidcraft","path":"teams/example/part.solidcraft","kind":"file","can":{"view":true,"download":true,"edit":true,"comment":true}})).unwrap();
        app.teams.provider.sources.push(source.clone());
        crate::teams::bind_document(&mut app, source, item);
        app.services.team_http = Some(Box::new(|_, sender| {
            let _ = sender.send(Err("Server unavailable".into()));
        }));
        assert!(poll(&mut app, &ctx));
        app.review.reply = "Keep this draft".into();
        app.review.server.as_mut().unwrap().ids.insert("thread-1".into(), 1);
        assert!(write(&mut app, "markup.reply", &json!({"markup":1,"text":"Keep this draft"})).is_some());
        assert!(poll(&mut app, &ctx));
        assert_eq!(app.review.reply, "Keep this draft");
        assert_eq!(app.review.error.as_deref(), Some("Server unavailable"));
        app.review.chosen = Some(1);
        super::choose(&mut app, 2);
        assert!(app.review.reply.is_empty());
        app.review.reply = "A different thread draft".into();
        super::choose(&mut app, 1);
        assert_eq!(app.review.reply, "Keep this draft");
        let session = std::mem::take(&mut app.session);
        prepare(&mut app);
        assert!(app.review.server.is_none());
        app.session = session;
        prepare(&mut app);
        assert_eq!(app.review.chosen, Some(1));
        assert_eq!(app.review.reply, "Keep this draft");
        super::choose(&mut app, 2);
        assert_eq!(app.review.reply, "A different thread draft");
    }
    #[test]
    fn hub_preview_can_mark_without_creating_a_local_sidecar() {
        let mut app = crate::test_support::sample_app();
        let ctx = crate::fonts::test_context();
        app.session.path = None;
        let source = crate::parts_library::provider::Source {
            id: crate::parts_library::provider::SourceId("example".into()),
            account: AccountId("member".into()),
            label: "Example".into(),
            origin: "https://cad.example.org".into(),
            location: crate::parts_library::provider::LocationId("shared".into()),
            connection: crate::parts_library::provider::Connection::Connected,
            unread: 0,
        };
        app.teams.provider.sources.push(source.clone());
        let item=serde_json::from_value(json!({"id":"part","name":"Bracket.sc","path":"teams/example/Bracket.sc","kind":"file","can":{"view":true,"download":false,"edit":false,"comment":true}})).unwrap();
        crate::teams::bind_document(&mut app, source, item);
        assert!(poll(&mut app, &ctx));
        app.review.open = true;
        app.viewport.rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0)));
        app.review.pointer = None;
        app.viewport.mouse = None;
        assert!(app.session.path.is_none());
        assert!(app.session.read_only);
        assert!(super::take_key(&mut app, "M"));
        assert!(app.review.placing);
        app.review.placing = false;
        app.review.server.as_mut().unwrap().binding.item.can.comment = false;
        assert!(!super::take_key(&mut app, "M"));
        assert!(!app.review.placing);
    }
}
