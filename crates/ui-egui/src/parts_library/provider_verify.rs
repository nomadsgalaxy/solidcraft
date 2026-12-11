//! The library provider against late, forged and hostile answers (docs/design/teams-parts-library.md,
//! "Providers replace paths at the UI boundary"): nothing from an older source, account, folder,
//! sort or selection lands on what's shown now; failures only end the source on an expired
//! session; rows without abilities can't be acted on; the server's own answers decode.

use super::*;
use serde_json::json;

fn source(id: &str, account: &str) -> Source {
    Source {
        id: SourceId(id.into()),
        account: AccountId(account.into()),
        label: id.into(),
        origin: "https://cad.example.com".into(),
        location: LocationId(format!("path:teams/{id}")),
        connection: Connection::Connected,
        unread: 0,
    }
}

fn controller() -> Controller {
    let mut c = Controller::default();
    c.sources.push(source("one", "ann"));
    c.sources.push(source("two", "ann"));
    c.select_source(Some(SourceId("one".into())));
    c
}

fn listing(location: &str, ids: &[&str], revision: &str) -> Listing {
    serde_json::from_value(json!({
        "location": {"location": location, "kind": "folder", "name": null},
        "ancestors": [],
        "entries": ids.iter().map(|id| json!({"id": id, "path": id, "name": id, "kind": "file", "can": {"view": true}})).collect::<Vec<_>>(),
        "total": ids.len(),
        "next_cursor": "next",
        "revision": revision,
    }))
    .unwrap()
}

fn ok(ticket: Ticket, listing: Listing) -> Response {
    Response { ticket, result: Ok(Payload::Listing(listing)) }
}

fn shown(c: &Controller) -> Vec<String> {
    c.listing.as_ref().map(|l| l.entries.iter().map(|e| e.id.0.clone()).collect()).unwrap_or_default()
}

fn entry(id: &str) -> Entry {
    listing("x", &[id], "1").entries.remove(0)
}

#[test]
fn an_answer_for_the_folder_left_behind_never_lands() {
    let mut c = controller();
    let old = c.drain().remove(0).ticket;
    c.browse(LocationId("path:teams/one/sub".into()));
    let new = c.drain().remove(0).ticket;
    assert!(c.accept(ok(old, listing("path:teams/one", &["old"], "1"))).is_none());
    assert!(c.listing.is_none() && c.loading, "the old folder's answer showed or ended the loading state");
    assert!(c.accept(ok(new, listing("path:teams/one/sub", &["new"], "2"))).is_some());
    assert_eq!(shown(&c), ["new"]);
}

#[test]
fn an_answer_for_another_source_or_account_never_lands() {
    let mut c = controller();
    let from_one = c.drain().remove(0).ticket;
    c.select_source(Some(SourceId("two".into())));
    c.drain();
    assert!(c.accept(ok(from_one.clone(), listing("path:teams/one", &["one's"], "1"))).is_none());
    assert!(c.listing.is_none());
    // Back on source one, the old ticket is still stale: a new generation, a new request.
    c.select_source(Some(SourceId("one".into())));
    assert!(!c.is_current(&from_one));
    assert!(c.accept(ok(from_one, listing("path:teams/one", &["one's"], "1"))).is_none());
    assert!(c.listing.is_none());
    // The same source signed in as someone else.
    let ann = c.drain().remove(0).ticket;
    c.sources[0].account = AccountId("bob".into());
    assert!(c.accept(ok(ann, listing("path:teams/one", &["ann's"], "1"))).is_none(), "ann's answer landed for bob");
}

#[test]
fn a_forged_or_repeated_ticket_never_lands() {
    let mut c = controller();
    let real = c.drain().remove(0).ticket;
    let forged = Ticket { request: real.request + 1000, ..real.clone() };
    assert!(c.accept(ok(forged, listing("path:teams/one", &["forged"], "1"))).is_none());
    assert!(c.accept(ok(real.clone(), listing("path:teams/one", &["real"], "1"))).is_some());
    assert!(c.accept(ok(real, listing("path:teams/one", &["again"], "1"))).is_none(), "one ticket answered twice");
    assert_eq!(shown(&c), ["real"]);
}

#[test]
fn sign_out_drops_every_late_answer_and_private_picture() {
    let mut c = controller();
    let list = c.drain().remove(0).ticket;
    c.accept(ok(list, listing("path:teams/one", &["a"], "1")));
    let mut e = entry("a");
    e.thumbnail = true;
    c.thumbnail(&e);
    c.queue(Intent::Describe { item: e.id.clone(), locator: e.locator.clone() });
    let late = c.drain();
    c.disconnect(&SourceId("one".into()));
    assert_eq!(c.sources[0].connection, Connection::SignedOut);
    for r in late {
        let payload = match &r.intent {
            Intent::Thumbnail { item, .. } => Payload::Picture { item: item.clone(), bytes: Some(vec![1, 2, 3]) },
            _ => Payload::Detail(e.clone()),
        };
        assert!(c.accept(Response { ticket: r.ticket, result: Ok(payload) }).is_none(), "an answer landed after sign-out");
    }
    assert!(c.listing.is_none() && c.detail.is_none() && c.drain().is_empty());
}

