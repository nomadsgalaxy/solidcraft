//! What the Hub shows about Git, reservations and saves, worked out from the server's replies:
//! plain data and the actions each piece allows. No drawing and no toolkit here, so any view of
//! the Hub (this panel or another) draws the same state; `git.rs` and `items.rs` only paint it.
use std::collections::{HashMap, HashSet};

use solidcraft_engine::schema::hub_git::{Host, ItemGit, OpenReply, Repos, Review, Status};

use super::provider::{Node, NodeId, Request, Saved};

pub use solidcraft_engine::schema::hub_git::MAX_NOTE;

/// File lines a project's status lists before it only counts the rest.
const LISTED: usize = 3;

/// How a line reads: its colour comes from the theme where it's drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Dim,
    Text,
    Warn,
    Error,
    Good,
}

/// The link window: the project it links, the host and repository picked, and the branch typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Linking {
    pub node: NodeId,
    pub host: Option<String>,
    pub repo: Option<String>,
    pub branch: String,
}

/// What the Hub knows of Git on the hub shown: the server's answers and what's being typed.
#[derive(Default)]
pub(crate) struct State {
    /// By project key.
    pub statuses: HashMap<String, Status>,
    /// The projects whose status was asked for since the last refresh.
    pub asked: HashSet<String>,
    /// The project whose sync or pull is under way.
    pub busy: Option<String>,
    /// What the last sync or pull of each project did, in words.
    pub results: HashMap<String, String>,
    pub hosts: Option<Vec<Host>>,
    /// Account settings asked for the hosts once.
    pub hosts_asked: bool,
    pub repos: Option<Repos>,
    pub reviews: Option<Vec<Review>>,
    pub reviews_open: bool,
    /// The sync message being typed.
    pub message: String,
    /// The token being typed, and for which host: only ever sent, never a command parameter.
    pub token: String,
    pub token_host: Option<String>,
    pub linking: Option<Linking>,
    /// Send-back notes being typed, by review branch.
    pub notes: HashMap<String, String>,
}

/// A time in seconds as the Hub writes times.
pub fn when(seconds: u64) -> String {
    saved(Saved::Timestamp(seconds.saturating_mul(1000)))
}
/// A time as the Hub writes times.
pub fn saved(value: Saved) -> String {
    let Saved::Timestamp(ms) = value;
    if ms > 253_402_300_799_999 {
        return "—".into();
    }
    let date = solidcraft_engine::crash::utc(ms / 1000);
    format!("{} UTC", date.get(..16).unwrap_or(&date).replace('T', " "))
}
/// Now, in milliseconds since 1970 (`web_time`: the browser has no `std` clock).
pub fn now_ms() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The status area of a linked project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusView {
    /// `repo · branch`.
    pub title: String,
    pub host: String,
    pub lines: Vec<(String, Tone)>,
    pub can_sync: bool,
    pub can_pull: bool,
}
pub fn status_view(link: &ItemGit, status: Option<&Status>, result: Option<&String>, busy: bool) -> StatusView {
    let repo = status.map_or(link.repo.clone(), |s| s.repo.clone());
    let branch = status.and_then(|s| s.branch.clone()).or(link.branch.clone());
    let title = match branch {
        Some(branch) => format!("{repo} · {branch}"),
        None => repo,
    };
    let host = status.and_then(|s| s.host_name.clone()).unwrap_or(link.host.clone());
    let can = status.map(|s| s.can).unwrap_or_default();
    StatusView { title, host, lines: status_lines(status, result), can_sync: can.sync && !busy, can_pull: can.pull && !busy }
}
fn counted(n: usize, one: &'static str, many: impl Fn(&str) -> String) -> String {
    if n == 1 { one.to_owned() } else { many(&n.to_string()) }
}
fn status_lines(status: Option<&Status>, result: Option<&String>) -> Vec<(String, Tone)> {
    let Some(s) = status else { return vec![(tr!("hub.git_status_loading").to_owned(), Tone::Dim)] };
    let mut out = Vec::new();
    let synced = s.last_sync.map_or_else(|| tr!("hub.git_never_synced").to_owned(), |at| tr!("hub.git_last_sync", when = &when(at)));
    let push = match s.push_as.as_str() {
        "you" => tr!("hub.git_push_as_you"),
        "service" => tr!("hub.git_push_as_service"),
        _ => tr!("hub.git_push_as_nobody"),
    };
    out.push((format!("{synced} · {push}"), Tone::Dim));
    if let Some(error) = s.error.as_deref().filter(|e| !e.is_empty()) {
        out.push((tr!("hub.git_error", error = error), Tone::Error));
    }
    let mut listed = 0;
    if !s.conflicts.is_empty() {
        out.push((counted(s.conflicts.len(), tr!("hub.git_conflicts_one"), |n| tr!("hub.git_conflicts", n = n)), Tone::Warn));
        for c in s.conflicts.iter().take(LISTED) {
            out.push((format!("  {}", c.path), Tone::Text));
            listed += 1;
        }
    }
    if !s.incoming.is_empty() {
        let n = s.incoming.len();
        out.push((counted(n, tr!("hub.git_incoming_one"), |n| tr!("hub.git_incoming", n = n)), Tone::Text));
        for c in s.incoming.iter().take(LISTED.saturating_sub(listed)) {
            let by = [c.author.clone(), c.message.clone()].into_iter().flatten().collect::<Vec<_>>().join(": ");
            out.push((if by.is_empty() { format!("  {}", c.path) } else { format!("  {} · {by}", c.path) }, Tone::Dim));
            listed += 1;
        }
        if n > LISTED && listed == LISTED {
            out.push((format!("  {}", tr!("hub.git_more", n = &n.saturating_sub(LISTED).to_string())), Tone::Dim));
        }
    }
    if !s.outgoing.is_empty() {
        out.push((counted(s.outgoing.len(), tr!("hub.git_outgoing_one"), |n| tr!("hub.git_outgoing", n = n)), Tone::Text));
        for c in s.outgoing.iter().take(LISTED.saturating_sub(listed)) {
            let change = match c.change.as_str() {
                "??" => tr!("hub.git_change_new"),
                "D" => tr!("hub.git_change_deleted"),
                _ => tr!("hub.git_change_changed"),
            };
            out.push((format!("  {} · {change}", c.path), Tone::Dim));
        }
    }
    if !s.reviews.is_empty() {
        out.push((counted(s.reviews.len(), tr!("hub.git_reviews_one"), |n| tr!("hub.git_reviews", n = n)), Tone::Text));
    }
    if s.conflicts.is_empty() && s.incoming.is_empty() && s.outgoing.is_empty() && s.error.is_none() {
        out.push((tr!("hub.git_up_to_date").to_owned(), Tone::Good));
    }
    if let Some(result) = result {
        out.push((result.clone(), Tone::Good));
    }
    out
}

