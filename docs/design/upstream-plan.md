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
- **The underlying blocks aren't PDM.** Sign-in and device tokens (with an invite for a host's
  friends), presence, locks and reservations, session ordering and its journal, and the UI-free
  client are shared blocks that the PDM uses. They work with the PDM switch off, for friends hosting
  a co-editing session on their own machines, with no PDM data on disk. See
  [Shared blocks](#shared-blocks-and-what-the-pdm-switch-turns-on).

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
| Andys-3D-World | Single user: a project panel, no second program to keep open, a version on every save with restore that keeps the current state, plain files in an iCloud folder, previews. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) (9 Dec) | **Could meet** with a local version store (B4) that needs no server. #32742's folder Hub covers the panel. |
| mix3d, acebear17, raykholo | Built-in, boring sync for one person on several machines; local disks and shares just work; behave correctly on synced cloud folders. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) | Partly. Our server is the team answer; the one-person case is the local version store plus #32742's folder source. |
| ocpistol-bec, marcbritten (FoundryPDM) | Server, desktop client, thin plugin; insert from the PDM into assemblies; custom properties for ERP. | [#24799](https://github.com/tangency-labs/solidcraft/issues/24799) | Same shape as ours. Insert from the Hub is built. Properties wait for B8. |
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

- `solidcraft-cli serve` stays what #19199 made it: one folder, one token, MCP.
- Underneath sits a small host server built only from shared blocks (sign-in and device tokens,
  invites, presence, locks, session ordering). It's what friends use to co-edit a design on one of
  their machines, and it has no PDM in it.
- The PDM is a switch on that host: `--pdm`, or a separate `solidcraft-pdm` binary if bherbruck
  prefers. The switch turns on Teams, permissions, versions, Git and the admin surface, and nothing
  PDM-related is compiled into the CLI or the desktop app without it. It never turns the shared
  blocks on or off, since the host needs them either way.
- Inside the PDM, Teams is still something you turn on. With `--pdm` and no `--teams` it's a
  versioned folder for one person; teams come only when the admin asks for them.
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
| Model | `crates/host-model` (shared), `crates/pdm-model` | Shared: people, devices, tokens, presence, locks, session ids, error codes, pages. PDM: items, versions, abilities, teams. One definition each, used by the server, the client and the OpenAPI drift test. | none |
| Shared blocks | `crates/host-auth`, `crates/host-presence`, `crates/host-locks`, `crates/host-session` | Sign-in, device tokens and invites; presence; locks with a person or a session as holder; session ordering and journal. No PDM, no Teams. | none |
| Domain | `crates/pdm-access`, `crates/pdm-store` | The permissions resolver; the version store with reservations (on `host-locks`), retention and released revisions. | none |
| Client | `crates/host-client` (shared), `crates/pdm-client` | Sans-IO clients: requests out, replies in, paging and ETags. The host client does sign-in, presence, locks and sessions; the PDM client adds versions, teams, Git and review on top. | supplied by the app |
| View state | `crates/hub-view` | What to show (rows, badges, "Read-only for you: reserved by Ann") and which actions are allowed, each with its reason when it isn't. Actions in, client requests out. | none |
| Source | `crates/hub-source` | #32742's `Source` and `SourceType` traits, moved out of the UI crate, plus our server source built on `pdm-client`. | through the client |
| UI | `crates/ui-egui`, `apps/solidcraft-web` | Draw the view state, send actions. Nothing else. | none |
| Server | `crates/host-server` (shared) | The small host server; the PDM's routes are added to it by the PDM switch. | yes |
| App | `apps/solidcraft`, `apps/solidcraft-web`, `apps/solidcraft-pdm` | Transports (`ureq`, `fetch`), keychain, the server's HTTP routes. | yes |

`cargo xtask layers` needs a line for each new crate; the model, shared-block and domain crates sit
with `io`, the clients and view state with `engine`, so nothing below L5 learns about a panel. It
also gets one new rule: no `host-*` crate may depend on a `pdm-*` crate.

Where today's code puts logic in UI code, and the slice that fixes each (the slices are in the PR
list):

