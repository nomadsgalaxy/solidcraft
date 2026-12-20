//! Host-independent Hub commands never access a backend or open a dialog.
use super::CommandSpec;
use crate::params::bad;
use crate::schema::hub::Request;
use crate::schema::{TypedContract, output_schema_for};
use crate::{Result, Session};
use serde_json::Value;
const EMPTY: TypedContract<crate::schema::library::Empty> = TypedContract::new();
const CONTRACT: TypedContract<Request> = TypedContract::new();
pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new("hub.inspect","Inspect Hub",crate::checked!("hub.inspect",inspect)).contract(&EMPTY).output(output_schema_for::<crate::schema::hub::Inspection>).icon("hub").noundo().read_only().doc_only().params("{} → inspection intent; the UI host returns its backend-neutral catalog and opaque item keys"),
    CommandSpec::new("hub.connect","Connect Hub",crate::checked!("hub.connect",connect)).contract(&EMPTY).output(output_schema_for::<crate::schema::library::Empty>).icon("hub").noundo().read_only().doc_only().params("{} → connection intent; ui.start opens account settings, explicit execution opens no dialog"),
    CommandSpec::new("hub.action", "Hub Action", crate::checked!("hub.action", run))
        .contract(&CONTRACT).output(output_schema_for::<Request>).icon("folder")
        .noundo().read_only().doc_only()
        .params("action: toggle|view|choose|browse|search|refresh|more|open|insert|details|create_folder|rename|delete|notifications|open_version|promote|compare|cancel_compare|reserve|release|release_on_save; hub?: opaque hub id; node?: item id; at?: [x,y,z] mm for insert; parent?: folder id; name?: new name; query?: text; version?: a saved version (open_version: read-only; promote: make it current again); from?, to?: two versions to compare; reserve/release: keep others from saving over an item, or end that (someone else's needs the right to break it); cancel_compare: stop the comparison under way; on?: release_on_save, whether the next save of the open design also releases your reservation of it; note?: save_note, at most 500 characters, kept on the version the next save of the open team design makes (empty: none); git_status|git_sync|git_pull|git_unlink {hub, node: a project}: where it stands with its Git repository, sync (message?: the commit message) or pull, unlink; git_hosts {hub}; git_repos {hub, node, host}; git_link {hub, node, repo: owner/name or name, host?, branch?}; git_token {hub, host, forget}: keep the token typed in the panel (never a parameter) or forget yours; git_resolve {hub, node: a file, choice: mine|theirs|both}; git_reviews {hub}: show the changes waiting for review; git_review {hub, project, branch, decision: approve|send_back|withdraw, note? (send_back needs one)}; git_review_compare {hub, file, branch}; step_download {hub, node: a design, path: an absolute .step path}: save the STEP the server keeps beside it → validated Hub intent; no dialog"),
];
fn run(_: &mut Session, value: &Value) -> Result<Value> {
    let request: Request = serde_json::from_value(value.clone()).map_err(|e| bad("hub.action", e.to_string()))?;
    let bounded = |value: &str, max: usize| !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control);
    let hub = match &request {
        Request::Toggle { .. } | Request::Connect | Request::ReleaseOnSave { .. } => None,
        Request::SaveNote { note } => {
            if note.chars().take(501).count() > 500 || note.chars().any(|c| c.is_control() && c != '\n') {
                return Err(bad("hub.action", "a save note is at most 500 characters"));
            }
            None
        }
        Request::GitHosts { hub }
        | Request::GitReviews { hub }
        | Request::GitStatus { hub, .. }
        | Request::GitPull { hub, .. }
        | Request::GitUnlink { hub, .. } => Some(hub),
        Request::GitSync { hub, message, .. } => {
            if message.as_ref().is_some_and(|m| m.chars().take(501).count() > 500 || m.chars().any(|c| c.is_control() && c != '\n')) {
                return Err(bad("hub.action", "a sync message is at most 500 characters"));
            }
            Some(hub)
        }
        Request::GitRepos { hub, host, .. } | Request::GitToken { hub, host, .. } => {
            if !bounded(host, 128) {
                return Err(bad("hub.action", "give a Git host, at most 128 characters"));
            }
            Some(hub)
        }
        Request::GitLink { hub, host, repo, branch, .. } => {
            if !bounded(repo, 256) || host.as_deref().is_some_and(|h| !bounded(h, 128)) || branch.as_deref().is_some_and(|b| !bounded(b, 256)) {
                return Err(bad("hub.action", "give a repository (owner/name), at most 256 characters, and an optional host and branch"));
            }
            Some(hub)
        }
        Request::GitResolve { hub, choice, .. } => {
            if !matches!(choice.as_str(), "mine" | "theirs" | "both") {
                return Err(bad("hub.action", "choice is mine, theirs or both"));
            }
            Some(hub)
        }
        Request::GitReview { hub, project, branch, decision, note } => {
            let note = note.as_deref().map(str::trim).filter(|n| !n.is_empty());
            if !bounded(project, 4096) || !bounded(branch, 256) || !matches!(decision.as_str(), "approve" | "send_back" | "withdraw") {
                return Err(bad("hub.action", "give the review's project and branch, and a decision: approve, send_back or withdraw"));
            }
            if (decision == "send_back" && note.is_none()) || note.is_some_and(|n| n.chars().take(2001).count() > 2000) {
                return Err(bad("hub.action", "sending a change back needs a note, at most 2000 characters"));
            }
            Some(hub)
        }
        Request::GitReviewCompare { hub, file, branch } => {
            if !bounded(file, 4096) || !bounded(branch, 256) {
                return Err(bad("hub.action", "give the file and the review's branch"));
            }
            Some(hub)
        }
        Request::StepDownload { hub, node, path } => {
            if !bounded(node, 4096)
                || !bounded(path, 4096)
                || !path.to_ascii_lowercase().ends_with(".step")
                || !std::path::Path::new(path).is_absolute()
            {
                return Err(bad("hub.action", "give the design and an absolute path ending in .step"));
            }
            Some(hub)
        }
        Request::View { view } => {
            if !matches!(view.as_str(), "large" | "compact" | "grid" | "tree") {
                return Err(bad("hub.action", "unknown view"));
            }
            None
        }
        Request::Choose { hub }
        | Request::Browse { hub, .. }
        | Request::Refresh { hub }
        | Request::More { hub }
        | Request::Open { hub, .. }
        | Request::Insert { hub, .. }
        | Request::Details { hub, .. }
        | Request::Delete { hub, .. }
        | Request::Notifications { hub }
        | Request::Reserve { hub, .. }
        | Request::Release { hub, .. }
        | Request::CancelCompare { hub } => Some(hub),
        Request::OpenVersion { hub, version, .. } | Request::Promote { hub, version, .. } => {
            if !bounded(version, 64) {
                return Err(bad("hub.action", "give a version, at most 64 characters"));
            }
            Some(hub)
        }
        Request::Compare { hub, from, to, .. } => {
            if !bounded(from, 64) || !bounded(to, 64) || from == to {
                return Err(bad("hub.action", "compare two different versions, each at most 64 characters"));
            }
            Some(hub)
        }
        Request::Search { hub, query } => {
            if query.chars().take(257).count() > 256 || query.chars().any(char::is_control) {
                return Err(bad("hub.action", "query exceeds 256 characters or contains controls"));
            }
            Some(hub)
        }
        Request::CreateFolder { hub, name, .. } | Request::Rename { hub, name, .. } => {
            if !bounded(name, 240) || name.trim().is_empty() || name.starts_with('.') || name.chars().any(|c| matches!(c, '/' | '\\' | ':')) {
                return Err(bad("hub.action", "give one file or folder name, at most 240 bytes"));
            }
            Some(hub)
        }
    };
    if hub.is_some_and(|id| !bounded(id, 4096)) {
        return Err(bad("hub.action", "invalid hub identity"));
    }
    let node = match &request {
        Request::Browse { node, .. } => node.as_deref(),
        Request::CreateFolder { parent, .. } => parent.as_deref(),
        Request::Open { node, .. }
        | Request::Insert { node, .. }
        | Request::Details { node, .. }
        | Request::Rename { node, .. }
        | Request::Delete { node, .. }
        | Request::OpenVersion { node, .. }
        | Request::Promote { node, .. }
        | Request::Compare { node, .. }
        | Request::Reserve { node, .. }
        | Request::Release { node, .. }
        | Request::GitStatus { node, .. }
        | Request::GitSync { node, .. }
        | Request::GitPull { node, .. }
        | Request::GitRepos { node, .. }
        | Request::GitLink { node, .. }
        | Request::GitUnlink { node, .. }
        | Request::GitResolve { node, .. } => Some(node.as_str()),
        _ => None,
    };
    if node.is_some_and(|id| !bounded(id, 4096)) {
        return Err(bad("hub.action", "invalid item identity"));
    }
    if let Request::Insert { at: Some(at), .. } = &request
        && !at.iter().all(|v| v.is_finite() && v.abs() <= 1.0e6)
    {
        return Err(bad("hub.action", "at must be three finite numbers within 1000 m of the origin"));
    }
    serde_json::to_value(request).map_err(|e| bad("hub.action", e.to_string()))
}
fn connect(_: &mut Session, _: &Value) -> Result<Value> {
    Ok(serde_json::json!({}))
}

