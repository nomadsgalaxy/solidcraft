//! The Teams directory (`--state/directory.toml`): users and their emails, global roles, teams with
//! their members, projects, shares and settings, and the folder grants kept from `access.toml`.
//! Everything here is data and pure rules; saving, auditing and the HTTP side live in `ops.rs`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::super::access::{self, Reach};

/// At most this many users, teams, members, shares and grants.
pub const MAX_ENTRIES: usize = 4096;
/// The longest display name.
pub const MAX_NAME: usize = 256;
/// The longest team or project id.
pub const MAX_ID: usize = 64;
/// Where team folders are made.
pub const TEAMS: &str = "teams";
/// Where deleted users' homes are archived.
pub const ARCHIVE: &str = "archive/users";
/// How long a person's last browser sign-in groups stand for their personal tokens (seconds).
pub const GROUPS_TTL: u64 = 7 * 24 * 3600;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum GlobalRole {
    #[default]
    Admin,
    UserManager,
    Auditor,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UserState {
    Pending,
    #[default]
    Active,
    Disabled,
    Deleted,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub emails: Vec<String>,
    #[serde(default)]
    pub roles: Vec<GlobalRole>,
    #[serde(default)]
    pub state: UserState,
    pub home: String,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub last_seen: u64,
    /// The sign-in groups of their last browser sign-in, for their tokens' group-linked roles.
    #[serde(default)]
    pub last_groups: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    Manager,
    Creator,
    #[default]
    Worker,
    Viewer,
}

pub const TEAM_ROLES: &[TeamRole] = &[TeamRole::Manager, TeamRole::Creator, TeamRole::Worker, TeamRole::Viewer];

/// What a role may do in one team. Files abilities rank `files.write` > `files.read` > `files.view`;
/// `share.*` is the most a role may share an item at, to people outside the team.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ability {
    #[serde(rename = "files.view")]
    FilesView,
    #[serde(rename = "files.read")]
    FilesRead,
    #[serde(rename = "files.write")]
    FilesWrite,
    #[serde(rename = "trash.purge")]
    TrashPurge,
    #[serde(rename = "members.manage")]
    MembersManage,
    #[serde(rename = "projects.manage")]
    ProjectsManage,
    #[serde(rename = "settings.manage")]
    SettingsManage,
    #[serde(rename = "owner.transfer")]
    OwnerTransfer,
    #[serde(rename = "share.view")]
    ShareView,
    #[serde(rename = "share.read")]
    ShareRead,
    #[serde(rename = "share.write")]
    ShareWrite,
    #[serde(rename = "shares.approve")]
    SharesApprove,
    #[serde(rename = "comments.write")]
    CommentsWrite,
    #[serde(rename = "comments.manage")]
    CommentsManage,
    #[serde(rename = "links.create")]
    LinksCreate,
}

pub const ALL_ABILITIES: &[Ability] = &[
    Ability::FilesView,
    Ability::FilesRead,
    Ability::FilesWrite,
    Ability::TrashPurge,
    Ability::MembersManage,
    Ability::ProjectsManage,
    Ability::SettingsManage,
    Ability::OwnerTransfer,
    Ability::ShareView,
    Ability::ShareRead,
    Ability::ShareWrite,
    Ability::SharesApprove,
    Ability::CommentsWrite,
    Ability::CommentsManage,
    Ability::LinksCreate,
];

/// What an ability lets a role do, in one line (for the team settings page).
pub fn meaning(a: Ability) -> &'static str {
    match a {
        Ability::FilesView => "See the team's folders, thumbnails and previews, never the files",
        Ability::FilesRead => "Also open and download files",
        Ability::FilesWrite => "Also save, upload, rename, move and delete into the trash",
        Ability::TrashPurge => "Restore anyone's deletes from the team, and purge the trash",
        Ability::MembersManage => "Add, remove and change members",
        Ability::ProjectsManage => "Make projects and change their members and privacy",
        Ability::SettingsManage => "Change the team's settings, abilities and share policy",
        Ability::OwnerTransfer => "Give an item to another owner",
        Ability::ShareView => "Share items so others can see them (view)",
        Ability::ShareRead => "Share items so others can open and download them (read)",
        Ability::ShareWrite => "Share items so others can change them (write)",
        Ability::SharesApprove => "See every share of the team; approve, deny or revoke them",
        Ability::CommentsWrite => "Comment, reply, and resolve threads; edit and delete their own comments",
        Ability::CommentsManage => "Also edit and delete anyone's comments",
        Ability::LinksCreate => "Make share links, at most at the role's share level",
    }
}