/// What a pull or sync did, in a line.
pub fn outcome(reply: &Status) -> String {
    let mut parts = Vec::new();
    if !reply.sent.is_empty() {
        parts.push(tr!("hub.git_sent", n = &reply.sent.len().to_string()));
    }
    if !reply.received.is_empty() {
        parts.push(tr!("hub.git_received", n = &reply.received.len().to_string()));
    }
    if !reply.new_conflicts.is_empty() {
        parts.push(tr!("hub.git_new_conflicts", n = &reply.new_conflicts.len().to_string()));
    }
    if let Some(branch) = &reply.review {
        parts.push(tr!("hub.git_sent_for_review", branch = branch));
    }
    if parts.is_empty() { tr!("hub.git_nothing_changed").to_owned() } else { parts.join(" · ") }
}

/// One way to settle a conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// `mine`, `theirs` or `both`, as the server takes it.
    pub choice: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
    pub handle: &'static str,
    pub enabled: bool,
}
/// A file changed here and in Git, and what can settle it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictView {
    pub title: &'static str,
    /// Who changed it in Git, when and why.
    pub theirs: Option<String>,
    pub deleted: Option<&'static str>,
    pub choices: Vec<Choice>,
    /// Compare with Git's side: the version here it compares, when it can.
    pub compare: Option<String>,
}
pub fn conflict_view(node: &Node) -> Option<ConflictView> {
    let conflict = node.git.as_ref()?.conflict.as_ref()?;
    let title = if conflict.kind == "reserved" { tr!("hub.git_conflict_reserved") } else { tr!("hub.git_conflict_changed") };
    let theirs = conflict.theirs.as_ref().map(|theirs| {
        let who = theirs.author.clone().unwrap_or_else(|| tr!("hub.someone").to_owned());
        match theirs.message.as_deref().filter(|m| !m.is_empty()) {
            Some(message) => tr!("hub.git_theirs_by_message", name = &who, when = &when(theirs.time), message = message),
            None => tr!("hub.git_theirs_by", name = &who, when = &when(theirs.time)),
        }
    });
    let deleted = if conflict.deleted_there {
        Some(tr!("hub.git_deleted_there"))
    } else if conflict.deleted_here {
        Some(tr!("hub.git_deleted_here"))
    } else {
        None
    };
    let enabled = node.abilities.edit;
    let choices = vec![
        Choice { choice: "mine", label: tr!("hub.git_keep_mine"), tip: tr!("hub.git_keep_mine_tip"), handle: "hub:git_keep_mine", enabled },
        Choice { choice: "theirs", label: tr!("hub.git_take_theirs"), tip: tr!("hub.git_take_theirs_tip"), handle: "hub:git_take_theirs", enabled },
        Choice { choice: "both", label: tr!("hub.git_keep_both"), tip: tr!("hub.git_keep_both_tip"), handle: "hub:git_keep_both", enabled },
    ];
    let compare = node.latest().map(|v| v.id.clone()).filter(|_| node.abilities.open_version);
    Some(ConflictView { title, theirs, deleted, choices, compare })
}
/// What a click on a conflict's choice asks for.
pub fn resolve_request(hub: &str, node: &Node, choice: &str) -> Request {
    Request::GitResolve { hub: hub.into(), node: node.key.clone(), choice: choice.into() }
}
/// What Compare on a conflict asks for: this version against Git's.
pub fn compare_theirs_request(hub: &str, node: &Node, current: &str) -> Request {
    Request::Compare { hub: hub.into(), node: node.key.clone(), from: current.into(), to: "theirs".into() }
}
/// A file's other Git rows: its lock in Git, what isn't in Git yet, the review it waits in.
pub fn git_rows(node: &Node) -> Vec<String> {
    let Some(git) = &node.git else { return Vec::new() };
    let mut rows = Vec::new();
    if let Some(login) = &git.locked_by {
        rows.push(tr!("hub.git_locked_by", login = login));
    }
    if git.unsent > 0 {
        rows.push(counted(git.unsent as usize, tr!("hub.git_unsent_one"), |n| tr!("hub.git_unsent", n = n)));
    }
    if let Some(branch) = &git.review {
        rows.push(tr!("hub.git_in_review", branch = branch));
    }
    rows
}
/// The Git mark on a row: what it says, and whether it asks for attention. `None`: no mark.
pub fn git_mark(node: &Node) -> Option<(String, bool)> {
    let git = node.git.as_ref()?;
    if node.is_folder() {
        Some((tr!("hub.git_kept_in", repo = &git.repo), false))
    } else if git.conflict.is_some() {
        Some((tr!("hub.git_conflict_mark").to_owned(), true))
    } else {
        git.locked_by.as_ref().map(|login| (tr!("hub.git_locked_by", login = login), true))
    }
}