fn inspect(_: &mut Session, _: &Value) -> Result<Value> {
    serde_json::to_value(crate::schema::hub::Inspection::default()).map_err(|error| bad("hub.inspect", error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn headless_hub_actions_validate_without_changing_the_design() {
        let mut session = Session::default();
        for value in [
            json!({"action":"open","hub":"example","node":"part"}),
            json!({"action":"toggle","visible":true}),
            json!({"action":"insert","hub":"example","node":"part","document":1,"at":[10,-5,0]}),
            json!({"action":"open_version","hub":"example","node":"part","version":"3","document":1}),
            json!({"action":"promote","hub":"example","node":"part","version":"3"}),
            json!({"action":"compare","hub":"example","node":"part","from":"2","to":"3"}),
            json!({"action":"reserve","hub":"example","node":"part"}),
            json!({"action":"release","hub":"example","node":"part"}),
            json!({"action":"cancel_compare","hub":"example"}),
            json!({"action":"release_on_save","on":true}),
            json!({"action":"save_note","note":"Thicker wall"}),
            json!({"action":"save_note","note":""}),
            json!({"action":"compare","hub":"example","node":"part","from":"3","to":"theirs"}),
            json!({"action":"git_status","hub":"example","node":"project"}),
            json!({"action":"git_sync","hub":"example","node":"project","message":"Longer arm"}),
            json!({"action":"git_pull","hub":"example","node":"project"}),
            json!({"action":"git_hosts","hub":"example"}),
            json!({"action":"git_repos","hub":"example","node":"project","host":"cad"}),
            json!({"action":"git_link","hub":"example","node":"project","repo":"research/gearbox","host":"cad","branch":null}),
            json!({"action":"git_unlink","hub":"example","node":"project"}),
            json!({"action":"git_token","hub":"example","host":"cad","forget":true}),
            json!({"action":"git_resolve","hub":"example","node":"part","choice":"both"}),
            json!({"action":"git_reviews","hub":"example"}),
            json!({"action":"git_review","hub":"example","project":"teams/research/gearbox","branch":"work/alice","decision":"approve"}),
            json!({"action":"git_review","hub":"example","project":"teams/research/gearbox","branch":"work/alice","decision":"send_back","note":"Wall too thin"}),
            json!({"action":"git_review_compare","hub":"example","file":"teams/research/gearbox/arm.solidcraft","branch":"work/alice"}),
            json!({"action":"step_download","hub":"example","node":"part","path":if cfg!(windows) { "C:\\parts\\part.STEP" } else { "/home/ann/part.STEP" }}),
        ] {
            assert!(run(&mut session, &value).is_ok());
        }
        for value in [
            json!({"action":"view","view":"unknown"}),
            json!({"action":"rename","hub":"example","node":"part","name":"../bad"}),
            json!({"action":"search","hub":"example","query":"x".repeat(257)}),
            json!({"action":"insert","hub":"example","node":"part","at":[1.0e9,0,0]}),
            json!({"action":"insert","hub":"example","node":"part","at":[0,0]}),
            json!({"action":"compare","hub":"example","node":"part","from":"3","to":"3"}),
            json!({"action":"promote","hub":"example","node":"part","version":""}),
            json!({"action":"reserve","hub":"example"}),
            json!({"action":"release_on_save"}),
            json!({"action":"save_note","note":"x".repeat(501)}),
            json!({"action":"git_resolve","hub":"example","node":"part","choice":"merge"}),
            json!({"action":"git_review","hub":"example","project":"p","branch":"work/alice","decision":"send_back","note":" "}),
            json!({"action":"git_review","hub":"example","project":"p","branch":"work/alice","decision":"merge"}),
            json!({"action":"git_link","hub":"example","node":"project","repo":""}),
            json!({"action":"git_token","hub":"example","host":"cad","forget":false,"token":"secret"}),
            json!({"action":"git_status","hub":"example"}),
            json!({"action":"step_download","hub":"example","node":"part","path":"part.step"}),
            json!({"action":"step_download","hub":"example","node":"part","path":"/home/ann/part.sc"}),
        ] {
            assert!(run(&mut session, &value).is_err());
        }
    }
}
