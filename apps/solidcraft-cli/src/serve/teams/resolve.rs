//! The one resolver (docs/design/permissions.md, "Working out effective access"): what a person
//! may do at a path, and where each part of it comes from. [`Directory::reach`],
//! [`Directory::abilities`] and [`Directory::abilities_at`] are all answered from the same list of
//! origins, so what `GET /access` says is what the server enforces.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::super::access::{self, Reach};
use super::directory::{ALL_ABILITIES, Ability, Deny, Directory, GlobalRole, Level, TEAMS, TeamRole, UserState};

/// One thing that gives (or, for a deny entry, takes away) something at a path.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Origin {
    /// `server` (admin or auditor), `home`, `grant`, `team`, `project`, `share` or `deny`.
    pub kind: &'static str,
    /// Where it's set (`""`: everywhere).
    pub path: String,
    /// Who it names: `user:<id>`, `group:<name>`, `team:<id>`, `others` or `*`.
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<TeamRole>,
    /// The files level it gives at `path` and below. A project role carries the team's level along
    /// when the project isn't private: today a person gets the higher of the two.
    pub files: Level,
    /// The abilities it gives at `path` and below (server, team and project roles).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub abilities: Vec<Ability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<Deny>,
    /// Set on the path asked about itself, rather than inherited from above.
    pub explicit: bool,
    /// What stops it counting here: a private project's path, or a deny entry's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
}

impl Origin {
    fn new(kind: &'static str, path: String, principal: String, files: Level) -> Origin {
        Origin { kind, path, principal, role: None, files, abilities: Vec::new(), deny: None, explicit: false, blocked_by: None }
    }
}

/// A person's effective access at one path, with its origins (`GET /access`).
#[derive(Clone, Debug, Serialize)]
pub struct Access {
    pub path: String,
    pub user: String,
    pub admin: bool,
    pub level: Level,
    /// Each ability they have here, with the indices in `origins` it comes from. Only paths in a
    /// team have abilities.
    pub abilities: BTreeMap<Ability, Vec<usize>>,
    /// Everything that covers the path, counted or not.
    pub origins: Vec<Origin>,
    /// The private project that keeps them out of the team's roles here, if any.
    pub barrier: Option<String>,
}

/// Everything that gives one person something anywhere.
pub(super) struct Sources {
    active: bool,
    admin: bool,
    home: String,
    allows: Vec<Origin>,
    /// Private projects they're kept out of (today's `Reach.deny`); empty for auditors.
    barriers: Vec<String>,
    denies: Vec<Origin>,
}

/// `p` is `path` or a folder above it (`""`: everything).
fn covers(p: &str, path: &str) -> bool {
    p.is_empty() || path == p || path.strip_prefix(p).is_some_and(|rest| rest.starts_with('/'))
}

/// The files level a role's abilities give.
pub fn files_level(abilities: &[Ability]) -> Level {
    if abilities.contains(&Ability::FilesWrite) {
        Level::Write
    } else if abilities.contains(&Ability::FilesRead) {
        Level::Read
    } else if abilities.contains(&Ability::FilesView) {
        Level::View
    } else {
        Level::None
    }
}

/// What an item's versions and reservation allow (docs/design/permissions.md, "Versions and
/// reservations"), always from the person's effective access at the item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemAction {
    /// Save, which makes a version.
    Save,
    ListVersions,
    OpenVersion,
    /// A new save of an old version's bytes.
    RestoreVersion,
    /// Retention: admins only.
    // shortcut: there's no retention setting yet (versions are kept forever); drop the allow with it.
    #[cfg_attr(not(test), allow(dead_code))]
    PruneVersions,
    Reserve,
    /// Break someone else's reservation.
    BreakReservation,
}

