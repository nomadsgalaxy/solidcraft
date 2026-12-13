//! The resolver against today's rules: the same reach and abilities for every person and path
//! (docs/design/permissions.md, "Migration"), deny entries, and the version and reservation rules.

use std::collections::BTreeSet;

use super::super::super::access::{Can, Reach};
use super::super::directory::*;
use super::*;

/// Today's rules as they were before the resolver, kept verbatim as the reference.
mod old {
    use super::*;

    pub fn reach(d: &Directory, id: &str, groups: &[String], now: u64, shares: bool) -> Reach {
        let Some(user) = d.users.get(id).filter(|u| u.state == UserState::Active) else {
            return Reach::default();
        };
        let home = user.home.clone();
        let roles = d.roles(id, groups);
        if roles.contains(&GlobalRole::Admin) {
            return Reach { write: vec![String::new()], read: Vec::new(), view: Vec::new(), deny: Vec::new(), admin: true, home };
        }
        let mut levels: std::collections::BTreeMap<String, Level> = std::collections::BTreeMap::new();
        let mut give = |path: String, level: Level| {
            let l = levels.entry(path).or_default();
            *l = (*l).max(level);
        };
        give(home.clone(), Level::Write);
        let named = |w: &String| w == "*" || w == id || w.strip_prefix("group:").is_some_and(|g| d.in_group(id, g, groups));
        for g in d.grants.iter().filter(|g| g.who.iter().any(named)) {
            give(g.path.clone(), if g.can == Can::Write { Level::Write } else { Level::Read });
        }
        let mut deny = Vec::new();
        for (tid, t) in &d.teams {
            let root = format!("{TEAMS}/{tid}");
            let team_level = d.team_roles(tid, id, groups).into_iter().map(|r| files_level(&t.abilities_of(r))).max().unwrap_or(Level::None);
            let level = if team_level == Level::None { t.others } else { team_level };
            if level != Level::None {
                give(root.clone(), level);
            }
            for (pid, p) in &t.projects {
                let path = format!("{root}/{pid}");
                let own = p.members.get(id).map(|r| files_level(&t.abilities_of(*r))).unwrap_or(Level::None);
                if own != Level::None {
                    give(path.clone(), own.max(if p.private { Level::None } else { team_level }));
                } else if p.private && level != Level::None {
                    deny.push(path);
                }
            }
            for s in t.shares.iter().filter(|s| shares && s.live(now) && may_share(d, tid, &s.by, &s.path, s.can, now)) {
                let to_me = s.to.strip_prefix("user:") == Some(id) || s.to.strip_prefix("team:").is_some_and(|other| d.member_of(other, id, groups));
                if to_me {
                    give(s.path.clone(), s.can);
                }
            }
        }
        if roles.contains(&GlobalRole::Auditor) {
            give(String::new(), Level::Read);
            deny.clear();
        }
        let mut reach = Reach { home, deny, ..Reach::default() };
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

    fn may_share(d: &Directory, tid: &str, by: &str, path: &str, level: Level, now: u64) -> bool {
        if !d.users.get(by).is_some_and(|u| u.state == UserState::Active) {
            return false;
        }
        let groups = d.groups_of(by, now);
        let a = abilities(d, tid, by, &groups);
        let need = match level {
            Level::View => Ability::ShareView,
            Level::Read => Ability::ShareRead,
            Level::Write => Ability::ShareWrite,
            Level::None => return false,
        };
        a.contains(&need) && level_at(&reach(d, by, &groups, now, false), path) >= level.min(Level::Read)
    }

    pub fn abilities(d: &Directory, tid: &str, id: &str, groups: &[String]) -> BTreeSet<Ability> {
        if d.roles(id, groups).contains(&GlobalRole::Admin) {
            return ALL_ABILITIES.iter().copied().collect();
        }
        let Some(t) = d.teams.get(tid) else { return BTreeSet::new() };
        d.team_roles(tid, id, groups).into_iter().flat_map(|r| t.abilities_of(r)).collect()
    }

    pub fn abilities_at(d: &Directory, path: &str, id: &str, groups: &[String]) -> BTreeSet<Ability> {
        let Some(tid) = Directory::team_of(path) else { return BTreeSet::new() };
        if d.roles(id, groups).contains(&GlobalRole::Admin) {
            return ALL_ABILITIES.iter().copied().collect();
        }
        let Some(t) = d.teams.get(tid) else { return BTreeSet::new() };
        let mut out = BTreeSet::new();
        let project = d.project_of(path).and_then(|(_, pid)| t.projects.get(pid));
        if !project.is_some_and(|p| p.private) {
            out = abilities(d, tid, id, groups);
        }
        if let Some(r) = project.and_then(|p| p.members.get(id)) {
            out.extend(t.abilities_of(*r));
        }
        out
    }

    pub fn level_at(r: &Reach, rel: &str) -> Level {
        if r.admin {
            return Level::Write;
        }
        let under = |p: &String| p.is_empty() || rel == p || rel.starts_with(&format!("{p}/"));
        if r.deny.iter().any(under) {
            return Level::None;
        }
        if r.write.iter().any(under) {
            Level::Write
        } else if r.read.iter().any(under) {
            Level::Read
        } else if r.view.iter().any(under) {
            Level::View
        } else {
            Level::None
        }
    }
}

fn user(d: &mut Directory, id: &str, roles: Vec<GlobalRole>) {
    d.users.insert(id.into(), User { home: format!("users/{id}"), roles, ..User::default() });
}

fn share(id: &str, path: &str, to: &str, can: Level, by: &str) -> Share {
    Share { id: id.into(), path: path.into(), to: to.into(), can, by: by.into(), ..Share::default() }
}

/// Every shape the directory has today: team defaults, member roles, a group link, `others`,
/// project overrides up and down, private projects, guests, shares of every state, grants to a
/// person, a group and everyone, server roles from the user and from a sign-in group, custom role
/// definitions, and a disabled member.
fn today() -> Directory {
    let mut d = Directory::default();
    for id in ["ann", "cara", "mo", "vic", "low", "up", "priv", "gus", "grp", "sso", "sharee", "tm", "nf", "out", "ed", "gone"] {
        user(&mut d, id, Vec::new());
    }
    user(&mut d, "boss", vec![GlobalRole::Admin]);
    user(&mut d, "aud", vec![GlobalRole::Auditor]);
    user(&mut d, "um", vec![GlobalRole::UserManager]);
    d.users.get_mut("gone").unwrap().state = UserState::Disabled;
    d.settings.group_roles.insert("staff:admins".into(), GlobalRole::Admin);
    d.groups.insert("cad:reviewers".into(), vec!["grp".into()]);
    d.groups.insert("editors".into(), vec!["ed".into()]);
    d.grants.push(Grant { path: "library".into(), who: vec!["*".into()], can: Can::Read });
    d.grants.push(Grant { path: "library/edit".into(), who: vec!["group:editors".into()], can: Can::Write });
    d.grants.push(Grant { path: "teams/example/secret/docs".into(), who: vec!["ann".into()], can: Can::Read });

    let mut t = Team { name: "Example".into(), link_group: Some("cad:reviewers".into()), link_role: Some(TeamRole::Viewer), ..Team::default() };
    for (id, r) in [
        ("ann", TeamRole::Worker),
        ("cara", TeamRole::Creator),
        ("mo", TeamRole::Manager),
        ("vic", TeamRole::Viewer),
        ("low", TeamRole::Worker),
        ("up", TeamRole::Viewer),
        ("priv", TeamRole::Viewer),
        ("gone", TeamRole::Worker),
    ] {
        t.members.insert(id.into(), r);
    }
    let mut bracket = Project::default();
    bracket.members.insert("low".into(), TeamRole::Viewer);
    bracket.members.insert("up".into(), TeamRole::Creator);
    bracket.members.insert("gus".into(), TeamRole::Worker);
    t.projects.insert("bracket".into(), bracket);
    let mut secret = Project { private: true, ..Project::default() };
    for id in ["priv", "cara", "mo"] {
        secret.members.insert(id.into(), TeamRole::Worker);
    }
    t.projects.insert("secret".into(), secret);
    t.projects.insert("open".into(), Project::default());
    t.shares = vec![
        share("s1", "teams/example/a.sc", "user:sharee", Level::Read, "mo"),
        // Into the private project, to team members who aren't on it.
        share("s2", "teams/example/secret/r.sc", "user:ann", Level::Read, "mo"),
        share("s3", "teams/example/secret/v.sc", "user:vic", Level::View, "cara"),
        share("s4", "teams/example/bracket", "team:other", Level::View, "mo"),
        Share { state: ShareState::Pending, ..share("s5", "teams/example/p.sc", "user:sharee", Level::View, "ann") },
        Share { expires: Some(5), ..share("s6", "teams/example/e.sc", "user:sharee", Level::View, "ann") },
        // A viewer can't share, so this one gives nothing.
        share("s7", "teams/example/v2.sc", "user:sharee", Level::View, "vic"),
    ];
    d.teams.insert("example".into(), t);

    let mut o = Team { name: "Other".into(), others: Level::Read, ..Team::default() };
    o.abilities.insert(TeamRole::Viewer, vec![Ability::CommentsWrite]);
    o.members.insert("tm".into(), TeamRole::Worker);
    o.members.insert("nf".into(), TeamRole::Viewer);
    o.projects.insert("locked".into(), Project { private: true, ..Project::default() });
    let mut quiet = Project { private: true, ..Project::default() };
    quiet.members.insert("nf".into(), TeamRole::Viewer);
    o.projects.insert("quiet".into(), quiet);
    d.teams.insert("other".into(), o);
    d.check().unwrap();
    d
}

fn people(d: &Directory) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = d.users.keys().map(|u| (u.clone(), Vec::new())).collect();
    out.push(("sso".into(), vec!["cad:reviewers".into()]));
    out.push(("sso".into(), vec!["staff:admins".into()]));
    out.push(("nobody".into(), Vec::new()));
    out
}

