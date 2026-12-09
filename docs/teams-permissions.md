# SolidCraft Teams: permissions, compared with Fusion Teams

SolidCraft Teams aims to be as capable as Fusion Teams for sharing and roles. This page lists each
rule we know from Autodesk's public help, the ability that covers it here, the default for a new team,
where the server enforces it, and the test that proves it. Behaviour is designed from that public
documentation; nothing is copied from it. Check a row against Autodesk's current help before
promising it to anyone, because their pages change.

What we read (2026-12-09):
- Fusion help, "Projects, roles, and folders" and the folder-level permissions reference: roles add
  up (each higher role includes the lower ones), a role can be given on a project and on a folder,
  a folder's role overrides what it inherits, and when someone has several roles on a folder (their
  own and through groups) the highest wins. Folder-level projects have Viewer, Reader, Editor,
  Manager and Administrator.
- Autodesk's Fusion blog on managing project access: Viewers see members, files, folders and
  comments and can comment; Editors also edit, upload, download, copy, move, rename, delete and
  manage sharing; Project Admins also change project settings, join requests and member roles.

Every ability is per team and per role, adjustable in the team's settings (`PATCH /teams/{team}`
with `abilities`, docs/teams-api.md). Checks run on the server, for REST and MCP alike: both call
`Teams::call` in `apps/solidcraft-cli/src/serve/teams/mod.rs`.

## Roles

| Fusion | SolidCraft | Notes |
|---|---|---|
| Hub administrator | global `admin` | everything, on every team |
| Project / folder Administrator | team `manager` | manages people, projects, settings and shares; permanently deletes (purges) |
| Manager (folder level) | team `manager` | the same role; we don't split them |
| Editor | team `creator` or `worker` | both edit. A creator also makes projects and purges the trash. |
| Reader (folder level) | team `viewer` with `files.read` added, or a `read` share | open and download, never save |
| Viewer | team `viewer` | sees and previews, never gets the file |
| (none) | global `user-manager`, `auditor` | people admin without files; read-everything for audits |

## Rules

| Fusion rule | Our ability or setting | Default (new team) | Enforced in | Test |
|---|---|---|---|---|
| Roles add up | a role is a list of abilities; `files.write` > `files.read` > `files.view` | as in docs/teams-api.md | `Directory::reach`, `Directory::abilities` | `reach_follows_roles_teams_and_shares` |
| Viewers see files, folders and members but not the file itself | `files.view` | viewer | `Reach.view` → only `/folder`, `/thumbnail`, `/preview`, `/item` | `teams_viewer_sees_but_never_reads` |
| Readers open and download, never save | `files.read` | manager | `Reach.read` (read-only `PathScope` roots) | `teams_auditor_reads_everything_and_writes_nothing` |
| Editors upload, edit, download, copy, move, rename, delete | `files.write` | creator, worker | `Reach.write`; `files.move`, `folder.delete`, `DELETE /files` | `teams_worker_saves_and_deletes_into_the_trash` |
| Only administrators permanently delete | `trash.purge` | manager, creator | `trash.purge` | `teams_trash_restore_and_purge` |
| Project admins manage members and roles | `members.manage` | manager | `members.set`, `members.remove` (`may_assign`) | `teams_user_manager_cannot_escalate` |
| Project admins change project settings | `settings.manage`, `projects.manage` | manager (both), creator (projects) | `teams.update`, `projects.create`, `projects.update` | `teams_settings_need_settings_manage` |
| Join requests need an admin | sign-up `mode = "approve"`, pending users | approve (outside the auto-accept domains) | `Teams::sign_in` | `teams_sign_up_by_domain` |
| A folder role overrides the inherited one | a project's `members` | none | `Directory::reach` (project roles) | `reach_follows_roles_teams_and_shares` |
| A private folder isn't inherited | a project's `private` | false | `Reach.deny` → `PathScope::with_denied` | `teams_private_project_is_hidden` |
| Highest role wins over own and group roles | union of stored and `link_group` roles | | `Directory::team_roles` | `teams_group_linked_roles_follow_the_header` |
| Editors manage sharing | `share.view`, `share.read`, `share.write` | creator and worker: view; manager: all three | `shares.create` | `teams_share_rules` |
| Viewers can't share | no `share.*` | viewer | `shares.create` | `teams_share_rules` |
| Only an item's owner or its editors share it | owner (who first saved it) or write on the item | | `shares.create`, `/item` | `teams_share_rules` |
| Sharing can be turned off or need approval | `share_policy`: `open`, `approval`, `off` | open | `shares.create`, `shares.approve`, `shares.deny` | `teams_share_approval` |
| Admins see what is shared with whom | `shares.approve` sees every share; others their own | manager | `shares.list`, `shares.pending`, `team.activity` | `teams_share_approval` |
| Ownership can be handed over | `owner.transfer` | manager | `owners.set` | `teams_share_rules` |
| External guests on one project | a project's `members` naming someone outside the team | | `Directory::reach` | `reach_follows_roles_teams_and_shares` |
| Share links: public or sign-in, allow download, expiry, password | phase 2 (`/s/<token>`) | | not built yet | |
| Email invitations and emailed export links | left out on purpose: no email | | | |

## Where a user-manager stops

A `user-manager` manages people, not files. They can't:
- change their own roles or team roles;
- give a role that manages people, approves shares or changes settings, unless they also hold
  `members.manage` in that team;
- give or take `admin` or `auditor`;
- edit, approve, disable or delete an admin.

Tests: `teams_user_manager_cannot_escalate`.