| Where | What's mixed in | Fixed by |
|---|---|---|
| `crates/ui-egui/src/teams/hub.rs` (1,562 lines, `Adapter`) | Turning server listings into nodes, pruning stale children, the scan of topology, version names, running mutations and polling compare jobs. All of it is logic with an `egui::Context` passed through. | B14, B15 |
| `crates/ui-egui/src/teams.rs` (`holds_reservation`, `release_after_save`, `can_open_bound`, `preview_only`, `preview_blocks`, `remote_refresh`, `presence`) | Reservation and read-only policy, the release-on-save rule, presence heartbeats. | B14 (policy), B12 (heartbeats as host-client state) |
| `crates/ui-egui/src/hub/details.rs` (`access`, `reservation_buttons`) | Which buttons show and what the Access row says, worked out from abilities in the drawing code. | B14 |
| `crates/ui-egui/src/hub/items.rs` (`menu_items`, `picked`) | Which menu items are enabled and why, for example "insert into an assembly is off because…". | B14 |
| `crates/ui-egui/src/parts_library/provider.rs` (`Controller`) | Already UI-free (source switching, stale replies, paging), but it lives in the UI crate. | B14 moves it to `hub-view` |
| `crates/ui-egui/src/review_pins/server.rs` | Comment calls to the server made from UI code. | B13 (calls), later UI list (pins) |
| `apps/solidcraft/src/team_accounts.rs` (1,871 lines) | The whole desktop client: HTTP, OAuth PKCE, the token vault, the remote-file registry. The web app has a second client in `apps/solidcraft-web/src/server.rs` and `teams/`. | B11, B12, C19 (one host client, two transports), B13 |
| `apps/solidcraft-cli/src/serve/teams/mod.rs` (2,257 lines) and `versions.rs` | Domain rules and HTTP routing in the same functions, so the rules can only be tested through HTTP. | B3, B4, B5, B6, B9 pull the rules out; C routes call them |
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

### Shared blocks, and what the PDM switch turns on

Some of what we built isn't PDM at all. Friends hosting a co-editing session on their own machines
need sign-in, presence, locks and a session that puts changes in order, and they need none of Teams,
permissions, versions, Git or an admin page. So those pieces are **shared blocks**: crates the PDM
uses, not parts of it.

| Shared block | Crate (proposed) | What it does | Slices |
|---|---|---|---|
| Common types | `crates/host-model` | People, devices, tokens, presence, locks, session ids, error codes, pages. | B1 |
| Sign-in and device tokens | `crates/host-auth` | A token per device, stored hashed, revocable; an invite code or share link a host hands friends, which becomes a device token when it's used; PKCE and device flow as client-side state machines. | B11, C10 |
| Presence | `crates/host-presence` | Who's connected, what they have open, heartbeats and expiry. | B9, C1 |
| Locks and reservations | `crates/host-locks` | Who holds a file or a design and until when. The holder can be a person or a session; breaking one asks a policy the caller supplies. | B5, C1 |
| Session ordering and journal | `crates/host-session` | Puts members' changes in one order, keeps an append-only journal so a restart replays it, and says when a change made on an old base still applies. | B10, C1 |
| Client | `crates/host-client` | The sans-IO client for all of the above. | B12, C19 |
| Host server | `crates/host-server` | A small server that hosts one design or one folder, built from the blocks above. The app can embed it ("host this design for friends") or run it as `solidcraft-cli host`. | C1 |

The rules that keep them shared:

- **No `host-*` crate depends on a `pdm-*` crate, on Teams or on the `teams` feature.** `cargo xtask
  layers` gets a rule that fails the build if one does, and the host server has a test that builds and
  runs it with every PDM feature off.
- **Hosting writes no PDM data.** A friends' session keeps its tokens and journal in memory or in the
  app's own data folder, never in the design's folder and never in a PDM state folder. A test checks
  that hosting a design leaves its folder byte for byte unchanged except for the design itself.
- **The PDM switch turns on PDM features, not blocks.** `--pdm` (or the separate `solidcraft-pdm`
  binary, if bherbruck prefers that) turns on Teams, permissions, versions, Git and the admin
  surface. Sign-in, presence, locks, sessions and the client are there either way, because the host
  server is built from them.
- **The PDM plugs its rules into the blocks.** Who may break a reservation comes from the resolver;
  where a lock lives comes from the version store. The blocks only ask, through a small trait, and
  answer with their own default for a friends' session (the host decides).

These blocks also serve upstream's live co-editing (#5184). Its first proposal had "one peer puts the
changes in order"; `host-session` is that peer's job, and `host-locks` with a session as holder is
what acebear17 and THINK993 asked for in RFC 0022 so check-out never blocks co-editing. When
CamWight's slices land, the blocks use #7684's roles and #7685's frames rather than their own, so
they help his work instead of competing with it. That's a better case for them upstream than "the PDM
needs them".

