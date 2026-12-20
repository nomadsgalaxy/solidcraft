//! docs/api/openapi.json against the code that serves it: every route in the spec is served, and
//! every route the server serves is in the spec. When one of these fails, the message names the
//! route; fix the spec (or the code) rather than the test.
#![cfg(all(test, feature = "teams"))]

use std::collections::BTreeSet;

use serde_json::{Value, json};

const SPEC: &str = include_str!("../../../../docs/api/openapi.json");
const TEAMS_SOURCE: &str = include_str!("teams/mod.rs");
const SERVE_SOURCE: &str = include_str!("mod.rs");
const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// The `/api/v1/` calls serve/mod.rs answers itself, before or instead of `teams::route`.
const SERVED_OUTSIDE_TEAMS_ROUTE: &[(&str, &str)] = &[
    ("GET", "/api/v1/health"),
    ("GET", "/api/v1/capabilities"),
    ("GET", "/api/v1/openapi.json"),
    ("GET", "/api/v1/info"),
    ("GET", "/api/v1/files"),
    ("GET", "/api/v1/files/{path}"),
    ("PUT", "/api/v1/files/{path}"),
    ("DELETE", "/api/v1/files/{path}"),
    ("GET", "/api/v1/folder"),
    ("GET", "/api/v1/folder/{path}"),
    ("PUT", "/api/v1/folder/{path}"),
    ("GET", "/api/v1/thumbnail/{path}"),
    ("GET", "/api/v1/tokens"),
    ("POST", "/api/v1/tokens"),
    ("DELETE", "/api/v1/tokens/{id}"),
    ("POST", "/api/v1/first-admin"),
];

/// Spec operation ids that differ from the `teams::route` op they reach (ids must be unique; these
/// routes share an op).
const OP_ALIASES: &[(&str, &str)] = &[("comments.reopen", "comments.resolve"), ("owners.list", "owners.get")];

fn spec() -> Value {
    serde_json::from_str(SPEC).expect("docs/api/openapi.json is not JSON")
}

/// Every `(METHOD, path template)` in the spec.
fn operations(spec: &Value) -> Vec<(String, String)> {
    let paths = spec["paths"].as_object().expect("docs/api/openapi.json has no `paths`");
    paths
        .iter()
        .flat_map(|(path, item)| METHODS.iter().filter(move |m| item.get(m.to_lowercase()).is_some()).map(move |m| (m.to_string(), path.clone())))
        .collect()
}

/// A sample value for a path parameter: a file path for `{path}`, a comment id for `{comment}`.
fn sample(param: &str) -> &'static str {
    match param {
        "path" => "a/b.solidcraft",
        "comment" => "c-x1",
        _ => "x1",
    }
}

/// `template` with each `{name}` replaced by its sample value.
fn instantiate(template: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}').expect("a `{` without its `}`");
        out.push_str(&rest[..open]);
        out.push_str(sample(&rest[open + 1..close]));
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Whether `concrete` fits `template`: `{path}` stands for one or more characters, `/` included;
/// any other `{name}` for one or more characters without a `/`.
fn fits(template: &str, concrete: &str) -> bool {
    let Some(open) = template.find('{') else { return template == concrete };
    let Some(after) = concrete.strip_prefix(&template[..open]) else { return false };
    let close = open + template[open..].find('}').expect("a `{` without its `}`");
    let (name, tail) = (&template[open + 1..close], &template[close + 1..]);
    (1..=after.len())
        .filter(|&i| after.is_char_boundary(i))
        .take_while(|&i| name == "path" || !after[..i].contains('/'))
        .any(|i| fits(tail, &after[i..]))
}

/// Whether the spec has a `method` route that `concrete` fits.
fn covers(ops: &[(String, String)], method: &str, concrete: &str) -> bool {
    ops.iter().any(|(m, t)| m == method && fits(t, concrete))
}

/// The source of `teams::route`: from `pub fn route(` to the function's closing brace.
fn route_source() -> &'static str {
    let start = TEAMS_SOURCE.find("pub fn route(").expect("teams/mod.rs has no `pub fn route(`");
    let len = TEAMS_SOURCE[start..].find("\n}\n").expect("`pub fn route(` doesn't end with `\\n}\\n`");
    &TEAMS_SOURCE[start..start + len]
}

