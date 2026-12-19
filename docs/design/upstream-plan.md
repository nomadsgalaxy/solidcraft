# Upstream plan: getting SolidCraft Teams into main

Status: a proposal, nothing posted. No comment, claim or PR on tangency-labs/solidcraft comes out of
this until I've signed off on each step.

We've built a PDM on our fork: a team server with users, teams and permissions, versions and
reservations, a geometric compare, Git behind the server, an API for outside apps, and a Hub panel to
use it all from the app. I want it in upstream SolidCraft, the same way the pen work went in: the
smallest PRs I can cut, one topic each, each one useful and testable on its own.

That only works if it fits what upstream wants, and right now upstream wants some things we didn't
build for. This plan says who wants what, where we clash and how I'd resolve each clash, and then
lists the PRs in the order I'd open them.

Two rules shape the list, both set after the first draft:

- **No UI in the upstream track for now.** Every PR below is server, storage, permissions, versions,
  reservations, Git, API, or a UI-free client or view-state layer, and each one can be exercised from
  the CLI, `curl`, a test or the reference client. UI work waits in a separate list until upstream
  picks a direction for the Hub (Acidpix's panel, Nateaúx's single directory view, the Parts Library
  or something else). Our fork keeps its current UI for our own users meanwhile.
- **The UI has to be replaceable.** No PDM logic in UI code. There's a server API, a UI-free client
  crate that talks to it, a view-state layer that says what to show and which actions are allowed,
  and the egui and web panels only draw that state and send actions. Any directory view can then
  host a server source, and the logic is tested with no UI at all.

Sources: the upstream threads linked below, read on 19 December 2026, and our branches `teams-hub`,
`hub-versions`, `hub-git`, `hub-api` and `hub-live` at the same date. Nateaúx's and daggerdude42's
points are from Discord, through our digest of the discussions; I didn't re-read Discord for this.

## Contents