### B. Core with no sockets: waits for bherbruck's decision on where the PDM lives

These don't open a socket or add a route. The PDM slices wait because they're PDM code and versions
are parked under the "Cloud, sync and collaboration" milestone; the shared blocks wait because they
only make sense once he's said how hosting and co-editing should work. Each is driven from the CLI
or tests. **Shared block** marks the ones that don't depend on the PDM switch or Teams.

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| B1 | Host: one crate for the types a host and its clients share | **Shared block.** `crates/host-model`: people, devices, tokens, presence, locks, session ids, error codes, pages, with serde and caps on every list and string. | decision | no / no | friends' sessions, #5184, every later slice | no | ~350 | round-trip tests against `tests/fixtures/teams/*.json` |
| B2 | PDM: the types only a PDM needs | `crates/pdm-model`: items, versions, abilities, teams, on top of B1. | B1 | no / no | the PDM slices | no | ~300 | round-trip tests |
| B3 | PDM: access is inherited from the level above unless set lower down | `crates/pdm-access`: the resolver from permissions.md (levels, role entries, shares that only add, deny, stop inheriting, server roles beside the chain) and its explain output. From `4de751adcc` and `resolve_tests.rs`. | B2 | no / no | bherbruck's "roles and permissions in the PDM app", CamWight's folder locks | no | ~850 | `resolve_tests.rs`; `solidcraft-pdm access explain --as ann teams/x/y.solidcraft` |
| B4 | PDM: a folder keeps every explicit save as a numbered version | `crates/pdm-store`: content-hash storage, numbered versions with author and note, list, read, make current as a new version (never destructive). `solidcraft-pdm versions list/show/restore` on a local folder, no server. | B2 | no / no | #2995 and #3002 (free since #9392 closed), Andys, gpokhark, acebear17 | no | ~700 | CLI on a temp folder; store tests |
| B5 | Host: a lock says who holds a file or a design, and until when | **Shared block.** `crates/host-locks`: take, release, break, expiry, a holder that can be a person or a session, and a policy trait the caller supplies for who may break. Knows nothing about teams or versions. | B1 | no / no | friends' sessions, #5184, CamWight, acebear17, THINK993, DukeyAir | no | ~300 | lock tests with a fake clock |
| B6 | PDM: a reservation stops anyone else saving over a file | Wires B5 into the version store: a refused save naming who and since when, breaking through the resolver with an audit line, expiry after a team-set time. | B3, B4, B5 | no / no | CamWight's two buttons, acebear17 | no | ~150 | store tests; `solidcraft-pdm reserve` then a refused `versions save` |
| B7 | PDM: retention never prunes a released revision, the current version or one in use | Admin retention by count and age, sparing current, open, pinned by an insert, and released versions. Every prune audited. | B4 | no / no | gpokhark's milestones, admins | no | ~300 | store tests with a fake clock |
| B8 | PDM: an item can keep its properties and released revisions in its own folder | Optional item-folder layout from RFC 0022: `item.toml` with the design's metadata keys (part number and revision as #30509 writes them), `revisions/<rev>/` written on release, `files/` and `outputs/` left to the user. | B4, B7, #30509 | no / no | raykholo, CamWight's states, mirkothepirko | no | ~400 | CLI release on a temp folder, then read `item.toml` |
| B9 | Host: presence says who's here and what they have open | **Shared block.** `crates/host-presence`: join, heartbeat, leave, expiry, what each person has open, capped. | B1 | no / no | friends' sessions, #5184's presence, Andys' "open on my other Mac" | no | ~250 | tests with a fake clock |
| B10 | Host: a session puts everyone's changes in one order and keeps a journal | **Shared block.** `crates/host-session`: orders changes, checks whether a change made on an old base still applies, appends each to a journal that a restart replays. Uses #7683's compare and #7685's frames once they land; until then a plain change record. | B1, B5 | no / no | friends' sessions, #5184 ("one peer puts the changes in order") | no | ~600 | tests replaying a journal after a simulated crash |
| B11 | Host: a device signs in once and keeps its own token; friends join with an invite | **Shared block.** `crates/host-auth`: issue, hash, check and revoke a token per device; a one-time invite code or share link that becomes a device token; PKCE and device flow as client-side state machines. From `team_accounts.rs` and `hub-api`. | B1 | no / no | friends' sessions, the desktop and web apps, add-ins for other CAD programs | no | ~700 | tests driving each flow with recorded replies |
| B12 | Host client: a client crate that talks to a host without doing the network itself | **Shared block.** `crates/host-client`, sans-IO: sign-in, presence, locks and session calls build a request and read the reply, with paging, ETags and error codes. Presence heartbeats are client state here, not panel code. | B1, B11 | no (the app supplies transport) / no | friends' sessions, the fork's apps | no | ~600 | tests against recorded replies; no sockets |
| B13 | PDM client: versions, teams, Git and review calls on top of the host client | `crates/pdm-client`: the PDM's own calls, including comments for review pins, using B12 for sign-in and transport. | B2, B12 | no / no | the fork's apps, Rust integrators | no | ~500 | tests against recorded replies |
| B14 | Hub: a view state that says what to show and which actions are allowed | `crates/hub-view`: listings to rows, badges, the Access line, every action with enabled or a reason, reservation and release-on-save rules. Moves the logic out of `teams/hub.rs`, `teams.rs`, `hub/details.rs`, `hub/items.rs`, and moves `parts_library/provider.rs`'s `Controller`. | B13, A6 | no / no | Acidpix, Nateaúx, any directory view | no | ~900 | view-state tests with no UI: "reserved by Ann" gives Save disabled with that reason |
| B15 | Hub: long jobs as client state, not panel code | Compare jobs and mutations as state machines in `hub-view` (from `Adapter::poll_mutation` and `poll_compare`). | B14 | no / no | same | no | ~300 | tests with a fake clock |