fn probes(d: &Directory) -> Vec<String> {
    let mut out: Vec<String> =
        ["", "teams", "library", "library/x.sc", "library/edit/y.sc", "elsewhere/z.sc", "teams/nosuch/a.sc"].map(String::from).to_vec();
    out.extend(d.users.values().map(|u| format!("{}/n.sc", u.home)));
    for (tid, t) in &d.teams {
        let root = format!("{TEAMS}/{tid}");
        out.extend([root.clone(), format!("{root}/a.sc"), format!("{root}/folder/b.sc")]);
        for pid in t.projects.keys() {
            out.extend([format!("{root}/{pid}"), format!("{root}/{pid}/f.sc"), format!("{root}/{pid}/sub/g.sc")]);
        }
        for s in &t.shares {
            out.extend([s.path.clone(), format!("{}/inside.sc", s.path)]);
        }
    }
    for g in &d.grants {
        out.extend([g.path.clone(), format!("{}/x.sc", g.path)]);
    }
    out
}

#[test]
fn resolver_reproduces_todays_reach_and_abilities() {
    let d = today();
    let now = 10;
    let mut changed = Vec::new();
    for (id, groups) in people(&d) {
        let reach = d.reach(&id, &groups, now);
        assert_eq!(reach, old::reach(&d, &id, &groups, now, true), "{id} {groups:?}: reach");
        for tid in ["example", "other", "nosuch"] {
            assert_eq!(d.abilities(tid, &id, &groups), old::abilities(&d, tid, &id, &groups), "{id} {groups:?}: abilities in {tid}");
        }
        for path in probes(&d) {
            let a = d.access(&path, &id, &groups, now);
            assert_eq!(ability_set(&a), old::abilities_at(&d, &path, &id, &groups), "{id} {groups:?}: abilities at {path}");
            assert_eq!(d.abilities_at(&path, &id, &groups), ability_set(&a));
            assert_eq!(level_at(&reach, &path), a.level, "{id} {groups:?} at {path}: the cached reach agrees with the resolver");
            let before = old::level_at(&reach, &path);
            if before != a.level {
                changed.push((id.clone(), path.clone(), before, a.level));
            }
        }
    }
    // The one intended difference: an allow inside a private project, to a team member who isn't
    // on it, now gives its own level. `level_at` said none, while the files API let them in with the
    // team folder's level (write for a worker); see `read_share_inside_a_private_project`.
    let r = |id: &str, path: &str, after: Level| (id.to_string(), path.to_string(), Level::None, after);
    assert_eq!(
        changed,
        [
            r("ann", "teams/example/secret/r.sc", Level::Read),
            r("ann", "teams/example/secret/r.sc/inside.sc", Level::Read),
            r("ann", "teams/example/secret/docs", Level::Read),
            r("ann", "teams/example/secret/docs/x.sc", Level::Read),
            r("vic", "teams/example/secret/v.sc", Level::View),
            r("vic", "teams/example/secret/v.sc/inside.sc", Level::View),
        ]
    );
}

