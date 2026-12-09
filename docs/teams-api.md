# SolidCraft Teams: the API (phase 1)

This is the contract between `solidcraft-cli serve --teams` and its clients: the Teams pages in the
web app, agents over MCP, and the tests. It covers phase 1: users, teams, browse, trash, rename and
move, and the audit log. Comments, share links (`/s/<token>`), version history and reservations come
in later phases and aren't here yet.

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