### C. Waits for bherbruck's networking decision

Everything here opens a socket, adds a route or ships a server. When it does go, #28982 is either
replaced by C1 to C4 or rebased under them; that's his choice. **Shared block** marks the slices that
work with the PDM switch off.

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| C1 | Host: `solidcraft-cli host` lets friends open one design or folder with an invite | **Shared block.** `crates/host-server` and the CLI command: serves a design or folder, hands out invites, and runs presence, locks and a session for it. Keeps nothing on disk but the design. No Teams, no admin, no PDM data. The app embeds the same server later (UI list). | B5, B9, B10, B11, #28982's decision | **yes** / no | friends hosting co-editing, #5184, emuxtal and l3gitpanda's browser-tab case | no (new command) | ~700 | `solidcraft-cli host part.solidcraft --invite`, then `curl` join with the code; a test that the folder is unchanged |
| C2 | PDM server: `--pdm` turns a host into a versioned folder | The PDM switch on top of C1 (or the separate `solidcraft-pdm` binary): versions over HTTP for one person; no teams. `serve` is untouched. | C1, B4 | **yes** / no | bherbruck (simple `serve`), raykholo (own app), Andys | no (off unless asked for) | ~600 | `curl` save, list, read a version; integration tests |
| C3 | PDM server: several people sign in through the proxy in front of it | Users from the access file and proxy headers. From `2bd365c3c7`, `cddc2cfa16`, `be8e31de63`. | C2 | **yes** / no | l3gitpanda (SSO at the proxy) | no | ~900 | tests with proxy headers; `curl -H` |
| C4 | PDM server: teams and projects, turned on with `--teams` | Teams, members, projects, homes, through B3. Off unless the admin passes `--teams`. | C3, B3 | **yes** / no | our users, bherbruck's PDM app | no | ~1,200 | `curl` to create a team and project; tests |
| C5 | PDM server: shares that only add access, approved per team | Shares to people, groups and teams; team approval; links with passwords and limits. | C4 | **yes** / no | our users | no | ~700 | tests; `curl` |
| C6 | PDM server: trash and an audit log | Restore from trash, an append-only audit log with caps. | C4 | **yes** / no | admins, acebear17's backup ask | no | ~400 | tests |
| C7 | PDM server: versions and reservations for teams | B4 and B6 behind routes, with a note per version and `X-SolidCraft-Version`. Lock routes are C1's. | C4, B6 | **yes** / no | CamWight's two buttons, everyone above | no | ~500 | `curl` and the Python client |
| C8 | PDM server: compares run as background jobs with a time limit | A4 behind a job queue with progress, cancel and caps. | C7, A4 | **yes** / no | reviewers on a team | no | ~400 | `curl` start, poll, cancel |
| C9 | PDM server: which designs use a file | Where-used across a team's projects. Presence for team files is C1's, with the resolver deciding who sees whose name. | C7 | **yes** / no | THINK993's where-used | no | ~300 | tests |
| C10 | Host: outside apps sign in with a browser and get a token per device | **Shared block.** The server side of B11: the browser step, scopes and revoke. The browser step uses whatever sign-in the host has: an invite for friends, the proxy or Teams for a PDM. | C1, B11 | **yes** / no | add-ins, the desktop app, friends' sessions | no | ~800 | the Python client's sign-in; tests |
| C11 | PDM API: the server publishes its OpenAPI file, checked against the code | `docs/api/openapi.json` served by the server, a drift test that fails when a route or field changes without it. Host routes and PDM routes are tagged apart. | C7 | **yes** / no | integrators (OdooPLM, FoundryPDM, Partshelf) | no | ~600 code (+ the generated spec) | `cargo test api_spec` |
| C12 | PDM API: a Python reference client and a guide for writing a client | `examples/plugin-client/` and the guide (renamed: it's for outside apps, not SolidCraft plugins). | C11 | **yes** / no | integrators, our Fusion add-in | no | ~1,200 | `integration_test.py` against a test server |
| C13 | PDM Git: link a team to a Forgejo or Gitea organisation, and a project to a repository | Host config (`--git FILE`, secrets read from files), link and unlink, import a host as teams and projects (preview first, deletes nothing). | C4 | **yes** / no | DukeyAir, lptr, our users | no | ~800 | tests against recorded host replies |
| C14 | PDM Git: sync sends saved versions as commits, and pull brings commits back as versions | Explicit sync (never forced), pull on a timer and by webhook, authors kept. | C13, C7 | **yes** / no | same | no | ~900 | tests with a bare local repository |
| C15 | PDM Git: when both sides changed a file, both are kept until someone chooses | Conflict and held states, keep mine, take theirs, keep both. | C14 | **yes** / no | acebear17's "nothing overwritten" | no | ~500 | tests |
| C16 | PDM Git: LFS files, and reservations mirrored as LFS locks | LFS when `.gitattributes` says so; a reservation takes the LFS lock, and an option to take it when a file is opened. | C14, B6 | **yes** / no | DukeyAir's lock question, our users | no | ~400 | tests with `git lfs` and a fake lock server |
| C17 | PDM Git: a change can go to a review branch and be merged as a pull request | Review branches and PRs on the host, the review list in the API. | C14 | **yes** / no | our users, THINK993's change actions | no | ~800 (in progress) | tests with recorded host replies |
| C18 | Packaging: a server image and a guide to install it, separate from `serve`'s | Reworks #19265's server stage into a host image with the PDM switch off by default; `serve`'s image unchanged. | C2 | **yes** / no | l3gitpanda, raykholo ("not only Docker" is a later installer) | no | ~300 | the smoke test bherbruck ran on #19265 |
| C19 | Desktop and web: the host client gets its transports | **Shared block.** `ureq` on the desktop, `fetch` on the web, under `host-client`; the keychain in the app. Replaces `team_accounts.rs` and the web's second client. No UI. | B12, C10 | **yes** / no | friends' sessions, the apps | no | ~400 | tests with a local test server |
| C20 | Hub: a PDM server as a source for the Hub | A `SourceType` in `hub-source` built on `pdm-client`, with `Caps::versions` and the reservation and presence capabilities. No panel change: #32742's panel shows it. | A6, B14, C19 | **yes** / no | Acidpix ("built for new connectors"), our users | no | ~500 | source tests with recorded replies |

### D. Plugin API: frozen, bherbruck approves each one

| # | Title | What it does | Depends on | Net / Plugin API | Serves | Changes a default | Size | How a reviewer checks it |
|---|---|---|---|---|---|---|---|---|
| D1 | Plugins: a plugin hears when a design is opened, saved and closed | Document events for plugins, with the design's path and metadata, on desktop and (with RFC 0002 phase 5) web. | his approval | no / **yes** | raykholo's thin plugin, OmniaGit's host-page event | no | ~300 | a test plugin logging events |
| D2 | Plugins: a plugin can open a design read-only and hold a lock on a file | Open read-only, and a lock call on a granted file, the save refusing a file someone else holds. Builds on A1 and #25452. | A1, his approval | no / **yes** | OmniaGit, satoshimiyagawa (#25452), raykholo | no | ~400 | a test plugin |

Network to a user-approved origin (#17343, #21771) and running an approved program (#30507) are other
people's PRs; we'd test and support them, not duplicate them.

**That's 43 PRs**: 6 now, 15 waiting on where the PDM lives, 20 waiting on the networking decision,
and 2 on plugin-API approval. 9 of them are shared blocks (B1, B5, B9, B10, B11, B12, C1, C10, C19)
that work with the PDM switch off.

### Not in the list

- **Live sessions on a team server** (hub-live) stay a design. The blocks they stand on (locks,
  presence, session ordering and journal, the host server) are in the list as shared blocks, but the
  live editing itself needs #7683 to #7685 and CamWight's resumption. When he resumes, `may_edit_shared`
  on #7684 and the host server as a `Link` host on #5184 are the things to offer.
- **The web portal and admin console** (`apps/solidcraft-web/src/teams/`) are UI; see the next list.
- **`serve` itself** (#28982, #19199, #19264, #19265) is already upstream as drafts and is
  bherbruck's to decide.

## Later: UI, once upstream picks a direction

Our fork keeps all of this for our own users. Upstream, each becomes a small PR on whatever panel
upstream picks, drawing `hub-view` state and nothing more:

1. Host this design for friends: a File menu item that starts the embedded host server for the open
   design, shows the invite, and lists who's joined; and a Join dialog that takes an invite.
2. The server source's sign-in and account settings.
3. The Versions tab: list, open read-only, make current, with a confirm when it would replace unsaved
   edits (gpokhark).
4. Reserve, Release and Break, and the "Read-only for you: reserved by Ann" line.
5. Release reservation when saving, in the File menu.
6. A note field in the Save dialog.
7. The compare viewer: side by side and overlaid, with the legend.
8. Opened by in the title bar and the details card; where-used.
9. Insert from the Hub (menu and drag), on top of #32742's insert.
10. A read-only mark on a design A1 refused to save.
11. Notifications (a reservation broken, a share approved).
12. Review pins kept on the server.
13. The review list and Git sync state.
14. The web portal and admin console, and the Data panel.
15. The panel and start-page extension point DukeyAir asked for (UI and plugin API together).
16. Live-session presence and Workers' proposals.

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
6. **Group B when bherbruck posts on #28982.** Open B1 first, then the PDM slices from B2, with B4
   claiming #2995 and #3002 (free since #9392 closed) after asking him on #2995, because he parked
   versions with the cloud milestone. Then the rest of B in order.
7. **Pitch the shared blocks as co-editing groundwork, not as PDM.** B5, B9, B10 and B11 are what a
   friends' session and #5184 both need. Once CamWight picks live co-editing back up (or bherbruck
   says hosting is wanted), offer them on #5184 as the host side of his plan, using #7684's roles and
   #7685's frames, and open them from there. That's the stronger case, and it keeps them from being
   held with the PDM.
8. **Group C after his networking decision**, two or three at a time, in the order listed, each
   waiting for the one it depends on. Close or rebase #28982 then, as he prefers.
9. **Group D** only when he asks for plugin-API proposals; D1 first.
10. **One topic per PR, no stacks over two deep**, like the pen PRs. Every PR's Integration status
   names the base commit and the slices it overlaps, and the fork merges each one back as it lands so
   the fork and upstream don't drift.

## Open questions

1. **Separate app or flag?** Either way the PDM sits on the shared host server and only turns on PDM
   features. Pitch it as a `--pdm` switch on the host, or as its own `solidcraft-pdm` binary?
2. **Post the plugin-needs list on #24799 now?** It's a comment with no code, and raykholo asked for
   it, but it's the first public sign of the PDM.
3. **Versions before the cloud decision?** B4 would answer #2995 and #3002 without a server, but
   bherbruck parked versions. Ask him on #2995, or wait for his post on #28982?
4. **Released revisions in item folders.** Adopting RFC 0022's layout for released revisions only
   (B8) is my proposal. Should the server use the item folder for everything instead?
5. **Git upstream at all, before #626?** Or keep Git behind the server on the fork until the format
   is Git-friendly, and offer it then?
6. **#28982.** Keep it open as the base for group C, or close it when C1 opens so there's one track?
7. **Acidpix.** Co-author A6 with him, or ask him to do the move himself and only review it?
8. **Part numbers.** Several people asked for a part-number generator. Do we want to build one as a
   PDM slice, or leave it to plugins on top of A3 and B8?
9. **Hosting for friends.** Should C1 be a CLI command first (`solidcraft-cli host`) with the app's
   embedded "host this design" mode in the later UI list, or do you want the app mode pitched as the
   first user of the shared blocks?
10. **Where hosting state lives.** I've said in memory or in the app's own data folder, so a design's
    folder never changes. Is a host that forgets its invites and journal on restart acceptable, or
    should the journal survive a restart in the app's data folder by default?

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