/// One review in the list, and what this account may do with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewView {
    pub by: String,
    /// The project, its branch and since when.
    pub place: String,
    pub state: (String, Tone),
    /// Each file's name and its path for Compare.
    pub files: Vec<(String, String)>,
    pub blocked: Option<String>,
    /// Approve shown (it may wait on `blocked`), and whether it can be pressed.
    pub approve: Option<bool>,
    pub send_back: bool,
    pub withdraw: bool,
}
pub fn review_view(review: &Review) -> ReviewView {
    let by = review.by.name.clone().or(review.by.id.clone()).unwrap_or_else(|| tr!("hub.someone").to_owned());
    let project = review.project.rsplit('/').next().unwrap_or(&review.project);
    let place = format!("{project} · {} · {}", review.branch, tr!("hub.git_since", when = &when(review.since)));
    let state = match review.state.as_str() {
        "sent_back" => (tr!("hub.git_review_sent_back", note = review.note.as_deref().unwrap_or("")), Tone::Warn),
        _ => (tr!("hub.git_review_waiting").to_owned(), Tone::Dim),
    };
    let files = review
        .files
        .iter()
        .map(|file| {
            let name = file.rsplit('/').next().unwrap_or(file).to_owned();
            let path = if file.starts_with(&format!("{}/", review.project)) { file.clone() } else { format!("{}/{file}", review.project) };
            (name, path)
        })
        .collect();
    ReviewView {
        by: tr!("hub.git_review_by", name = &by),
        place,
        state,
        files,
        blocked: review.blocked.as_ref().map(|reason| tr!("hub.git_review_blocked", reason = reason)),
        approve: review.can.approve.then_some(review.blocked.is_none()),
        send_back: review.can.send_back,
        withdraw: review.can.withdraw,
    }
}
/// A decision on a review; `None` when it can't be taken (sending back needs a note, approving
/// waits on what blocks it).
pub fn review_request(hub: &str, review: &Review, decision: &str, note: Option<&str>) -> Option<Request> {
    let note = note.map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
    let allowed = match decision {
        "approve" => review.can.approve && review.blocked.is_none(),
        "send_back" => review.can.send_back && note.is_some(),
        "withdraw" => review.can.withdraw,
        _ => false,
    };
    allowed.then(|| Request::GitReview {
        hub: hub.into(),
        project: review.project.clone(),
        branch: review.branch.clone(),
        decision: decision.into(),
        note: note.filter(|_| decision == "send_back"),
    })
}

/// The link window's repositories: each one's name and line, unarchived only.
pub fn repo_rows(repos: &Repos) -> Vec<(String, String)> {
    repos
        .repos
        .iter()
        .filter(|r| !r.archived)
        .map(|repo| {
            let detail = if repo.empty { tr!("hub.git_repo_empty").to_owned() } else { repo.description.clone() };
            let line = if detail.is_empty() { repo.full_name.clone() } else { format!("{} · {detail}", repo.full_name) };
            (repo.full_name.clone(), line)
        })
        .collect()
}
/// What Link asks for, once a repository is picked.
pub(crate) fn link_request(hub: &str, project: &str, linking: &Linking) -> Option<Request> {
    let repo = linking.repo.clone()?;
    let branch = Some(linking.branch.trim().to_owned()).filter(|b| !b.is_empty());
    Some(Request::GitLink { hub: hub.into(), node: project.into(), host: linking.host.clone(), repo, branch })
}
/// Who syncs as whom on a host, for account settings.
pub fn token_state(host: &Host) -> String {
    match (&host.login, host.token) {
        (Some(login), true) => tr!("hub.git_token_as", login = login),
        (None, true) => tr!("hub.git_token_kept").to_owned(),
        (_, false) if host.service => tr!("hub.git_token_service").to_owned(),
        _ => tr!("hub.git_token_none").to_owned(),
    }
}

