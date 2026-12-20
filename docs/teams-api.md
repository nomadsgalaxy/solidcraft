# SolidCraft Teams: the API (phases 1 and 2)

This is the contract between `solidcraft-cli serve --teams` and its clients: the Teams pages in the
web app, agents over MCP, and the tests. Phase 1 covers users, teams, browse, trash, rename and
move, and the audit log. Phase 2 ([below](#phase-2-collaboration)) adds comments, share links
(`/s/<token>`), the meshes-only viewer, activity and notifications, guests and where a member's
role comes from. Version history, milestones and reservations come in phase 3 and aren't here yet.

Teams is a cargo feature of `solidcraft-cli` (`teams`, on by default) and a runtime switch. It's on
with `--auth proxy` unless `--no-teams` is given. With `--auth token` there's one person, so `/teams`
and every call below answer 404.

## Who sees what

- **Admins** (the global `admin` role) see every team.
- **Managers** see the teams they manage. A manager is assigned per team, and needn't be a working
  member.
- **Everyone else** sees the teams they belong to, plus anything shared with them explicitly (a share
  to them or to one of their teams).

There's no cross-team read by default. A team's `others` setting exists for later, defaults to
`none`, and is the server default for new teams (`[settings] default_others`). Listings, search,
`/me`, the audit log and MCP never name a team the caller can't see: a hidden team answers 404, not
403.

### Roles

Global roles (a user can hold several):

| Role | Can |
|---|---|
| (none) | their home, their teams, what's shared with them, their own tokens |
| `user-manager` | approve and reject sign-ins; create, edit, disable and delete users; add and remove team members; revoke anyone's tokens and sessions. Can't give or take `admin` or `auditor`, can't change grants or settings, gets no file access from the role. |
| `auditor` | read the audit log, read every file (read-only reach on all of `--dir`), see every team. No writes. |
| `admin` | everything |

Team roles (a person can hold a different one in each team). The full rule-by-rule comparison with
Fusion's roles is in [teams-permissions.md](teams-permissions.md).

| Role | Default abilities in a new team |
|---|---|
| `manager` | `files.read`, `trash.purge`, `members.manage`, `projects.manage`, `settings.manage`, `owner.transfer`, `share.view`, `share.read`, `share.write`, `shares.approve`, `reservations.break`. Sees the team without being a working member. |
| `creator` | `files.write`, `trash.purge`, `projects.manage`, `share.view` |
| `worker` | `files.write`, `share.view` |
| `viewer` | `files.view`: the team's listings, `thumbnail/` and `preview/`, never `files/`. Can't share. |

The abilities, all of them (an unknown one is 400):

| Ability | Lets the role |
|---|---|
| `files.view` | list the team's folders and see thumbnails and previews |
| `files.read` | also open and download files |
| `files.write` | also save, upload, rename, move and delete into the trash |
| `trash.purge` | restore anyone's deletes from the team, and purge them |
| `members.manage` | add, remove and change members (and give roles that manage) |
| `projects.manage` | make projects and change their members and privacy |
| `settings.manage` | change the team's settings, abilities and share policy |
| `owner.transfer` | give an item to another owner |
| `share.view`, `share.read`, `share.write` | share an item with people outside the team at most at that level |
| `shares.approve` | see every share of the team, and approve, deny or revoke them |
| `reservations.break` | break someone else's reservation of an item (reservations come with version history) |

Each team keeps its own defaults (`GET/PATCH /teams/{team}`):
- `default_role`: the role a new member gets when none is named (`worker`);
- `abilities`: `{role: [ability, ...]}`, overriding the table above for that team.

Only an item's owner (who first saved it, `owners`) or someone who can edit it may share it, and
only up to their role's `share.*` level.

A team can link a sign-in group (`link_group`, `link_role`): members of that group get that role,
checked live on every request. When a stored role and a linked one both apply, each ability either
gives counts (the union).

Reach for a request is built in this order, and write beats read beats view on one path:
1. the person's home (`users/<id>`);
2. grants matching them or their groups;
3. each team they're in, by their role's `files.*` ability in that team, minus the team's private
   projects for anyone not in that project;
4. active explicit shares to them or to a team they're in (`view`, `read` or `write`); a pending, denied,
   revoked or expired share gives nothing;
5. global roles: `admin` writes everything, `auditor` reads everything.

## Folders

```
--dir/
  teams/<team>/              a team's shared folder (made with the team)
  teams/<team>/<project>/    a project space
  users/<id>/                each person's own folder
  archive/users/<id>/        deleted users' homes (admins and auditors)
```

`--state` holds `directory.toml` (users, teams, settings, grants), `directory.toml.bak.N` (the last
10), `tokens.json`, `audit.jsonl` (hash-chained) and `trash/`. It's never served.

## Static routing

With `--web DIR` and Teams on:
- `GET /teams` and `GET /teams/<anything>` answer the web app's `index.html` (the SPA fallback), with
  `<base href="/">` added right after `<head>` when the file has no `<base>`. The bundle's relative
  asset names (`./solidcraft-web-<hash>.js`) then load from `/` on nested routes. `Cache-Control:
  no-cache`. The app reads `location.pathname` and starts the Teams UI.
- A real file under `--web` still wins for any other path (`/`, `/sw.js`, the hashed assets).
- `/teams` pages need no sign-in check of their own: every API call they make does.
- With Teams off or no `--web`, `/teams` answers 404.

The web UI's code lives in `apps/solidcraft-web/src/teams*`; serve owns the routing (`serve/web.rs`).

## Errors

Every error is JSON:

```json
{"error": "words for a person", "code": "pending"}
```

`code` is there when a client should act on it:

| Status | `code` | When |
|---|---|---|
| 400 | `bad_request` | bad JSON, a bad id, email, path or value |
| 401 | | no or wrong token, not signed in |
| 403 | `pending` | signed in, waiting for an admin to approve |
| 403 | `disabled` | the user is disabled |
| 403 | `closed` | sign-up is closed and this email isn't known |
| 403 | `origin` | a state-changing browser call without a matching `Origin` |
| 403 | `forbidden` | signed in, but the role doesn't allow it |
| 404 | | no such thing, or one the caller can't see |
| 409 | `conflict` | a taken id, email or path; the last admin; a non-empty team |
| 412 | `stale` | `If-Match` names an older directory version |
| 409 | `account_changed` | `X-SolidCraft-Subject` names someone other than who is signed in (phase 3a) |

## The Origin rule

A browser sends the proxy's cookie by itself, so every request that isn't `GET` or `HEAD` and is
identified by the proxy (not a bearer token) must carry an `Origin` matching the request's `Host`
(or one in `--allow-origin`), or `Sec-Fetch-Site: same-origin`. A missing or foreign one is 403
`origin`. Calls with `Authorization: Bearer` aren't sent by a browser on its own, so they don't need
it. This applies to `/api/v1/*` and `/mcp`.

## Directory versions

Every answer about a user, team or settings carries `"version"`: the directory's counter. A change
may send `If-Match: "<version>"`; if the directory moved on, it's 412 `stale`. Without `If-Match`
the change applies. Every change writes one audit line before it answers.

## REST: `/api/v1/`

JSON in and out. The same auth as the rest of serve. `{path}` is a path inside `--dir`.

### You

| Call | Does |
|---|---|
| `GET /me` | `{id, name, emails, roles, state, home, teams: [{id, name, role, can}], shared: [{team, path, can, by}], reach: {write, read, view}, version}` |
| `GET /abilities` | every ability a team setting accepts: `[{name, meaning, defaults: {manager, creator, worker, viewer}}]` (the `defaults` are booleans), so a settings page never hard-codes the list |

### Files (existing calls, changed)

| Call | Does |
|---|---|
| `GET /folder/{path}` | lists; a view-only folder lists too (names, sizes, times) |
| `GET /files/{path}` | 403 on a view-only path |
| `DELETE /files/{path}` | moves the file to the trash (was: unlink). 204. |
| `DELETE /folder/{path}` | moves a folder to the trash. 204. |
| `POST /files/{path}:move` `{"to": "new/path"}` | rename or move a file or folder. Both ends need write. 409 if `to` exists. Answers `{"path": to}`. |
| `GET /preview/{path}` | the design's stored preview meshes (`{"meshes": [...]}`) for view, read or write reach; 404 when the design has none, or the caller can't see it |
| `GET /thumbnail/{path}` | the PNG picture stored in the design (`image/png`), for view, read or write reach; 404 the same way. Read from the file each time (it's a small entry in the container), so there's no cache to go stale. |
| `GET /item/{path}` | `{path, kind, team, owner, can: {view, download, edit, move, delete, share_view, share_read, share_write, share_needs_approval, transfer_owner}}`: what the caller may do with this file or folder, from the same checks that enforce it. 404 for anything hidden. |
| `GET /owners/{folder}` | `{path: owner}` for the items under a folder that the caller can see |
| `PUT /owners/{path}` `{"user": "<id>"}` | transfer an item in a team to another active user. Answers `{path, owner}`. Who: `owner.transfer` effective at the item (the team's role, or a project role on its project; not inside a private project they aren't on), or an admin. Errors: 400 for a path outside `teams/`, 403 without the ability (or a token without admin tools), 404 for a hidden team or an unknown or inactive user. Audited as `owner.transfer`. |

### Trash

| Call | Does |
|---|---|
| `GET /trash` | `[{id, path, kind: file\|folder, by, time, size}]`: what you deleted, plus what was deleted from a team where you're creator (admins: all) |
| `POST /trash/{id}:restore` | back to its path; if that's taken, next to it as `name (restored).ext`. Answers `{"path"}`. |
| `DELETE /trash/{id}` | purge (creator of the team, or admin). Audited. |

Retention is `[settings] trash_days` (30).

### Teams

| Call | Does | Who |
|---|---|---|
| `GET /teams` | `[{id, name, role, others, members: n}]`, only teams you can see | everyone |
| `POST /teams` `{id, name, others?}` | makes the team and `teams/<id>/` | admin |
| `GET /teams/{team}` | `{id, name, others, share_policy, default_role, abilities, link_group, link_role, members: {user: role}, projects: {id: {name, private, members}}, role, effective_abilities, version}`. `role` is your highest stored or group-linked role; `effective_abilities` is everything you may do in the team (the union of your roles; admins get all). | who can see it |
| `PATCH /teams/{team}` `{name?, others?, share_policy?, default_role?, abilities?, link_group?, link_role?}` | edit the team's settings | admin, `settings.manage` |
| `DELETE /teams/{team}` | only when `teams/<id>/` is empty; 409 otherwise | admin |
| `PUT /teams/{team}/members/{user}` `{"role"?: "manager\|creator\|worker\|viewer"}` | add (the team's `default_role` when none is named) or change | admin, user-manager, `members.manage` |
| `DELETE /teams/{team}/members/{user}` | remove | same |
| `POST /teams/{team}/projects` `{id, name?, private?}` | makes `teams/<team>/<id>/` | `projects.manage`, admin |
| `PATCH /teams/{team}/projects/{project}` `{name?, private?, members?}` | edit; `members` is `{user: role}` for people on this project only | same |
| `GET /teams/{team}/shares?state=` | the Shares view: `[{id, path, to, can, by, time, expires, state, decided_by, decided_at}]`. Managers, creators and admins see all; anyone else only their own. | who can see the team |
| `POST /teams/{team}/shares` `{"path", "to": "user:<id>\|team:<id>", "can": "view\|read\|write", "expires"?}` | share a folder or file in the team. Answers `{id, state}`: `active`, or `pending` under the `approval` policy. A path outside `teams/<team>/` (as text or through a link) is 400; a hidden team in `to` is 404 like a missing one. The server's own token isn't a person, so a share from it is 403 `sharer_not_a_person` (share as a signed-in user); an old share recorded that way lists as `inactive` with an `inactive_reason` and gives nothing. | `share.<can>`, and the item's owner or an editor of it |
| `POST /teams/{team}/shares/{id}:approve` / `:deny` | decide a pending share | `shares.approve`, admin |
| `DELETE /teams/{team}/shares/{id}` | revoke; takes effect on the next request | `shares.approve`, admin, the share's maker |
| `GET /shares/pending` | the approval queue: pending shares in every team where you have `shares.approve` (admins: all) | everyone (empty for most) |
| `GET /teams/{team}/activity?since=` | the team's audit lines (shares, members, projects, trash) | who can see the team |

Share policy is a team setting, `share_policy`:
- `open` (the default for a new team): a share by anyone allowed to make it is active at once;
- `approval`: it's `pending` until someone with `shares.approve` approves it; their own
  shares are active at once;
- `off`: no new shares (admins still can).

`expires` is seconds since 1970; an expired share gives nothing. A pending or denied share is never
listed to anyone but its maker, the team's approvers and admins. Requests, approvals, denials and
revocations are audit lines (`share.request`, `share.approve`, `share.deny`, `share.revoke`) with the
team, so they show in the team's activity too.

Send `null` for `link_group` or `link_role` to clear that part of a sign-in group link.

Team and project ids follow the user-id rules: lower case, one folder name, no `@`, at most 64.

### Admin: users

| Call | Does | Who |
|---|---|---|
| `GET /admin/users?state=&role=&q=` | `{users: [{id, name, emails, roles, state, home, last_seen, created, created_by}], version}` | admin, user-manager |
| `POST /admin/users` `{id, name?, emails, roles?, teams?: {team: role}}` | pre-provision; their first sign-in with any email lands them active | same |
| `GET /admin/users/{id}` | one user, plus `tokens` (count) and `sessions` (count) | same |
| `PATCH /admin/users/{id}` `{name?, emails?, roles?}` | edit. An email another user has is 409. Only an admin changes `admin`. | same |
| `POST /admin/users/{id}:approve` `{new_id?, roles?, teams?}` | pending → active (optionally under a new id) | same |
| `POST /admin/users/{id}:reject` | pending → deleted | same |
| `POST /admin/users/{id}:disable` | offboard: state `disabled`, every token deleted, every MCP session ended, every share they made revoked. Answers `{"pats_revoked", "sessions_ended", "shares_revoked"}`. | same |
| `POST /admin/users/{id}:enable` | the login only; tokens and shares stay gone | same |
| `DELETE /admin/users/{id}?home=transfer:<other>\|archive\|trash` | only a disabled user; `home` is required, and a missing or unknown one is 400 with nothing moved. The home goes to `users/<other>/from-<id>/`, `archive/users/<id>/` or the trash. The record stays as a tombstone (emails cleared) and the id is never reused. | same |
| `GET /admin/users/{id}/tokens` / `DELETE /admin/tokens/{id}` | list, revoke anyone's token | same |
| `GET /admin/sessions` / `DELETE /admin/sessions/{id}` | live MCP sessions `[{id, user, idle}]`, end one | same |

A user's `name` may be `null`; clients show the stable `id` when no display name is set.

Safety rails: the last active admin can't be disabled, deleted or lose `admin` (409); an admin can't
take their own `admin` role (409); a user-manager can't give or take `admin` or `auditor` (403).

### Admin: settings, grants, audit, storage

| Call | Does | Who |
|---|---|---|
| `GET /admin/settings` / `PATCH /admin/settings` | `{signup: {auto_accept_domains, mode: approve\|closed}, group_roles: {group: role}, default_others, trash_days, versions: {keep, days, compare_seconds}, version}`. A partial `versions` changes only what it names; see docs/server-edition.md, "Versions, retention and compare" | admin (GET: user-manager too) |
| `GET /admin/grants` / `PUT /admin/grants` | GET: `{grants: [{path, who: [subject, ...], can}], version}`. PUT: `{grants: [...]}`. Subjects are user ids, `group:<name>` or `*`, as in `access.toml` | admin |
| `GET /admin/audit?actor=&target=&action=&since=` | audit lines, newest last | admin, auditor |
| `GET /admin/audit/verify` | `{"ok": true, "lines": n}` or `{"ok": false, "broken_at": seq}` | admin, auditor |
| `GET /admin/storage` | `{teams: {id: bytes}, users: {id: bytes}, trash: bytes}` | admin |

Each `group_roles` value is one global role name. Supplying that map replaces the full map, so
clients preserve unchanged groups and send `If-Match` when saving an edit.

### Sign-in

The first request from an unknown email:
- in `auto_accept_domains` (none by default; an admin sets them in the settings): an active user,
  id from the email's local part (a number added if taken);
- otherwise with `mode = "approve"`: a pending user, and 403 `pending` until approved;
- with `mode = "closed"`: 403 `closed`, and no record.

A disabled user's next request is 403 `disabled`, even with a valid proxy cookie; their tokens are
already gone (401), and their MCP sessions answer 404.

Rules that keep a user-manager from reaching files or admins:
- nobody but an admin changes their own team role or global roles;
- a role whose abilities include `members.manage`, `shares.approve` or `settings.manage` is given
  only by someone with `members.manage` in that team (or an admin), also when creating or
  approving a user with `teams`;
- only an admin gives or takes `admin` or `auditor` (`auditor` reads every file);
- only an admin edits, approves, disables or deletes a user who holds `admin`.

### Personal access tokens

`POST /api/v1/tokens` takes `{"name", "admin_tools": false}`. A token resolves its user's roles live
on every request. For team links to sign-in groups it uses the groups from the user's last browser
sign-in. A token made without `admin_tools` is refused (403) on every call that changes or reads
access, over REST and MCP alike: `/admin/*`, team create, update and delete, members, project
members, share approval and denial, and owner transfer.

## MCP tools

Listed on `/mcp` only when Teams is on. Each does exactly what the same person could do over REST:
both call the same function, and audit lines say `via: "mcp"`.

| Tool | REST |
|---|---|
| `teams_whoami` | `GET /me` |
| `teams_list`, `teams_get`, `teams_create`, `teams_update` | `GET /teams`, `GET /teams/{team}`, `POST /teams`, `PATCH /teams/{team}` |
| `teams_set_member` `{team, user, role?}`, `teams_remove_member` `{team, user}` | members |
| `files_move` `{from, to}` | `POST /files/{from}:move` |
| `shares_list` `{team, state?}`, `shares_create` `{team, path, to, can, expires?}`, `shares_approve`, `shares_deny`, `shares_revoke` `{team, id}`, `shares_pending` | shares |
| `trash_list`, `trash_restore` `{id}` | trash |
| `users_list`, `users_get`, `users_create`, `users_update`, `users_approve`, `users_disable`, `users_enable`, `users_delete` | admin users (admin tools) |
| `audit_query` `{actor?, target?, action?, since?}` | `GET /admin/audit` |

Tool errors come back as MCP tool errors whose text is the REST `error`, prefixed with the `code`
when there is one (`pending: ...`).

## Audit log

`--state/audit.jsonl`, one line per change:

```json
{"seq":1042,"time":1796731512,"actor":"alice","via":"web","action":"user.disable",
 "target":"jdoe","before":{"state":"active"},"after":{"state":"disabled"},
 "effects":{"pats_revoked":2,"sessions_ended":1,"shares_revoked":0},"prev":"<sha256 of line 1041>"}
```

`time` is seconds since 1970. `via` is `web`, `api`, `mcp`, `import` or `token`. Team changes carry
`team`, which is how a team's activity is read. `prev` is the SHA-256 of the previous line's
bytes (64 zeros for the first). `solidcraft-cli serve admin verify-audit --state DIR` and
`GET /admin/audit/verify` walk the chain.

## Import from `access.toml`

On the first start with Teams, if `--state/directory.toml` doesn't exist, serve imports `--access`:
each `[users.<id>]` becomes an active user with those emails; every other email named becomes a user
whose home stays `users/<email>`; `admins` get `admin`; `[groups]` and `[[grant]]` are kept. One
audit line, `via: "import"`. After that, `directory.toml` is the source, and a changed `access.toml`
is only logged as a warning at start.

Defaults written on import: no auto-accept domains; mode
`approve`; `default_others = "none"`; `trash_days = 30`; `[settings.versions]` keeps every version
(`keep = 0`, `days = 0`) and gives a compare 60 seconds.

## Decided for phase 1

- Fusion files (`.f3d`, `.f3z`) stay hidden: serve lists and serves only design and model files.
- No email at all: no email notifications and no "we'll email you a link" exports. People download
  from the page.
- Sign-up: no domain is accepted by default; a site's admin lists its own in `[settings.signup]`.
  Everyone else waits for approval.
- The real admins, domains and users come from the deployment's own `access.toml` seed and
  settings, which aren't in this repo.
- Visibility between teams is `none` by default; explicit shares are the only cross-team path.

# Phase 2: collaboration

Everything above still holds. Phase 2 adds the calls below; they follow the same errors, `Origin`
rule, `admin_tools` rule and audit log. New state lives in new files in `--state`
(`links.json`, `comments.json`, `activity.jsonl`, `notifications.json`), so `directory.toml`
keeps the phase-1 shape and a phase-1 build still reads it.

## Rules, the same way for every new ability

Phase 2 follows the live co-editing role model (upstream draft #7684): a role is a list of rules,
anything not listed is denied, and a deny wins over any allow.
- **New abilities** join the team ability list (`GET /abilities` lists them with their defaults):

  | Ability | Lets the role | manager | creator | worker | viewer |
  |---|---|---|---|---|---|
  | `comments.write` | add comments and replies, resolve and reopen threads, edit and delete their own | yes | yes | yes | yes |
  | `comments.manage` | also edit and delete anyone's comments in the team | yes | yes | | |
  | `links.create` | make share links, at most at the role's `share.*` level (`view` needs `share.view`, `download` needs `share.read`) | yes | yes | yes | |

  A team whose `abilities` override lists a role doesn't get the new abilities for that role until
  someone adds them: deny unless listed.
- **Every operation is classified.** The server keeps one table from each REST and MCP operation
  to what gates it. An operation missing from it answers 403; a test fails the build when a route
  or MCP tool has no row, and another checks what a Viewer gets from each row.
- **Deny wins.** A share or link works only while its maker could still make it: when the maker
  is disabled, removed from the team, loses `share.*` or `links.create` (a lowered role, a changed
  override, a removed sign-in group), or can't reach the item any more themselves (removed from a
  private project, or the item moved into one they're not on), everything they shared stops
  working on the next request. The maker must reach the item at the share's level (`view` for
  view, `read` for read and download, and `read` for a write share, the most an approver has). Restoring their role restores what hasn't expired or been revoked. (This answers the
  phase-1 review's "shares outlive a removed member".) A maker whose role comes from a sign-in
  group is judged with the groups of their last browser sign-in, for 7 days after it, the same as
  their tokens.

## Comments

Comments belong to a file path, follow it through rename and move, and stay with it in the trash.
Anyone who can see a file (view, read or write reach) reads its comments. Writing needs
`comments.write` in the file's team; outside teams (a home, a grant) it needs view reach.

A comment:

```json
{"id": "c-1b2c3d4e5f60", "path": "teams/fixtures/jig.sc", "author": "alice", "author_name": "Alice",
 "time": 1796731512, "edited": null, "text": "This hole is 0.2 too small @bob",
 "pin": {"point": [12.5, 0.0, 4.0], "normal": [0, 0, 1], "view": {"eye": [80, -60, 50], "target": [0, 0, 0], "up": [0, 0, 1]}},
 "parent": null, "resolved": false, "resolved_by": null, "resolved_at": null, "mentions": ["bob"]}
```

- `text` is plain text, 1 to 4000 characters (longer is 400); control characters other than
  newline and tab are 400. The server never renders it: it's only ever sent inside JSON
  (`application/json`, `X-Content-Type-Options: nosniff`), and clients show it as text, never as
  HTML or Markdown.
- `pin` is optional: a world point in millimetres (the same kind of point an MCP pick uses), with
  an optional surface `normal` and camera `view`. Every number is finite and at most 1e7 in size.
- A reply names its thread's first comment as `parent` (one level; a reply to a reply is 400).
  Replies have no pin. `resolved` belongs to the thread's first comment.
- `@id` in the text names a user. `mentions` keeps the ones that are active users who can see the
  file; each gets a notification. Nobody else is told an id exists.
- At most 1000 comments per file. Deleting a thread's first comment deletes its replies.

| Call | Does | Who |
|---|---|---|
| `GET /comments/{path}` | the file's comments, oldest first | view reach on the file |
| `POST /comments/{path}` `{text, pin?, parent?}` | add one. 201 with the comment. | `comments.write` |
| `PATCH /comments/{path}/{id}` `{text}` | edit the text (sets `edited`) | its author, `comments.manage` |
| `POST /comments/{path}/{id}:resolve` / `:reopen` | resolve or reopen a thread | `comments.write` |
| `DELETE /comments/{path}/{id}` | delete it (and its replies) | its author, `comments.manage`, admin |

A file the caller can't see is 404 on every call. Adding, resolving and deleting are activity
lines (`comment`, `comment.resolve`, `comment.delete`); deleting someone else's comment is also an
audit line.

## Share links

A share link gives anyone who has its URL `view` (the meshes-only viewer, never the file) or
`download` of one file or one folder in a team, until it expires or is revoked. **Nothing makes a
link but `POST /teams/{team}/links`.** Opening a share dialog, `GET /item/{path}` and every other
read only list links; a link exists after an explicit "Create link" and not before.

- The URL is `/s/<token>`: 64 hex characters (32 random bytes). serve keeps only the token's
  SHA-256, so the URL is shown once, in the answer that makes it. Lost it? Revoke and make another.
- `mode`: `view` or `download`. `view` needs `share.view` and `links.create`; `download` needs
  `share.read` and `links.create`. Only the item's owner, an editor of it, or an approver may make
  one (as for shares).
- `expires`: seconds since 1970. Default 14 days from now. A link always expires: one in the past
  (or now) is 400, and one more than 90 days ahead is 400 (not clamped). A link is expired once
  `now >= expires`.
- `password`: optional, 8 to 256 characters. Kept as a salted, stretched SHA-256.
- The team's `share_policy` applies: `open` makes it active; `approval` makes it `pending` until
  someone with `shares.approve` approves it (their own links are active at once); `off` refuses
  (admins still can).
- A link reaches its target only: for a folder, what's inside it (never above it, never through
  a symbolic link out of it). A team's private project inside a linked folder is left out.
- A link stops working on the next request when it's revoked, expires, or its maker can't make
  it any more (see "Deny wins").

A link as listed (never with its token):

```json
{"id": "l-9f8e7d6c5b4a", "team": "fixtures", "path": "teams/fixtures/jig.sc", "kind": "file", "mode": "view",
 "by": "alice", "time": 1796731512, "expires": 1797941112, "password": true,
 "state": "active", "decided_by": null, "decided_at": null, "opened": 3, "last_opened": 1796800000}
```

`state` is `active`, `pending`, `denied`, `revoked` or `expired` (worked out from `expires`).

| Call | Does | Who |
|---|---|---|
| `GET /teams/{team}/links?path=&state=` | the team's links (`path` narrows to one item). Approvers and admins see all; anyone else only their own. | who can see the team (not guests) |
| `POST /teams/{team}/links` `{path, mode, expires?, password?}` | make one. 201 `{link: {...}, url: "/s/<token>", token}`: the only time the token is shown. | see above; a token needs `admin_tools` |
| `POST /teams/{team}/links/{id}:approve` / `:deny` | decide a pending link | `shares.approve`, admin |
| `DELETE /teams/{team}/links/{id}` | revoke. 204. | its maker, `shares.approve`, admin |
| `GET /shares/pending` | now also lists pending links, each with `"kind": "link"` (shares have `"kind": "share"`) | as before |
| `GET /item/{path}` | gains `links: [...]` (the caller's own, or all for approvers and auditors, as in `GET /teams/{team}/links`) and `can.link_view`, `can.link_download`, `can.comment` (may add comments, reply and resolve), `can.manage_comments` (may edit and delete anyone's) | as before |
| `GET /folder/{path}?with=can` | each folder and file row also carries `owner` and `can`, the same object `GET /item` gives (so a panel needs one call per folder, not one per row) | as before |

Making, approving, denying and revoking a link are audit lines (`link.create`, `link.approve`,
`link.deny`, `link.revoke`) with `team`, and activity lines.

### `/s/`: what a link's holder reaches

Everything a link's holder uses is under `/s/`, so a proxy skips sign-in for `^/s/` and nothing
else:
- **oauth2-proxy:** `--skip-auth-route='^/s/'` (`skip_auth_routes = ["^/s/"]`).
- **Any other sign-in in front of serve** (a built-in `--auth oidc` included, when it comes): skip
  exactly `/s/` and keep everything else behind sign-in.

serve treats every `/s/` request as anonymous: it ignores the proxy's user header, cookies and
`Authorization`, and the request reaches only the link's target, even when a signed-in person
opens it. `/s/` never answers a `/api/v1/` or `/mcp` call.

| Call | Does |
|---|---|
| `GET /s/<token>` | the web app's page (`index.html` with `<base href="/s/_app/">`), which reads the token from the address. serve doesn't look the token up for the page: a valid and an unknown token get the same page, status and timing. |
| `GET /s/_app/<file>` | the web app's own static files (the same files as `--web`), so the page loads without sign-in |
| `GET /s/<token>/info` | `{name, kind: file\|folder, mode, expires, team_name}`. `name` is the target's last path segment; the team's folder layout above it is never sent. |
| `GET /s/<token>/folder?path=` | a folder link's listing: `path` is relative to the link's target (`""` for the target itself); same shape as `GET /api/v1/folder` |
| `GET /s/<token>/preview?path=` | the display meshes, `{"meshes": [...]}`: the same JSON as `/api/v1/preview` (for a file link, leave out `path`) |
| `GET /s/<token>/thumbnail?path=` | the stored PNG |
| `GET /s/<token>/download?path=` | the file's bytes, `Content-Disposition: attachment; filename="<ASCII name>"; filename*=UTF-8''<percent-encoded name>` (the plain name has quotes, backslashes, control and non-ASCII characters replaced with `_`). `download` links only; a `view` link gets 403 `view_only`. |

Every `/s/` answer, the page included, carries `Cache-Control: no-store` and `Referrer-Policy:
no-referrer`.

A link with a password needs `X-Link-Password: <password>` on every call but the page and
`_app`. The page asks for it and keeps it in memory only. A header value can't carry every
password (browsers refuse emoji and characters past Latin-1, and spaces at either end are
trimmed), so a client may send `X-Link-Password-Encoding: percent` with the password's UTF-8
percent-encoded (`encodeURIComponent`); the web page always does. Without that header the value
is the password as sent. A bad encoding, or another encoding name, is a wrong password (401
`password`, counted). The password is compared exactly: no trimming, no Unicode normalisation.

Refusals, all after the same 250 ms wait as a refused token:

| Status | `code` | When |
|---|---|---|
| 404 | | no such token, revoked, denied, pending, expired, or its maker can't share any more. These answers are byte-for-byte the same, so a holder can't tell them apart. |
| 404 | | `path` outside the target: `..`, encoded or not, a backslash, an absolute path, a sibling, the parent, or a symbolic link leading out. The answer names no path. |
| 401 | `password` | the link has a password and none or a wrong one was sent |
| 403 | `view_only` | `download` on a `view` link |
| 429 | `rate_limited` | too many requests (below); `Retry-After` (seconds) says when to try again |

Revoking, expiry and a maker's lost role apply on the very next request, `preview`, `thumbnail`
and `download` included; there's no cache and no session.

Only a path that starts with exactly `/s/` and has a token after it is a link request. `/s`, `/s/`,
`/sx`, `/S/...`, `//s/...`, `/api/v1/s/...` and `/api/v1/../s/...` are ordinary requests and go
through sign-in.

Limits, per client address (an IPv6 address counts by its /64). The address is the connection's, unless that's a `--trusted-proxy`:
then serve walks `X-Forwarded-For` from the right and takes the first entry that isn't a
`--trusted-proxy`. A deployment with several hops on this computer (a TLS proxy, then
oauth2-proxy) lists each hop's address in `--trusted-proxy` (loopback is the default), or every
visitor shares one count.
- 300 `/s/` requests a minute;
- 20 refused tokens (unknown, revoked, expired and the rest of the 404s above) per 10 minutes,
  after which an unknown token from that address is 429 instead of 404 until the window ends. A
  token that resolves is never held up by this count (the per-link password limit below guards
  guessing a password);
- per link, 10 wrong passwords per 10 minutes, after which that link answers 429 to everyone until
  the window ends (a right password then too, so guessing can't continue).

## The meshes-only viewer

`GET /api/v1/preview/{path}` (phase 1) is the one 3D view for Viewers, for `others = view` and for
view shares, and `/s/<token>/preview` is the one for links. Both answer only the display meshes
stored in the design: `{"meshes": [{"positions": [...], "normals": [...], "indices": [...], ...}]}`,
`Content-Type: application/json`. They never answer the design's bytes, its container or its
history, and there's no parameter that would. A design saved without a preview is 404 with
"saved without a preview". The web page for it is `/teams/view/<path>` (and `/s/<token>`):
the viewer with orbit, zoom, the pin tool for comments and no editing.

## Activity and notifications

serve writes one activity line for each save, upload, delete, restore, move, comment and link
change, and for each share decision, in `--state/activity.jsonl`:

```json
{"seq": 812, "time": 1796731512, "actor": "alice", "kind": "comment", "team": "fixtures",
 "path": "teams/fixtures/jig.sc", "to": null, "detail": {"comment": "c-1b2c3d4e5f60"}, "notify": ["bob"]}
```

`kind` is `save`, `upload`, `delete`, `restore`, `move`, `comment`, `comment.resolve`,
`comment.reopen`, `comment.delete`, `link.create`, `link.revoke`, `link.decide`. `to` is the new path
of a `move`. `notify` is who it's for.

**What a reader sees:** a line only when they can see its `path` now (view reach), and for a move,
both ends. A line they can't see is left out whole, so its team id, project name and path never
reach them. The check runs at read time, so a lost membership hides old lines too. Admins see
everything; auditors see everything read-only.

| Call | Does |
|---|---|
| `GET /activity?team=&path=&since=&limit=` | lines newest first; `path` matches the item and everything under it; `since` is a `seq`; `limit` at most 500 (default 100) |
| `GET /notifications?all=` | lines whose `notify` names you, newest first (unread only unless `all=true`), each with `"unread": true\|false`, plus `{"unread": n}` |
| `POST /notifications:read` `{seq?}` | mark everything up to `seq` (default: all) read |

Notifications go to: the people a comment mentions, the thread's earlier commenters, the file's
owner on a new comment, a link's or share's maker when it's approved or denied, and approvers when a
link waits for them. In the app only: **no email, ever.**

## Guests

A **guest** of a team is someone with a role on one of its projects (`PATCH
/teams/{team}/projects/{project}` `members`) and no role in the team itself.
- A guest is on **one project per team**. Adding them to a second project of the same team is 409
  `guest_limit`; make them a team member instead.
- A guest sees only that project: `GET /teams` lists the team with `"guest": true`, and `GET
  /teams/{team}` answers `{id, name, guest: true, role: null, project: {id, name, role}}` with no
  members, other projects, settings or shares. Folder listings, search, activity, `/me` and MCP
  show nothing of the team outside the project.
- A guest gets no team abilities: they can't make links or shares, and comment only when their
  project role has `comments.write`.
- Sharing (shares and links) always takes the role in the team itself. A project role, even
  `creator`, gives files and comments on that project but never `share.*` or `links.create`, so a
  guest or someone who is only a team Viewer never shares, whatever their project role.

## Effective access at a path

| Call | Does | Who |
|---|---|---|
| `GET /access?path=&user=` | `{path, user, admin, level, abilities: {ability: [origin index, ...]}, origins: [{kind, path, principal, role?, files, abilities?, deny?, explicit, blocked_by?}], barrier}` | anyone, about themselves; about someone else: an admin, an auditor, or `members.manage` or `projects.manage` effective at the path |

The server's own answer, from the same resolver every permission check uses
(docs/design/permissions.md). `origins` lists everything that covers the path: server roles,
the person's home, admin grants, team roles (their own, through the linked group, or `others`),
project roles, shares and deny entries. `explicit` is true when it's set on the path itself;
`blocked_by` names the private project or deny entry that stops it counting here. MCP: `access`.

## Where a member's role comes from

| Call | Does | Who |
|---|---|---|
| `GET /teams/{team}/members/effective?project=` | `[{user, name, state, role, guest, from: [{kind, role, group?, project?, abilities}], abilities: {ability: [source kind, ...]}}]` | who can see the team (not guests) |

One row per person with any role in the team: stored members, members through the linked sign-in
group (known from static groups and each person's last sign-in), and project members. `role` is
the highest that applies (to `project`, when given); `from` lists each source:
- `{"kind": "direct", "role": "worker"}`: a stored team role;
- `{"kind": "group", "role": "viewer", "group": "cad:fixtures"}`: the team's linked group;
- `{"kind": "project", "role": "creator", "project": "jig-2027"}`: a project role (overrides the
  team's on that project; with `private`, it's the only role there).

Each `from` entry carries the abilities that source gives, and the row's `abilities` maps each
ability the person has to the kinds of source it comes from (`{"files.write": ["direct",
"project"]}`), so a page can say why someone may do something. Global roles (`admin`, `auditor`) show as `{"kind":
"global", "role": "admin"}`.

## Review follow-ups

- **Shares outliving a removed member:** "Deny wins" above. `DELETE /teams/{team}/members/{user}`
  answers 200 `{"shares_suspended": n, "links_suspended": n}` instead of 204.
- **A user-manager reaching files through a new account:** a user-manager adds someone to a team
  (`PUT /teams/{team}/members/{user}`, `teams` on create or approve) only with `members.manage` in
  that team. They still remove members, and still create, approve and disable users.
- **Stale sign-in groups on personal tokens:** a token's group-linked roles use the groups of the
  person's last browser sign-in only for 7 days after it. After that the token gets no group-linked
  roles (stored roles still apply) until they sign in with a browser again. `GET /me` gains
  `groups_as_of` (seconds since 1970, or `null`).

## MCP tools (phase 2)

| Tool | REST |
|---|---|
| `comments_list` `{path}`, `comments_add` `{path, text, pin?, parent?}`, `comments_update` `{path, id, text}`, `comments_resolve` `{path, id, resolved}`, `comments_delete` `{path, id}` | comments |
| `links_list` `{team, path?, state?}`, `links_create` `{team, path, mode, expires?, password?}`, `links_approve`, `links_deny`, `links_revoke` `{team, id}` | share links (`links_create`, `links_approve`, `links_deny` and `links_revoke` need `admin_tools`) |
| `activity` `{team?, path?, since?, limit?}`, `notifications` `{all?}`, `notifications_read` `{seq?}` | activity |
| `teams_members_effective` `{team, project?}` | where roles come from |
| `preview` `{path}` | `GET /preview/{path}`: display meshes only |

## Phase-2 tests (`apps/solidcraft-cli/tests/`)

- a link reaches only its target: siblings, the parent, `..`, an encoded `..`, an absolute path and
  a symbolic link out of a linked folder are 404;
- an expired, revoked, denied or wrong-password link is refused, each after the wait;
- a `view` link and a Viewer never get design bytes: `preview` is JSON that isn't a container, and
  `download` and `/api/v1/files/` are 403;
- a share dialog's calls (`GET /item`, `GET /teams/{team}/links`) never make a link;
- comments come back as the exact text sent (an HTML injection test), with `application/json`;
- the activity feed and notifications never show a path the reader can't reach (an `others =
  none` team stays invisible);
- a guest sees one project only, and a second project in the same team is 409;
- abuse: random tokens, a burst of wrong passwords and a request flood get 404, 401 then 429, and the
  server keeps answering signed-in people.

# Phase 3a: the Parts library and desktop sign-in

Everything above still holds. Phase 3a is what the [Parts library design](design/teams-parts-library.md)
needs from the server ([API addendum](design/teams-parts-library-api.md)): desktop sign-in with a
per-device token, one listing call shaped for a library provider, Recent, Shared with me, and an
attention summary. It's built for the desktop app and the web app alike: the web app keeps using
its same-origin sign-in and calls the same `/api/v1/` routes; only the desktop app uses `/oauth/`.

New state is new files in `--state` (`recent.json`); device tokens live in `tokens.json` next to
personal tokens. A phase-2 build ignores the new fields.

## What the server supports: `GET /api/v1/info`

`info` (already there, signed in) gains:

```json
"api": 3,
"capabilities": {
  "native_sign_in": true,
  "library": {"identity": "path", "max_limit": 200, "sorts": ["name", "modified"]},
  "recent": true,
  "attention": true,
  "comments": {"max_text": 4000, "max_reply": 4000, "max_per_file": 1000,
               "states": ["open", "resolved"], "pins": true, "attachments": false}
}
```

- `api` is 3 from this phase on; a server without it is phase 2 or older.
- `library.identity` is `"path"`: an item's `id` is its path today, so a rename or move changes it
  (the old id answers 404). A later server that keeps ids through moves says `"stable"`.
- A reply is a comment, so its limit is the same 4,000 characters as a note. Nothing else about
  comments changes.
- `attachments: false`: comments have no attachments yet; leave that action out.

## The account a call is for: `X-SolidCraft-Subject`

Any `/api/v1/` request may carry `X-SolidCraft-Subject: <user id>`, the account the client believes
it's acting as (the `id` from `/me`). When it's there and isn't who the request is signed in as,
serve answers 409 `account_changed` and does nothing: no change, no audit line. The answer doesn't
name who is signed in. Without the header there's no check. A browser tab sends it so a write it
started as one person can't land as another after the sign-in changed in another tab; a device
token is bound to one person anyway, but the header is checked the same way.

## Desktop sign-in (OAuth 2.0 for a native app)

The desktop app signs in the way RFC 8252 describes: it opens the system browser at the server,
the person signs in there as they do for the web app, approves this device, and the browser
hands a one-use code to a listener the app runs on `127.0.0.1` (or `[::1]`). The app trades the
code for tokens with PKCE (RFC 7636, S256 only). There's no client secret, no embedded web view,
and the server never sees the person's password.

Desktop sign-in needs `--auth proxy` (people) and works with Teams on or off.

### Discovery: `GET /.well-known/oauth-authorization-server`

No sign-in. RFC 8414 metadata:

```json
{"issuer": "https://cad.example.com",
 "authorization_endpoint": "https://cad.example.com/oauth/authorize",
 "token_endpoint": "https://cad.example.com/oauth/token",
 "revocation_endpoint": "https://cad.example.com/oauth/revoke",
 "response_types_supported": ["code"],
 "grant_types_supported": ["authorization_code", "refresh_token"],
 "code_challenge_methods_supported": ["S256"],
 "token_endpoint_auth_methods_supported": ["none"],
 "revocation_endpoint_auth_methods_supported": ["none"],
 "scopes_supported": ["files"],
 "client_id": "solidcraft-native"}
```

`issuer` is the origin the request came to (`https://` plus `Host`; `http://` only for a loopback
host). The app checks that `issuer` is exactly the origin the person typed, and that every
endpoint is on that origin; anything else is "this server doesn't support desktop sign-in". So is
a 404, a non-JSON answer or a redirect (an old server, or a sign-in proxy that wasn't told to let
this path through).

### 1. `GET /oauth/authorize` (in the browser, signed in)

| Parameter | Rule |
|---|---|
| `response_type` | `code` |
| `client_id` | `solidcraft-native` |
| `redirect_uri` | `http://127.0.0.1:<port>/<path>` or `http://[::1]:<port>/<path>`: an IP literal, any port 1 to 65535, a path, no query, no fragment, no user info. `localhost` and every other host are refused. |
| `state` | 16 to 256 visible ASCII characters; returned unchanged |
| `code_challenge` | base64url SHA-256 of the verifier, 43 characters |
| `code_challenge_method` | `S256` (`plain` is refused) |
| `nonce` | optional, up to 256 visible ASCII characters; returned in the token answer |
| `device_name` | optional, the device's label as the person will see it in their tokens (1 to 64 characters, no control characters); default "SolidCraft desktop" |
| `scope` | optional; `files` is the only one and the default |

This route sits behind the same sign-in as the web app, so a pending or disabled person gets the
same refusal (as a page). A bad `client_id` or `redirect_uri` is an error page and never a
redirect. Any other bad parameter redirects back with `error=invalid_request` and the `state`.

Otherwise it answers a page (`text/html`, `X-Frame-Options: DENY`, `Content-Security-Policy:
default-src 'none'; style-src 'unsafe-inline'; form-action 'self' <validated-loopback-origin>; frame-ancestors 'none'`,
`Cache-Control: no-store`) naming the account, the device and the loopback port, with Allow and
Deny. The additional form target is the request's exact validated loopback origin, including its
port (`http://127.0.0.1:<port>` or `http://[::1]:<port>`), with no wildcard. This lets Chromium
follow the form's redirect back to the app. The page holds a one-use request id that expires
with the code's 2 minutes.

### 2. `POST /oauth/authorize` (the page's form)

Form fields `request` and `decision` (`allow` or `deny`). It's a browser change, so the Origin
rule applies, and the request must belong to the person signed in now. Answers `303 See Other` to:
- allow: `redirect_uri?code=<code>&state=<state>`;
- deny: `redirect_uri?error=access_denied&state=<state>`.

A code is 32 random bytes in hex, works once and only for 2 minutes, and is bound to the person,
`client_id`, `redirect_uri`, `code_challenge`, `nonce` and `device_name`. Only its SHA-256 is kept,
in memory: a server restart drops pending codes.

### 3. `POST /oauth/token` (from the app, no sign-in)

`application/x-www-form-urlencoded` (RFC 6749), at most 4 KB. No cookie, no `Authorization`.

Code exchange: `grant_type=authorization_code&code=…&redirect_uri=…&client_id=solidcraft-native&code_verifier=…`.
`redirect_uri` must be byte-for-byte the one sent to `/oauth/authorize`; the verifier is 43 to 128
characters of `[A-Za-z0-9-._~]` and its S256 must match the challenge. The person must still be
active. A code used a second time is refused, and the device the first use made is revoked
(RFC 6749 §10.5).

Refresh: `grant_type=refresh_token&refresh_token=…&client_id=solidcraft-native`.

Both answer 200 with `Cache-Control: no-store`:

```json
{"access_token": "scdev_…", "token_type": "Bearer", "expires_in": 300,
 "refresh_token": "scdrt_…", "scope": "files", "device_id": "3f9a1c2b7d4e",
 "user": "alice", "nonce": "…"}
```

`nonce` is there only when the authorize request had one, and only on the code exchange.

- The access token lasts 5 minutes. Send it as `Authorization: Bearer scdev_…` to `/api/v1/` and
  `/mcp`, the way a personal token is sent.
- Every refresh gives a new refresh token and ends the old one. Sending an old refresh token again
  is taken as theft: the device is revoked, and the app must sign in again (RFC 9700 §4.14). The
  app refreshes one call at a time. If a refresh's answer is lost (the network dropped), the app
  doesn't retry it: it signs in again.
- A device ends 30 days after its last refresh, or 90 days after sign-in, whichever comes first.

Errors are RFC 6749's shape, `{"error": "...", "error_description": "..."}`, after the same 250 ms
wait as a refused token:

| Status | `error` | When |
|---|---|---|
| 400 | `invalid_request` | a missing or repeated parameter, a body that isn't a form, a verifier of the wrong shape (checked before the code) |
| 400 | `unsupported_grant_type` | another `grant_type` |
| 400 | `invalid_grant` | an unknown, expired or used code; a redirect URI, client or verifier that doesn't match; an unknown, ended or reused refresh token; a disabled or pending person |
| 401 | `invalid_client` | a `client_id` other than `solidcraft-native` |
| 429 | `slow_down` | more than 20 refused calls from one address in 10 minutes (counted as `/s/` counts) |

### 4. `POST /oauth/revoke` (from the app, no sign-in)

RFC 7009: `token=<access or refresh token>` (and optional `token_type_hint`). Revokes the whole
device. Always 200 with an empty body, whether the token was known or not.

### What a device is

A device is a kind of personal token (`"kind": "device"`). Its tokens act exactly like a personal
token made without admin tools: same reach, same live role checks, same 403 on calls that change
or read access, and a device can't make or revoke tokens. Audit lines from it say `via: "app"`.

It's listed and revoked where personal tokens are:
- `GET /api/v1/tokens` lists both kinds: `{"tokens": [{id, kind: "pat"|"device", name, created,
  expires, last_used, admin_tools}]}`. For a device, `name` is its `device_name`, `expires` is
  when it ends if it isn't refreshed, and `last_used` is the last time any of its tokens was used
  (to within a minute; `null` if never).
- `DELETE /api/v1/tokens/{id}` revokes either kind. The next call with that device's access or
  refresh token is 401 (REST) or `invalid_grant` (refresh).
- `GET /admin/users/{id}/tokens` and `DELETE /admin/tokens/{id}` cover devices too, and `GET
  /admin/users/{id}`'s `tokens` count includes them.
- Disabling a user (`:disable`) deletes their devices with their tokens; `pats_revoked` counts both.
  Deleting a user does the same.

Making a device (the code exchange) and revoking one are audit lines (`device.create`,
`device.revoke`).

### Behind a sign-in proxy

The app's calls carry no cookie, so the proxy must let these through without signing in:

- **oauth2-proxy:** `--skip-auth-route` for `^/\.well-known/oauth-authorization-server$`,
  `^/oauth/token$` and `^/oauth/revoke$`. `/oauth/authorize` stays behind sign-in: that's where
  the person signs in. For the app's bearer calls, send requests that carry `Authorization:
  Bearer` past oauth2-proxy straight to serve (in Caddy, a `header Authorization "Bearer *"`
  matcher), or add `--skip-auth-route '^/api/v1/'`. serve refuses a request with neither a token
  nor the proxy's identity headers, so skipping is safe; the proxy must still strip identity
  headers a client sends.
- **`--auth oidc`** (when serve signs people in itself): the same routes skip sign-in, the same way.

## The library: `GET /api/v1/library`

One call per page of a library location, with every row's abilities, so a panel never asks once
per card. The older calls (`/me`, `/teams`, `/folder?with=can`, `/item`, `/thumbnail`) stay as they
are.

### Sources (no `location`)

`GET /api/v1/library` answers what a source menu needs:

```json
{"account": {"id": "alice", "name": "Alice"},
 "sources": [
   {"location": "path:teams/fixtures", "kind": "team", "name": "Fixtures", "team": "fixtures",
    "guest": false, "role": "worker",
    "projects": [{"location": "path:teams/fixtures/jig-2027", "name": "Jig 2027", "private": false}]},
   {"location": "path:library/standard", "kind": "grant", "name": "standard", "can": "read"},
   {"location": "path:users/alice", "kind": "home", "name": null},
   {"location": "recent", "kind": "recent", "name": null},
   {"location": "shared", "kind": "shared", "name": null}],
 "unread": 3}
```

- Teams are the ones `GET /teams` lists, in name order. `projects` lists only those the caller can
  open (a private project they're not on is left out). A guest's team has `guest: true` and its
  `location` is their project's, with `projects` empty.
- Grants are the folders `access.toml` or `PUT /admin/grants` give the caller outside any team,
  one source each, in path order. `name` is the folder's name and `can` is `read` or `write` (the
  most any of the caller's grants gives that folder). A page of a read grant has `save: false`.
  A revoked grant drops off the next call.
- `name: null` means "the client names it" (Home, Recent, Shared with me), in its own language.
- `unread` is the same count as `GET /attention`.

### A location's page

`GET /api/v1/library?location=<location>&limit=100&sort=name&order=asc&filter=<text>&cursor=<cursor>`

| Parameter | Rule |
|---|---|
| `location` | `path:<folder>` (any folder the caller can list), `recent` or `shared`. At most 1024 bytes. |
| `limit` | 1 to 200, default 100 |
| `sort`, `order` | `name` (default) or `modified`; `asc` (default) or `desc`. Folders come before files either way; ties break by path. |
| `filter` | optional, at most 256 characters: keeps rows whose name contains it, ignoring case. It narrows this location only; it's not a search. |
| `cursor` | the `next_cursor` of the page before |

```json
{"location": {"location": "path:teams/fixtures/jig-2027/Parts", "kind": "folder", "name": "Parts"},
 "ancestors": [
   {"location": "path:teams/fixtures", "name": "Fixtures"},
   {"location": "path:teams/fixtures/jig-2027", "name": "Jig 2027"},
   {"location": "path:teams/fixtures/jig-2027/Parts", "name": "Parts"}],
 "can": {"list": true, "save": true, "create_folder": true},
 "entries": [
   {"id": "teams/fixtures/jig-2027/Parts/Bracket.solidcraft", "name": "Bracket.solidcraft",
    "kind": "file", "path": "teams/fixtures/jig-2027/Parts/Bracket.solidcraft",
    "modified": 1796731512000, "size": 4096, "etag": "\"…\"", "owner": "alice",
    "can": {"view": true, "download": true, "edit": true, "comment": true, "…": "…"}},
   {"id": "teams/fixtures/jig-2027/Parts/Fasteners", "name": "Fasteners", "kind": "folder",
    "path": "teams/fixtures/jig-2027/Parts/Fasteners", "modified": null, "size": null, "etag": null,
    "owner": null, "can": {"…": "…"}}],
 "total": 2,
 "next_cursor": null,
 "revision": "9c41d0a2e7b35f18"}
```

- `kind` is `folder` or `file`. `modified` is milliseconds since 1970 and `etag` the file's, both as
  in `GET /folder`; a folder has neither, nor a `size`.
- `entries[].can` is the object `GET /item` gives. `owner` is who first saved it, not who saved it
  last; there's no last-editor field. A missing size, time or owner is `null`.
- A file's picture is `GET /thumbnail/{path}`; 404 means it has none. Key a cached picture (and a
  404) by `etag`: it changes only when the file does, so don't ask again for the same `etag`.
- `ancestors` are the breadcrumbs from the top the caller may list down to this location (a guest's
  start at their project; nothing above a share). Each one's `name` is the team's or project's
  display name where there is one, else the folder name.
- `can` is for this location: `save` and `create_folder` are write reach here.
- `total` counts the rows after `filter`, across all pages.
- `revision` changes whenever any row (name, size, time, etag, owner or abilities) or the filter,
  sort or order does. The first page (no `cursor`) sends it as the `ETag` header too, and
  `If-None-Match: "<revision>"` answers 304 with no body when nothing changed, which is how a client
  polls cheaply. A later page has no `ETag`. The sources answer (no `location`) has an `ETag` of its own.
- `next_cursor` is opaque and bound to the caller, location, filter, sort, order and `revision`.
  When the location changed under it, the next page is 409 `stale_cursor`: start again from the
  first page. Pages never skip or repeat a row silently.
- A location the caller can't list is 404, the same as one that doesn't exist.

`location=shared` lists, once each, the active shares the caller gets from someone else (`/me`'s
`shared`): each row is the shared file or folder, with `"shared": {"team": "<team name>", "by":
"<user>", "can": "view|read|write"}`. Opening a shared folder is `path:<its path>`, whose
`ancestors` start at the shared folder: the parents stay hidden. It lists every share the resolver
counts for the caller, wherever it is, inside a private project they're not on included. A share
whose maker can't share any more is left out ("Deny wins").

`location=recent` lists the caller's Recent files on this server, newest first (`sort` and `order`
are ignored), each with `"opened"` in seconds since 1970. A file they can't see any more, or that's gone, is left
out; a moved one drops off (its old path is gone).

### Recent: `POST /api/v1/me/recent`

`{"path": "<file>"}`. The app calls this after it opened a file successfully (not for browsing,
selecting or a thumbnail). Needs view reach on an existing file; 404 otherwise. Answers 204. It's
idempotent: the same file moves to the top with the new time. Each person keeps their 50 latest,
in `--state/recent.json`. `DELETE /api/v1/me/recent` clears the caller's list (204).

## Attention: `GET /api/v1/attention`

What the library button and source menu need for their marks, in one small call:

```json
{"unread": 3, "seq": 812,
 "locations": [{"location": "path:teams/fixtures", "unread": 2},
               {"location": "shared", "unread": 1}]}
```

- `unread` is `GET /notifications`' unread count. `seq` is the newest unread notification's (or
  `0`); pass it to `POST /notifications:read` to mark them all read.
- `locations` splits the count by the source a notification's file belongs to: its team's
  `location` (a guest's project's), `path:users/<id>` for a home, or `shared` for a file the caller
  reaches only through a share. Locations without unread notifications are left out.
- The answer has an `ETag`; `If-None-Match` gives 304 when nothing changed. Poll it no more than
  every 30 seconds, backing off while nothing changes.
- The notifications themselves, and marking them read, are the phase-2 calls.

## The new operations

They follow "Every operation is classified": each is a row in the operation table.

| Operation | REST | MCP tool | Gate |
|---|---|---|---|
| `library` | `GET /library` | `library` `{location?, limit?, sort?, order?, filter?, cursor?}` | anyone; narrowed by reach |
| `recent.add` | `POST /me/recent` | | anyone; view reach on the file |
| `recent.clear` | `DELETE /me/recent` | | anyone (their own) |
| `attention` | `GET /attention` | `attention` | anyone |

None of them needs admin tools.

## Phase-3a tests (`apps/solidcraft-cli/tests/`)

- sign-in end to end: authorize, allow, code exchange, a call with the access token, refresh,
  revoke;
- a redirect URI that isn't a loopback IP literal (`localhost`, another host, `https`, user info, a
  fragment, a query) is an error page, never a redirect;
- the code exchange with another redirect URI, another client, a wrong verifier or a `plain`
  challenge is `invalid_grant`; a code used twice is refused and its device revoked; an expired code
  is refused;
- a reused refresh token revokes the device; a revoked device's access token is 401 on its very next
  call; disabling the person ends their devices;
- devices are listed with the person's tokens and in the admin console, and a device token can't
  make tokens or call admin-tools operations;
- `/oauth/authorize` without sign-in is refused, and its form needs the Origin rule and the same
  person;
- the library never lists a hidden team, a private project the caller isn't on, or a shared item's
  parents; a stale cursor is 409; `If-None-Match` is 304;
- Recent drops a file the caller can't see any more; attention counts only visible notifications.

# Git behind the team server

What these calls are for, and the rules behind them, are in
[docs/design/hub-sources.md](design/hub-sources.md#git-behind-the-team-server). The operator names
the Git hosts in `serve --git FILE` ([server-edition.md](server-edition.md#git-hosts)). Every call
below is gated by Teams, never by the host: the host only decides whether a push lands on the branch
or goes for review. Paths are data-folder paths, the same as the files API (`teams/{team}/{project}`
for a project, `teams/{team}/{project}/{file}` for a file). The replies quoted are kept as fixtures in
`tests/fixtures/teams/git/`, taken from a run against a real Forgejo.

## Hosts and tokens

- `GET /api/v1/git/hosts`: `[{id, name, url, kind, token, login, service, lfs}]`. `token` says whether
  the caller keeps their own token for the host (then syncs push, lock and approve as them), and
  `service` whether the server has a service account to fall back on.
- `PUT /api/v1/git/hosts/{host}/token {token}`: keeps the caller's own token, checked with the host
  first (`GET /api/v1/user`), and answers `{host, login}`. The OAuth sign-in to the host stores the
  same thing. `DELETE` forgets it.
- `GET /api/v1/git/hosts/{host}/repos?team=&org=`: an organisation's repositories, for the link
  picker (`projects.manage` in the team). `org` defaults to the team's link.

## Links

- `PUT /api/v1/teams/{team}/git {host, org}` (`settings.manage`): links a team to an organisation;
  `org: null` unlinks. The team's JSON (`GET /teams/{team}`, the library's sources) carries `git`.
- `PUT /api/v1/teams/{team}/projects/{project}/git {repo, host?, branch?}` (`projects.manage`): `repo`
  is `owner/name`, or `name` in the team's organisation; `host` defaults to the team's; `branch` to
  the repository's default. An empty project gets the repository's files (one version each, by the
  last commit that touched it); an empty repository gets the project's at the first sync. Both
  having files is 409 `both_have_files`. `DELETE` (or `repo: null`) unlinks, keeping the files and
  the repository. Each project in the library's sources carries `git: {host, repo, branch}` or null.

## Status, pull, sync

`GET /api/v1/git/status/{project}[?fetch=1]` (anyone who sees the project):

```json
{"path": "teams/research/gearbox", "host": "cad", "host_name": "CAD Git", "repo": "research/gearbox",
 "branch": "main", "url": "https://git.example.org/research/gearbox", "synced": "<commit>",
 "last_pull": 1766102400, "last_sync": 1766102400, "error": null,
 "outgoing": [{"path": "lid.solidcraft", "change": "??", "versions": 1}],
 "incoming": [{"path": "arm.solidcraft", "change": "M", "author": "Bob Example", "time": 1766102400,
               "message": "Longer arm", "commit": "<commit>"}],
 "conflicts": [{"path": "housing.solidcraft", "kind": "changed", "since": 1766102400,
                "deleted_here": false, "deleted_there": false,
                "theirs": {"commit": "<commit>", "author": "Bob Example", "time": 1766102400, "message": "Thicker wall"}}],
 "skipped": {"link.txt": "a symbolic link"}, "reviews": [], "locks": [{"path": "hinge.solidcraft", "owner": "bob", "ours": false}],
 "can": {"sync": true, "pull": true, "resolve": true}, "push_as": "you"}
```

`outgoing` is what Sync would send (`change` is Git's status code: `??` new, `M` changed, `D`
deleted). `incoming` is there only with `fetch=1`. A conflict's `kind` is `changed` (both sides
changed it), `reserved` (it changed on the Git side while someone here holds it) or `locked`.
`push_as` is `you`, `service` or `nobody`.

- `POST /api/v1/git/pull/{project}`: brings in what changed on the host. Answers the status plus
  `received` (`[{path, commit, author, message}]`), `deleted` and `new_conflicts` (paths).
- `POST /api/v1/git/sync/{project} {message?}` (`files.write`): pull, then send, then push. Answers
  the status plus `sent` (paths), `commit`, `review` (the review branch when the changes went for
  review, else null), `received` and `new_conflicts`. 409 `busy` while another sync of the project
  runs; 502 `git` when the host failed.
- `POST /api/v1/git/resolve/{file} {choice}` (`files.write` at the file): `mine`, `theirs` or `both`.
  `both` answers the conflict copy's path in `copy`.
- `GET /api/v1/files/{file}?version=theirs`: their side of the file's conflict.
- `POST /api/v1/versions/{file}:compare` takes `theirs`, `main` (the file on the project's branch)
  and `review:{branch}` (the file on a review branch) for `a` and `b` as well as version numbers.

A file's `GET /item` and its listing row carry `git: {repo, host, conflict, locked_by, unsent,
review}`: its conflict as above, the login holding its LFS lock outside the Hub, how many versions
aren't in Git yet, and the review its changes are waiting in.

`PUT /api/v1/files/{file}?note=TEXT` keeps a note on the version the save makes (at most 500
characters). The note is the commit message when the version is synced.

## Reviews

When the host refuses a push to the branch (a protected branch), or the host says every change in
that organisation is reviewed, a sync pushes to `{review_prefix}{login}` (`work/alice` by default)
instead, on top of whatever that branch already holds (fast-forward only, the same branch the dock
tools use), and opens or extends a pull request whose body is `Changes from LOGIN, waiting for
approval: FILES`.

- `GET /api/v1/git/reviews`: the open reviews in projects the caller sees:
  `{"reviews": [{"project", "repo", "branch", "number", "url", "by": {"id", "name"}, "files",
  "since", "state", "note", "base", "head", "blocked", "can": {"approve", "send_back", "withdraw"}}]}`.
  `state` is `waiting` or `sent_back` (then `note` says why). `blocked` says why it can't be approved
  now (the branch changed one of its files since the change started), else null. Approving needs
  `shares.approve` in the project (managers); withdrawing is the author's.
- `POST /api/v1/git/review/{project} {branch, action, note?}`: `action` is `approve` (merges the pull
  request as the approver when they keep a token, records who approved, pulls, and releases the
  author's reservations on its files), `send_back` (needs `note`; it's posted on the pull request
  and the author sees it; their next sync puts it back in the list) or `withdraw` (closes the pull
  request, keeps the branch).

A review merged or closed on the host is noticed at the next pull, with the same clean-up.

## A STEP beside every design

The item reply of a design in a team carries `step`: `{"path": "<folder>/<name>.step", "state",
"version", "error"}`. `state` is `ready` (the newest version's STEP is made), `pending` (waiting or
running), `missing` (the export failed; `error` says why, and it's tried again later) or `off`
(the team's `step_beside` is false). `error` also says when a STEP someone else saved sits beside
the design and was left alone. Download it with `GET /api/v1/files/{path}`. A team's
`step_beside` (`PATCH /api/v1/teams/{team}`, true by default) turns it on or off.

## Reservations and LFS locks

On a linked repository with LFS locking, reserving a file takes its LFS lock as the person (or the
service account when they keep no token), releasing drops it, and breaking someone's reservation
force-unlocks it. Every pull re-takes the lock of a live reservation that lost it, and flags the
file when someone else holds it now. A lock someone took outside the Hub shows as `git.locked_by`
and refuses saves the same way a reservation does (423 `reserved`).

A team's `reservation_days` (`PATCH /api/v1/teams/{team}`, 7 by default, 0 never) ends reservations
older than that. Expiry runs on the server, is audited (`reservation.expire`), tells the holder, and
skips a reservation on a file whose change is waiting in a review. The item's `reserved_by` carries
`expires` (a time, or null).

A team's `reserve_on_open` (false by default) reserves files as they're opened to edit. The app
sends `POST /api/v1/reservations/{file}?open=true` when it opens a team file to edit (never for a
read-only open), and `DELETE /api/v1/reservations/{file}?mine=true` when it closes it. The reply is
the item's, plus `reserve_on_open` and `opened`: `edit`, or `read_only` when someone else holds the
file or the caller can't change it (open it read-only and show `reserved_by`). With the setting off,
nothing is reserved and `opened` is `edit` for anyone who may save.

## Admin: import

- `GET /api/v1/admin/git/import?host=`: the preview: `{"host", "host_name", "as", "orgs": [{"org",
  "name", "description", "kind" (org or user), "team", "team_exists", "team_action" (create, link,
  linked, skip), "repos": [{"repo", "name", "description", "empty", "archived", "size", "branch",
  "push", "project", "project_exists", "action" (create, link, linked, skip), "reason"}], "people":
  [{"login", "name", "user", "role", "host_team", "current"}]}]}`.
- `POST /api/v1/admin/git/import {host, picks: [{org, repos: [name], people: bool}]}`: makes and links
  what was ticked, one at a time, and answers `{"host", "results": [{…, "ok", "error"}]}`. Nothing is
  deleted on either side.

## Webhook

`POST /api/v1/git/hook/{host}` with the host's push webhook, signed with the secret in the host's
`webhook_secret_file` (`X-Forgejo-Signature`, `X-Gitea-Signature` or `X-Hub-Signature-256`: the
hex HMAC-SHA256 of the body). No sign-in. Pulls every project linked to the repository it names.