impl Directory {
    /// Everything that gives `id` something, with sign-in `groups`; `shares_at` is the time to judge
    /// shares at, or `None` to leave shares out (a share's maker is judged without their own shares,
    /// so two shares can't hold each other up; abilities never come from shares).
    pub(super) fn origins_of(&self, id: &str, groups: &[String], shares_at: Option<u64>) -> Sources {
        let user = self.users.get(id);
        let active = user.is_some_and(|u| u.state == UserState::Active);
        let home = user.map(|u| u.home.clone()).unwrap_or_default();
        let roles = self.roles(id, groups);
        let me = format!("user:{id}");
        let mut s = Sources {
            active,
            admin: roles.contains(&GlobalRole::Admin),
            home: home.clone(),
            allows: Vec::new(),
            barriers: Vec::new(),
            denies: Vec::new(),
        };
        if s.admin {
            // Admins reach and may do everything; no barrier or deny takes it away. What else covers
            // a path is still listed after it, so `GET /access` says everything that applies there.
            let mut o = Origin::new("server", String::new(), me.clone(), Level::Write);
            o.abilities = ALL_ABILITIES.to_vec();
            s.allows.push(o);
        }
        if active {
            s.allows.push(Origin::new("home", home, me.clone(), Level::Write));
            for g in &self.grants {
                let named = g.who.iter().find(|w| *w == "*" || *w == id || w.strip_prefix("group:").is_some_and(|g| self.in_group(id, g, groups)));
                if let Some(w) = named {
                    let level = if g.can == access::Can::Write { Level::Write } else { Level::Read };
                    let principal = if w == "*" || w.starts_with("group:") { w.clone() } else { me.clone() };
                    s.allows.push(Origin::new("grant", g.path.clone(), principal, level));
                }
            }
        }
        for (tid, t) in &self.teams {
            let root = format!("{TEAMS}/{tid}");
            let mut team_level = Level::None;
            let mut role = |principal: String, r: TeamRole| {
                let abilities = t.abilities_of(r);
                let mut o = Origin::new("team", root.clone(), principal, files_level(&abilities));
                o.role = Some(r);
                o.abilities = abilities;
                team_level = team_level.max(o.files);
                s.allows.push(o);
            };
            if let Some(r) = t.members.get(id) {
                role(me.clone(), *r);
            }
            if let (Some(g), Some(r)) = (&t.link_group, t.link_role)
                && self.in_group(id, g, groups)
            {
                role(format!("group:{g}"), r);
            }
            // `others` stands for anyone whose roles here give no files level.
            let level = if team_level == Level::None { t.others } else { team_level };
            if team_level == Level::None && t.others != Level::None {
                s.allows.push(Origin::new("team", root.clone(), "others".into(), t.others));
            }
            for (pid, p) in &t.projects {
                let path = format!("{root}/{pid}");
                let own = p.members.get(id).map(|r| (*r, t.abilities_of(*r)));
                let own_level = own.as_ref().map(|(_, a)| files_level(a)).unwrap_or(Level::None);
                if let Some((r, abilities)) = own {
                    let carried =
                        if own_level == Level::None { Level::None } else { own_level.max(if p.private { Level::None } else { team_level }) };
                    let mut o = Origin::new("project", path.clone(), me.clone(), carried);
                    o.role = Some(r);
                    o.abilities = abilities;
                    s.allows.push(o);
                }
                if own_level == Level::None && p.private && level != Level::None {
                    s.barriers.push(path);
                }
            }
            if let Some(now) = shares_at.filter(|_| active) {
                for sh in t.shares.iter().filter(|sh| sh.live(now) && self.may_share(tid, &sh.by, &sh.path, sh.can, false, now)) {
                    let to_me =
                        sh.to.strip_prefix("user:") == Some(id) || sh.to.strip_prefix("team:").is_some_and(|other| self.member_of(other, id, groups));
                    if to_me {
                        s.allows.push(Origin::new("share", sh.path.clone(), sh.to.clone(), sh.can));
                    }
                }
            }
        }
        // An admin's own server origin already covers what auditing reads: it's listed once.
        if roles.contains(&GlobalRole::Auditor) && !s.admin {
            s.allows.push(Origin::new("server", String::new(), me.clone(), Level::Read));
            s.barriers.clear();
        }
        if s.admin {
            s.barriers.clear();
        }
        for e in &self.entries {
            let mine = e.who == me || e.who.strip_prefix("group:").is_some_and(|g| self.in_group(id, g, groups));
            if mine {
                let mut o = Origin::new("deny", e.path.clone(), e.who.clone(), Level::None);
                o.deny = Some(e.deny);
                s.denies.push(o);
            }
        }
        s
    }

    /// `s`'s effective access at `path`: each origin that covers it, whether it counts, and what
    /// that adds up to.
    ///
    /// Files level: the highest level of the origins that count. A private project the person is
    /// kept out of stops everything set above it (an allow at it or inside it, such as a share,
    /// still counts). A deny entry caps everything set at its own level or above (an allow set
    /// nearer the item wins: explicit beats inherited, nearer beats farther). Server roles are
    /// never blocked.
    ///
    /// Abilities: the union of the team and project roles that count. A private project drops the
    /// team's roles for everyone (its members keep their project role), and deny entries apply as
    /// above.
    pub(super) fn resolve(&self, path: &str, user: &str, s: &Sources) -> Access {
        let barrier = s.barriers.iter().filter(|b| covers(b, path)).max_by_key(|b| b.len()).cloned();
        let private = self.project_of(path).and_then(|(tid, pid)| self.teams.get(tid)?.projects.get(pid)).is_some_and(|p| p.private);
        let in_team = Directory::team_of(path).is_some();
        let mut origins = Vec::new();
        let mut level = Level::None;
        let mut abilities: BTreeMap<Ability, Vec<usize>> = BTreeMap::new();
        for o in s.allows.iter().filter(|o| covers(&o.path, path)) {
            let mut o = o.clone();
            o.explicit = o.path == path;
            let mut files = o.files;
            let mut gives = o.abilities.clone();
            if o.kind != "server" {
                if let Some(b) = barrier.as_ref().filter(|b| o.path.len() < b.len()) {
                    files = Level::None;
                    o.blocked_by = Some(b.clone());
                }
                if o.kind == "team" && private {
                    gives.clear();
                }
                for d in s.denies.iter().filter(|d| covers(&d.path, path) && o.path.len() <= d.path.len()) {
                    let cap = d.deny.map(Deny::cap).unwrap_or(Level::None);
                    files = files.min(cap);
                    if d.deny == Some(Deny::Role) {
                        gives.clear();
                    }
                    gives.retain(|a| match a {
                        Ability::FilesWrite => cap >= Level::Write,
                        Ability::FilesRead => cap >= Level::Read,
                        Ability::FilesView => cap >= Level::View,
                        _ => true,
                    });
                    o.blocked_by.get_or_insert_with(|| d.path.clone());
                }
            }
            if s.active {
                level = level.max(files);
            }
            let at = origins.len();
            if in_team {
                for a in gives {
                    abilities.entry(a).or_default().push(at);
                }
            }
            origins.push(o);
        }
        origins.extend(s.denies.iter().filter(|d| covers(&d.path, path)).map(|d| Origin { explicit: d.path == path, ..d.clone() }));
        Access { path: path.to_string(), user: user.to_string(), admin: s.admin, level, abilities, origins, barrier }
    }