/// Who has a file reserved, in a line: by name and since when, until when it ends, or that it
/// ended (the server ends it and tells the holder; until the next refresh it reads as ended).
/// `None` when nobody has.
pub fn reservation_line(node: &Node, now_ms: u64) -> Option<String> {
    let r = node.reservation.as_ref()?;
    let since = r.since.map(saved).unwrap_or_default();
    let who = r.name.clone().unwrap_or_else(|| tr!("hub.someone").to_owned());
    if let Some(Saved::Timestamp(ends)) = r.expires {
        let at = saved(Saved::Timestamp(ends));
        if ends <= now_ms {
            return Some(if r.mine { tr!("hub.reservation_ended_yours", when = &at) } else { tr!("hub.reservation_ended", name = &who, when = &at) });
        }
        return Some(match (&r.name, r.mine) {
            (_, true) => tr!("hub.reserved_by_you_until", when = &since, ends = &at),
            (Some(name), false) => tr!("hub.reserved_by_until", name = name, when = &since, ends = &at),
            (None, false) => tr!("hub.reserved_by_hidden").to_owned(),
        });
    }
    Some(match (&r.name, r.mine) {
        (_, true) => tr!("hub.reserved_by_you", when = &since),
        (Some(name), false) => tr!("hub.reserved_by", name = name, when = &since),
        (None, false) => tr!("hub.reserved_by_hidden").to_owned(),
    })
}

/// What this account may do with the item, said plainly: someone else's reservation makes a file
/// it could write read-only for now.
pub fn access(node: &Node) -> String {
    match &node.reservation {
        Some(r) if !r.mine && (node.abilities.edit || node.abilities.release || node.abilities.break_reservation) => {
            let who = r.name.clone().unwrap_or_else(|| tr!("hub.someone").to_owned());
            tr!("hub.access_reserved", name = &who)
        }
        _ if node.abilities.edit => tr!("library.writable").to_owned(),
        _ if node.abilities.download => tr!("library.read_only").to_owned(),
        _ => tr!("library.preview_only").to_owned(),
    }
}

/// What the card offers about a file's reservation, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReservationChoice {
    Reserve,
    /// End this account's own.
    Release,
    /// End someone else's, after a confirmation that names them.
    Break {
        holder: String,
    },
}
pub fn reservation_choices(node: &Node) -> Vec<ReservationChoice> {
    let a = node.abilities;
    let mut choices = Vec::new();
    if a.reserve {
        choices.push(ReservationChoice::Reserve);
    }
    if a.release {
        choices.push(ReservationChoice::Release);
    } else if a.break_reservation {
        let holder = node.reservation.as_ref().and_then(|r| r.name.clone()).unwrap_or_else(|| tr!("hub.someone").to_owned());
        choices.push(ReservationChoice::Break { holder });
    }
    choices
}

/// The question before breaking someone else's reservation: whose it is, since when, and what
/// follows. `None` when there's no one else's reservation to break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreakPrompt {
    pub title: String,
    pub body: String,
}
pub fn break_prompt(node: &Node) -> Option<BreakPrompt> {
    let r = node.reservation.as_ref().filter(|r| !r.mine && node.abilities.break_reservation)?;
    let name = r.name.clone().unwrap_or_else(|| tr!("hub.someone").to_owned());
    let since = r.since.map(saved).unwrap_or_default();
    Some(BreakPrompt {
        title: tr!("hub.break_confirm_title", name = &name),
        body: tr!("hub.break_confirm_body", name = &name, file = &node.name, when = &since),
    })
}

/// Why a save was refused because someone else has the file reserved: by name and since when
/// when the server lets this account see who (the item's `reserved_by`), else only that someone has.
pub fn save_reserved(holder: Option<&crate::parts_library::provider::Holder>) -> String {
    match holder.filter(|h| !h.mine).and_then(|h| h.name.clone().or(h.id.clone()).map(|name| (name, h.since))) {
        Some((name, since)) => tr!("hub.save_reserved_by", name = &name, when = &when(since)),
        None => tr!("hub.save_reserved").to_owned(),
    }
}