1. [Who wants what](#who-wants-what)
2. [Where we clash, and how to resolve it](#where-we-clash-and-how-to-resolve-it)
3. [The layers, and where our code mixes them today](#the-layers-and-where-our-code-mixes-them-today)
4. [The PR list](#the-pr-list)
5. [Later: UI, once upstream picks a direction](#later-ui-once-upstream-picks-a-direction)
6. [Integration approach](#integration-approach)
7. [Open questions](#open-questions)
8. [Appendix: what a PDM plugin needs from SolidCraft](#appendix-what-a-pdm-plugin-needs-from-solidcraft)

## Who wants what

"Meets" means what we've built already does it. "Could meet" means it would with a change, named in
the next section. "Conflicts" means we'd have to give something up or argue for it.

| Who | What they asked for | Where | Our work |
|---|---|---|---|
| bherbruck (maintainer) | Keep `serve` simple. Teams, roles and permissions most likely belong in a separate PDM-style app. Holding #28982, #19199, #19264 and #19265 until he's talked it through with the community. | [#28982](https://github.com/tangency-labs/solidcraft/pull/28982) (9 Dec) | **Conflicts** today: Teams lives inside `serve` and is on by default with `--auth proxy`. **Could meet** with the install toggle turned into a separate app (below). |
| bherbruck | Cloud, sync, sharing and versioning decided as one milestone ("Cloud, sync and collaboration"), not piece by piece. Save history and versions are parked with it. | [#16388](https://github.com/tangency-labs/solidcraft/pull/16388), [#4839](https://github.com/tangency-labs/solidcraft/pull/4839) | **Conflicts** for server versions and Git. Only the geometric compare and the read-only work stand clear of it. |
| bherbruck | New network features wait for his networking decision; plugin-API growth he approves himself. | as quoted by l3gitpanda on [#33067](https://github.com/tangency-labs/solidcraft/issues/33067), and [#28982](https://github.com/tangency-labs/solidcraft/pull/28982) | Everything with a socket goes in its own waiting group. |
| bherbruck | Workshop browsing in the Hub is on hold; the folder Hub can move on without it. | [#32742 review](https://github.com/tangency-labs/solidcraft/pull/32742) (14 Dec) | **Meets**: we never had a Workshop source. Acidpix has since dropped it (`0dfe567454`). |
| raykholo | A self-hosted PDM as its own app over a folder the admin mounts; an item is a folder (`item.toml`, `revisions/`, `files/`, `outputs/`); live saves, versions and revisions are three different things; a desktop sync client and a thin SolidCraft plugin. Asked for a list of what the plugin needs from SolidCraft. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (6 and 7 Dec) | **Could meet**: our server is its own process over a folder, keeps designs as plain files, and has versions. It has no item folder, no released revisions and no `item.toml`. The list is drafted in the [appendix](#appendix-what-a-pdm-plugin-needs-from-solidcraft). |
| raykholo | Plugins can run an installed program once the user approves it. | [#30507](https://github.com/tangency-labs/solidcraft/pull/30507) | Not ours. A sync client started this way is one route for a PDM plugin with no network access. |
| raykholo | Part number and revision survive STEP export and import. | [#30509](https://github.com/tangency-labs/solidcraft/pull/30509) | Not ours, nearly through review. Our item properties should use the same metadata keys. |
| acebear17 | PDM off by default and dormant; version history users browse and restore themselves; admin backup and restore; nothing overwritten when both sides changed; a check-out held by a session, not only one person; revisions with several authors. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (1 Dec) | **Meets** most: versions, restore as a new version, Git conflicts keep both. **Could meet** the rest: the toggle must default off, and a reservation needs a session holder and several authors per version (live-sessions.md already plans the first). |
| THINK993 | Check-in/out must never become the wall that blocks live co-editing; reuse with renumber; partial checkout and "latest released" views at 10,000-part scale. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) | **Could meet** the first (reservations are advisory offline, enforced only on save, and a session can hold one). Renumbering and released views aren't built. |
| CamWight | Check in and check out as two buttons; version and drawing revision history; part-number generation; properties, batch-edited by folder; who has what checked out; folder locks; thumbnails; WIP and Issued states. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (1 Dec) | **Meets** reservations, history, who holds what, thumbnails. **Could meet** folder locks (the resolver has deny) and states (a released revision is Issued). Part numbers and batch properties aren't built. |
| CamWight | Live co-editing (#5184, claim #7547) paused while the network side is made safe; roles are Creator, Worker and Viewer (#7684). | [#7547](https://github.com/tangency-labs/solidcraft/pull/7547), [#5184](https://github.com/tangency-labs/solidcraft/issues/5184) | **Meets** the roles: our team roles are `manager`, `creator`, `worker`, `viewer`. live-sessions.md builds on #7683 to #7685 and waits for him. |
| CamWight (old claim) | Version history: open old versions, each part at its version then, mark releases. Claim closed 12 Dec, #2995 and #3002 are free. | [#9392](https://github.com/tangency-labs/solidcraft/pull/9392) | **Could meet**: we open old versions and make one current, but an assembly doesn't open its parts "as they were then", and there are no releases yet. |
| SamD98 | Numbered revisions inside the design file, restored from a Revisions window. Parked. | [#16388](https://github.com/tangency-labs/solidcraft/pull/16388) | **Conflicts** in where history lives (in the file vs beside it). Resolved below: both can exist. |
| gpokhark | On #16388: confirm before a restore throws away unsaved edits; a comment per revision; milestones that aren't pruned. | [#16388](https://github.com/tangency-labs/solidcraft/pull/16388) (16 Dec) | **Meets** comments (a note per version) and non-destructive restore. **Could meet** milestones: retention doesn't know about them yet. |
| Acidpix | The Hub panel (#30104), now #32742: replaces the Parts Library, Folder source only, built so new connectors are easy to add. | [#32742](https://github.com/tangency-labs/solidcraft/pull/32742), [#30104](https://github.com/tangency-labs/solidcraft/issues/30104) | **Could meet**: our panel is his earlier design wired to our server. Upstream, our server becomes one more source behind his `Source` trait, not a second panel. |
| Nateaúx (Discord) | One universal directory view: grid sizes, local folders as one source among others. | Discord | **Could meet** if every connector is UI-free and the view is swappable, which is the point of the layering below. |
| daggerdude42 (Discord) | Anything that goes upstream merges into the Parts Library, not beside it. | Discord | **Could meet**: #32742 already turns the Parts Library into a Hub project; we add sources, never a second browser. |
| lptr | A Git-friendly design format first (#626); one repository per project; Git inside SolidCraft is a separate concern from both. | [#18151](https://github.com/tangency-labs/solidcraft/issues/18151) (16 Dec), [#626](https://github.com/tangency-labs/solidcraft/issues/626) | **Conflicts** in order: our Git sync commits today's binary `.solidcraft` (through LFS when the repository says so). Agrees on one repository per project. |
| Acidpix, StormAnon | A Git-based team hub: local-first, a version per save, reopen any version, merge with a clear comparison, fork. | [#18151](https://github.com/tangency-labs/solidcraft/issues/18151) | **Meets** versions, reopen and the comparison (geometric compare); merge waits for #626. |
| DukeyAir (Partshelf) | A small extension point: a start-page body a host draws, and a way to register a panel from outside the `Product` list; asks whether `git lfs lock` fits co-editing. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (17 Dec) | **Meets** the lock question in our design (reservations mirror to LFS locks). The extension point is UI and plugin API, so it's in the later list. |
| OmniaGit (OdooPLM) | Plugins that reach a server the user approves; plugins in the web build; read-only that holds (0.64 saved over a mode 444 file); namespaced metadata keys kept stable; a host-page event when the design changes. Official PDM and an external PLM must coexist. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (15 Dec) | **Could meet** read-only and metadata now (PRs A1, A3). Approved-origin network is #21771 and #17343, not ours. Coexisting fits the off-by-default toggle. |
| l3gitpanda | A published server image; one token per server, SSO at the proxy; a browser tab joining an agent's session. | [#33067](https://github.com/tangency-labs/solidcraft/issues/33067), [#19265](https://github.com/tangency-labs/solidcraft/pull/19265) | **Meets** the token and proxy sign-in (`--auth proxy`). The image is #19265. The browser tab link is his fork's work, not ours. |
| emuxtal | MCP agents drive an open browser tab live. | [#33067](https://github.com/tangency-labs/solidcraft/issues/33067) | Not ours. Our live-sessions design would carry it, but it's networking. |
| Andys-3D-World | Single user: a project panel, no second program to keep open, a version on every save with restore that keeps the current state, plain files in an iCloud folder, previews. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (9 Dec) | **Could meet** with a local version store (B3) that needs no server. #32742's folder Hub covers the panel. |
| mix3d, acebear17, raykholo | Built-in, boring sync for one person on several machines; local disks and shares just work; behave correctly on synced cloud folders. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) | Partly. Our server is the team answer; the one-person case is the local version store plus #32742's folder source. |
| ocpistol-bec, marcbritten (FoundryPDM) | Server, desktop client, thin plugin; insert from the PDM into assemblies; custom properties for ERP. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) | Same shape as ours. Insert from the Hub is built. Properties wait for B6. |
| mirkothepirko, MisterMakerNL | Custom properties beyond part number; a part-number generator; agents that can check out and fill metadata with the user's OK. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799), [#32742](https://github.com/tangency-labs/solidcraft/pull/32742) | **Meets** the agent part (the API and MCP act for one person with scopes). Properties and numbering aren't built. |
| FLG-Git-Code | Dated job packs, copy-a-job workflows, rename with references. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) | Not ours (File > Package, #30398, #23494). |
| Our own users | Fusion Teams parity; Git as the source of truth; LFS locks when a file is opened (a team setting); a Fusion add-in through the API. | our branches | **Meets** most on the fork. Upstream they ride on the waiting groups. |

## Where we clash, and how to resolve it

### PDM inside `serve`, or a separate app

**The clash.** bherbruck wants `serve` simple and expects teams, roles and permissions in a separate
PDM-style app. raykholo and acebear17 want the PDM off by default and separate. Today our Teams code
lives in `apps/solidcraft-cli/src/serve/teams/`, behind a `teams` Cargo feature that's **on by
default**, and Teams switches on by itself whenever `serve` runs with `--auth proxy` (unless
`--no-teams`).

**What I'd change.**

- The PDM becomes its own app: `apps/solidcraft-pdm`, a separate binary that uses `serve`'s HTTP,
  files and MCP pieces as a library. `solidcraft-cli serve` stays what #19199 made it: one folder,
  one token, MCP. Nothing PDM-related is compiled into the CLI or the desktop app.
- Inside that app, Teams is still something you install and turn on. A plain `solidcraft-pdm` with
  no `--teams` is a versioned folder for one person; teams come only when the admin asks for them.
- The domain code (permissions, versions, reservations, Git) moves out of the HTTP routes into crates
  with no network code, so the app is thin and the logic is testable from the CLI and unit tests.

**What I'd argue for.** That the PDM app lives in this repository, not a separate one, because it
shares the design format, the geometric compare, the MCP server and the release cadence, and
FoundryPDM's experience ("the versions were moving so fast that I couldn't keep up") is exactly what
happens to a PDM outside the tree. If bherbruck prefers a separate repository, the crates still split
the same way; only the app moves.

### Teams roles vs Creator, Worker and Viewer

**The clash.** Smaller than it looks. Our team roles are `manager`, `creator`, `worker` and `viewer`,
named after #7684 on purpose. #7684's `Access` is about one shared design in a live session; ours is
about a team's folders. We also have server roles (`admin`, `auditor`, `user-manager`), and each team
can redefine what a role may do (`abilities`).

**What I'd change.** Use #7684's role names and its Viewer allow-list unchanged once it lands, and
make `manager` and the server roles explicitly PDM-only, documented as a layer above #7684 rather
than a fourth live-session role. Per-team ability tables stay in the PDM app.

**What I'd argue for.** `may_edit_shared` on #7684, beside `may_present` (live-sessions.md has the
reasoning), and only once CamWight picks live co-editing up again.

### Server versions vs RFC 0022's item folders and in-file revisions

**The clash.** Three ideas of history:

- Ours: every explicit save to the server is a numbered version, stored by content hash under the
  server's state folder. The design stays a plain file where it was.
- raykholo's: an item is a folder (`Bracket.sc`, `item.toml`, `revisions/A/`, `files/`,
  `outputs/`), and only released revisions are frozen there. Versions are the full history.
- SamD98's #16388 and #5647: revisions inside the design file.

**What I'd change.**

- Keep our versions as raykholo's "versions" (every check-in), and add **released revisions** as his
  "revisions": releasing version 7 as revision B writes it into `revisions/B/` in the item's folder,
  and retention never prunes a released one. That's gpokhark's "milestones that aren't pruned" too.
- Properties live in `item.toml` beside the design, using the same keys as the design's metadata
  (#30509's part number and revision included), so an item still makes sense without the server.
- Make the item folder an option on the version store, not a rewrite: projects that are plain folders
  of designs (Git repositories, #32742 folder projects) keep working as they are.

**What I'd argue for.** That versions beside the file and revisions inside it don't compete. History
beside the file is what a team server and Git need (a reviewer can diff and prune it without opening
designs); history inside the file is what one person with no server wants. Both can land; the Hub
shows whichever a source has.

### The Hub vs #32742 and the Parts Library

**The clash.** Our Hub panel is Acidpix's earlier prototype wired to our server, with versions,
reservations, compare, Opened by and where-used on top. #32742 is his newer, folder-only panel that
replaces the Parts Library, with its own `Source` trait in `crates/ui-egui/src/hub/source/`.
Nateaúx wants one directory view; daggerdude42 wants everything to merge into the Parts Library.

**What I'd change.** Drop our panel from the upstream track completely. Upstream, our server is one
`SourceType` behind #32742's trait, and our extras (versions, reservations, presence) are capabilities
on that trait (#32742 already reserves `Caps::versions` and names `new_version` and `restore` as the
calls it expects). Before that, the trait moves out of the UI crate so a source has no egui in it
(PR A6), which also lets Nateaúx's view or any other host the same sources.

**What I'd argue for.** Nothing, beyond offering Acidpix the move of the trait. His panel is the
upstream UI; we're a backend.

### Network features vs the freeze

**The clash.** Almost everything we built opens a socket: the server, sign-in, Git, presence.
bherbruck has frozen new network features and plugin-API growth until he decides.

**What I'd change.** Split so that the network is the last, thinnest layer:

- The client crate is sans-IO: it builds requests and reads replies, and the app supplies the
  transport. It's testable with recorded replies and opens no sockets.
- The version store, reservations, permissions resolver and Git conflict rules are plain libraries
  with CLI entry points.
- Only the server app, its routes, sign-in and the app's transports wait for the decision.

**What I'd argue for.** That the no-socket layers can land before the decision, since they don't
choose a network design. That's still his call, so they're in their own group (B) and nothing in it
opens before he says so.

### Git vs a Git-friendly format first

**The clash.** lptr is right that Git with today's zipped design format balloons repositories and
can't merge. Our Git sync commits binary designs (through LFS when `.gitattributes` says so) and
never merges, it keeps both and lets someone choose.

**What I'd change.** Nothing in the design; it already never merges binaries and already uses LFS.
I'd say plainly in each Git PR that it doesn't need #626 and gets better with it (smaller diffs, a
real three-way merge in place of the chooser).

**What I'd argue for.** Git behind the server is useful before #626, because teams that already keep
designs in Git (Partshelf, our own users) need history, locks and review now, and LFS keeps repository
size sane.

## The layers, and where our code mixes them today

The target, from the bottom up. None of the new crates may depend on egui, eframe, winit, wgpu or rfd,
and all of them build for `wasm32-unknown-unknown`.

| Layer | Crate (proposed) | What it holds | Network |
|---|---|---|---|
| Model | `crates/pdm-model` | The wire types: item, version, reservation, presence, abilities, error codes, pages. One definition, used by the server, the client and the OpenAPI drift test. | none |
| Domain | `crates/pdm-access`, `crates/pdm-store` | The permissions resolver; the version store with reservations, retention and released revisions. | none |
| Client | `crates/pdm-client` | Sans-IO client: requests out, replies in, paging and ETags, sign-in as state machines (PKCE, device flow). | supplied by the app |
| View state | `crates/hub-view` | What to show (rows, badges, "Read-only for you: reserved by Ann") and which actions are allowed, each with its reason when it isn't. Actions in, client requests out. | none |
| Source | `crates/hub-source` | #32742's `Source` and `SourceType` traits, moved out of the UI crate, plus our server source built on `pdm-client`. | through the client |
| UI | `crates/ui-egui`, `apps/solidcraft-web` | Draw the view state, send actions. Nothing else. | none |
| App | `apps/solidcraft`, `apps/solidcraft-web`, `apps/solidcraft-pdm` | Transports (`ureq`, `fetch`), keychain, the server's HTTP routes. | yes |

`cargo xtask layers` needs a line for each new crate; the model and domain crates sit with `io`, the
client and view state with `engine`, so nothing below L5 learns about a panel.

Where today's code puts logic in UI code, and the slice that fixes each (the slices are in the PR
list):

| Where | What's mixed in | Fixed by |
|---|---|---|
| `crates/ui-egui/src/teams/hub.rs` (1,562 lines, `Adapter`) | Turning server listings into nodes, pruning stale children, the scan of topology, version names, running mutations and polling compare jobs. All of it is logic with an `egui::Context` passed through. | B9, B10 |
| `crates/ui-egui/src/teams.rs` (`holds_reservation`, `release_after_save`, `can_open_bound`, `preview_only`, `preview_blocks`, `remote_refresh`, `presence`) | Reservation and read-only policy, the release-on-save rule, presence heartbeats. | B9 (policy), B10 (heartbeats as client state) |
| `crates/ui-egui/src/hub/details.rs` (`access`, `reservation_buttons`) | Which buttons show and what the Access row says, worked out from abilities in the drawing code. | B9 |
| `crates/ui-egui/src/hub/items.rs` (`menu_items`, `picked`) | Which menu items are enabled and why, for example "insert into an assembly is off because…". | B9 |
| `crates/ui-egui/src/parts_library/provider.rs` (`Controller`) | Already UI-free (source switching, stale replies, paging), but it lives in the UI crate. | B9 moves it to `hub-view` |
| `crates/ui-egui/src/review_pins/server.rs` | Comment calls to the server made from UI code. | B7 (calls), later UI list (pins) |
| `apps/solidcraft/src/team_accounts.rs` (1,871 lines) | The whole desktop client: HTTP, OAuth PKCE, the token vault, the remote-file registry. The web app has a second client in `apps/solidcraft-web/src/server.rs` and `teams/`. | B7, B8, C19 (one client, two transports) |
| `apps/solidcraft-cli/src/serve/teams/mod.rs` (2,257 lines) and `versions.rs` | Domain rules and HTTP routing in the same functions, so the rules can only be tested through HTTP. | B2, B3, B4 pull the rules out; C routes call them |
| #32742's `crates/ui-egui/src/hub/source/` | The source traits live in the UI crate. | A6 |

The fork gets the same refactors as they're cut, so the fork's panels become the thin layer too and
a different panel can replace ours without touching the logic.

## The PR list

Titles follow the pen PRs: an area, a colon, then what someone gets, in a plain sentence. Every body
has Change, `Changes a default:`, Validation (named tests and the exact commands), Screenshots (or
"None. Nothing visible changes."), and Integration status (base commit, what it overlaps).

Sizes are rough added lines including tests, from our branches. "Network" means it opens a socket or
adds a route; "Plugin API" means it grows what plugins can call. Both are frozen.

### A. What upstream can take now

No network, no UI, no plugin API, and nothing that picks a cloud or versioning design.

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| A1 | Save: a design whose file is read-only on disk is refused instead of replaced | The save path checks the target's write permission before the atomic rename, and fails with "read-only on disk" instead of replacing the file. Autosave recovery still works. | an issue for it (OmniaGit only reported it in #24799) | no / no | OmniaGit, acebear17, CamWight's "lock files", every external PDM | **yes**: a mode 444 file used to be replaced on save; now the save fails and says why | ~150 | `chmod 444 part.solidcraft`, `solidcraft-cli run edit.json --out part.solidcraft` fails; new io test on Linux, macOS and Windows |
| A2 | Files: a folder scope can hold read-only and denied folders | `PathScope` in `crates/io/src/vfs.rs` gains read-only and denied folders, reached only by the module's own reads. From `13fb3d4ca6`, `46b5ce779a`, `4f631b0b34`. | none | no / no | agents scoped to a folder (MCP), later a served folder | no | ~250 | unit tests in `vfs.rs` |
| A3 | Metadata: a PDM's namespaced keys in the design's metadata survive save, insert and Package | Tests that pin `com.example.*` keys through save, reopen, insert as a component and File > Package, and a doc section promising they stay stable. | #30509 merged | no / no | OmniaGit, raykholo, mirkothepirko | no | ~120 | the new tests; `document.metadata.set` over the control channel |
| A4 | Compare: what was added, removed or changed between two designs, by surface | `crates/engine/src/version_compare.rs`: reads the preview meshes in two designs, matches bodies by name then shape, marks each piece unchanged, added, removed or changed. Library only. From `3c05963765`, `37fba34538`. | none; complements #7683 (feature-level compare) | no / no | #18151's "clear comparison", gpokhark, Andys, PDM review | no | ~700 | unit tests with analytic boxes and cylinders |
| A5 | CLI: `solidcraft-cli compare` prints what changed between two designs | `solidcraft-cli compare a.solidcraft b.solidcraft [--json]`, with a time limit. | A4 | no / no | anyone reviewing a change, agents | no | ~150 | run it on two saves of the sample design |
| A6 | Hub: the source interface moves out of the UI crate | Moves #32742's `Source`, `SourceType`, `Caps`, `Tree` and `SourceContext` into `crates/hub-source` with no egui, unchanged. The panel imports them. | #32742 merged; Acidpix's agreement | no / no | Acidpix, Nateaúx, daggerdude42, anyone writing a source | no | ~300 moved, ~50 new | `cargo xtask layers`, #32742's own tests unchanged |

### B. PDM core with no sockets: waits for bherbruck's decision on where the PDM lives

These don't open a socket or add a route, but they're PDM code, and versions are parked under the
"Cloud, sync and collaboration" milestone. None opens until he's said where the PDM goes. Each is
driven from the CLI or tests.

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| B1 | PDM: one crate for the types a PDM server and its clients share | `crates/pdm-model`: items, versions, reservations, presence, abilities, error codes, pages, with serde and the caps on every list and string. | decision | no / no | every later slice | no | ~600 | round-trip tests against `tests/fixtures/teams/*.json` |
| B2 | PDM: access is inherited from the level above unless set lower down | `crates/pdm-access`: the resolver from permissions.md (levels, role entries, shares that only add, deny, stop inheriting, server roles beside the chain) and its explain output. From `4de751adcc` and `resolve_tests.rs`. | B1 | no / no | bherbruck's "roles and permissions in the PDM app", CamWight's folder locks | no | ~850 | `resolve_tests.rs`; `solidcraft-pdm access explain --as ann teams/x/y.solidcraft` |
| B3 | PDM: a folder keeps every explicit save as a numbered version | `crates/pdm-store`: content-hash storage, numbered versions with author and note, list, read, make current as a new version (never destructive). `solidcraft-pdm versions list/show/restore` on a local folder, no server. | B1 | no / no | #2995 and #3002 (free since #9392 closed), Andys, gpokhark, acebear17 | no | ~700 | CLI on a temp folder; store tests |
| B4 | PDM: a reservation stops anyone else saving over a file | Reserve, release, break (with an audit line), refused save naming who and since when, a holder that can be a session, expiry after a team-set time. | B2, B3 | no / no | CamWight, acebear17, THINK993, DukeyAir | no | ~400 | store tests; `solidcraft-pdm reserve` then a refused `versions save` |
| B5 | PDM: retention never prunes a released revision, the current version or one in use | Admin retention by count and age, sparing current, open, pinned by an insert, and released versions. Every prune audited. | B3 | no / no | gpokhark's milestones, admins | no | ~300 | store tests with a fake clock |
| B6 | PDM: an item can keep its properties and released revisions in its own folder | Optional item-folder layout from RFC 0022: `item.toml` with the design's metadata keys (part number and revision as #30509 writes them), `revisions/<rev>/` written on release, `files/` and `outputs/` left to the user. | B3, B5, #30509 | no / no | raykholo, CamWight's states, mirkothepirko | no | ~400 | CLI release on a temp folder, then read `item.toml` |
| B7 | PDM client: a client crate that talks to a PDM server without doing the network itself | `crates/pdm-client`, sans-IO: each call builds a request and reads the reply into `pdm-model` types, with paging, ETags and error codes. Includes comments for review pins. | B1 | no (the app supplies transport) / no | the fork's apps, Python-less integrators in Rust | no | ~900 | tests against recorded replies; no sockets |
| B8 | PDM client: sign-in from an outside app as a state machine | PKCE and device flow as state machines in `pdm-client`: what to open, what to poll, what to store. The keychain stays in the app. From `team_accounts.rs` and `hub-api`. | B7 | no / no | the desktop and web apps, add-ins for other CAD programs | no | ~500 | tests driving both flows with recorded replies |
| B9 | Hub: a view state that says what to show and which actions are allowed | `crates/hub-view`: listings to rows, badges, the Access line, every action with enabled or a reason, reservation and release-on-save rules. Moves the logic out of `teams/hub.rs`, `teams.rs`, `hub/details.rs`, `hub/items.rs`, and moves `parts_library/provider.rs`'s `Controller`. | B7, A6 | no / no | Acidpix, Nateaúx, any directory view | no | ~900 | view-state tests with no UI: "reserved by Ann" gives Save disabled with that reason |
| B10 | Hub: long jobs and presence as client state, not panel code | Compare jobs, mutations and presence heartbeats as state machines in `hub-view` (from `Adapter::poll_mutation`, `poll_compare`, `teams::presence`). | B9 | no / no | same | no | ~400 | tests with a fake clock |

### C. Waits for bherbruck's networking decision

Everything here opens a socket, adds a route or ships a server. When it does go, #28982 is either
replaced by C1 to C3 or rebased under them; that's his choice.

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| C1 | PDM server: a separate `solidcraft-pdm` app that serves a versioned folder | The app, built on `serve`'s HTTP and files as a library. Versions over HTTP for one person; no teams. `serve` is untouched. | B3, #28982's decision | **yes** / no | bherbruck (simple `serve`), raykholo (own app), Andys | no (new binary) | ~800 | `curl` save, list, read a version; integration tests |
| C2 | PDM server: several people sign in through the proxy in front of it | Users from the access file and proxy headers, one token per server for agents. From `2bd365c3c7`, `cddc2cfa16`, `be8e31de63`. | C1 | **yes** / no | l3gitpanda (SSO at the proxy) | no | ~900 | `serve_teams_verify`-style tests with proxy headers; `curl -H` |
| C3 | PDM server: teams and projects, turned on with `--teams` | Teams, members, projects, homes, through B2. Off unless the admin passes `--teams`. | C2, B2 | **yes** / no | our users, bherbruck's PDM app | no | ~1,200 | `curl` to create a team and project; tests |
| C4 | PDM server: shares that only add access, approved per team | Shares to people, groups and teams; team approval; links with passwords and limits. | C3 | **yes** / no | our users | no | ~700 | tests; `curl` |
| C5 | PDM server: trash and an audit log | Restore from trash, an append-only audit log with caps. | C3 | **yes** / no | admins, acebear17's backup ask | no | ~400 | tests |
| C6 | PDM server: versions and reservations for teams | B3 and B4 behind routes, with a note per version and `X-SolidCraft-Version`. | C3, B4 | **yes** / no | CamWight's two buttons, everyone above | no | ~600 | `curl` and the Python client |
| C7 | PDM server: compares run as background jobs with a time limit | A4 behind a job queue with progress, cancel and caps. | C6, A4 | **yes** / no | reviewers on a team | no | ~400 | `curl` start, poll, cancel |
| C8 | PDM server: who has a file open, and which designs use it | Presence (Opened by) and where-used. | C6 | **yes** / no | Andys' "open on my other Mac", THINK993's where-used | no | ~500 | tests with two clients |
| C9 | PDM server: outside apps sign in with a browser and get a token per device | PKCE and device flow on the server, scopes, revoke. | C2, B8 | **yes** / no | add-ins, the desktop app | no | ~1,000 | the Python client's sign-in; tests |
| C10 | PDM API: the server publishes its OpenAPI file, checked against the code | `docs/api/openapi.json` served by the server, a drift test that fails when a route or field changes without it. | C6 | **yes** / no | integrators (OdooPLM, FoundryPDM, Partshelf) | no | ~600 code (+ the generated spec) | `cargo test api_spec` |
| C11 | PDM API: a Python reference client and a guide for writing a client | `examples/plugin-client/` and the guide (renamed: it's for outside apps, not SolidCraft plugins). | C10 | **yes** / no | integrators, our Fusion add-in | no | ~1,200 | `integration_test.py` against a test server |
| C12 | PDM Git: link a team to a Forgejo or Gitea organisation, and a project to a repository | Host config (`--git FILE`, secrets read from files), link and unlink, import a host as teams and projects (preview first, deletes nothing). | C3 | **yes** / no | DukeyAir, lptr, our users | no | ~800 | tests against recorded host replies; a local Forgejo in CI is optional |
| C13 | PDM Git: sync sends saved versions as commits, and pull brings commits back as versions | Explicit sync (never forced), pull on a timer and by webhook, authors kept. | C12, C6 | **yes** / no | same | no | ~900 | tests with a bare local repository |
| C14 | PDM Git: when both sides changed a file, both are kept until someone chooses | Conflict and held states, keep mine, take theirs, keep both. | C13 | **yes** / no | acebear17's "nothing overwritten" | no | ~500 | tests |
| C15 | PDM Git: LFS files, and reservations mirrored as LFS locks | LFS when `.gitattributes` says so; reserve takes the LFS lock, and an option to take it when a file is opened. | C13, B4 | **yes** / no | DukeyAir's lock question, our users | no | ~400 | tests with `git lfs` and a fake lock server |
| C16 | PDM Git: a change can go to a review branch and be merged as a pull request | Review branches and PRs on the host, the review list in the API. | C13 | **yes** / no | our users, THINK993's change actions | no | ~800 (in progress) | tests with recorded host replies |
| C17 | Packaging: a PDM server image and a guide to install it, separate from `serve`'s | Reworks #19265's server stage into a `solidcraft-pdm` image and profile; `serve`'s image unchanged. | C1 | **yes** / no | l3gitpanda, raykholo ("not only Docker" is a later installer) | no | ~300 | the smoke test bherbruck ran on #19265 |
| C18 | Desktop and web: the PDM client gets its transports | `ureq` on the desktop, `fetch` on the web, under `pdm-client`; the keychain in the app. Replaces `team_accounts.rs` and the web's second client. No UI. | B7, B8, C9 | **yes** / no | the apps | no | ~400 | tests with a local test server |
| C19 | Hub: a PDM server as a source for the Hub | A `SourceType` in `hub-source` built on `pdm-client`, with `Caps::versions` and the reservation and presence capabilities. No panel change: #32742's panel shows it. | A6, B9, C18 | **yes** / no | Acidpix ("built for new connectors"), our users | no | ~500 | source tests with recorded replies |

### D. Plugin API: frozen, bherbruck approves each one

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| D1 | Plugins: a plugin hears when a design is opened, saved and closed | Document events for plugins, with the design's path and metadata, on desktop and (with RFC 0002 phase 5) web. | his approval | no / **yes** | raykholo's thin plugin, OmniaGit's host-page event | no | ~300 | a test plugin logging events |
| D2 | Plugins: a plugin can open a design read-only and hold a lock on a file | Open read-only, and a lock call on a granted file, the save refusing a file someone else holds. Builds on A1 and #25452. | A1, his approval | no / **yes** | OmniaGit, satoshimiyagawa (#25452), raykholo | no | ~400 | a test plugin |

Network to a user-approved origin (#17343, #21771) and running an approved program (#30507) are other
people's PRs; we'd test and support them, not duplicate them.

**That's 37 PRs**: 6 now, 10 waiting on where the PDM lives, 19 waiting on the networking decision,
and 2 on plugin-API approval.

### Not in the list

- **Live sessions** (hub-live) stay a design. They need #7683 to #7685 and CamWight's resumption,
  and they're networking. When he resumes, `may_edit_shared` on #7684 and the server as a `Link` host
  on #5184 are the two things to offer.
- **The web portal and admin console** (`apps/solidcraft-web/src/teams/`) are UI; see the next list.
- **`serve` itself** (#28982, #19199, #19264, #19265) is already upstream as drafts and is
  bherbruck's to decide.

## Later: UI, once upstream picks a direction

Our fork keeps all of this for our own users. Upstream, each becomes a small PR on whatever panel
upstream picks, drawing `hub-view` state and nothing more:

1. The server source's sign-in and account settings.
2. The Versions tab: list, open read-only, make current, with a confirm when it would replace unsaved
   edits (gpokhark).
3. Reserve, Release and Break, and the "Read-only for you: reserved by Ann" line.
4. Release reservation when saving, in the File menu.
5. A note field in the Save dialog.
6. The compare viewer: side by side and overlaid, with the legend.
7. Opened by in the title bar and the details card; where-used.
8. Insert from the Hub (menu and drag), on top of #32742's insert.
9. A read-only mark on a design A1 refused to save.
10. Notifications (a reservation broken, a share approved).
11. Review pins kept on the server.
12. The review list and Git sync state.
13. The web portal and admin console, and the Data panel.
14. The panel and start-page extension point DukeyAir asked for (UI and plugin API together).
15. Live-session presence and Workers' proposals.

## Integration approach

A proposal for me to approve step by step. Nothing gets posted from this plan.

1. **Answer raykholo on #24799** with the list he asked for (the appendix), and say in two lines that
   we have a working PDM server shaped the way he described, that we'd offer it as the separate app
   and not inside `serve`, and that it's on our fork for anyone to try. That's input to bherbruck's
   community talk, not a request, and it's the one comment I'd post first.
2. **A1 first.** Search for an existing issue about saving over a read-only file; if there isn't one,
   open it with OmniaGit's repro, then claim it with a draft PR (per CONTRIBUTING). It's the smallest
   slice, it has a default change to argue about on its own, and three groups in #24799 want it.
3. **A4 and A5 next.** Before claiming, ask CamWight on #7683 whether he'd like the geometric compare
   beside his feature-level one, since a reviewer will ask how they relate. Link #18151.
4. **A2 and A3** when A1 is in review: both small, no discussion needed. A3 waits for #30509.
5. **A6 after #32742 merges**, and only with Acidpix: offer it in a comment on #32742 once it's in, and
   credit him as co-author on the move.
6. **Group B when bherbruck posts on #28982.** If he says the PDM is a separate app, open B1 and B2
   together, then B3 with a claim on #2995 and #3002 (free since #9392 closed), asking him on #2995
   first because he parked versions with the cloud milestone. Then the rest of B in order.
7. **Group C after his networking decision**, two or three at a time, in the order listed, each
   waiting for the one it depends on. Close or rebase #28982 then, as he prefers.
8. **Group D** only when he asks for plugin-API proposals; D1 first.
9. **One topic per PR, no stacks over two deep**, like the pen PRs. Every PR's Integration status
   names the base commit and the slices it overlaps, and the fork merges each one back as it lands so
   the fork and upstream don't drift.

## Open questions

1. **Separate app or flag?** I'm proposing `apps/solidcraft-pdm` as its own binary. The alternative is
   `serve --pdm` with the `teams` feature off by default. Which do you want to pitch?
2. **Post the plugin-needs list on #24799 now?** It's a comment with no code, and raykholo asked for
   it, but it's the first public sign of the PDM.
3. **Versions before the cloud decision?** B3 would answer #2995 and #3002 without a server, but
   bherbruck parked versions. Ask him on #2995, or wait for his post on #28982?
4. **Released revisions in item folders.** Adopting RFC 0022's layout for released revisions only
   (B6) is my proposal. Should the server use the item folder for everything instead?
5. **Git upstream at all, before #626?** Or keep Git behind the server on the fork until the format
   is Git-friendly, and offer it then?
6. **#28982.** Keep it open as the base for group C, or close it when C1 opens so there's one track?
7. **Acidpix.** Co-author A6 with him, or ask him to do the move himself and only review it?
8. **Part numbers.** Several people asked for a part-number generator. Do we want to build one as a
   PDM slice, or leave it to plugins on top of A3 and B6?

## Appendix: what a PDM plugin needs from SolidCraft

The list raykholo asked for on #24799, drafted from building our own client. Each line says whether
SolidCraft has it today.

1. **Reach the PDM.** Talk to a local sync client or a user-approved server. Not today: plugins have
   no network. #21771 and #17343 (approved origins) or #30507 (an approved program) would do it.
2. **Know which open design is which item.** A stable link from an open document to the PDM's record.
   Partly: namespaced keys in `document.metadata` work (OmniaGit tested them); they need a promise
   that they stay stable (A3).
3. **Hear when a design is opened, saved and closed.** For check-in on save and "who has it open".
   Not today for plugins (D1); the control channel has `design.changed`.
4. **Open a design read-only, and have read-only hold.** For checked-in files and old versions. Not
   today: a mode 444 file is replaced on save (A1, D2).
5. **Hold a lock.** So a checked-out file can't be saved by someone else's session. #25452 asks for a
   lock API (D2).
6. **Insert a file as a component.** Commands do this already, given a file in a granted folder.
7. **Read a design's preview without opening it.** For thumbnails in a PDM browser. Partly: the
   picture is in the file; a documented way to read it from the CLI would help.
8. **Where-used.** `component.links` covers a design's own links; reverse lookup is the PDM's job.
9. **A place to show the PDM.** A panel or start-page section a plugin fills (DukeyAir's ask). Not
   today, and it's UI.
10. **The same plugin on web.** RFC 0002 phase 5; OmniaGit needs it for PLMs with a web interface.