#[test]
fn an_older_sort_or_refresh_answering_last_does_not_replace_the_newer() {
    let mut c = controller();
    c.drain();
    c.list(LocationId("path:teams/one".into()), None, "name".into(), false);
    let by_name = c.drain().remove(0).ticket;
    c.list(LocationId("path:teams/one".into()), None, "modified".into(), true);
    let by_time = c.drain().remove(0).ticket;
    c.accept(ok(by_time, listing("path:teams/one", &["newest", "oldest"], "2")));
    c.accept(ok(by_name, listing("path:teams/one", &["oldest", "newest"], "1")));
    assert_eq!(shown(&c), ["newest", "oldest"], "the older sort's answer replaced the one asked for last");
}

#[test]
fn a_late_detail_for_an_earlier_selection_does_not_replace_the_current_one() {
    let mut c = controller();
    c.drain();
    let (a, b) = (entry("a"), entry("b"));
    c.queue(Intent::Describe { item: a.id.clone(), locator: a.locator.clone() });
    let for_a = c.drain().remove(0).ticket;
    c.queue(Intent::Describe { item: b.id.clone(), locator: b.locator.clone() });
    let for_b = c.drain().remove(0).ticket;
    c.accept(Response { ticket: for_b, result: Ok(Payload::Detail(b.clone())) });
    c.accept(Response { ticket: for_a, result: Ok(Payload::Detail(a)) });
    assert_eq!(c.detail.as_ref().map(|d| d.id.0.as_str()), Some("b"), "the detail card shows an earlier selection");
}

#[test]
fn only_an_expired_session_ends_the_source() {
    let mut c = controller();
    let list = c.drain().remove(0).ticket;
    c.accept(ok(list, listing("path:teams/one", &["a", "b"], "1")));
    let mut e = entry("a");
    e.thumbnail = true;
    c.thumbnail(&e);
    for (intent_failure, ends) in
        [(Failure::Unavailable, false), (Failure::Disconnected, false), (Failure::InvalidResponse, false), (Failure::Expired, true)]
    {
        let mut c2 = controller();
        let t = c2.drain().remove(0).ticket;
        c2.accept(ok(t, listing("path:teams/one", &["a"], "1")));
        c2.queue(Intent::Describe { item: e.id.clone(), locator: e.locator.clone() });
        let t = c2.drain().remove(0).ticket;
        c2.accept(Response { ticket: t, result: Err(intent_failure.clone()) });
        assert_eq!(c2.sources[0].connection == Connection::Expired, ends, "{intent_failure:?} on one item");
        assert_eq!(c2.listing.is_some(), !ends, "{intent_failure:?} on one item changed the listing");
    }
    // A missing picture isn't asked for again, and the listing stays.
    let t = c.drain().remove(0).ticket;
    c.accept(Response { ticket: t, result: Err(Failure::Unavailable) });
    c.thumbnail(&e);
    assert!(c.drain().is_empty(), "a failed picture was asked for again");
    assert_eq!(shown(&c), ["a", "b"]);
    assert_eq!(c.sources[0].connection, Connection::Connected);
}