/// How a compare legend's swatch is filled. A colour the theme gives two keys (1-bit gives every
/// key black) is told apart by its fill instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Solid,
    Hatched,
    CrossHatched,
}
/// The fill of each legend key, in order: the first key of a colour is solid, the next ones of the
/// same colour hatched, then cross-hatched.
pub fn marks<T: PartialEq>(colours: &[T]) -> Vec<Mark> {
    colours
        .iter()
        .enumerate()
        .map(|(i, colour)| match colours[..i].iter().filter(|earlier| *earlier == colour).count() {
            0 => Mark::Solid,
            1 => Mark::Hatched,
            _ => Mark::CrossHatched,
        })
        .collect()
}

/// What the Versions tab says when it lists no version: loading until the hub has said which
/// versions it keeps, then that there are none. `None` when it lists some.
pub fn versions_empty(node: &Node) -> Option<&'static str> {
    if !node.versions.is_empty() {
        return None;
    }
    Some(if !node.versions_known {
        tr!("hub.versions_loading")
    } else if node.abilities.edit {
        tr!("hub.versions_none_yet")
    } else {
        tr!("hub.versions_none")
    })
}

/// The STEP line under a design's details: what it says, how it reads, and the data-folder path
/// its Download button fetches (only when the STEP is ready).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepLine {
    pub text: String,
    pub tone: Tone,
    pub download: Option<String>,
}
/// The STEP the hub keeps beside a design; `None` for other files and when the team keeps none.
pub fn step_line(node: &Node) -> Option<StepLine> {
    let step = node.step.as_ref()?;
    let error = step.error.as_deref().map(str::trim).filter(|e| !e.is_empty());
    let (text, tone, download) = match step.state.as_str() {
        "ready" if !step.path.is_empty() => (
            // A STEP someone else saved beside the design is left alone; the server says so here.
            error.map_or_else(|| tr!("hub.step_ready").to_owned(), |error| tr!("hub.step_ready_note", error = error)),
            Tone::Text,
            Some(step.path.clone()),
        ),
        "pending" => (tr!("hub.step_pending").to_owned(), Tone::Dim, None),
        "missing" => (tr!("hub.step_missing", error = error.unwrap_or(tr!("hub.step_no_reason"))), Tone::Warn, None),
        _ => return None,
    };
    Some(StepLine { text, tone, download })
}

/// What an open-to-edit answer means for the file: `Some(message)` when it opens read-only.
pub fn opened_read_only(reply: &OpenReply) -> Option<String> {
    if !reply.read_only() {
        return None;
    }
    let holder = reply.reserved_by.as_ref().filter(|h| !h.mine);
    Some(match holder.and_then(|h| h.name.clone().or(h.id.clone())) {
        Some(name) => tr!("hub.opened_reserved_by", name = &name),
        None => tr!("hub.opened_read_only").to_owned(),
    })
}

/// A save note as it's kept: trimmed, at most [`MAX_NOTE`] characters; `None` when empty.
pub fn save_note(text: &str) -> Option<String> {
    Some(text.trim().chars().take(MAX_NOTE).collect::<String>()).filter(|n| !n.is_empty())
}
/// Cuts what's being typed at [`MAX_NOTE`] characters.
pub fn bound_note(text: &mut String) {
    if let Some((cut, _)) = text.char_indices().nth(MAX_NOTE) {
        text.truncate(cut);
    }
}

#[cfg(test)]
mod tests {
    //! Read the replies recorded from the team server against Forgejo (`tests/fixtures/teams`).
    use super::super::provider::{Abilities, Kind, Reservation, Version};
    use super::*;
    use crate::parts_library::provider::{Entry, detail};
    use solidcraft_engine::schema::hub_git::Reviews;