    /// `id`'s effective access at `path`, judging shares at `now`.
    pub fn access(&self, path: &str, id: &str, groups: &[String], now: u64) -> Access {
        self.resolve(path, id, &self.origins_of(id, groups, Some(now)))
    }

    /// The files API's cached form of `s`: each origin's path with the most it gives there, private
    /// projects and deny entries as denied folders, and each deny entry's path given back at the
    /// level left there (so [`level_at`](super::directory::level_at) and `PathScope`, which let a
    /// folder inside a denied one count, agree with [`Directory::resolve`]).
    pub(super) fn reach_of(&self, s: &Sources) -> Reach {
        if !s.active {
            return Reach::default();
        }
        if s.admin {
            return Reach { write: vec![String::new()], admin: true, home: s.home.clone(), ..Reach::default() };
        }
        let mut levels: BTreeMap<String, Level> = BTreeMap::new();
        for o in s.allows.iter().filter(|o| o.files != Level::None) {
            let l = levels.entry(o.path.clone()).or_default();
            *l = (*l).max(o.files);
        }
        let mut deny = s.barriers.clone();
        for d in &s.denies {
            let left = self.resolve(&d.path, "", s).level;
            if left == Level::None {
                levels.remove(&d.path);
            } else {
                levels.insert(d.path.clone(), left);
            }
            if !deny.contains(&d.path) {
                deny.push(d.path.clone());
            }
        }
        let mut reach = Reach { home: s.home.clone(), deny, ..Reach::default() };
        for (path, level) in levels {
            match level {
                Level::Write => reach.write.push(path),
                Level::Read => reach.read.push(path),
                Level::View => reach.view.push(path),
                Level::None => {}
            }
        }
        reach
    }
}

impl Directory {
    /// Whether `id` may do `action` to the item at `path` (docs/design/permissions.md, "Versions
    /// and reservations"). Versions follow the item's effective access, shares included.
    pub fn may(&self, path: &str, id: &str, groups: &[String], now: u64, action: ItemAction) -> bool {
        let a = self.access(path, id, groups, now);
        let active = self.users.get(id).is_some_and(|u| u.state == UserState::Active);
        match action {
            ItemAction::Save | ItemAction::RestoreVersion | ItemAction::Reserve => a.level == Level::Write,
            ItemAction::ListVersions => a.level >= Level::View,
            ItemAction::OpenVersion => a.level >= Level::Read,
            ItemAction::PruneVersions => a.admin && active,
            ItemAction::BreakReservation => active && (a.admin || a.abilities.contains_key(&Ability::ReservationsBreak)),
        }
    }

    /// Whether `holder`'s reservation of `path` still stands: it lapses, checked live, once they
    /// can no longer write the item (lowered, removed, disabled, or kept out by a private project).
    pub fn reservation_holds(&self, path: &str, holder: &str, now: u64) -> bool {
        self.may(path, holder, &self.groups_of(holder, now), now, ItemAction::Save)
    }

    /// Whether `by` may save `path` while `holder` (if anyone) has it reserved. Nobody saves over
    /// someone else's standing reservation, admins included: they break it first, which is audited.
    /// The server checks the reservation and the save separately; this pins the rule in tests.
    #[cfg(test)]
    pub fn may_save_reserved(&self, path: &str, by: &str, groups: &[String], holder: Option<&str>, now: u64) -> bool {
        self.may(path, by, groups, now, ItemAction::Save) && holder.is_none_or(|h| h == by || !self.reservation_holds(path, h, now))
    }

    /// Whether `by` may end `holder`'s reservation of `path`: the holder always (even after losing
    /// write), anyone else with `reservations.break` there.
    pub fn may_release(&self, path: &str, by: &str, groups: &[String], holder: &str, now: u64) -> bool {
        by == holder || self.may(path, by, groups, now, ItemAction::BreakReservation)
    }
}

/// The abilities in an [`Access`], as a set.
pub fn ability_set(a: &Access) -> BTreeSet<Ability> {
    a.abilities.keys().copied().collect()
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod tests;