/// The string literals in `src`. Simple: it doesn't know about char literals or raw strings,
/// which `teams::route` doesn't use.
fn string_literals(src: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = src;
    while let Some(open) = rest.find('"') {
        let body = &rest[open + 1..];
        let mut end = None;
        let mut escaped = false;
        for (i, ch) in body.char_indices() {
            match ch {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => {
                    end = Some(i);
                    break;
                }
                _ => escaped = false,
            }
        }
        let Some(end) = end else { break };
        out.push(&body[..end]);
        rest = &body[end + 1..];
    }
    out
}

/// The slice patterns `teams::route` matches, such as `["teams", t, "links", l]`, as their
/// elements.
fn slice_patterns(src: &str) -> Vec<Vec<&str>> {
    let mut out = Vec::new();
    let mut rest = src;
    while let Some(open) = rest.find("[\"") {
        let close = open + rest[open..].find(']').expect("a slice pattern without its `]`");
        out.push(rest[open + 1..close].split(',').map(str::trim).filter(|e| !e.is_empty()).collect());
        rest = &rest[close + 1..];
    }
    out
}

/// The paths after `/api/v1/` that a slice pattern stands for: literals stay, a binding becomes a
/// sample id, and `..` a file path (and a file path with a comment id after it).
fn concrete_paths(pattern: &[&str]) -> Vec<String> {
    let with = |rest: &str| {
        pattern
            .iter()
            .map(|e| match e.strip_prefix('"').and_then(|e| e.strip_suffix('"')) {
                Some(literal) => literal.to_string(),
                None if *e == ".." => rest.to_string(),
                None => sample("id").to_string(),
            })
            .collect::<Vec<_>>()
            .join("/")
    };
    let plain = with(sample("path"));
    if pattern.contains(&"..") { vec![plain, with(&format!("{}/{}", sample("path"), sample("comment")))] } else { vec![plain] }
}

/// The string literals in serve/mod.rs that name a route this spec covers, cut before any `{`
/// (a `format!` argument).
fn serve_route_literals() -> Vec<&'static str> {
    let mut out = Vec::new();
    for prefix in ["\"/api/v1/", "\"/api/docs", "\"/oauth/", "\"/.well-known/"] {
        for (at, _) in SERVE_SOURCE.match_indices(prefix) {
            let body = &SERVE_SOURCE[at + 1..];
            let literal = &body[..body.find('"').unwrap_or(body.len())];
            out.push(literal.split('{').next().unwrap_or(literal));
        }
    }
    out
}

/// Every `$ref` under `v`.
fn refs<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                match (k.as_str(), x) {
                    ("$ref", Value::String(r)) => out.push(r),
                    _ => refs(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| refs(x, out)),
        _ => {}
    }
}

#[test]
fn the_spec_is_openapi_3_1_with_unique_operation_ids_and_refs_that_resolve() {
    let spec = spec();
    let version = spec["openapi"].as_str().unwrap_or("");
    assert!(version.starts_with("3.1."), "docs/api/openapi.json is OpenAPI {version:?}, not 3.1.x");
    let mut seen = BTreeSet::new();
    for (method, path) in operations(&spec) {
        let id = spec["paths"][&path][method.to_lowercase()]["operationId"].as_str();
        let id = id.unwrap_or_else(|| panic!("{method} {path} has no operationId in docs/api/openapi.json"));
        assert!(seen.insert(id.to_string()), "operationId `{id}` is used twice in docs/api/openapi.json");
    }
    let mut found = Vec::new();
    refs(&spec, &mut found);
    assert!(!found.is_empty(), "docs/api/openapi.json has no $ref at all");
    for r in found {
        let pointer = r.strip_prefix('#').unwrap_or_else(|| panic!("$ref {r}: only refs inside docs/api/openapi.json (`#/…`)"));
        assert!(spec.pointer(pointer).is_some(), "$ref {r} in docs/api/openapi.json points at nothing");
    }
}