    macro_rules! reply {
        ($name:literal) => {
            serde_json::from_str(include_str!(concat!("../../../../tests/fixtures/teams/", $name))).unwrap()
        };
    }
    fn english() -> impl Drop {
        crate::i18n::install();
        solidcraft_ui_text::scope("en")
    }
    /// A file row as the adapter makes it from an item reply.
    fn file(entry: &Entry) -> Node {
        let kept = &entry.kept;
        Node {
            key: entry.locator.clone(),
            id: 4,
            parent: None,
            name: entry.name.clone(),
            kind: Kind::File,
            abilities: Abilities {
                open: true,
                edit: entry.can.edit,
                download: entry.can.download,
                open_version: kept.version_can.open,
                ..Default::default()
            },
            owner: None,
            modified: None,
            size: None,
            location: String::new(),
            count: None,
            sync: None,
            versions: vec![Version { id: "2".into(), label: "2".into(), author: None, saved: None, note: String::new() }],
            versions_known: true,
            uses: vec![],
            drawings: vec![],
            used_in: vec![],
            opened_by: vec![],
            reservation: kept.reserved_by.as_ref().map(|r| Reservation {
                name: r.name.clone().or_else(|| r.id.clone()),
                since: Some(Saved::Timestamp(r.since.saturating_mul(1000))),
                mine: r.mine,
                expires: r.expires.map(|at| Saved::Timestamp(at.saturating_mul(1000))),
            }),
            hidden: Default::default(),
            git: kept.git.clone(),
            step: kept.step.clone(),
        }
    }
    fn item(text: serde_json::Value) -> Entry {
        detail(text).unwrap()
    }
    fn texts(view: &StatusView) -> Vec<&str> {
        view.lines.iter().map(|l| l.0.as_str()).collect()
    }
    #[test]
    fn a_status_says_what_came_in_what_goes_out_and_who_sends() {
        let _language = english();
        let link = ItemGit { repo: "research/gearbox".into(), host: "cad".into(), ..Default::default() };
        let incoming: Status = reply!("git/git-status-incoming-reply.json");
        let view = status_view(&link, Some(&incoming), None, false);
        assert_eq!((view.title.as_str(), view.host.as_str()), ("research/gearbox · main", "CAD Git"));
        assert!(view.can_sync && view.can_pull);
        assert!(texts(&view).contains(&"1 change in Git to bring in"), "{:?}", texts(&view));
        assert!(texts(&view).iter().any(|l| l.contains("arm.solidcraft · Bob Example: Longer arm")), "{:?}", texts(&view));
        assert!(texts(&view)[0].ends_with("Sends as you"), "{:?}", texts(&view));
        assert!(!status_view(&link, Some(&incoming), None, true).can_sync, "busy: no second sync");
        let loading = status_view(&link, None, None, false);
        assert!(!loading.can_sync && loading.lines[0].0 == tr!("hub.git_status_loading"));

        let clean: Status = reply!("git/git-status-clean-reply.json");
        assert!(status_view(&link, Some(&clean), None, false).lines.iter().any(|(l, tone)| l == "Up to date with Git" && *tone == Tone::Good));
        let outgoing: Status = reply!("git/git-status-outgoing-reply.json");
        assert!(texts(&status_view(&link, Some(&outgoing), None, false)).iter().any(|l| l.contains("to send")));

        let conflict: Status = reply!("git/git-sync-conflict-reply.json");
        let view = status_view(&link, Some(&conflict), None, false);
        assert!(view.lines.iter().any(|(l, tone)| l == "1 file changed here and in Git" && *tone == Tone::Warn), "{:?}", texts(&view));
        assert_eq!(outcome(&conflict), "1 new conflicts");
        let review: Status = reply!("git/git-sync-review-reply.json");
        assert_eq!(outcome(&review), "1 sent · sent for review on work/alice");
        let synced: Status = reply!("git/git-sync-reply.json");
        assert!(!outcome(&synced).is_empty());
        let pulled: Status = reply!("git/git-pull-reply.json");
        assert!(!outcome(&pulled).is_empty());
    }
    #[test]
    fn a_conflict_offers_its_choices_only_to_someone_who_may_save() {
        let _language = english();
        let entry = item(reply!("git/item-git-conflict-reply.json"));
        let mut node = file(&entry);
        let view = conflict_view(&node).unwrap();
        assert_eq!(view.title, "Changed here and in Git");
        assert!(view.theirs.as_deref().is_some_and(|t| t.contains("Bob Example") && t.ends_with(": Thicker wall")), "{:?}", view.theirs);
        assert!(view.deleted.is_none());
        assert_eq!(view.choices.iter().map(|c| (c.choice, c.enabled)).collect::<Vec<_>>(), [("mine", true), ("theirs", true), ("both", true)]);
        assert_eq!(view.compare.as_deref(), Some("2"));
        assert!(matches!(resolve_request("h", &node, "both"), Request::GitResolve { node, choice, .. } if node == entry.locator && choice == "both"));
        assert!(matches!(compare_theirs_request("h", &node, "2"), Request::Compare { from, to, .. } if from == "2" && to == "theirs"));
        assert_eq!(git_rows(&node), ["1 change not in Git yet"]);
        assert!(git_mark(&node).is_some_and(|(_, attention)| attention));
        node.abilities.edit = false;
        node.abilities.open_version = false;
        let view = conflict_view(&node).unwrap();
        assert!(view.choices.iter().all(|c| !c.enabled) && view.compare.is_none());
        // Kept in Git with nothing to settle: no card, no rows, no mark.
        let locked = file(&item(reply!("git/item-git-locked-reply.json")));
        assert!(conflict_view(&locked).is_none() && git_rows(&locked).is_empty() && git_mark(&locked).is_none());
        let mut held = locked.clone();
        if let Some(git) = &mut held.git {
            git.locked_by = Some("bob".into());
        }
        assert_eq!(git_rows(&held), ["Locked in Git by bob"]);
    }
    #[test]
    fn reviews_offer_what_the_server_allows_and_say_what_blocks_approval() {
        let _language = english();
        let waiting: Reviews = reply!("git/git-reviews-reply.json");
        let review = &waiting.reviews[0];
        let view = review_view(review);
        assert_eq!(view.by, "Changes from Alice Example");
        assert_eq!(view.state, ("Waiting for approval".to_owned(), Tone::Dim));
        assert_eq!(view.files, [("arm.solidcraft".to_owned(), "teams/research/gearbox/arm.solidcraft".to_owned())]);
        assert_eq!((view.approve, view.send_back, view.withdraw, view.blocked.as_deref()), (Some(true), true, false, None));
        assert!(
            matches!(review_request("h", review, "approve", None), Some(Request::GitReview { decision, note: None, .. }) if decision == "approve")
        );
        assert!(review_request("h", review, "send_back", Some("  ")).is_none(), "sending back needs a note");
        assert!(
            matches!(review_request("h", review, "send_back", Some("Thicker")), Some(Request::GitReview { note: Some(n), .. }) if n == "Thicker")
        );
        assert!(review_request("h", review, "withdraw", None).is_none());
        // Something blocks it: Approve is shown but can't be pressed.
        let mut blocked = review.clone();
        blocked.blocked = Some("arm.solidcraft changed on main".into());
        assert_eq!(review_view(&blocked).approve, Some(false));
        assert!(review_view(&blocked).blocked.is_some_and(|b| b.contains("changed on main")));
        assert!(review_request("h", &blocked, "approve", None).is_none());

        let sent_back: Reviews = reply!("git/git-reviews-sent-back-reply.json");
        let view = review_view(&sent_back.reviews[0]);
        assert_eq!(view.state, ("Sent back: Keep the hole pattern".to_owned(), Tone::Warn));
        assert_eq!((view.approve, view.send_back, view.withdraw), (None, false, true));
    }
    #[test]
    fn linking_needs_a_repository_and_hosts_say_who_sends() {
        let _language = english();
        let repos: Repos = reply!("git/git-repos-reply.json");
        let rows = repo_rows(&repos);
        assert_eq!(rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["research/bracket", "research/empty-start", "research/gearbox"]);
        assert_eq!(rows[1].1, "research/empty-start · empty");
        let mut linking = Linking { node: 2, host: Some("cad".into()), repo: None, branch: " ".into() };
        assert!(link_request("h", "teams/research/new", &linking).is_none());
        linking.repo = Some("research/empty-start".into());
        assert!(
            matches!(link_request("h", "teams/research/new", &linking), Some(Request::GitLink { host: Some(host), repo, branch: None, .. }) if host == "cad" && repo == "research/empty-start")
        );
        let hosts: Vec<Host> = reply!("git/git-hosts-reply.json");
        assert_eq!(hosts[0].label(), "CAD Git");
        assert_eq!(token_state(&hosts[0]), "No token of yours: syncs use the server's account");
        let mine = Host { token: true, login: Some("alice".into()), ..hosts[0].clone() };
        assert_eq!(token_state(&mine), "Signed in as alice");
    }
    #[test]
    fn reservations_say_when_they_end_and_an_ended_one_reads_as_ended() {
        let _language = english();
        let node = file(&item(reply!("git/item-git-locked-reply.json")));
        let (since, ends) = (when(1_797_730_157), when(1_798_334_957));
        assert_eq!(reservation_line(&node, 1_797_730_200_000).unwrap(), format!("Reserved by Alice Example since {since}, until {ends}"));
        assert_eq!(reservation_line(&node, 1_798_334_957_000).unwrap(), format!("Alice Example's reservation ended {ends}"));
        let mut mine = node.clone();
        if let Some(r) = &mut mine.reservation {
            r.mine = true;
        }
        assert_eq!(reservation_line(&mine, u64::MAX).unwrap(), format!("Your reservation ended {ends}"));
        // Someone else's reservation makes a file this account could write read-only for now.
        let mut writable = node.clone();
        writable.abilities.edit = true;
        assert_eq!(access(&writable), tr!("hub.access_reserved", name = "Alice Example"));
        // No end: the line from before.
        let older = file(&item(reply!("item-reserved-reply.json")));
        assert!(reservation_line(&older, 0).is_some_and(|l| l.starts_with("Reserved by ANN since")));
        let free = file(&item(reply!("git/item-git-conflict-reply.json")));
        assert!(reservation_line(&free, 0).is_none());
    }
    #[test]
    fn an_open_to_edit_answer_says_who_holds_the_file_and_notes_are_bounded() {
        let _language = english();
        let held: OpenReply = reply!("reserve-on-open-reply.json");
        assert_eq!(opened_read_only(&held).as_deref(), Some("Reserved by ANN: opened read-only"));
        assert!(!held.holds());
        let in_git: OpenReply = reply!("git/reserve-on-open-git-reply.json");
        assert_eq!(opened_read_only(&in_git).as_deref(), Some("Reserved by Alice Example: opened read-only"));
        let cannot: OpenReply =
            serde_json::from_value(serde_json::json!({"opened": "read_only", "reserve_on_open": false, "reserved_by": null})).unwrap();
        assert_eq!(opened_read_only(&cannot).as_deref(), Some(tr!("hub.opened_read_only")));
        let free: OpenReply = serde_json::from_value(serde_json::json!({"opened": "edit", "reserve_on_open": true})).unwrap();
        assert!(opened_read_only(&free).is_none() && free.holds());
        assert_eq!(save_note("  "), None);
        assert_eq!(save_note(" Thicker wall ").as_deref(), Some("Thicker wall"));
        assert_eq!(save_note(&"x".repeat(600)).map(|n| n.len()), Some(MAX_NOTE));
        let mut typed = "é".repeat(600);
        bound_note(&mut typed);
        assert_eq!(typed.chars().count(), MAX_NOTE);
    }
    #[test]
    fn breaking_a_reservation_asks_first_and_names_whose_it_is() {
        let _language = english();
        let mut node = file(&item(reply!("git/item-git-locked-reply.json")));
        assert!(break_prompt(&node).is_none(), "only someone allowed to break it is asked");
        node.abilities.break_reservation = true;
        assert_eq!(reservation_choices(&node), [ReservationChoice::Break { holder: "Alice Example".into() }]);
        let prompt = break_prompt(&node).unwrap();
        assert_eq!(prompt.title, "Break Alice Example's reservation?");
        assert!(prompt.body.starts_with(&format!("Alice Example has reserved hinge.solidcraft since {}", when(1_797_730_157))), "{}", prompt.body);
        if let Some(r) = &mut node.reservation {
            r.mine = true;
        }
        assert!(break_prompt(&node).is_none(), "your own is released, not broken");
    }
    #[test]
    fn a_save_refused_by_a_reservation_says_whose_when_you_may_see_them() {
        let _language = english();
        let entry = item(reply!("item-reserved-reply.json"));
        let said = save_reserved(entry.kept.reserved_by.as_ref());
        assert_eq!(
            said,
            format!(
                "Not saved: ANN has reserved this file since {}. Save a copy, or ask them (or a manager) to release it.",
                when(entry.kept.reserved_by.as_ref().unwrap().since)
            )
        );
        let hidden = crate::parts_library::provider::Holder { since: 1, ..Default::default() };
        assert_eq!(save_reserved(Some(&hidden)), tr!("hub.save_reserved"));
        assert_eq!(save_reserved(None), tr!("hub.save_reserved"));
    }
    #[test]
    fn legend_keys_of_one_colour_are_told_apart_by_their_fill() {
        assert_eq!(marks(&[1, 2, 3]), [Mark::Solid; 3]);
        // 1-bit paints every key black.
        assert_eq!(marks(&[0, 0, 0]), [Mark::Solid, Mark::Hatched, Mark::CrossHatched]);
        assert_eq!(marks(&[0, 1, 0]), [Mark::Solid, Mark::Solid, Mark::Hatched]);
    }
    #[test]
    fn the_versions_tab_loads_before_it_says_there_are_none() {
        let _language = english();
        let mut node = file(&item(reply!("git/item-git-conflict-reply.json")));
        node.versions.clear();
        node.versions_known = false;
        assert_eq!(versions_empty(&node), Some("Loading versions…"));
        node.versions_known = true;
        assert_eq!(versions_empty(&node), Some(tr!("hub.versions_none_yet")));
        node.abilities.edit = false;
        assert_eq!(versions_empty(&node), Some(tr!("hub.versions_none")));
        node.versions.push(Version { id: "1".into(), label: "1".into(), author: None, saved: None, note: String::new() });
        assert_eq!(versions_empty(&node), None);
    }
    #[test]
    fn a_design_says_whether_its_step_is_ready_being_made_or_missing() {
        let _language = english();
        let mut node = file(&item(reply!("git/item-git-conflict-reply.json")));
        let step = |json: &str| serde_json::from_str::<solidcraft_engine::schema::hub_git::Step>(json).ok();
        node.step = step(r#"{"path": "Brackets/Bracket.step", "state": "ready", "version": 3, "error": null}"#);
        assert_eq!(step_line(&node), Some(StepLine { text: "STEP ready".into(), tone: Tone::Text, download: Some("Brackets/Bracket.step".into()) }));
        node.step = step(r#"{"path": "Brackets/Bracket.step", "state": "ready", "error": "Ann saved this STEP; it was left alone"}"#);
        assert_eq!(step_line(&node).and_then(|l| l.download), Some("Brackets/Bracket.step".into()));
        node.step = step(r#"{"path": "Brackets/Bracket.step", "state": "pending"}"#);
        assert_eq!(step_line(&node), Some(StepLine { text: "STEP being made".into(), tone: Tone::Dim, download: None }));
        node.step = step(r#"{"path": "Brackets/Bracket.step", "state": "missing", "error": "the export failed"}"#);
        assert_eq!(step_line(&node), Some(StepLine { text: "STEP missing: the export failed".into(), tone: Tone::Warn, download: None }));
        // Off, a state this version doesn't know, a ready STEP with no path, and files that aren't designs: no line.
        for json in [r#"{"path": "a.step", "state": "off"}"#, r#"{"path": "a.step", "state": "later"}"#, r#"{"state": "ready"}"#, "null"] {
            node.step = step(json);
            assert_eq!(step_line(&node), None, "{json}");
        }
    }
}