/// A new team's abilities for `role` (docs/teams-permissions.md).
pub fn default_abilities(role: TeamRole) -> Vec<Ability> {
    use Ability::*;
    match role {
        TeamRole::Manager => {
            vec![
                FilesRead,
                TrashPurge,
                MembersManage,
                ProjectsManage,
                SettingsManage,
                OwnerTransfer,
                ShareView,
                ShareRead,
                ShareWrite,
                SharesApprove,
                CommentsWrite,
                CommentsManage,
                LinksCreate,
            ]
        }
        TeamRole::Creator => vec![FilesWrite, TrashPurge, ProjectsManage, ShareView, CommentsWrite, CommentsManage, LinksCreate],
        TeamRole::Worker => vec![FilesWrite, ShareView, CommentsWrite, LinksCreate],
        TeamRole::Viewer => vec![FilesView, CommentsWrite],
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    None,
    View,
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SharePolicy {
    #[default]
    Open,
    Approval,
    Off,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ShareState {
    #[default]
    Active,
    Pending,
    Denied,
    Revoked,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub id: String,
    /// A file or folder inside the team's folder, relative to `--dir`.
    pub path: String,
    /// `user:<id>` or `team:<id>`.
    pub to: String,
    pub can: Level,
    pub by: String,
    pub time: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<u64>,
    #[serde(default)]
    pub state: ShareState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
}

impl Share {
    pub fn live(&self, now: u64) -> bool {
        self.state == ShareState::Active && self.expires.is_none_or(|e| e > now)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Only its own members (and admins) reach it: the team's roles aren't inherited.
    #[serde(default)]
    pub private: bool,
    /// Roles on this folder only, overriding the team's (the higher one wins).
    #[serde(default)]
    pub members: BTreeMap<String, TeamRole>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Team {
    pub name: String,
    /// What people outside the team get on its folder.
    #[serde(default)]
    pub others: Level,
    #[serde(default)]
    pub share_policy: SharePolicy,
    #[serde(default)]
    pub default_role: TeamRole,
    /// Overrides of [`default_abilities`], per role.
    #[serde(default)]
    pub abilities: BTreeMap<TeamRole, Vec<Ability>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_role: Option<TeamRole>,
    #[serde(default)]
    pub members: BTreeMap<String, TeamRole>,
    #[serde(default)]
    pub projects: BTreeMap<String, Project>,
    #[serde(default)]
    pub shares: Vec<Share>,
}

impl Team {
    pub fn abilities_of(&self, role: TeamRole) -> Vec<Ability> {
        self.abilities.get(&role).cloned().unwrap_or_else(|| default_abilities(role))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SignupMode {
    #[default]
    Approve,
    Closed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signup {
    #[serde(default)]
    pub auto_accept_domains: Vec<String>,
    #[serde(default)]
    pub mode: SignupMode,
}

impl Default for Signup {
    fn default() -> Self {
        // No domain is trusted until a site's admin names one (`PATCH /admin/settings`).
        Signup { auto_accept_domains: Vec::new(), mode: SignupMode::Approve }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub signup: Signup,
    /// A sign-in group (or `*`) to the global role its members hold, live.
    #[serde(default)]
    pub group_roles: BTreeMap<String, GlobalRole>,
    #[serde(default)]
    pub default_others: Level,
    #[serde(default = "thirty")]
    pub trash_days: u32,
    /// The SHA-256 of the `access.toml` imported, to notice it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_access: Option<String>,
}

fn thirty() -> u32 {
    30
}

impl Default for Settings {
    fn default() -> Self {
        Settings { signup: Signup::default(), group_roles: BTreeMap::new(), default_others: Level::None, trash_days: 30, imported_access: None }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub path: String,
    pub who: Vec<String>,
    pub can: access::Can,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Directory {
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub users: BTreeMap<String, User>,
    #[serde(default)]
    pub groups: BTreeMap<String, Vec<String>>,
    #[serde(default, rename = "grant")]
    pub grants: Vec<Grant>,
    #[serde(default)]
    pub teams: BTreeMap<String, Team>,
}

/// A team or project id: lower case, one folder name, no `@`, at most [`MAX_ID`] bytes.
pub fn short_id(raw: &str) -> Option<String> {
    access::user_id(raw).filter(|id| id.len() <= MAX_ID && !id.contains('@') && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)))
}

/// A user id given by an admin: [`short_id`], and not one of the reserved names.
pub fn new_user_id(raw: &str) -> Option<String> {
    short_id(raw).filter(|id| id != "owner" && id != "admin" && id != "token")
}

/// An email as the directory keeps it, or `None`.
pub fn email(raw: &str) -> Option<String> {
    let e = access::user_id(raw)?;
    let (local, domain) = e.split_once('@')?;
    (!local.is_empty() && domain.contains('.') && !domain.contains('@')).then_some(e)
}

/// A display name: at most [`MAX_NAME`] visible characters.
pub fn display_name(raw: &str) -> Option<String> {
    let n = raw.trim();
    (!n.is_empty() && n.chars().count() <= MAX_NAME && !n.chars().any(char::is_control)).then(|| n.to_string())
}

impl Directory {
    /// The directory read from TOML, checked.
    pub fn parse(text: &str) -> Result<Directory, String> {
        let d: Directory = toml::from_str(text).map_err(|e| e.to_string())?;
        d.check()?;
        Ok(d)
    }

    /// Every rule a saved directory keeps.
    pub fn check(&self) -> Result<(), String> {
        if self.users.len() > MAX_ENTRIES || self.teams.len() > MAX_ENTRIES || self.grants.len() > MAX_ENTRIES || self.groups.len() > MAX_ENTRIES {
            return Err(format!("at most {MAX_ENTRIES} users, teams, groups and grants"));
        }
        let mut seen = BTreeMap::new();
        for (id, u) in &self.users {
            if access::user_id(id).as_deref() != Some(id.as_str()) {
                return Err(format!("user `{id}`: not a user id"));
            }
            for e in &u.emails {
                if email(e).as_deref() != Some(e.as_str()) {
                    return Err(format!("user `{id}`: `{e}` is not an email"));
                }
                if let Some(other) = seen.insert(e.clone(), id.clone()) {
                    return Err(format!("`{e}` is listed under user `{other}` and user `{id}`"));
                }
            }
            super::super::files::check_folder(&u.home).map_err(|e| format!("user `{id}`: home: {}", e.message))?;
        }
        for (id, t) in &self.teams {
            if short_id(id).as_deref() != Some(id.as_str()) {
                return Err(format!("team `{id}`: not a team id"));
            }
            if t.members.len() > MAX_ENTRIES || t.shares.len() > MAX_ENTRIES || t.projects.len() > MAX_ENTRIES {
                return Err(format!("team `{id}`: too many members, projects or shares"));
            }
            for p in t.projects.keys() {
                if short_id(p).as_deref() != Some(p.as_str()) {
                    return Err(format!("team `{id}`: project `{p}` is not an id"));
                }
            }
        }
        for g in &self.grants {
            super::super::files::check_folder(&g.path).map_err(|e| format!("grant `{}`: {}", g.path, e.message))?;
        }
        Ok(())
    }

    /// The user an email (any case) belongs to.
    pub fn by_email(&self, email: &str) -> Option<&str> {
        let email = email.to_lowercase();
        self.users.iter().find(|(_, u)| u.emails.contains(&email)).map(|(id, _)| id.as_str())
    }

    /// An unused id made from `email`'s local part (`ann.lee@x` → `ann.lee`, then `ann.lee2`…).
    pub fn id_for_email(&self, email: &str) -> String {
        let local = email.split('@').next().unwrap_or("");
        let base: String = local.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).take(48).collect();
        let base = base.trim_start_matches('.').trim_end_matches('.').to_string();
        let base = new_user_id(&base).unwrap_or_else(|| "user".to_string());
        if !self.users.contains_key(&base) {
            return base;
        }
        (2..).map(|n| format!("{base}{n}")).find(|id| !self.users.contains_key(id)).unwrap_or(base)
    }

    /// `id`'s global roles: their own, plus those their sign-in `groups` give (live).
    pub fn roles(&self, id: &str, groups: &[String]) -> BTreeSet<GlobalRole> {
        let mut roles: BTreeSet<GlobalRole> = self.users.get(id).map(|u| u.roles.iter().copied().collect()).unwrap_or_default();
        for (g, r) in &self.settings.group_roles {
            if g == "*" || self.in_group(id, g, groups) {
                roles.insert(*r);
            }
        }
        roles
    }

    /// Whether `id` is in group `g`: from the sign-in provider, or a static group.
    pub fn in_group(&self, id: &str, g: &str, groups: &[String]) -> bool {
        groups.iter().any(|mine| mine == g) || self.groups.get(g).is_some_and(|m| m.iter().any(|x| x == id))
    }

    /// The roles `id` holds in team `tid` (stored and group-linked), not counting projects.
    pub fn team_roles(&self, tid: &str, id: &str, groups: &[String]) -> Vec<TeamRole> {
        let Some(t) = self.teams.get(tid) else { return Vec::new() };
        let mut roles: Vec<TeamRole> = t.members.get(id).copied().into_iter().collect();
        if let (Some(g), Some(r)) = (&t.link_group, t.link_role)
            && self.in_group(id, g, groups)
        {
            roles.push(r);
        }
        roles
    }

    /// What `id` may do in team `tid` (admins: everything).
    pub fn abilities(&self, tid: &str, id: &str, groups: &[String]) -> BTreeSet<Ability> {
        if self.roles(id, groups).contains(&GlobalRole::Admin) {
            return ALL_ABILITIES.iter().copied().collect();
        }
        let Some(t) = self.teams.get(tid) else { return BTreeSet::new() };
        self.team_roles(tid, id, groups).into_iter().flat_map(|r| t.abilities_of(r)).collect()
    }

    /// Whether `id` sees team `tid` at all: admins and auditors see every team, others the teams
    /// they have a role in (or a project in), and teams open to everyone.
    pub fn sees_team(&self, tid: &str, id: &str, groups: &[String]) -> bool {
        let Some(t) = self.teams.get(tid) else { return false };
        let roles = self.roles(id, groups);
        roles.contains(&GlobalRole::Admin)
            || roles.contains(&GlobalRole::Auditor)
            || !self.team_roles(tid, id, groups).is_empty()
            || t.projects.values().any(|p| p.members.contains_key(id))
            || t.others != Level::None
    }

    /// Whether `id` is in team `tid` (for shares to the team).
    pub fn member_of(&self, tid: &str, id: &str, groups: &[String]) -> bool {
        !self.team_roles(tid, id, groups).is_empty()
    }

    /// What user `id` (with sign-in `groups`) may reach (docs/teams-api.md, "Who sees what").
    pub fn reach(&self, id: &str, groups: &[String], now: u64) -> Reach {
        self.reach_with(id, groups, now, true)
    }

    /// [`Directory::reach`], with or without what's shared with them (a share's maker is judged
    /// on their own reach, without shares, so two shares can't hold each other up).
    fn reach_with(&self, id: &str, groups: &[String], now: u64, shares: bool) -> Reach {
        let Some(user) = self.users.get(id).filter(|u| u.state == UserState::Active) else {
            return Reach::default();
        };
        let home = user.home.clone();
        let roles = self.roles(id, groups);
        if roles.contains(&GlobalRole::Admin) {
            return Reach { write: vec![String::new()], read: Vec::new(), view: Vec::new(), deny: Vec::new(), admin: true, home };
        }
        let mut levels: BTreeMap<String, Level> = BTreeMap::new();
        let mut give = |path: String, level: Level| {
            let l = levels.entry(path).or_default();
            *l = (*l).max(level);
        };
        give(home.clone(), Level::Write);
        let named = |w: &String| w == "*" || w == id || w.strip_prefix("group:").is_some_and(|g| self.in_group(id, g, groups));
        for g in self.grants.iter().filter(|g| g.who.iter().any(named)) {
            give(g.path.clone(), if g.can == access::Can::Write { Level::Write } else { Level::Read });
        }
        let mut deny = Vec::new();
        let files_level = |abilities: &[Ability]| {
            if abilities.contains(&Ability::FilesWrite) {
                Level::Write
            } else if abilities.contains(&Ability::FilesRead) {
                Level::Read
            } else if abilities.contains(&Ability::FilesView) {
                Level::View
            } else {
                Level::None
            }
        };
        for (tid, t) in &self.teams {
            let root = format!("{TEAMS}/{tid}");
            let team_level = self.team_roles(tid, id, groups).into_iter().map(|r| files_level(&t.abilities_of(r))).max().unwrap_or(Level::None);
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
            for s in t.shares.iter().filter(|s| shares && s.live(now) && self.may_share(tid, &s.by, &s.path, s.can, false, now)) {
                let to_me =
                    s.to.strip_prefix("user:") == Some(id) || s.to.strip_prefix("team:").is_some_and(|other| self.member_of(other, id, groups));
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

    /// The sign-in groups of `id` that a request without a browser sign-in may use: those of their
    /// last browser sign-in, for [`GROUPS_TTL`] after it.
    pub fn groups_of(&self, id: &str, now: u64) -> Vec<String> {
        self.users.get(id).filter(|u| now.saturating_sub(u.last_seen) <= GROUPS_TTL).map(|u| u.last_groups.clone()).unwrap_or_default()
    }

    /// Whether `by` may still share `path` in team `tid` at `level` (a link: also `links.create`):
    /// they hold the ability, and still reach `path` themselves (at least `level`, or read for a
    /// write share, the most an approver needs). A share or link works only while this holds: deny
    /// wins (docs/teams-api.md, "Deny wins").
    pub fn may_share(&self, tid: &str, by: &str, path: &str, level: Level, link: bool, now: u64) -> bool {
        if !self.users.get(by).is_some_and(|u| u.state == UserState::Active) {
            return false;
        }
        let groups = self.groups_of(by, now);
        let a = self.abilities(tid, by, &groups);
        let need = match level {
            Level::View => Ability::ShareView,
            Level::Read => Ability::ShareRead,
            Level::Write => Ability::ShareWrite,
            Level::None => return false,
        };
        a.contains(&need)
            && (!link || a.contains(&Ability::LinksCreate))
            && level_at(&self.reach_with(by, &groups, now, false), path) >= level.min(Level::Read)
    }

    /// Whether `id` is a guest of team `tid`: on one of its projects, with no role in the team.
    pub fn is_guest(&self, tid: &str, id: &str, groups: &[String]) -> bool {
        self.team_roles(tid, id, groups).is_empty() && self.teams.get(tid).is_some_and(|t| t.projects.values().any(|p| p.members.contains_key(id)))
    }

    /// The project of team `tid` a path is in (`teams/<tid>/<project>/…`), when it has a record.
    pub fn project_of<'a>(&self, path: &'a str) -> Option<(&'a str, &'a str)> {
        let mut parts = path.strip_prefix(TEAMS)?.strip_prefix('/')?.split('/');
        let (tid, pid) = (parts.next()?, parts.next()?);
        self.teams.get(tid)?.projects.contains_key(pid).then_some((tid, pid))
    }

    /// What `id` may do at `path` in a team: the team's abilities, plus a project role's on that
    /// project; in a private project, only a project role counts. Admins: everything.
    pub fn abilities_at(&self, path: &str, id: &str, groups: &[String]) -> BTreeSet<Ability> {
        let Some(tid) = Directory::team_of(path) else { return BTreeSet::new() };
        if self.roles(id, groups).contains(&GlobalRole::Admin) {
            return ALL_ABILITIES.iter().copied().collect();
        }
        let Some(t) = self.teams.get(tid) else { return BTreeSet::new() };
        let mut out = BTreeSet::new();
        let project = self.project_of(path).and_then(|(_, pid)| t.projects.get(pid));
        if !project.is_some_and(|p| p.private) {
            out = self.abilities(tid, id, groups);
        }
        if let Some(r) = project.and_then(|p| p.members.get(id)) {
            out.extend(t.abilities_of(*r));
        }
        out
    }

    /// Where each person's role in team `tid` comes from (docs/teams-api.md, "Where a member's
    /// role comes from"): `(user, [(kind, role, group or project)])`. Group members are known
    /// from static groups and each person's last sign-in.
    pub fn sources(&self, tid: &str, now: u64) -> BTreeMap<String, Vec<(&'static str, TeamRole, Option<String>)>> {
        let mut out: BTreeMap<String, Vec<(&'static str, TeamRole, Option<String>)>> = BTreeMap::new();
        let Some(t) = self.teams.get(tid) else { return out };
        for (u, r) in &t.members {
            out.entry(u.clone()).or_default().push(("direct", *r, None));
        }
        if let (Some(g), Some(r)) = (&t.link_group, t.link_role) {
            for (u, user) in &self.users {
                if user.state != UserState::Deleted && self.in_group(u, g, &self.groups_of(u, now)) {
                    out.entry(u.clone()).or_default().push(("group", r, Some(g.clone())));
                }
            }
        }
        for (pid, p) in &t.projects {
            for (u, r) in &p.members {
                out.entry(u.clone()).or_default().push(("project", *r, Some(pid.clone())));
            }
        }
        out
    }

    /// The team a path inside `--dir` belongs to (`teams/<team>/…`).
    pub fn team_of(path: &str) -> Option<&str> {
        let rest = path.strip_prefix(TEAMS)?.strip_prefix('/')?;
        Some(rest.split('/').next().unwrap_or(rest)).filter(|t| !t.is_empty())
    }

    /// Active users holding the stored `admin` role.
    pub fn active_admins(&self) -> usize {
        self.users.values().filter(|u| u.state == UserState::Active && u.roles.contains(&GlobalRole::Admin)).count()
    }
}

/// The most `r` reaches at `rel`: write, read, view or none (a denied folder is none).
pub fn level_at(r: &Reach, rel: &str) -> Level {
    if r.admin {
        return Level::Write;
    }
    let under = |p: &String| p.is_empty() || rel == p || rel.starts_with(&format!("{p}/"));
    if r.deny.iter().any(under) {
        return Level::None;
    }
    // `home` is in `write` already; an empty reach (Reach::default) reaches nothing.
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

/// The directory made from an `access.toml` (the users branch's file): docs/teams-api.md, "Import".
pub fn import(access: &access::Access, now: u64) -> Directory {
    let mut d = Directory::default();
    for (id, name, emails) in access.users() {
        d.users.insert(
            id.to_string(),
            User {
                name: name.map(str::to_string),
                emails: emails.to_vec(),
                home: format!("{}/{id}", access::USERS),
                created: now,
                created_by: "import".into(),
                ..User::default()
            },
        );
    }
    // Every email named that isn't an alias becomes a user whose home stays `users/<email>`.
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    let mut person = |d: &mut Directory, raw: &str| -> String {
        if d.users.contains_key(raw) || raw == "*" || raw.starts_with("group:") {
            return raw.to_string();
        }
        if let Some(id) = renamed.get(raw) {
            return id.clone();
        }
        let id = d.id_for_email(raw);
        let emails = email(raw).into_iter().collect();
        d.users.insert(
            id.clone(),
            User { emails, home: format!("{}/{raw}", access::USERS), created: now, created_by: "import".into(), ..User::default() },
        );
        renamed.insert(raw.to_string(), id.clone());
        id
    };
    for (g, members) in access.groups() {
        let members = members.iter().map(|m| person(&mut d, m)).collect();
        d.groups.insert(g.to_string(), members);
    }
    for a in access.admins() {
        let who = person(&mut d, a);
        if who == "*" {
            d.settings.group_roles.insert("*".into(), GlobalRole::Admin);
        } else if let Some(g) = who.strip_prefix("group:") {
            d.settings.group_roles.insert(g.to_string(), GlobalRole::Admin);
        } else if let Some(u) = d.users.get_mut(&who)
            && !u.roles.contains(&GlobalRole::Admin)
        {
            u.roles.push(GlobalRole::Admin);
        }
    }
    for (path, who, can) in access.grants() {
        let who = who.iter().map(|w| person(&mut d, w)).collect();
        d.grants.push(Grant { path: path.to_string(), who, can });
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> Directory {
        let mut d = Directory::default();
        for (id, roles) in
            [("ann", vec![]), ("boss", vec![GlobalRole::Admin]), ("aud", vec![GlobalRole::Auditor]), ("um", vec![GlobalRole::UserManager])]
        {
            d.users.insert(id.into(), User { home: format!("users/{id}"), roles, ..User::default() });
        }
        d.users.insert("bob".into(), User { home: "users/bob".into(), ..User::default() });
        let mut t = Team { name: "Fixtures".into(), ..Team::default() };
        t.members.insert("ann".into(), TeamRole::Worker);
        t.projects.insert("secret".into(), Project { private: true, ..Project::default() });
        d.teams.insert("fixtures".into(), t);
        d
    }

    #[test]
    fn reach_follows_roles_teams_and_shares() {
        let mut d = dir();
        let ann = d.reach("ann", &[], 0);
        assert_eq!(ann.write, ["teams/fixtures", "users/ann"]);
        assert_eq!(ann.deny, ["teams/fixtures/secret"], "a private project isn't inherited");
        let bob = d.reach("bob", &[], 0);
        assert_eq!(bob.write, ["users/bob"], "no cross-team reach by default");
        assert!(!d.sees_team("fixtures", "bob", &[]));
        assert!(d.reach("um", &[], 0).read.is_empty(), "user-manager gets no files");
        assert_eq!(d.reach("aud", &[], 0).read, [""]);
        assert!(d.reach("boss", &[], 0).admin);
        // A share to bob, then expired, then pending.
        let share = Share {
            id: "s1".into(),
            path: "teams/fixtures/a.sc".into(),
            to: "user:bob".into(),
            can: Level::View,
            by: "ann".into(),
            ..Share::default()
        };
        d.teams.get_mut("fixtures").unwrap().shares.push(share);
        assert_eq!(d.reach("bob", &[], 0).view, ["teams/fixtures/a.sc"]);
        d.teams.get_mut("fixtures").unwrap().shares[0].expires = Some(5);
        assert!(d.reach("bob", &[], 10).view.is_empty());
        d.teams.get_mut("fixtures").unwrap().shares[0].expires = None;
        d.teams.get_mut("fixtures").unwrap().shares[0].state = ShareState::Pending;
        assert!(d.reach("bob", &[], 0).view.is_empty());
        d.teams.get_mut("fixtures").unwrap().shares[0].state = ShareState::Active;
        // Deny wins: the share stops while its maker can't share, and comes back with the role.
        d.teams.get_mut("fixtures").unwrap().members.insert("ann".into(), TeamRole::Viewer);
        assert!(d.reach("bob", &[], 0).view.is_empty(), "a maker lowered to viewer");
        d.teams.get_mut("fixtures").unwrap().members.insert("ann".into(), TeamRole::Worker);
        assert_eq!(d.reach("bob", &[], 0).view, ["teams/fixtures/a.sc"]);
        // The item moves into a private project the maker isn't on: the share stops too.
        d.teams.get_mut("fixtures").unwrap().shares[0].path = "teams/fixtures/secret/a.sc".into();
        assert!(d.reach("bob", &[], 0).view.is_empty(), "the maker can't reach it any more");
        d.teams.get_mut("fixtures").unwrap().shares[0].state = ShareState::Revoked;
        // A linked group gives a role live.
        let t = d.teams.get_mut("fixtures").unwrap();
        t.link_group = Some("cad:fixtures".into());
        t.link_role = Some(TeamRole::Viewer);
        assert_eq!(d.reach("bob", &["cad:fixtures".into()], 0).view, ["teams/fixtures"]);
        assert!(d.reach("bob", &[], 0).view.is_empty());
        // A disabled user reaches nothing.
        d.users.get_mut("ann").unwrap().state = UserState::Disabled;
        assert_eq!(d.reach("ann", &[], 0), Reach::default());
    }

    #[test]
    fn ids_and_emails_are_checked() {
        assert_eq!(short_id("Fixtures").as_deref(), Some("fixtures"));
        for bad in ["", "..", "a/b", "a@b", "x\0", &"a".repeat(65), "a b"] {
            assert_eq!(short_id(bad), None, "{bad:?}");
        }
        assert_eq!(new_user_id("admin"), None);
        assert_eq!(email("Ann@Example.com").as_deref(), Some("ann@example.com"));
        assert_eq!(email("ann"), None);
        let d = dir();
        assert_eq!(d.id_for_email("ann@x.com"), "ann2");
        assert_eq!(d.id_for_email("...@x.com"), "user");
    }
}