#[test]
fn oversized_answers_are_refused() {
    let mut c = controller();
    let t = c.drain().remove(0).ticket;
    let ids: Vec<String> = (0..201).map(|n| format!("f{n}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    assert!(c.accept(ok(t, listing("path:teams/one", &ids, "1"))).is_none());
    assert!(matches!(c.error, Some(Failure::InvalidResponse)) && c.listing.is_none());
    // A picture past the limit is dropped.
    c.browse(LocationId("path:teams/one".into()));
    let list = c.drain().remove(0).ticket;
    c.accept(ok(list, listing("path:teams/one", &["a"], "1")));
    let mut e = entry("a");
    e.thumbnail = true;
    c.thumbnail(&e);
    let t = c.drain().remove(0).ticket;
    assert!(c.accept(Response { ticket: t, result: Ok(Payload::Picture { item: e.id, bytes: Some(vec![0; MAX_PICTURE_BYTES + 1]) }) }).is_none());
    // Paging stops at the retained-item cap.
    c.browse(LocationId("path:teams/one".into()));
    let t = c.drain().remove(0).ticket;
    let first: Vec<String> = (0..200).map(|n| format!("p0-{n}")).collect();
    c.accept(ok(t, listing("path:teams/one", &first.iter().map(String::as_str).collect::<Vec<_>>(), "1")));
    for page in 1..20 {
        c.list(LocationId("path:teams/one".into()), Some("next".into()), "name".into(), false);
        let Some(r) = c.drain().pop() else { break };
        let ids: Vec<String> = (0..200).map(|n| format!("p{page}-{n}")).collect();
        c.accept(ok(r.ticket, listing("path:teams/one", &ids.iter().map(String::as_str).collect::<Vec<_>>(), "1")));
    }
    let l = c.listing.as_ref().unwrap();
    assert_eq!(l.entries.len(), MAX_ITEMS);
    assert!(l.next_cursor.is_none(), "paging past the cap");
}

#[test]
fn a_row_without_abilities_allows_nothing() {
    // The server always sends `can`; when it's missing or partial, nothing is assumed.
    let e: Entry = serde_json::from_value(json!({"id": "x", "path": "x", "name": "x", "kind": "file"})).unwrap();
    let can = e.can;
    assert!(!(can.view || can.download || can.edit || can.comment || can.save), "{can:?}");
    let e: Entry =
        serde_json::from_value(json!({"id": "x", "path": "x", "name": "x", "kind": "file", "can": {"view": true, "share_read": true}})).unwrap();
    assert!(e.can.view && !e.can.download && !e.can.edit, "{:?}", e.can);
    // A string where a bool belongs is refused, not read as true.
    assert!(serde_json::from_value::<Entry>(json!({"id": "x", "path": "x", "name": "x", "kind": "file", "can": {"download": "true"}})).is_err());
}

#[test]
fn the_servers_own_answers_decode() {
    // docs/teams-api.md, "A location's page", with the placeholders filled in.
    let page: Listing = serde_json::from_value(json!({
        "location": {"location": "path:teams/fixtures/jig-2027/Parts", "kind": "folder", "name": "Parts"},
        "ancestors": [
            {"location": "path:teams/fixtures", "name": "Fixtures"},
            {"location": "path:teams/fixtures/jig-2027", "name": "Jig 2027"},
            {"location": "path:teams/fixtures/jig-2027/Parts", "name": "Parts"}],
        "can": {"list": true, "save": true, "create_folder": true},
        "entries": [
            {"id": "teams/fixtures/jig-2027/Parts/Bracket.solidcraft", "name": "Bracket.solidcraft", "kind": "file",
             "path": "teams/fixtures/jig-2027/Parts/Bracket.solidcraft", "modified": 1796731512u64, "size": 4096,
             "etag": "\"abc\"", "owner": "alice", "thumbnail": true,
             "can": {"view": true, "download": true, "edit": true, "comment": true, "move": true, "delete": true,
                     "share_view": true, "share_read": false, "share_write": false, "share_needs_approval": false, "transfer_owner": false}},
            {"id": "teams/fixtures/jig-2027/Parts/Fasteners", "name": "Fasteners", "kind": "folder",
             "path": "teams/fixtures/jig-2027/Parts/Fasteners", "owner": null, "modified": null, "size": null, "can": {"view": true}}],
        "total": 2,
        "next_cursor": null,
        "revision": "9c41d0a2e7b35f18"}))
    .expect("a page as the contract shows it");
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].etag.as_deref(), Some("\"abc\""), "the ETag is kept exactly, quotes and all");
    // Recent and Shared with me have no name and extra row fields.
    let recent: Listing = serde_json::from_value(json!({
        "location": {"location": "recent", "kind": "recent", "name": null}, "ancestors": [], "can": {},
        "entries": [{"id": "a.sc", "name": "a.sc", "kind": "file", "path": "a.sc", "opened": 1, "modified": 1, "size": 1, "etag": "\"e\"", "owner": "x", "thumbnail": false, "can": {"view": true}},
                    {"id": "s", "name": "s", "kind": "folder", "path": "s", "owner": null, "shared": {"team": "T", "by": "ann", "can": "view"}, "can": {"view": true}}],
        "total": 2, "next_cursor": null, "revision": "r"}))
    .expect("Recent as the contract shows it");
    assert!(recent.location.name.is_none());
    let sources: Sources = serde_json::from_value(json!({
        "account": {"id": "alice", "name": null},
        "sources": [
            {"location": "path:teams/fixtures", "kind": "team", "name": "Fixtures", "team": "fixtures", "guest": false, "role": "worker",
             "projects": [{"location": "path:teams/fixtures/jig-2027", "name": "Jig 2027", "private": false}]},
            {"location": "path:users/alice", "kind": "home", "name": null},
            {"location": "recent", "kind": "recent", "name": null},
            {"location": "shared", "kind": "shared", "name": null}],
        "unread": 3}))
    .expect("the sources as the contract shows them");
    assert_eq!(sources.sources.len(), 4);
}

#[test]
fn query_values_and_paths_are_encoded_whole() {
    let intent = Intent::List {
        location: LocationId("path:teams/a&b/c?d#e".into()),
        cursor: Some("c&location=path:teams/bravo".into()),
        filter: "x&location=path:teams/bravo".into(),
        sort: "name".into(),
        descending: false,
    };
    let url = endpoint(&intent).unwrap();
    assert_eq!(url.matches("location=").count(), 1, "a value broke out of its parameter: {url}");
    assert!(!url.contains('#') && !url.contains(' '), "{url}");
    let url = endpoint(&Intent::Thumbnail { item: ItemId("x".into()), locator: "teams/a/../../etc/passwd?x#y".into(), revision: None }).unwrap();
    assert!(!url.contains('?') && !url.contains('#'), "{url}");
    // `..` segments are passed as text for the server to refuse; they never reach a filesystem here.
    assert!(url.starts_with("/thumbnail/teams/a/"), "{url}");
}
