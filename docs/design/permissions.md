# Permissions: inherited from the level above, unless set lower down

Status: the first part is built on the `teams-perms` branch: the resolver with origins
(`teams/resolve.rs`, `GET /access`), path-aware ability gates, the version and reservation rules
with `reservations.break`, and deny entries in storage and the resolver (gap items 1, 3, 7's API, 8,
9 and the storage and resolver half of 14). See [What building it turned up](#what-building-it-turned-up).
The rest is still design. It belongs to the [hub sources](hub-sources.md) plan, and it covers our own server
(`solidcraft-cli serve` with Teams) only. Git and folder hubs keep whatever permissions their host
has.

Decided (2026-12-12): permissions on the server work the way they do in a Windows domain with Active
Directory. Each level inherits what the level above it has, unless someone sets an entry explicitly
at the lower level. Everything else in this document is how we get there from today's code, and
what's still open.

The short version:

- The chain is **server → team → project → folder → file**. A person's home folder is its own
  chain, under the server.
- An **entry** says "this person (or group) has this role here". An explicit entry at a level
  replaces what that same person or group would inherit there. Anything not set inherits.
- A person's access is the **union** of what they get directly and through each of their groups.
  Allows add up; only a deny takes something away.
- **Shares and admin grants only ever add.** They're explicit entries, but they never lower anyone.
- The server works out the effective access and says **where each part comes from**: which level,
  directly or through which group, explicit or inherited. The web portal and the Hub panel show
  that; they never compute it themselves.
- Explicit deny entries are supported by the server but hidden in the UI until someone needs one.
  "Stop inheriting here" works on any folder or file, not just a private project. The project owner's answers
  are under [Decisions](#decisions).
- Migration keeps who can reach what exactly the same, and we prove it with reach probes before and
  after.

## Contents

1. [How it works today](#how-it-works-today)
2. [The model](#the-model)
3. [Working out effective access](#working-out-effective-access)
4. [What people see](#what-people-see)
5. [Versions and reservations](#versions-and-reservations)
6. [Migration](#migration)
7. [Gap list](#gap-list)
8. [Decisions](#decisions)

## How it works today

All of this is in `apps/solidcraft-cli/src/serve/`. The rules are pure functions on the directory
(`teams/directory.rs`); the operations that call them are in `teams/mod.rs` and `teams/collab.rs`.
The public description is [teams-api.md](../teams-api.md), "Who sees what" and "Where a member's
role comes from", and [teams-permissions.md](../teams-permissions.md).

### The pieces

| Piece | Where it's stored | What it does today |
|---|---|---|
| **Server roles** `admin`, `user-manager`, `auditor` | `User.roles`, plus `Settings.group_roles` (a sign-in group or `*` to a role, live) | `Directory::roles`. Admin reaches and may do everything. Auditor reads every file and sees every team. User-manager manages people and sees every team (`Teams::visible`), but gets no files. |
| **Team roles** `manager`, `creator`, `worker`, `viewer` | `Team.members` (user → role) | `Directory::team_roles`. One stored role per person per team. |
| **Team role definitions** | `default_abilities(role)`, overridden per team by `Team.abilities` | `Team::abilities_of`. A role is a list of abilities (`files.view`, `files.read`, `files.write`, `members.manage`, `share.read`, `comments.write` and so on). Anything not listed is denied. |
| **Default role** | `Team.default_role` | The role a new member gets when the caller doesn't name one. It's a convenience for `members.set`, not an inherited permission. |
| **Group link** | `Team.link_group`, `Team.link_role` | One sign-in group per team gets one role, checked live on every request (`team_roles`). Groups come from the sign-in provider or from `Directory.groups` (static), via `Directory::in_group`. A personal access token or a desktop device gets its person's sign-in groups from their last browser sign-in, for 7 days after it, and none after that until they sign in in a browser again (`groups_of`); without Teams (`--no-teams`) a personal access token keeps the groups its person had when they made it. |
| **Everyone outside the team** | `Team.others` (default `Settings.default_others`, normally `none`) | Applies only to people with no role in the team (`reach_with`: `if team_level == None { t.others }`). |
| **Project roles** | `Project.members` (user → role) | Users only, no groups. On a normal project the person gets the higher of their team and project role (`reach_with` takes `own.max(team_level)`; `abilities_at` takes the union). |
| **Private project** | `Project.private` | Team roles aren't inherited into it. Team members without a project role get the project in `Reach.deny`. Admins and auditors still reach it (the auditor clears `deny`). |
| **Guests** | a project role with no team role | `Directory::is_guest`. One project per team (`Teams::guest_limit`), and they see only that project. A project role never gives `share.*` or `links.create`. |
| **Shares** | `Team.shares` (path, `user:` or `team:`, level, state, expiry) | Live and active shares add their level at their path (`reach_with`). With `share_policy = "approval"` they start `pending` and give nothing until someone with `shares.approve` decides (`share_create`, `share_decide`). A share works only while its maker could still make it (`Directory::may_share`, "Deny wins" in teams-api.md). |
| **Grants** | `Directory.grants` (path, who, read or write), imported from `access.toml` | Admin-only (`grants.put`). Add their level at their path for named users, `group:` names or `*`. |
| **Homes** | `User.home` (`users/<id>`) | Always write for the owner. |

### How reach is built

`Directory::reach_with` turns all of that into a `Reach` (`access.rs`): lists of path prefixes the
person may write, read or view, plus `deny` prefixes. For each path it keeps the **highest** level
any source gives (`give` takes the max). `directory::level_at` answers for one path: admin is
write; a `deny` prefix wins over everything; then write beats read beats view. `Reach::scopes`
turns it into a `PathScope` (`crates/io/src/vfs.rs`) for the files API and MCP, where writable
roots are checked before read-only ones.

Non-file abilities are looked up separately. `Directory::abilities(team, user)` is the union of the
person's team roles (admins get everything). `Directory::abilities_at(path, …)` adds a project
role's abilities on that project, and drops the team's in a private one. Every operation is gated in
the `OPS` table in `teams/mod.rs` (`Gate::Any`, `Gate::Team(ability)` or `Gate::Global`); anything
not listed is refused.

### Who sees which teams

`Directory::sees_team`: admins and auditors see every team. Everyone else sees a team when they have
a role in it (stored or group-linked, which is how a manager sees the teams they manage), a role on
one of its projects, or when the team's `others` isn't `none`. `Teams::visible` also lets
user-managers see every team. A hidden team answers 404. What's shared with someone shows under
Shared with me (`/me` `shared`, the library's Shared source), not as a visible team.

### Where effective access is already explained

`Directory::sources(team)` and the `members.effective` operation (`teams/collab.rs`,
`GET /teams/{team}/members/effective?project=`) already list, per person, each source of their role
(`direct`, `group` with the group's name, `project` with its id, `global`) and which abilities each
source gives. The web portal shows that table (`effective_members` in
`apps/solidcraft-web/src/teams/collaboration.rs`). It stops at team and project level, it doesn't
cover shares or grants, and it answers "who has a role in this team", not "who can reach this
folder".

The Hub panel (`crates/ui-egui/src/teams/hub.rs`, `crates/ui-egui/src/hub/`) only sees the per-item
and per-location `can` the library returns (`view`, `download`, `save`, `move`, `delete`, …) and
greys out what isn't allowed (`hub.permission_required`). It shows no origin.

### Where today's rules differ from the new model

- **A lower project role doesn't lower anyone.** A worker in the team who is a viewer on one project
  still writes there, because they get both roles (the higher files level, and the union of abilities). In the new model the project entry replaces the
  inherited one for that person.
- **Entries exist only at two levels.** Team members and project members. Below a project, the only
  per-path records are shares and admin grants, and both only add.
- **Groups reach only the team level**, and only one group per team (`link_group`). Project roles
  are per user.
- **`Reach.deny` beats shares, but only on paper.** A team member who isn't on a private project
  gets nothing from a share of a file inside it according to `level_at`, which checks `deny` first.
  The files API (`PathScope`) disagreed, and leaked: a folder of the scope inside a denied folder
  "gave it back", and then every root counted again. So a worker with a read share of one file in a
  private project could write that file through the files API and MCP, with the team folder's
  level. `teams-perms` fixes it: a denied folder cuts off every root above it, so the share gives
  read and nothing more, and `level_at` now agrees with `PathScope`.
- **Shares don't follow a move.** `files_move` updates owners, comments and links, but not
  `Team.shares`, so a share on a moved item stops working.

## The model

### Levels

| Level | Path | Notes |
|---|---|---|
| Server | everything under `--dir` | Server roles (`admin`, `auditor`, `user-manager`) live here. Admin grants can sit at any path. |
| Team | `teams/<team>` | The team's members, its group links and "everyone outside the team". The team also defines what each role means (`abilities`). |
| Project | `teams/<team>/<project>` | Project members, from the team or guests. |
| Folder | any folder inside a project (or directly in the team folder) | New: entries can be set here. |
| File | one design or other file | New: entries can be set here. Shares already live here. |
| Home | `users/<id>` | The owner always writes. It's outside the team chain; grants and shares can reach into it as they can today. |

Server roles aren't entries in the chain. They sit beside it: an admin reaches everything and an
auditor reads everything, whatever the entries below say, and no "stop inheriting" switch or deny
removes that. That's how today's code works (`reach_with` returns early for admins; the auditor
clears `deny`), and it keeps a locked-out folder recoverable.

### Entries

An entry is set at one level and names one **principal** and what it gets there:

- **Principals:** a user (`user:<id>`), a group (`group:<name>`, static or from sign-in), the members
  of a team (`team:<id>`, used by shares to a whole team), or "everyone outside the team" (today's
  `others`). Later, possibly `everyone` (any signed-in active user).
- **What it gets:** one or more team roles (`manager`, `creator`, `worker`, `viewer`); usually
  one. A role means whatever that team's role definitions say, so changing a role's abilities in
  the team's settings still changes it everywhere in the team, as it does now. An entry gives
  roles, not a loose list of abilities; that keeps the settings page as the one place a role is
  defined. More than one role is allowed because roles aren't nested: by default a manager has
  `files.read` and a creator has `files.write`, and today a person who is both gets both.
- **Deny:** an entry can instead deny a level (`view`, `read` or `write`, each including the ones
  above it) or the whole role. The server stores and enforces it; the UI doesn't offer it yet. See
  [Deny](#deny).

Kinds of entry, and who sets them:

| Kind | Set by | Behaviour |
|---|---|---|
| Role entry | someone who manages access at that level (below) | An explicit role entry for a principal replaces what that principal inherits at this level and below. |
| Share | an item's owner or editor, within their `share.*` level, with approval when the team needs it | **Only adds.** A share never lowers anyone's access, because the person sharing usually doesn't manage access. It still works only while its maker could still make it. |
| Admin grant | an admin | **Only adds**, as today. It's a server-level tool for odd cases (a shared reference folder outside any team). |
| Barrier ("stop inheriting here") | someone who manages access at that level | Stops role entries from above being inherited here. Today's private project is this switch at the project level. |

Who manages access at a level: today `members.manage` changes team members and `projects.manage`
changes project members and privacy. In the new model, setting entries at a level needs
`members.manage` or `projects.manage` effective **at that level**, so a project manager can manage
their own project without being a manager of the whole team. The existing limits stay: nobody
changes their own entry (`may_assign`), and a user-manager needs `members.manage` in the team.

Sharing stays a team-level thing. `share.*` and `links.create` come only from entries at the team
level (or a server role), never from a project, folder or file entry, so guests can't share, as
today. A guest is still limited to one project per team, whatever folder entries they also have.

### Inheritance and precedence

For one principal, walk up from the item to the team: the **nearest** role entry for that principal
is the one that counts. If it's on the item itself it's explicit; otherwise it's inherited from the
level it sits on. A barrier on the way up stops the walk: entries above it don't count for anyone.

For one person, collect the resolved entry of every principal they match (themselves, each group
they're in, each team they're in for `team:` shares, "everyone outside the team" when they aren't
in it), plus any shares and grants that cover the item. Then, for each ability:

1. **Explicit beats inherited.** Entries on the item itself are considered first.
2. **Nearer inherited beats farther.** If nothing on the item decides it, the nearest level that
   mentions the ability decides.
3. **At the same distance, deny beats allow.**
4. **Allows add up.** A role entry only "mentions" the abilities it gives. A viewer entry doesn't
   block writing that a group's worker entry gives; only a deny blocks. So a person always gets the
   union of what they get directly and through their groups at the deciding level.

That is the order Active Directory uses (explicit deny, explicit allow, inherited deny nearest first,
inherited allow). The one place we differ: in AD, two allows for the same principal at different
levels add up. Here, an explicit role entry for a principal **replaces** what that principal
inherits, which is what the project owner asked for ("inherited unless set explicitly at a lower level"). It
lets a manager lower one person on one folder without a deny, as long as that person doesn't also
get more through a group.

An example. Team `example`: Ann is a worker, the group `cad:reviewers` is linked as viewer, and Ann
is in that group. On project `bracket`, Ann has an explicit viewer entry.

| Item | Ann's own entry | Group's entry | Ann may |
|---|---|---|---|
| `teams/example/notes.md` | worker, inherited from the team | viewer, inherited from the team | write (union) |
| `teams/example/bracket/a.solidcraft` | viewer, inherited from the project (replaces worker) | viewer, inherited from the team | view |
| the same file, if `cad:reviewers` were worker | viewer, from the project | worker, from the team | write: the group still gives it. Lowering Ann here needs a deny, or taking her out of the group. |

### Groups

A group is a principal like a person. Its entry inherits and is overridden on its own, independently
of its members' entries. A person's effective access is the union of their own and each of their
groups' entries, with deny winning only at the same distance (rule 3 above).

This widens today's group link (one group per team, team level only) to any number of groups at any
level. `link_group` and `link_role` become the team's first group entry. Group membership stays as
it is: static groups in the directory, sign-in groups live from the provider, and the 7-day rule for
tokens.

### Deny

Today the only deny is structural: a private project denies the team's members who aren't on it.
An explicit deny entry lets a manager say "not this person (or group) here" without a barrier.
Precedence follows rule 3: an explicit deny on the item beats an explicit allow on the item, and an
explicit allow beats an inherited deny.

It's the only way to lower someone who gets more through a group, so the server supports it: deny
entries are stored, enforced by the resolver, settable through the API and MCP, and shown with
their origin by `GET /access`. It's also the most confusing part of AD, and barriers plus role
entries cover most real cases, so the web portal and the Hub panel don't offer a way to add one
until someone needs it. An existing deny entry is still always shown (see below), so nobody is
puzzled by access they can't explain.

### Stop inheriting here

Today's `Project.private` is exactly this switch at the project level, and it stays. It also works
on any folder or file. When someone turns it on, they choose what happens to the
inherited entries, as AD does: **copy them** as explicit entries (so nothing changes until they edit
the list) or **start empty** (only server roles, explicit entries and shares get in). Today's
private project is "start empty". Turning it off removes the barrier; explicit entries stay.

## Working out effective access

The server works it out; clients never do. A new operation answers, for one path and one person
(the caller by default; someone else for people who manage access there):

```
GET /api/v1/access?path=teams/example/bracket/a.solidcraft&user=ann
{
  "path": "teams/example/bracket/a.solidcraft",
  "user": "ann",
  "level": "view",
  "abilities": {"files.view": [...origins...], "comments.write": [...]},
  "origins": [
    {"level": "project", "path": "teams/example/bracket", "principal": "user:ann",
     "role": "viewer", "explicit": false, "replaces": {"role": "worker", "level": "team"}},
    {"level": "team", "path": "teams/example", "principal": "group:cad:reviewers",
     "via": "group", "role": "viewer", "explicit": false}
  ],
  "barrier": null
}
```

and a second one lists the entries at a path for the access editor:

```
GET /api/v1/access/entries?path=teams/example/bracket
[{principal, role | deny, explicit, from: {level, path}, replaces?}, ...], plus shares and grants
covering the path and the barrier, if any.
```

Both use the same resolver as every permission check, so what the page says is what the server
does. `members.effective` (team and project, per person) stays and is answered from the same
resolver. The phase-2 backlog already had origin display for the Members & Permissions view; this
is that, for any path.

The resolver replaces the body of `Directory::reach_with` and `abilities_at`. `Reach` stays as the
cached answer for the files API and MCP, but its levels have to mean "nearest wins" rather than
"highest wins", which `level_at` and `PathScope` don't do today (see the gap list).

## What people see

### Web portal: the access editor

A Permissions tab on teams, projects and (new) folders and files:

- One row per principal with an entry that applies here: person or group, role, and where it comes
  from.
- **Inherited rows are greyed**, with "from Team example" or "from project bracket" as a link to the
  level that sets them. They can't be edited here; editing one means adding an explicit entry here.
- **Explicit rows are normal weight.** When an explicit row replaces an inherited one for the same
  principal, it says so: "overrides worker from Team example".
- Shares and grants show in their own section, marked as only adding, with their state (pending,
  expiring).
- A deny row (set through the API; the editor doesn't add them yet) is marked as a deny and sorted
  first.
- A barrier shows as a line at the top: "Not inheriting from Team example", with the button to turn
  it off. Turning it on asks whether to copy the inherited entries or start empty.
- A "Check someone's access" box calls `GET /access` for a chosen person and shows the origins list
  in plain words.

### Hub panel

The Hub panel stays thin: it shows what the server says and doesn't edit entries at first.

- Per item, it keeps using `can` to enable and grey out actions, as now.
- The details card gets an **Access** row: "You can edit" (or view, read), and one line on why:
  "worker, from Team example" or "viewer on project bracket, overrides worker from Team example".
  The longer origins list opens on hover or a click. This is `GET /access` for the caller.
- "Manage access" opens the web portal's editor for that item when the caller may manage it there.
  An in-app editor can come later as a command, like the rest of the UI.

## Versions and reservations

These are the server's next phases in [hub-sources.md](hub-sources.md#versions-and-reservations-come-first).
They should take their rules from the item's effective access, never from team membership alone, so
they're right from the start once folder and file entries exist.

| Action | Needs, effective at the item | Notes |
|---|---|---|
| Save (makes a version) | `files.write` | Every acknowledged save already needs write; a version is a side effect of it. |
| See the version list | `files.view` | Who saved, when, the note. Same as seeing the item. |
| Open an old version | `files.read` | Read-only, like downloading. |
| Restore an old version | `files.write` | It's a new save of the old bytes. |
| Prune versions | admin (retention setting) | No per-item ability. |
| Reserve | `files.write` | You only reserve what you could save. Reserving again is fine for the holder. |
| Release your own reservation | the holder | Always, even after losing write. |
| Break someone else's reservation | new ability `reservations.break`, default for `manager` (and admin) | Writes its own audit line. A team can give it to `creator` in its role definitions. Because it's an ability in a role, a project or folder entry can give it locally. |
| Save over someone else's reservation | refused, for everyone including admins | An admin breaks it first, which leaves the audit line. |
| Say you have a file open (presence) | `files.view` | Same visibility as its details. Others see your name only when you both resolve to View at the team's folder; otherwise they see a count. |
| See which designs use a file (where used) | `files.view` on each design | Designs the viewer can't see are counted, never named. |

Two rules carried over from shares' "Deny wins":

- A reservation lapses when its holder can no longer write the item (lowered, removed, a barrier
  added). It's checked live, so nobody gets stuck behind a reservation its holder can't use.
- Versions don't have entries of their own. They follow the item's current path, so moving an item
  into a folder with a barrier hides its history from people outside, and a share of an item covers
  its versions at the share's level (a read share can open old versions, a view share sees the list).

## Migration

The goal is that the day the new resolver goes live, **nobody can reach anything they couldn't reach
the day before, and nobody loses anything**. Changing the meaning comes after, by people editing
entries.

| Today | Becomes | Why it's the same |
|---|---|---|
| Server roles, `group_roles` | unchanged, beside the chain | Same code path. |
| `Team.abilities`, `default_abilities` | the team's role definitions, unchanged | Entries give roles; roles still mean what the team says. |
| `Team.default_role` | unchanged (a default for adding members) | It was never an inherited permission. |
| `Team.members` | explicit role entries at the team level for `user:<id>` | Same role, same level. |
| `link_group` + `link_role` | an explicit role entry at the team level for `group:<name>` | Union with the person's own entry, as today. |
| `Team.others` | an entry for "everyone outside the team" at the team level | It already applies only to non-members. |
| `Project.members`, private project, or the project role's abilities include all of the person's direct team role's (or they have no team role) | explicit entry at the project with the project role | Today they get the union, which is just the project role. |
| `Project.members`, project not private, and the direct team role gives something the project role doesn't | explicit entry at the project with **both** roles, listed in the migration report | Today they get the union of both (`abilities_at`, and the higher files level in `reach_with`). Writing the project role alone would take access away. A manager can lower it on purpose afterwards. Roles are compared by their abilities in that team, not by rank, because roles aren't nested. |
| `Project.private` | a barrier at the project, "start empty" | Same rule: only project entries, server roles and shares get in. |
| Shares | shares, unchanged (still only add) | Same rule. |
| Live shares into a private project, to a team member who isn't on that project | set to `pending` with an audit line, listed in the report | Today `Reach.deny` makes them give nothing. In the new model a share inside a barrier would work, so they wait for an approver instead of silently starting to work. |
| Grants | admin grants, unchanged | Same rule. |
| Guests | role entries at the project for someone with no team entry | The one-project-per-team limit stays as a check on entries. |

Migration is a one-way step in the server's `directory.toml` (bumped `Directory.version`, a backup
in `directory.toml.bak.N`, an audit line listing every changed row). It's server state, not the
design file format, so it doesn't touch `crates/doc/src/format`.

### Check plan

The same approach as the reach probes we used before switching staging over: compute who can reach
what with the old code and the new code, on real data, and diff.

1. **Golden reach before.** With the current build, for every active user, record `Directory::reach`
   (write, read, view and deny prefixes), `abilities(team)` for every team, `abilities_at` for every
   project, `sees_team` for every team, and `level_at` for a probe set of paths: every team root,
   every project root, every folder one level inside each project, every shared path, every grant
   path, and one file in each. Save it as JSON. Group-linked roles use each person's stored
   `last_groups`, the same as tokens do.
2. **Migrate a copy.** Run the migration on a copy of `directory.toml`, never the live one.
3. **Reach after.** Same probes, same users, through the new resolver.
4. **Diff.** Every difference must be in the migration report as intended (only the pending shares
   above, which lose nothing because they gave nothing). Any other difference fails the migration.
5. **Black-box probes on staging.** Before switching staging, sign in as a fixed set of test
   accounts (an admin, an auditor, a user-manager, one of each team role, a guest, a group-linked
   member, someone with only a share) and hit the REST API: list each team and project, open and
   try to save one file in each, list shares. Record status codes. Repeat after the switch and
   compare. The fixture team uses `example.org` accounts.
6. **Regression test.** The fixture directory from `directory.rs` tests, migrated, gives the same
   reach as before (`reach_follows_roles_teams_and_shares` extended), plus one test per row of the
   table above.

## What building it turned up

Things the first part showed that the sections above had wrong or left out. The no-change test
(`resolver_reproduces_todays_reach_and_abilities` in `teams/resolve_tests.rs`) builds every shape
the directory has today and checks the resolver gives the old `Reach`, `abilities` and
`abilities_at` for every person and probe path; the only difference it allows is the leak above.

- **The leak** (see "Where today's rules differ"). Allows at or inside a private project, to a team
  member who isn't on it (a share, or an admin grant), now give their own level. Before, `level_at`
  said none and the files API gave the team's level. This is the one intended reach change.
- **A private project doesn't keep the team's files level out from its own members.** `reach_with`
  gives the team folder to every member and only denies the private project to people who aren't
  on it, so a team worker who is a viewer on a private project still writes there. Only the
  abilities follow "team roles aren't inherited". The migration row "`Project.private` → barrier,
  start empty" would take that write away, so the migration has to write such people an explicit
  entry with both roles, as it does for normal projects.
- **`others` isn't only for people outside the team.** It applies to anyone whose team roles give no
  files level (a team can define a role without `files.*`).
- **A project role without any `files.*` on a private project** leaves the person behind the
  barrier for files while their project abilities (comments, say) still count there.
- **Abilities ignore the user's state.** `abilities` and `abilities_at` answer for disabled users as
  for active ones; reach is empty for them. Harmless, since they can't sign in, and kept as it was.
- **Deny entries reach the files API without gap 2.** With the cut-off fix, a deny entry is a denied
  folder plus that folder given back at the level left there, so a write deny is read-only through
  the files API too. `Reach` still takes the highest level inside a deny boundary, so gap 2 is only
  needed for role and folder entries that lower someone.
- **Who may run an item operation now depends on the item.** `owners.set`, `trash.purge` and the
  comment operations check the ability effective at the item, so a team manager who isn't on a
  private project can no longer transfer ownership of, or purge, something inside it, and a
  project role's `owner.transfer` now counts on its project. Sharing, links and team settings stay
  team-level, as decided.
- **Versions and reservations** go through these rules (`Directory::may`, `reservation_holds`,
  `may_release`); the server's version and reservation calls ask them for every item, see
  [hub-sources.md](hub-sources.md#whats-built-versions-reservations-compare). Breaking needs
  `reservations.break` effective at the item; prune needs an admin. A reservation outside a team
  (a home, a grant) can only be broken by an admin, since only team paths have abilities.

## Gap list

Sizes are rough: **S** a day or two, **M** about a week, **L** more than that. "Phase" refers to the
order in [hub-sources.md](hub-sources.md#phasing-and-upstream) (0 interface, 1 server versions,
2 server reservations).

### Already matches

| What | Where |
|---|---|
| Roles are ability lists, defined per team, anything unlisted denied | `default_abilities`, `Team::abilities_of`, `OPS` |
| A person's own and group-linked roles add up | `team_roles`, `abilities` |
| An explicit entry below the team (project members) | `Project.members` |
| A "stop inheriting" switch at the project level, with admins and auditors still in | `Project.private`, `Reach.deny`, `reach_with` |
| Shares and grants only add; shares need approval when the team says so, and stop when their maker loses access | `reach_with`, `share_create`, `share_decide`, `may_share` |
| Effective role with its sources, per team and project, shown in the web portal | `Directory::sources`, `members_effective`, `effective_members` |
| Every permission is enforced on the server, the same for REST and MCP | `Teams::call`, `Reach::scopes` |
| The Hub panel only greys out what the server's `can` says | `hub/items.rs`, `teams/hub.rs` |

### Has to change

| # | Change | Size | Phase |
|---|---|---|---|
| 1 | **One resolver.** Replace the bodies of `reach_with`, `abilities` and `abilities_at` with a walk up the chain that returns the decision and its origins. First version reads only today's data (team members, group link, `others`, project members, private, shares, grants) and reproduces today's answers exactly. | M | **before 1** |
| 2 | **Nearest wins in `Reach`.** `level_at` and `PathScope` (`crates/io/src/vfs.rs`, used by the files API and MCP) pick the highest level when prefixes nest; writable roots are checked before read-only ones. They need to pick the longest matching prefix, so a folder entry can lower access inside a writable team folder. | M | before folder entries (with 4) |
| 3 | **Operation gates at a path.** `Gate::Team(ability)` checks `abilities(team)`. Operations on an item (save, move, delete, comments, shares, links, owners, and the new version and reservation calls) should check `abilities_at(path)`. | S–M | **with 1** |
| 4 | **Entries at folders and files**, for users and groups, stored in `directory.toml` (a new `entries` list keyed by path), with `access.entries.set` / `remove` operations, audit lines, and the size caps the directory already has. Moves and renames carry entries along (and should carry shares too, which they don't today). | M | after 2 |
| 5 | **Groups on project and folder entries.** `Project.members` is user-only today; `link_group` is one per team. | S (with 4) | after 2 |
| 6 | **Explicit replaces inherited** for the same principal (today: the higher wins), plus the migration in the table above. | S | with 4 |
| 7 | **Effective access API with origins** (`GET /access`, `GET /access/entries`, MCP tools), answering `members.effective` from the same resolver. | S–M | with 1 (the API), with 4 (folder and file origins) |
| 8 | **`reservations.break` ability** and the reservation rules above. | S | **with 2** |
| 9 | **Version permissions** from the item's effective access. | S | **with 1** |
| 10 | **Web portal access editor**: greyed inherited rows, override marks, shares section, "check someone's access". | M | after 4 |
| 11 | **Hub panel Access row** in the details card, read-only, from `GET /access`. | S | after 7 |
| 12 | **Migration and reach probes** (the check plan). | M | with 4 and 6 (the first time meaning can change) |
| 13 | **Barrier on folders and files**, with "copy inherited entries" or "start empty", in storage, the resolver, the API and the editor. | S–M | after 4 |
| 14 | **Deny entries** in storage, the resolver and the API (`GET /access` shows them). The editor only displays them; adding one in the UI waits until someone needs it. | S | with 4 (UI later, S) |
| 15 | **Visibility from entries**: `sees_team` and `is_guest` worked out from any entry in a team (not just team and project members), so someone with only a folder entry sees that branch and nothing else. | S | with 4 |

### Order, in short

- **Before server versions:** 1 (the resolver, reproducing today), 3 (path gates), 9 (versions ask
  the resolver). This is the part worth doing first: versions and reservations then ask "may this
  person do this to this item" from day one, and don't need rework when folder entries land.
- **With reservations:** 8.
- **After versions and reservations:** 2, 4, 5, 6, 12 and 14 together (the point where meaning can
  change, so migration and probes go with it, and deny entries share the same storage and
  resolver), then 7's folder origins, 13, 15, 10 and 11.

## Decisions

The project owner's answers, decided 2026-12-12:

1. **Explicit deny:** yes. The server supports it (storage, resolver, API). The UI doesn't offer it
   until someone needs it.
2. **Stop inheriting here:** yes, on folders and files as well as projects. Turning it on offers both
   "copy inherited entries" and "start empty".
3. **Groups still add.** A person's lower entry on a folder doesn't remove what their groups give
   them there (the AD rule). Lowering someone who gets more through a group takes a deny or taking
   them out of the group.
4. **Managing access inside a project or folder** takes `members.manage` or `projects.manage`
   effective at that level.
5. **Breaking someone else's reservation** takes the new `reservations.break` ability, given to
   managers by default (admins can always).

Kept as today:

- Shares and admin grants only add; they never lower anyone.
- Only team-level entries give `share.*` and `links.create`, so guests can't share.
- A guest is limited to one project per team.
