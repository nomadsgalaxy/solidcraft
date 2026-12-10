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
| `manager` | `files.read`, `trash.purge`, `members.manage`, `projects.manage`, `settings.manage`, `owner.transfer`, `share.view`, `share.read`, `share.write`, `shares.approve`. Sees the team without being a working member. |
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
| `PUT /owners/{path}` `{"user": "<id>"}` | transfer an item in a team to another active user. Answers `{path, owner}`. Who: `owner.transfer` in the item's team, or an admin. Errors: 400 for a path outside `teams/`, 403 without the ability (or a token without admin tools), 404 for a hidden team or an unknown or inactive user. Audited as `owner.transfer`. |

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
| `POST /teams/{team}/shares` `{"path", "to": "user:<id>\|team:<id>", "can": "view\|read\|write", "expires"?}` | share a folder or file in the team. Answers `{id, state}`: `active`, or `pending` under the `approval` policy. A path outside `teams/<team>/` (as text or through a link) is 400; a hidden team in `to` is 404 like a missing one. | `share.<can>`, and the item's owner or an editor of it |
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
| `GET /admin/settings` / `PATCH /admin/settings` | `{signup: {auto_accept_domains, mode: approve\|closed}, group_roles: {group: role}, default_others, trash_days, version}` | admin (GET: user-manager too) |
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
`approve`; `default_others = "none"`; `trash_days = 30`.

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
- `mode`: `view` or `download`; `view` when left out (a link never defaults to download). `view` needs `share.view` and `links.create`; `download` needs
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
| `POST /teams/{team}/links` `{path, mode?, expires?, password?}` | make one. 201 `{link: {...}, url: "/s/<token>", token}`: the only time the token is shown. | see above; a token needs `admin_tools` |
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