#[test]
fn every_route_in_the_spec_is_served() {
    let spec = spec();
    let ops = operations(&spec);
    for (method, template) in &ops {
        let Some(rest) = template.strip_prefix("/api/v1/") else { continue };
        if SERVED_OUTSIDE_TEAMS_ROUTE.contains(&(method.as_str(), template.as_str())) {
            continue;
        }
        let concrete = instantiate(rest);
        let (op, _) = super::teams::route(method, &concrete, &[], json!({})).unwrap_or_else(|| {
            panic!(
                "{method} {template} is in docs/api/openapi.json, but teams::route doesn't serve {method} /api/v1/{concrete}. \
                 Serve it, take it out of docs/api/openapi.json, or list it in SERVED_OUTSIDE_TEAMS_ROUTE when serve/mod.rs answers it"
            )
        });
        let id = spec["paths"][template][method.to_lowercase()]["operationId"].as_str().unwrap_or("");
        let want = OP_ALIASES.iter().find(|(alias, _)| *alias == id).map_or(id, |(_, op)| *op);
        assert_eq!(op, want, "{method} {template}: teams::route runs `{op}`, but its operationId in docs/api/openapi.json is `{id}`");
        // And the other way: each method teams::route takes at this path has a route in the spec.
        for m in METHODS {
            if super::teams::route(m, &concrete, &[], json!({})).is_some() {
                assert!(
                    covers(&ops, m, &format!("/api/v1/{concrete}")),
                    "teams::route serves {m} /api/v1/{concrete}, but docs/api/openapi.json has no {m} route that fits it: add it to docs/api/openapi.json"
                );
            }
        }
    }
    for (method, template) in SERVED_OUTSIDE_TEAMS_ROUTE {
        assert!(
            ops.iter().any(|(m, t)| m == method && t == template),
            "{method} {template} is in SERVED_OUTSIDE_TEAMS_ROUTE but not in docs/api/openapi.json: add it to docs/api/openapi.json"
        );
        let stem = template.split('{').next().unwrap_or(*template);
        let short = stem.strip_prefix("/api/v1/").unwrap_or(stem);
        assert!(
            SERVE_SOURCE.contains(&format!("\"{stem}")) || SERVE_SOURCE.contains(&format!("\"{short}")),
            "{method} {template} is in SERVED_OUTSIDE_TEAMS_ROUTE, but serve/mod.rs never names `{stem}`"
        );
    }
    // Routes outside `/api/v1/` (`/mcp`, `/oauth/…`, `/api/docs`) are serve/mod.rs's.
    for (method, template) in ops.iter().filter(|(_, t)| !t.starts_with("/api/v1/")) {
        assert!(
            SERVE_SOURCE.contains(&format!("\"{template}\"")),
            "{method} {template} is in docs/api/openapi.json, but serve/mod.rs never names it"
        );
    }
}

#[test]
fn every_route_the_code_serves_is_in_the_spec() {
    let spec = spec();
    let ops = operations(&spec);
    let source = route_source();
    // Colon actions (`{id}:approve`, `{path}:move`): try every lower-case word teams::route names.
    let actions: BTreeSet<&str> = string_literals(source)
        .into_iter()
        .map(|s| s.trim_start_matches(':'))
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .collect();
    let suffixes: Vec<String> = std::iter::once(String::new()).chain(actions.iter().map(|a| format!(":{a}"))).collect();
    let mut served = 0;
    for pattern in slice_patterns(source) {
        for base in concrete_paths(&pattern) {
            for suffix in &suffixes {
                let rest = format!("{base}{suffix}");
                for m in METHODS {
                    if super::teams::route(m, &rest, &[], json!({})).is_none() {
                        continue;
                    }
                    served += 1;
                    assert!(
                        covers(&ops, m, &format!("/api/v1/{rest}")),
                        "teams::route serves {m} /api/v1/{rest} (the pattern [{}]), but docs/api/openapi.json has no {m} route that fits it: add it to docs/api/openapi.json",
                        pattern.join(", ")
                    );
                }
            }
        }
    }
    assert!(served > 60, "found only {served} routes in teams::route's source: did its shape change? (see slice_patterns)");

    let paths: Vec<&String> = spec["paths"].as_object().expect("no `paths`").keys().collect();
    for literal in serve_route_literals() {
        assert!(
            paths.iter().any(|p| p.starts_with(literal) || literal.trim_end_matches('/') == p.as_str()),
            "serve/mod.rs serves `{literal}`, but no path in docs/api/openapi.json starts with it: add it to docs/api/openapi.json"
        );
    }
}
