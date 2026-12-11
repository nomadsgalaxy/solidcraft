//! The Parts library's server side (docs/teams-api.md, Phase 3a) against someone looking for what
//! they shouldn't see, and the save rules a library client relies on:
//! - sources and pages never name a hidden team, a private project the caller isn't on, or a
//!   shared item's parents; a guest's breadcrumbs start at their project;
//! - a location outside the caller's reach is 404; `..` is a bad path (400) wherever it leads;
//! - cursors are bound to their caller and listing, and a changed listing is 409 `stale_cursor`;
//!   `If-None-Match` is 304;
//! - Recent and attention only ever show what the reader can see now;
//! - a save against an older ETag is 412 and changes nothing.

use serde_json::{Value, json};

use super::serve_teams_verify::{Fixture, PROXY_SECRET, Reply, enc, request};

fn lib(f: &Fixture, who: &str, query: &str) -> Reply {
    f.call(who, "GET", &format!("/api/v1/library{query}"), Value::Null)
}

fn page(f: &Fixture, who: &str, location: &str, more: &str) -> Reply {
    lib(f, who, &format!("?location={}{more}", enc(location)))
}

fn locations(v: &Value, key: &str) -> Vec<String> {
    v[key].as_array().map(|a| a.iter().filter_map(|x| x["location"].as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn names(v: &Value) -> Vec<String> {
    v["entries"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn hidden(r: &Reply, what: &str) {
    assert_eq!(r.status, 404, "{what}: {} {}", r.status, r.text());
    for word in ["bravo", "BRAVO", "hidden-plan", "priv", "z-secret"] {
        assert!(!r.text().contains(word), "{what}: the refusal names {word}: {}", r.text());
    }
}

#[test]
fn sources_never_name_a_hidden_team_or_a_private_project() {
    let f = Fixture::new("p3a-sources");
    let r = lib(&f, "wkr", "");
    assert_eq!(r.status, 200, "{}", r.text());
    let v = r.json();
    let text = r.text();
    assert!(!text.contains("bravo") && !text.contains("BRAVO"), "wkr's sources name team bravo: {text}");
    assert!(!text.contains("alpha/priv"), "wkr's sources name the private project: {text}");
    let alpha = v["sources"].as_array().unwrap().iter().find(|s| s["team"] == "alpha").unwrap_or_else(|| panic!("no alpha: {v}"));
    let projects = locations(alpha, "projects");
    assert!(projects.contains(&"path:teams/alpha/p1".to_string()) && projects.contains(&"path:teams/alpha/p2".to_string()), "{alpha}");
    for kind in ["home", "recent", "shared"] {
        assert!(v["sources"].as_array().unwrap().iter().any(|s| s["kind"] == kind), "no {kind} source: {v}");
    }
    // The private project's member sees it.
    let ann = lib(&f, "ann", "").json();
    let alpha = ann["sources"].as_array().unwrap().iter().find(|s| s["team"] == "alpha").unwrap().clone();
    assert!(locations(&alpha, "projects").contains(&"path:teams/alpha/priv".to_string()), "{alpha}");
    // Team bravo's worker sees bravo, never alpha.
    let out = lib(&f, "out", "").text();
    assert!(out.contains("bravo") && !out.contains("\"alpha\"") && !out.contains("path:teams/alpha"), "{out}");
    // A guest sees one project, as a guest, with nothing above it.
    let gus = lib(&f, "gus", "").json();
    let teams: Vec<&Value> = gus["sources"].as_array().unwrap().iter().filter(|s| s["kind"] == "team").collect();
    assert_eq!(teams.len(), 1, "{gus}");
    assert_eq!((teams[0]["guest"].as_bool(), teams[0]["location"].as_str()), (Some(true), Some("path:teams/alpha/p1")), "{gus}");
    assert!(teams[0]["projects"].as_array().is_none_or(Vec::is_empty), "{gus}");
    assert!(!lib(&f, "gus", "").text().contains("p2"), "the guest sees p2");
}

#[test]
fn a_location_outside_reach_is_404_and_rows_carry_the_callers_abilities() {
    let f = Fixture::new("p3a-pages");
    for (who, location) in [
        ("wkr", "path:teams/bravo"),
        ("wkr", "path:teams/alpha/priv"),
        ("wkr", "path:teams/alpha/../bravo"),
        ("wkr", "path:teams/alpha/p1/../../bravo"),
        ("wkr", "path:teams/alpha/%2e%2e/bravo"),
        ("wkr", "path:users/out"),
        ("wkr", "path:../../etc"),
        ("wkr", "path:/etc"),
        ("wkr", "path:teams/nope"),
        ("gus", "path:teams/alpha"),
        ("gus", "path:teams/alpha/p2"),
        ("out", "path:teams/alpha"),
    ] {
        let r = page(&f, who, location, "");
        assert!(r.status == 404 || r.status == 400, "{who} {location}: {} {}", r.status, r.text());
        assert!(!r.text().contains("hidden-plan") && !r.text().contains("z-secret"), "{who} {location}: {}", r.text());
    }
    // A hidden team answers like a team that doesn't exist.
    let a = page(&f, "wkr", "path:teams/bravo", "");
    let b = page(&f, "wkr", "path:teams/nope", "");
    assert_eq!((a.status, a.json()), (b.status, b.json().clone()), "a hidden team looks different from a missing one");
    for bad in ["nope", "path:", "recent:x", "PATH:teams/alpha", &format!("path:{}", "a/".repeat(600))] {
        let r = page(&f, "wkr", bad, "");
        assert!((400..500).contains(&r.status), "{bad:?}: {} {}", r.status, r.text());
    }
    for more in ["&limit=0", "&limit=201", "&limit=-1", "&limit=x", "&sort=size", "&order=up", &format!("&filter={}", "x".repeat(257))] {
        let r = page(&f, "wkr", "path:teams/alpha", more);
        assert_eq!(r.status, 400, "{more}: {} {}", r.status, r.text());
    }
    // The private project is not a row in the team for someone not on it.
    let r = page(&f, "wkr", "path:teams/alpha", "");
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!names(&r.json()).contains(&"priv".to_string()), "wkr lists priv: {}", r.text());
    // A viewer gets rows they may view but not download or edit, and can't save here.
    let r = page(&f, "cat", "path:teams/alpha", "");
    assert_eq!(r.status, 200, "{}", r.text());
    let v = r.json();
    let plain = v["entries"].as_array().unwrap().iter().find(|e| e["name"] == "plain.sc").unwrap_or_else(|| panic!("{v}"));
    assert_eq!(
        (plain["can"]["view"].as_bool(), plain["can"]["download"].as_bool(), plain["can"]["edit"].as_bool()),
        (Some(true), Some(false), Some(false)),
        "{plain}"
    );
    assert_eq!((v["can"]["save"].as_bool(), v["can"]["create_folder"].as_bool()), (Some(false), Some(false)), "{v}");
    // And what the row says is what the server enforces.
    assert_eq!(f.call("cat", "GET", "/api/v1/files/teams/alpha/plain.sc", Value::Null).status, 403);
    assert_eq!(f.call("cat", "PUT", "/api/v1/files/teams/alpha/new.sc", json!("x")).status, 403);
    // A guest's breadcrumbs start at their project.
    let r = page(&f, "gus", "path:teams/alpha/p1", "");
    assert_eq!(r.status, 200, "{}", r.text());
    let crumbs = locations(&r.json(), "ancestors");
    assert_eq!(crumbs.first().map(String::as_str), Some("path:teams/alpha/p1"), "{crumbs:?}");
    // Proxy headers without the secret are nobody.
    let r = request(&f.s.addr, "GET", "/api/v1/library", &[("X-Forwarded-Email", "boss@example.com")], b"");
    assert!(r.status == 401 || r.status == 403, "{}", r.status);
}

#[test]
fn a_share_shows_the_item_and_never_its_parents() {
    let f = Fixture::new("p3a-shared");
    let made = f.call("ann", "POST", "/api/v1/teams/alpha/shares", json!({"path": "teams/alpha/folder/sub", "to": "user:out", "can": "view"}));
    assert_eq!(made.status / 100, 2, "{}", made.text());
    let id = made.json()["id"].as_str().unwrap().to_string();
    let r = page(&f, "out", "shared", "");
    assert_eq!(r.status, 200, "{}", r.text());
    let v = r.json();
    assert_eq!(names(&v), ["sub"], "{v}");
    assert_eq!(v["entries"][0]["shared"]["can"], "view", "{v}");
    let r = page(&f, "out", "path:teams/alpha/folder/sub", "");
    assert_eq!(r.status, 200, "{}", r.text());
    let crumbs = locations(&r.json(), "ancestors");
    assert_eq!(crumbs.first().map(String::as_str), Some("path:teams/alpha/folder/sub"), "the share's parents show: {crumbs:?}");
    assert!(!r.text().contains("plain.sc") && !r.text().contains("\"x.sc\""), "{}", r.text());
    hidden(&page(&f, "out", "path:teams/alpha/folder", ""), "the shared folder's parent");
    // `..` is refused as a bad path before reach is looked at, so the answer says nothing about the parent.
    let r = page(&f, "out", "path:teams/alpha/folder/sub/..", "");
    assert_eq!((r.status, r.json()["code"].as_str()), (400, Some("bad_request")), "the parent through ..: {}", r.text());
    // Revoked: gone at once, from both.
    assert_eq!(f.call("ann", "DELETE", &format!("/api/v1/teams/alpha/shares/{id}"), Value::Null).status / 100, 2);
    assert!(names(&page(&f, "out", "shared", "").json()).is_empty(), "a revoked share is still listed");
    hidden(&page(&f, "out", "path:teams/alpha/folder/sub", ""), "a revoked share");
}

#[test]
fn cursors_are_bound_and_a_changed_listing_starts_again() {
    let f = Fixture::new("p3a-cursor");
    for n in 0..7 {
        f.ok(&f.call("ann", "PUT", &format!("/api/v1/files/teams/alpha/many/f{n}.sc"), json!(n)), "file");
    }
    // Pages of 2 cover every row once.
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let r = page(&f, "ann", "path:teams/alpha/many", &format!("&limit=2{cursor}"));
        assert_eq!(r.status, 200, "{}", r.text());
        let v = r.json();
        assert_eq!(v["total"], 7, "{v}");
        seen.extend(names(&v));
        match v["next_cursor"].as_str() {
            Some(c) => cursor = format!("&cursor={}", enc(c)),
            None => break,
        }
    }
    let mut want: Vec<String> = (0..7).map(|n| format!("f{n}.sc")).collect();
    want.sort();
    assert_eq!(seen, want, "pages skipped or repeated a row");

    let first = page(&f, "ann", "path:teams/alpha/many", "&limit=2");
    let v = first.json();
    let c = enc(v["next_cursor"].as_str().unwrap());
    let revision = v["revision"].as_str().unwrap().to_string();
    // The ETag is the revision; an unchanged listing is 304 with no body.
    let etag = first.header("ETag").unwrap_or_default();
    assert!(etag.contains(&revision), "ETag {etag} vs revision {revision}");
    let quoted = format!("\"{revision}\"");
    let r = request(
        &f.s.addr,
        "GET",
        "/api/v1/library?location=path%3Ateams%2Falpha%2Fmany&limit=2",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("If-None-Match", &quoted)],
        b"",
    );
    assert_eq!((r.status, r.body.len()), (304, 0), "{}", r.head);
    // Someone else's cursor, or one moved to another listing, is no use.
    let r = page(&f, "wkr", "path:teams/alpha/many", &format!("&limit=2&cursor={c}"));
    assert!(r.status == 409 || r.status == 400, "wkr used ann's cursor: {} {}", r.status, r.text());
    let r = page(&f, "ann", "path:teams/alpha", &format!("&limit=2&cursor={c}"));
    assert!(r.status == 409 || r.status == 400, "a cursor for another location: {} {}", r.status, r.text());
    let r = page(&f, "ann", "path:teams/alpha/many", &format!("&limit=2&filter=f&cursor={c}"));
    assert!(r.status == 409 || r.status == 400, "a cursor with another filter: {} {}", r.status, r.text());
    for junk in ["x", "AAAA", &"A".repeat(5000)] {
        let r = page(&f, "ann", "path:teams/alpha/many", &format!("&limit=2&cursor={}", enc(junk)));
        assert!((400..500).contains(&r.status), "cursor {junk:?}: {}", r.status);
    }
    // A change makes the old cursor stale, and the revision move.
    f.ok(&f.call("wkr", "PUT", "/api/v1/files/teams/alpha/many/a-new.sc", json!("n")), "new file");
    let r = page(&f, "ann", "path:teams/alpha/many", &format!("&limit=2&cursor={c}"));
    assert_eq!((r.status, r.json()["code"].as_str()), (409, Some("stale_cursor")), "{}", r.text());
    let r = request(
        &f.s.addr,
        "GET",
        "/api/v1/library?location=path%3Ateams%2Falpha%2Fmany&limit=2",
        &[("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "ann@example.com"), ("If-None-Match", &quoted)],
        b"",
    );
    assert_eq!(r.status, 200, "a changed listing still answered 304");
}

#[test]
fn recent_keeps_only_what_the_person_can_still_see() {
    let f = Fixture::new("p3a-recent");
    let add = |who: &str, path: &str| f.call(who, "POST", "/api/v1/me/recent", json!({"path": path}));
    assert_eq!(add("wkr", "teams/alpha/plain.sc").status, 204);
    assert_eq!(add("wkr", "teams/alpha/folder/x.sc").status, 204);
    for hidden_path in
        ["teams/bravo/hidden-plan.sc", "teams/alpha/priv/z-secret.sc", "teams/alpha/nope.sc", "teams/alpha/../bravo/hidden-plan.sc", "users/out"]
    {
        let r = add("wkr", hidden_path);
        assert!(r.status == 404 || r.status == 400, "{hidden_path}: {} {}", r.status, r.text());
    }
    let r = page(&f, "wkr", "recent", "");
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(names(&r.json()), ["x.sc", "plain.sc"], "newest first: {}", r.text());
    assert!(r.json()["entries"][0]["opened"].as_u64().is_some(), "{}", r.text());
    // Opening again moves it to the top; nobody else sees the list.
    assert_eq!(add("wkr", "teams/alpha/plain.sc").status, 204);
    assert_eq!(names(&page(&f, "wkr", "recent", "").json()), ["plain.sc", "x.sc"]);
    assert!(names(&page(&f, "ann", "recent", "").json()).is_empty(), "ann sees wkr's Recent");
    // Fifty at most.
    for n in 0..55 {
        f.ok(&f.call("ann", "PUT", &format!("/api/v1/files/teams/alpha/r/{n}.sc"), json!(n)), "file");
        assert_eq!(add("ann", &format!("teams/alpha/r/{n}.sc")).status, 204);
    }
    assert_eq!(page(&f, "ann", "recent", "&limit=200").json()["entries"].as_array().unwrap().len(), 50);
    // Losing the team drops its files from Recent at once; a move drops the old path.
    f.ok(&f.call("ann", "POST", "/api/v1/files/teams/alpha/folder/x.sc:move", json!({"to": "teams/alpha/folder/x2.sc"})), "move");
    assert_eq!(names(&page(&f, "wkr", "recent", "").json()), ["plain.sc"], "a moved file is still in Recent");
    f.ok(&f.call("boss", "DELETE", "/api/v1/teams/alpha/members/wkr", Value::Null), "remove wkr");
    let r = page(&f, "wkr", "recent", "");
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(names(&r.json()).is_empty() && !r.text().contains("alpha"), "Recent shows a team wkr left: {}", r.text());
    assert_eq!(f.call("ann", "DELETE", "/api/v1/me/recent", Value::Null).status, 204);
    assert!(names(&page(&f, "ann", "recent", "").json()).is_empty());
}

#[test]
fn attention_counts_only_what_the_reader_can_see() {
    let f = Fixture::new("p3a-attention");
    let att = |who: &str| {
        let r = f.call(who, "GET", "/api/v1/attention", Value::Null);
        assert_eq!(r.status, 200, "{}", r.text());
        r
    };
    assert_eq!(att("wkr").json()["unread"], 0);
    // wkr starts a thread; ann answers it, and mentions wkr on another file.
    let c = f.call("wkr", "POST", "/api/v1/comments/teams/alpha/folder/x.sc", json!({"text": "first"}));
    assert_eq!(c.status, 201, "{}", c.text());
    let parent = c.json()["id"].as_str().unwrap().to_string();
    f.ok(&f.call("ann", "POST", "/api/v1/comments/teams/alpha/plain.sc", json!({"text": "look @wkr"})), "mention");
    let r = att("wkr");
    let v = r.json();
    assert_eq!(v["unread"], 1, "{v}");
    assert_eq!(v["locations"], json!([{"location": "path:teams/alpha", "unread": 1}]), "{v}");
    // A mention on a file wkr can't see tells wkr nothing.
    f.ok(&f.call("ann", "POST", "/api/v1/comments/teams/alpha/priv/z-secret.sc", json!({"text": "secret @wkr"})), "private mention");
    assert_eq!(att("wkr").json()["unread"], 1, "a mention on a private file counted");
    // The same answer is 304 with its ETag; it moves when something new arrives.
    let etag = r.header("ETag").expect("attention has an ETag");
    let head = [("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", "wkr@example.com"), ("If-None-Match", etag.as_str())];
    assert_eq!(request(&f.s.addr, "GET", "/api/v1/attention", &head, b"").status, 304);
    f.ok(&f.call("ann", "POST", "/api/v1/comments/teams/alpha/folder/x.sc", json!({"text": "reply", "parent": parent})), "reply");
    assert_eq!(request(&f.s.addr, "GET", "/api/v1/attention", &head, b"").status, 200, "a new notification kept the 304");
    assert_eq!(att("wkr").json()["unread"], 2);
    // Once wkr leaves the team, none of it counts, and nothing names the team.
    f.ok(&f.call("boss", "DELETE", "/api/v1/teams/alpha/members/wkr", Value::Null), "remove wkr");
    let r = att("wkr");
    assert_eq!(r.json()["unread"], 0, "{}", r.text());
    assert!(!r.text().contains("alpha"), "{}", r.text());
    let lib = lib(&f, "wkr", "");
    assert_eq!(lib.json()["unread"], 0, "the sources' unread disagrees with attention: {}", lib.text());
}

#[test]
fn a_save_against_an_older_etag_is_412_and_changes_nothing() {
    let f = Fixture::new("p3a-412");
    let row = |who: &str| {
        let v = page(&f, who, "path:teams/alpha", "").json();
        v["entries"].as_array().unwrap().iter().find(|e| e["name"] == "plain.sc").cloned().unwrap_or_else(|| panic!("{v}"))
    };
    let seen = row("ann");
    let etag = seen["etag"].as_str().expect("rows carry an etag").to_string();
    assert_eq!(row("wkr")["etag"], etag.as_str(), "two people see different etags for one file");
    // ann saves first, against the etag she saw.
    let put = |who: &str, headers: &[(&str, &str)], body: &[u8]| {
        let email = format!("{who}@example.com");
        let origin = format!("http://{}", f.s.addr);
        let mut h = vec![("X-Serve-Proxy-Secret", PROXY_SECRET), ("X-Forwarded-Email", email.as_str()), ("Origin", origin.as_str())];
        h.extend_from_slice(headers);
        request(&f.s.addr, "PUT", "/api/v1/files/teams/alpha/plain.sc", &h, body)
    };
    let first = put("ann", &[("If-Match", &etag)], b"\"ann's save\"");
    assert_eq!(first.status, 200, "{}", first.text());
    let newer = first.json()["etag"].as_str().unwrap().to_string();
    assert_ne!(newer, etag);
    // wkr's save against the same old etag loses, and changes nothing.
    let second = put("wkr", &[("If-Match", &etag)], b"\"wkr's save\"");
    assert_eq!(second.status, 412, "{}", second.text());
    let now = f.call("ann", "GET", "/api/v1/files/teams/alpha/plain.sc", Value::Null);
    assert_eq!(now.body, b"\"ann's save\"", "a refused save changed the file");
    // Save As over an existing name is refused the same way.
    assert_eq!(put("wkr", &[("If-None-Match", "*")], b"\"over\"").status, 412);
    // The library shows the new etag, so a client can tell its copy is stale.
    assert_eq!(row("wkr")["etag"], newer.as_str());
    // Against the current etag it works.
    assert_eq!(put("wkr", &[("If-Match", &newer)], b"\"wkr's save\"").status, 200);
}