#[test]
fn access_names_where_it_comes_from() {
    let d = today();
    // low: worker in the team, viewer on bracket; the project role carries the team's write along.
    let a = d.access("teams/example/bracket/f.sc", "low", &[], 10);
    assert_eq!(a.level, Level::Write);
    let kinds: Vec<(&str, &str, Option<TeamRole>)> = a.origins.iter().map(|o| (o.kind, o.principal.as_str(), o.role)).collect();
    assert!(kinds.contains(&("team", "user:low", Some(TeamRole::Worker))));
    assert!(kinds.contains(&("project", "user:low", Some(TeamRole::Viewer))));
    let files = a.abilities.get(&Ability::FilesWrite).unwrap();
    assert_eq!(a.origins[files[0]].kind, "team");
    // ann in the private project: blocked by it, with the barrier named.
    let a = d.access("teams/example/secret/f.sc", "ann", &[], 10);
    assert_eq!((a.level, a.barrier.as_deref()), (Level::None, Some("teams/example/secret")));
    assert!(a.origins.iter().any(|o| o.kind == "team" && o.blocked_by.as_deref() == Some("teams/example/secret")));
    assert!(a.abilities.is_empty());
    // A group link shows as the group.
    let a = d.access("teams/example", "grp", &[], 10);
    assert!(a.origins.iter().any(|o| o.principal == "group:cad:reviewers" && o.explicit));
    assert!(serde_json::to_value(&a).is_ok());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn read_share_inside_a_private_project() {
    // A worker who isn't on a private project, with a read share of a file inside it, reads it
    // through the files API but can't write it (before the resolver, the team folder's write came back).
    let d = today();
    let root = std::env::temp_dir().join(format!("solidcraft-perms-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("teams/example/secret")).unwrap();
    std::fs::write(root.join("teams/example/secret/r.sc"), b"part").unwrap();
    std::fs::write(root.join("teams/example/secret/other.sc"), b"part").unwrap();
    // ann also has an admin grant (read) on `secret/docs`: it opens that folder, nothing around it.
    std::fs::create_dir_all(root.join("teams/example/secret/docs")).unwrap();
    std::fs::write(root.join("teams/example/secret/docs/x.sc"), b"part").unwrap();
    let (http, mcp) = d.reach("ann", &[], 10).scopes(&root);
    let s = |p: &str| root.join(p).to_string_lossy().to_string();
    for scope in [&http, &mcp] {
        assert!(scope.check_read(&s("teams/example/secret/r.sc")).is_ok());
        assert!(scope.check_new(&s("teams/example/secret/r.sc")).is_err(), "a read share never writes");
        assert!(scope.check_read(&s("teams/example/secret/other.sc")).is_err());
        assert!(scope.check_read(&s("teams/example/secret/docs/x.sc")).is_ok(), "the grant reads its own folder");
        assert!(scope.check_new(&s("teams/example/secret/docs/x.sc")).is_err(), "a read grant never writes");
        assert!(scope.check_new(&s("teams/example/secret/docs/new.sc")).is_err());
        assert!(scope.check_new(&s("teams/example/a.sc")).is_ok(), "the rest of the team is still written");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deny_entries_take_away_what_is_set_above_them() {
    let mut d = today();
    let entry = |path: &str, who: &str, deny: Deny| Entry { path: path.into(), who: who.into(), deny };
    d.entries.push(entry("teams/example/folder", "user:ann", Deny::Write));
    d.entries.push(entry("teams/example/open", "group:cad:reviewers", Deny::View));
    d.entries.push(entry("teams/example/bracket", "user:up", Deny::Role));
    d.entries.push(entry("teams/example/folder", "user:aud", Deny::View));
    d.check().unwrap();
    // Write capped to read inside the folder, also through the files API.
    let a = d.access("teams/example/folder/b.sc", "ann", &[], 10);
    assert_eq!(a.level, Level::Read);
    assert!(!a.abilities.contains_key(&Ability::FilesWrite) && a.abilities.contains_key(&Ability::CommentsWrite));
    assert!(a.origins.iter().any(|o| o.kind == "deny" && o.deny == Some(Deny::Write)));
    let reach = d.reach("ann", &[], 10);
    assert_eq!(level_at(&reach, "teams/example/folder/b.sc"), Level::Read);
    assert_eq!(level_at(&reach, "teams/example/a.sc"), Level::Write);
    // A nearer allow wins over an inherited deny: a write share inside the folder still writes.
    d.teams.get_mut("example").unwrap().shares.push(share("s8", "teams/example/folder/w.sc", "user:ann", Level::Write, "mo"));
    assert_eq!(d.access("teams/example/folder/w.sc", "ann", &[], 10).level, Level::Write);
    assert_eq!(level_at(&d.reach("ann", &[], 10), "teams/example/folder/w.sc"), Level::Write);
    // A group deny: grp sees nothing in `open`, the rest of the team as before.
    assert_eq!(d.access("teams/example/open/f.sc", "grp", &[], 10).level, Level::None);
    assert_eq!(d.access("teams/example/a.sc", "grp", &[], 10).level, Level::View);
    assert!(level_at(&d.reach("grp", &[], 10), "teams/example/open/f.sc") == Level::None);
    // A role deny at the project beats the project role set at the same level.
    let a = d.access("teams/example/bracket/f.sc", "up", &[], 10);
    assert_eq!(a.level, Level::None);
    assert!(a.abilities.is_empty());
    // Server roles aren't denied: the auditor still reads, the admin still writes.
    assert_eq!(d.access("teams/example/folder/b.sc", "aud", &[], 10).level, Level::Read);
    assert_eq!(level_at(&d.reach("aud", &[], 10), "teams/example/folder/b.sc"), Level::Read);
    d.entries.push(entry("teams/example", "user:boss", Deny::Role));
    assert_eq!(d.access("teams/example/a.sc", "boss", &[], 10).level, Level::Write);
    // Bad entries are refused.
    for (path, who) in [("library/x", "user:ann"), ("teams/example/x", "ann"), ("teams/example/x", "team:other"), ("../x", "user:ann")] {
        let mut bad = today();
        bad.entries.push(entry(path, who, Deny::View));
        assert!(bad.check().is_err(), "{path} {who}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_write_deny_is_read_only_through_the_files_api() {
    let mut d = today();
    d.entries.push(Entry { path: "teams/example/folder".into(), who: "user:ann".into(), deny: Deny::Write });
    let root = std::env::temp_dir().join(format!("solidcraft-perms-deny-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("teams/example/folder")).unwrap();
    std::fs::write(root.join("teams/example/folder/b.sc"), b"part").unwrap();
    let (http, _) = d.reach("ann", &[], 10).scopes(&root);
    let s = |p: &str| root.join(p).to_string_lossy().to_string();
    assert!(http.check_read(&s("teams/example/folder/b.sc")).is_ok());
    assert!(http.check_new(&s("teams/example/folder/b.sc")).is_err());
    assert!(http.check_new(&s("teams/example/b.sc")).is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn versions_and_reservations_follow_effective_access() {
    let mut d = today();
    let f = "teams/example/bracket/f.sc";
    let may = |d: &Directory, id: &str, act: ItemAction| d.may(f, id, &[], 10, act);
    // A worker saves, restores and reserves; a viewer lists but doesn't open; the manager (read)
    // opens and breaks reservations; only admins prune.
    for act in [ItemAction::Save, ItemAction::RestoreVersion, ItemAction::Reserve, ItemAction::OpenVersion, ItemAction::ListVersions] {
        assert!(may(&d, "ann", act), "{act:?}");
    }
    assert!(!may(&d, "ann", ItemAction::BreakReservation) && !may(&d, "ann", ItemAction::PruneVersions));
    assert!(may(&d, "vic", ItemAction::ListVersions) && !may(&d, "vic", ItemAction::OpenVersion) && !may(&d, "vic", ItemAction::Save));
    assert!(may(&d, "mo", ItemAction::OpenVersion) && !may(&d, "mo", ItemAction::Save) && may(&d, "mo", ItemAction::BreakReservation));
    assert!(may(&d, "boss", ItemAction::PruneVersions) && may(&d, "boss", ItemAction::BreakReservation));
    // A share covers versions at its level; a private project hides an item's history.
    assert!(d.may("teams/example/a.sc", "sharee", &[], 10, ItemAction::OpenVersion));
    assert!(!d.may("teams/example/a.sc", "sharee", &[], 10, ItemAction::Save));
    assert!(!d.may("teams/example/secret/f.sc", "ann", &[], 10, ItemAction::ListVersions));
    // Nobody saves over someone else's reservation, admins included; the holder does.
    assert!(d.may_save_reserved(f, "ann", &[], Some("ann"), 10));
    assert!(!d.may_save_reserved(f, "cara", &[], Some("ann"), 10));
    assert!(!d.may_save_reserved(f, "boss", &[], Some("ann"), 10));
    // Releasing: the holder always, others with reservations.break.
    assert!(d.may_release(f, "ann", &[], "ann", 10) && d.may_release(f, "mo", &[], "ann", 10) && !d.may_release(f, "cara", &[], "ann", 10));
    // A team can give reservations.break to creators, and a project role gives it on the project.
    d.teams.get_mut("example").unwrap().abilities.insert(TeamRole::Creator, vec![Ability::FilesWrite, Ability::ReservationsBreak]);
    assert!(may(&d, "cara", ItemAction::BreakReservation));
    assert!(may(&d, "up", ItemAction::BreakReservation), "up is a creator on bracket");
    assert!(!d.may("teams/example/a.sc", "up", &[], 10, ItemAction::BreakReservation), "but only a viewer in the team");
    // A reservation lapses once its holder can't write: lowered, then the item is free.
    d.teams.get_mut("example").unwrap().members.insert("ann".into(), TeamRole::Viewer);
    assert!(!d.reservation_holds(f, "ann", 10));
    assert!(d.may_save_reserved(f, "cara", &[], Some("ann"), 10));
    assert!(d.may_release(f, "ann", &[], "ann", 10), "the holder still releases after losing write");
}

#[test]
fn reservations_break_is_a_managers_by_default() {
    assert!(default_abilities(TeamRole::Manager).contains(&Ability::ReservationsBreak));
    for r in [TeamRole::Creator, TeamRole::Worker, TeamRole::Viewer] {
        assert!(!default_abilities(r).contains(&Ability::ReservationsBreak), "{r:?}");
    }
    assert!(ALL_ABILITIES.contains(&Ability::ReservationsBreak));
}

#[test]
fn an_admins_access_lists_everything_that_covers_the_path() {
    let mut d = today();
    d.teams.get_mut("example").unwrap().members.insert("boss".into(), TeamRole::Viewer);
    // An admin who is an auditor as well has the server listed once.
    d.users.get_mut("boss").unwrap().roles.push(GlobalRole::Auditor);
    d.grants.push(Grant { path: "library/rnd".into(), who: vec!["group:rnd".into()], can: Can::Write });
    // The admin role, and the grants that cover the path, the group's included.
    let a = d.access("library/rnd/f.sc", "boss", &["rnd".into()], 10);
    assert_eq!((a.level, a.admin), (Level::Write, true));
    let kinds: Vec<(&str, &str)> = a.origins.iter().map(|o| (o.kind, o.principal.as_str())).collect();
    assert_eq!(kinds.first(), Some(&("server", "user:boss")), "the admin role comes first: {kinds:?}");
    assert_eq!(kinds.iter().filter(|(kind, _)| *kind == "server").count(), 1, "{kinds:?}");
    assert!(kinds.contains(&("grant", "*")) && kinds.contains(&("grant", "group:rnd")), "{kinds:?}");
    // Their team role shows too, and a private project they're not on keeps nothing from them.
    let a = d.access("teams/example/secret/f.sc", "boss", &[], 10);
    assert_eq!((a.level, a.barrier.as_deref()), (Level::Write, None));
    assert!(a.origins.iter().any(|o| o.kind == "team" && o.role == Some(TeamRole::Viewer)), "{:?}", a.origins);
    assert!(a.origins.iter().any(|o| o.kind == "server" && o.blocked_by.is_none()));
    assert_eq!(ability_set(&a).len(), ALL_ABILITIES.len());
}
