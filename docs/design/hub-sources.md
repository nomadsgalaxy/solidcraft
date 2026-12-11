# Hub sources: one Hub panel, several kinds of backend

Status: plan only. Nothing here is built yet, and no product code changes with this document.

The Hub panel (upstream issue #30104) is a full-height panel at the window's left for browsing the
folders and designs a team shares. Its first real backend is our self-hosted SolidCraft server
([teams-api.md](../teams-api.md)). This plan covers the next step: the same panel talking to other
places people already keep designs, starting with Git repositories. It's also the interface side of
#18151 (a team hub on Git), and it's written so the Git part can be offered upstream next to #4838
and #4839 once cloud saves come off hold.

The short version:

- The panel talks to one **hub source** interface. It's the Parts library provider from phase 3a
  (`crates/ui-egui/src/parts_library/provider.rs`) with a few additions, not a new protocol.
- Every backend declares what it can do. The panel greys out the rest, the way it already handles
  what our server doesn't do yet.
- A Git repository is a project. A version is a commit, Sync is pull and push, Upload is a commit
  and a push, and a conflict is a real state with a chooser, never a silent overwrite.
- Designs stay ordinary `.solidcraft` files on a branch. Opening the clone in a file manager shows
  the same files the panel shows.
- Secrets live in the system keychain (or in memory in the browser), never in settings files.
- What our server lacks (versions, reservations, review and promotion, a geometric compare) follows
  designs that already work elsewhere for binary CAD files, described below on their own merits.

## Contents

1. [Words](#words)
2. [The hub source interface](#the-hub-source-interface)
3. [Backends](#backends)
4. [Sign-in per backend](#sign-in-per-backend)
5. [The hub picker and adding a hub](#the-hub-picker-and-adding-a-hub)
6. [Phasing and upstream](#phasing-and-upstream)
7. [Open questions](#open-questions)

## Words

| Word | Meaning | Provider type today |
|---|---|---|
| **Hub** | One place the panel can show, signed in as one account: a SolidCraft server as alice, a GitHub account, one Git remote, one folder. The picker in the panel's header switches between hubs. | `Source` (with its `AccountId`) |
| **Project** | The top level inside a hub: a team project on our server, a repository on a Git host, a top-level folder of a plain folder. | `SourceLocation` / `ProjectLocation` |
| **Folder** | A level inside a project. Opaque `LocationId` (`path:<folder>` on the server, a repo-relative path for Git). | `Location` |
| **Item** | A design, drawing or other file in a folder. Its id is its path for now (`identity: "path"`), so a rename changes it. | `Entry` |
| **Version** | One saved state of an item that can be reopened. | new |
| **Sync state** | Where an item stands between this computer and the hub. | new |

## The hub source interface

### Start from what exists

The phase-3a provider already has the right shape, and the Hub panel work on the `teams-hub`
branch starts from it:

- The UI sends **intents** (`List`, `Thumbnail`, `Describe`, `Open`, `Insert`, `Connect`,
  `SignOut`) and never waits on the network, the disk or the keychain.
- The host answers with a `Response` that carries the `Ticket` it was asked under. A ticket names
  the source, the account and a generation, so an answer for an old hub, an old account or an old
  folder is dropped (`Controller::accept`).
- A `Listing` has its location, the ancestors the caller may see, entries, a cursor and a
  `revision`. Entries carry `can` (what this account may do with this item).
- `DocumentBinding` ties each open tab to the origin, account and item it came from, so Save never
  follows the panel's current folder and never saves as a different person.

The plan keeps all of that. A backend is a new **host adapter** behind the same intents, like
`apps/solidcraft/src/team_accounts.rs` is for the server today. The panel code doesn't learn which
backend it's talking to; it learns what the backend can do.

### Two levels of "can"

There are two questions, and the provider today only asks the second one:

1. **What can this backend do at all?** Declared once per hub when it connects. If a backend has
   no versions, the Versions tab isn't there; if it has no upload, the Upload button is disabled
   with a reason.
2. **What may this account do with this item?** The existing `Capabilities` on each `Entry` and
   `Listing` (`view`, `download`, `edit`, `comment`, `list`, `save`, `create_folder`).

A control is enabled only when both say yes. That keeps the server's per-item checks exactly as
they are, and gives other backends a way to say "never" without faking per-item answers.

The new per-hub declaration (`Features`) sits on `Source`. Our server fills it from
`GET /api/v1/info` capabilities, the same way it does now for comments.

| Feature | Required? | What the panel does without it |
|---|---|---|
| `list` (folders and items, paged) | required | (a backend that can't list isn't a hub) |
| `open` (download an item to a host-owned path) | required | |
| `thumbnails` | optional | uses the placeholder picture; the panel can still read the preview stored inside a design after it's opened |
| `search` (across folders) | optional | search only filters the current folder, and says so |
| `upload` (new item) | optional | Upload is disabled with "This hub is read-only" |
| `save` (new version of an existing item, conditional) | optional | Save goes to Save As on this computer |
| `create_folder`, `rename`, `move`, `copy`, `delete` | optional, each | that menu row is disabled with a reason |
| `versions` (list and open past versions) | optional | no Versions tab in the details card |
| `sync_state` (per-item state, footer count) | optional | no sync marks, no footer count |
| `sync` (a Synchronize action that sends and receives) | optional | no Synchronize button; Refresh only |
| `offline` (work and save while disconnected) | optional | items need a connection to open |
| `locks` (reserve an item for editing) | optional | no Reserve row; conflicts are handled at save time |
| `comments` | optional | no comment thread (today: our server only) |
| `share` (share or link with people) | optional | no Share row |
| `reviews` (ask someone to review and accept a change) | optional, later | not shown |
| `branches` | optional, later | the hub shows one branch only |

Two parts of the details card don't need the backend at all: **Uses** (the designs an assembly
links) and **Drawings** are read from the design file itself once it's downloaded, so they work on
every backend that can `open`.

### Additions to the provider

Smallest set that covers the panel's prototype (#30104) for every backend in this plan. Each is a
new intent with a matching payload, and each answers `Failure::Unavailable` on a backend that
doesn't declare the feature, so an old host adapter keeps compiling and keeps working.

| Intent | Payload | Notes |
|---|---|---|
| `History { item }` | `Versions(Vec<Version>)` | newest first, paged like a listing |
| `Open { item, version: Option<VersionId>, .. }` | `Opened` | existing intent; `None` is the current version. An old version opens read-only. |
| `Save { binding, path, base }` | `Saved { item, etag }` | conditional on `base` (below). Covers both "upload" (`base = None`) and "new version". |
| `CreateFolder`, `Rename`, `Move`, `Copy`, `Delete` | `Listing` of the affected folder | conditional on the listing's `revision` where the backend can check it |
| `Sync` | `Synced { sent, received, conflicts }` | hub-wide |
| `Resolve { item, choice }` | `Detail` | `choice` is keep mine, keep theirs, or keep both |
| `Reserve { item }` / `Release { item }` | `Detail` | only with `locks` |

New fields, all optional so the server's current replies still parse:

```text
Entry.version: Option<VersionId>       // the version this row shows
Entry.sync:    Option<SyncState>       // only with sync_state
Entry.lock:    Option<Lock>            // only with locks: who, since when, mine or not
Source.pending: usize                  // the footer's "N to synchronize", like `unread` today

Version  { id: VersionId, label: String, author: Option<String>, time: Option<u64>, note: String }
SyncState = Synced | ToSend | ToReceive | Sending | Conflict
```

`VersionId` is opaque text. On our server it would be a version number once the server keeps
versions; on Git it's the commit id; on a folder there are none.

### The write rule: compare, then set

Every write names the state it was based on and fails if that state moved. Nothing is retried as an
overwrite. This is already how the server's Save works (`If-Match` with the acknowledged ETag,
`If-None-Match: *` for a new file, 412 keeps the tab dirty), and it's the one rule all backends must
follow:

| Backend | "based on" | How a write fails |
|---|---|---|
| SolidCraft server | the item's ETag | 412 `stale` |
| Git, local clone | the blob id of the file at the commit it was opened from | the file changed in a newer upstream commit; seen at push time |
| Git, host API (browser) | the file's blob SHA, plus the branch head for multi-file commits | the host refuses the update (409 or 422) |
| Folder | modification time and size seen when opened | they differ just before the atomic replace |

A failed write leaves the tab dirty, keeps the bytes in local recovery, and shows "A newer version
exists" with the chooser below. This is the same path as today's `library.save_conflict`.

### Conflicts

A `.solidcraft` file is a binary container, so two people's edits to the same file can't be merged
line by line. Until a design-level merge exists (#626 is that work), a conflict always offers three
choices, the same three #4839 used:

- **Keep mine**: my version becomes the newest one on top of theirs. Their version stays in history
  on backends that have history; on a folder it's lost, so the panel says so before doing it.
- **Keep theirs**: reload theirs; mine goes to local recovery, not the bin.
- **Keep both**: mine is saved next to theirs as `<name> (conflict, <account>, <date>).solidcraft`.

The chooser opens from the item's Conflict mark or from the tab when its save fails. Nothing is
decided automatically.

### Comparing versions

Picking two versions in the Versions tab could show what changed. The cheap first step is
backend-neutral: the timeline and parameter changes from each version's design file. The second step
is a geometric compare, also backend-neutral, by surface proximity: a point
on one version whose nearest point on the other version's surface is further than a tolerance has
changed, and triangles that straddle the boundary are subdivided down to about the tolerance so the
highlight hugs a thin change (a chamfer) instead of lighting up the whole face. This works where a
Boolean difference doesn't, because a parameter change regenerates the whole body and Booleans
between re-exported bodies are fragile. The core is plain maths over triangle soup, so it runs over
our own tessellation and BVH (`solidcraft_geom`) with no outside kernel. Neither step is needed for the first backends.

## Backends

### SolidCraft server (the reference)

Our server is the reference adapter: everything else is described by how it differs from this.

| Part | How the server does it |
|---|---|
| Hub | one server origin signed in as one person (`/me`) |
| Projects | Recent, Shared with me, then each team and its projects (`GET /api/v1/library` without a location) |
| Folders, items | `GET /api/v1/library?location=path:…`, paged with cursors, `revision` for 304s |
| Abilities | per item `can`, per location `can`, server-wide `capabilities` in `/info` |
| Open | download into the app's cache (`cache_file`), bound to origin and account |
| Save, upload | `PUT /api/v1/files/…` with `If-Match` / `If-None-Match: *` |
| Versions | not yet; the Versions tab is greyed out |
| Sync state | can be worked out from a cached copy's ETag against the listing's ETag: `ToReceive` when they differ. No offline queue, so no `ToSend`. |
| Locks, move, copy | not yet |
| Comments, share | yes (phase 2) |

The server's missing pieces are its own roadmap, and the Git and reservation designs below are
written so the server can implement the same intents later instead of inventing new ones.

### Git repository as a project

#### What maps to what

| Hub idea | Git |
|---|---|
| Hub | a Git host account (GitHub as alice, a Forgejo instance as alice), or one remote added by URL |
| Project | a repository. A hub for a host account lists the repositories the account can push to or read; a hub added by URL has one project. |
| Folder | a directory in the repository, on one branch (the default branch unless the hub says otherwise) |
| Item | a file. `.solidcraft` designs first; other files show as plain files that open with the system's app, like #4838's `docs/`. |
| Version | a commit that changed the file (`git log --follow -- <path>`). The label is the short commit id, the author and the commit message. |
| Upload, Save | a commit of that one file, then a push |
| Sync | fetch, then fast-forward or rebase local commits on top, then push |
| Sync state | from the working tree, the local branch and its upstream: `ToSend` (committed or saved here, not pushed), `ToReceive` (newer commit upstream touching this path), `Conflict` (both) |
| Abilities | push access gives `save`, `upload`, `create_folder`, `rename`, `move`, `delete`; read-only access gives `view`, `download` |
| Comments, share | not in Git; greyed out. Sharing is the host's job (collaborators on the host). |

One repository with several SolidCraft projects inside (#4838 lets a repository hold several project
folders) works without anything special: the projects are just top-level folders. Whether the hub
should show them as projects is an open question.

#### Rules for touching someone's repository

Most of these come straight from the #4838 requirements, and they're the difference between a tool
people trust with a real repository and one they don't:

- Commit only the files the save is about (`git commit -- <path>`). Never `git add -A`, never touch
  unrelated staged or unstaged work.
- Never force-push. A rejected push means fetch and try again, or a conflict.
- Respect the repository's hooks, signing settings, `.gitattributes` and LFS rules; the app runs the
  user's own Git, so this comes for free on the desktop.
- Default commit message `Save <name>`; the Save dialog may offer a message field. Author and
  committer are whatever the repository's Git config says.
- A saved-but-not-pushed state survives a restart (it's a local commit), so "offline" is just Git.
- **Every save is a commit**, which is what #18151 asks for ("a new version on every save"). Push
  happens on Synchronize, and optionally right after each save (an open question).

#### Desktop: local clone

The desktop adapter drives the **installed `git` executable** as a separate process. That's what
#4839 ended up doing after review, and it's the right call for us too:

- SSH config, `ssh-agent`, credential helpers, hooks, signing and LFS all work the way the person
  already set them up.
- It's not code in our tree, so the Rust-only rule holds, and nothing GPL is linked.
- Long operations (clone, fetch, push) run off the window thread with progress and cancel, like the
  server adapter's jobs.

Where clones live: a hub added from a host or a URL clones into the app's data folder
(`<data>/hubs/<host>/<owner>/<repo>`), with no history beyond what's needed (`--filter=blob:none` so
old versions of big files download only when someone opens them). **Add an existing checkout**
points the hub at a folder the person already has, and the app never moves or deletes it.

If `git` isn't installed, the Git hub types say so and link to how to install it. A pure-Rust Git
library is possible later; it's an open question, not a first-phase need.

#### Browser (wasm)

A browser can't run `git` or open an SSH connection, so #4838's plan is the right one here too: talk
to the **host's HTTPS API**.

- GitHub: the REST contents and Git Data APIs (read a tree, read a blob, create blobs and a commit,
  move the branch). GitHub's API answers browser requests (CORS).
- Gitea and Forgejo: their REST API has contents endpoints, including one call that changes
  several files in a commit. The instance has to allow browser requests from the app's origin
  (its `[cors]` setting); the Add hub form checks that and explains it if it fails.
- Plain Git over SSH or HTTPS: **not available in the browser.** The type is hidden there.
- Saved-but-not-sent work lives in the browser's storage (IndexedDB for the queue, OPFS for file
  bytes), keyed by hub, account and path, the way #4838 planned. "Synced" shows only after the host
  acknowledges the commit.
- The write rule is the same: a file update names the blob it replaces, and a refusal is a conflict.

#### Binary files and size

Designs are stored **as ordinary `.solidcraft` files**, not split into another format. #4838 split
designs into JSON plus content-addressed chunks to make Git cheaper; we don't, for three reasons:
the clone stays readable with any tool, a design opened from the checkout is the same file the hub
shows, and there's one format to keep compatible instead of two. The cost is that each save stores
a whole new copy of the file. For typical part files (well under a few MB) that's fine. If it isn't,
the fix belongs in the `.solidcraft` format itself (#626's text form), where every backend gains
from it.

| Case | What happens |
|---|---|
| File under 50 MiB | plain Git blob |
| 50 to 100 MiB | saves, with a warning that hosts start to complain and LFS is better |
| Over 100 MiB without LFS | refused before committing, with the reason (GitHub blocks such files; other hosts set their own limit) |
| Repository already tracks `*.solidcraft` with LFS (`.gitattributes`) | desktop uses `git lfs` if installed, and says so if it isn't. Browser: read-only for LFS files at first (the LFS batch API needs extra browser permission on most hosts). |
| Turning LFS on | the app can offer to add `*.solidcraft filter=lfs diff=lfs merge=lfs -text` to `.gitattributes` in a normal commit. It never rewrites history. |

The size limits are settings of the adapter, not of the panel, so a self-hosted instance with a
higher limit can say so.

#### Locks

Git has no locks. Two options, both optional and off by default:

1. **Git LFS file locking.** GitHub, Gitea and Forgejo implement the LFS locks API when LFS is on,
   and `git lfs lock` / `unlock` works from the desktop. The panel shows "Reserved by alice" and
   offers Reserve and Release. Hosts enforce it at push time for files marked `lockable`.
2. **Nothing.** Conflicts are caught at push time and handled with the chooser. For small teams
   this is usually enough.

The behaviour that matters, whatever backend provides it, is this: a reservation is **advisory while offline and enforced when a change is
published**. The person can keep working on a reserved file; the publish is what's refused, with
who holds it and a way to ask them. Reserving is idempotent for the same holder, a reservation
guards the path on every branch, and breaking someone else's needs a higher role and leaves its own
audit line. Our server implements the same `Reserve` / `Release` intents, enforced in its save path
at the moment a save is published.

#### Reviews and branches, later

A hub on Git could later show branches and a "send for review" flow. The model that fits binary
designs best is **promotion, not merge**: a review asks to move the main branch to the
reviewed commit, which is only allowed when it's a fast-forward, and a protected branch only moves
through an approved review (with a compare-and-set on the branch ref, so a racing push gets a clean
refusal instead of being overwritten). On GitHub and Forgejo that maps onto their pull requests
with fast-forward-only merging; our server would implement the same thing. This is deliberately
out of the first phases.

### Plain folder or network share

The Parts library already has a local folder provider (`parts_library/local.rs`); the Hub adapter
reuses it.

| Part | Folder |
|---|---|
| Hub | one folder: a local folder, a mounted network share, a synced cloud-drive folder |
| Projects | its top-level folders |
| Versions | none. A cloud-drive client may keep its own history, but the app can't see it. |
| Save | write to a temporary file next to the target, then an atomic rename. Conditional on the modification time and size seen at open. |
| Sync, sync state | none; the folder is the truth. A sync client (Drive, Dropbox, Syncthing) does its own thing underneath. |
| Locks | optional and advisory: a small `<name>.solidcraft.lock` next to the file with who and since when. Only other SolidCraft users see it. Probably later. |
| Auth | none; the operating system's file permissions |
| Browser | only where the browser lets a page open a folder (Chromium's File System Access API). Hidden elsewhere, never a fake "This computer". |

This is the smallest backend and the best first test of the interface, because it has no sign-in
and no network.

### Later, named only

- **WebDAV** (Nextcloud and friends; upstream has #7303 / #7314 for the server folder).
- **S3-compatible storage** (Garage, MinIO, AWS), with object versioning as versions (raised on
  #4838).
- **A shared editor storage contract** if upstream settles on one (#7420 argued for a single
  contract that every cloud backend implements; that issue is closed). If it lands, a hub source
  adapter onto it is one more backend, not a second panel.
- **Google Drive, Dropbox, OneDrive, SFTP**: possible, none planned.
- **A dedicated CAD version-control server** (whole-file commits with compare-and-set branch refs,
  reservations, review and promotion built in). It maps onto this interface better than plain Git
  does, at the cost of a server and a format nobody else reads. Not planned as a backend; its ideas
  are what our own server's versions and reservations follow.

### Side by side

| | SolidCraft server | Git, desktop | Git, browser | Folder |
|---|---|---|---|---|
| list, open | ✓ | ✓ | ✓ | ✓ |
| thumbnails | ✓ | from file | from file, lazily | from file |
| upload, save | ✓ | ✓ commit | ✓ commit via API | ✓ |
| create, rename, move, delete | partly | ✓ | ✓ | ✓ |
| versions | not yet | ✓ commits | ✓ commits | – |
| sync, sync state | partial (ToReceive) | ✓ | ✓ | – |
| offline | – | ✓ (local commits) | ✓ (browser queue) | ✓ |
| locks | not yet | with LFS | with LFS, later | later, advisory |
| comments, share | ✓ | – | – | – |
| search | server-side | `git ls-files` | host search or tree walk | walk, capped |

## Sign-in per backend

The pieces already exist on the server path and get reused, not rebuilt:

- **Browser sign-in for a native app** (RFC 8252): open the system browser, listen on `127.0.0.1`,
  trade a one-use code with PKCE. `team_accounts.rs` does this for our server.
- **The keychain**: the `Secrets` trait (`get`, `set`, `delete`) the desktop host implements, used by
  the agent chat and the server accounts. Secrets are keyed `hub/<kind>/<origin>/<account>`.
- **Settings hold only what isn't secret**: the list of hubs (kind, origin, account id, repository,
  branch, clone folder). A token, a refresh token or a password is never in a settings file, a log
  line, a label or a tooltip.
- **Every request carries the account it's for**, and a reply for another account is dropped. That's
  the existing ticket and `X-SolidCraft-Subject` rule; Git adapters keep the same rule by binding
  each tab to hub, account and path.

| Backend | Desktop | Browser |
|---|---|---|
| SolidCraft server | browser sign-in with PKCE (existing); refresh token in the keychain. For `solidcraft-cli` and other places with no browser to hand a code back to, add a device-code sign-in (show a code, approve it in any browser). | the web app's own same-origin sign-in (existing) |
| GitHub | **OAuth device flow** (show a code, the person approves it on github.com): no listener, no client secret. Token in the keychain. Fallback: paste a fine-grained token, with a link that pre-fills the form. | paste a fine-grained token. GitHub's OAuth endpoints don't answer browser requests, so device flow would need a small relay, which a client-only build doesn't have. |
| Gitea, Forgejo | browser sign-in with PKCE when the instance has an OAuth app for SolidCraft; otherwise paste an access token. Token in the keychain. | paste an access token (and the instance must allow browser requests) |
| Git over SSH | the person's own SSH setup (agent, `~/.ssh/config`), used through `git`. The app never reads a private key. | not available |
| Git over HTTPS | the person's own credential helper first. If they'd rather the app keep it, a token in the keychain, handed to `git` through a credential helper for that one command, never on a command line or in the repository's config. | not available (use the host's API) |
| Folder | the operating system | none |

In the browser there's no keychain. A pasted token is kept in memory for the session by default; a
"remember on this device" option would store it in the browser's storage, which is weaker, so it's
an open question whether to offer it at all.

Signing out of a hub forgets its secret, drops its pictures and pending listings (as
`Controller::disconnect` does), and keeps any unsent saves in local recovery, never deletes them.
Removing a Git hub never deletes its clone without asking, and never one the person added from
their own disk.

## The hub picker and adding a hub

### The picker

The panel's header shows the current hub's name with a menu button, as in the #30104 prototype. The
menu is the UI kit's `Menu` of `Item`s, grouped by account so two teams with the same name on
different servers stay distinguishable (the same rule as the Parts library's source chooser):

```text
SolidCraft · files.example.org            ● connected
  alice
GitHub                                     ● connected
  alice
Git · git.example.org/team/jig.git         ○ offline · 3 to send
Folder · /mnt/share/cad
──────────────────────────────
Add a hub…
Manage hubs…
```

- One row per hub. A host account is one hub (its repositories are the projects), a single remote
  is one hub, a folder is one hub.
- The dot is the connection state (`Connection` today: connected, disconnected, signed out,
  expired). The text after it is the footer's count, so a hub with unsent work stands out before
  you switch to it.
- Switching hubs opens the folder you were last in on that hub, and never opens or saves a design.
- No secrets, tokens or full URLs with credentials in labels or tooltips.

### Adding a hub

**Add a hub…** opens one kit `Window`. Its first page asks where the designs are:

- **SolidCraft server**: address, then the existing browser sign-in.
- **GitHub**: sign in (device code), then pick repositories, or let it list all of them.
- **Gitea or Forgejo**: the instance's address, then sign-in or a token.
- **Other Git remote** (desktop only): a remote URL and branch, or **Use a folder I already
  cloned**.
- **Folder**: the system folder picker.

Each choice is one short page, with Back and Add. The test connection runs before Add is enabled,
and a failure says what to fix (no access, `git` not installed, the instance refuses browser
requests, the branch doesn't exist). **Manage hubs…** lists the hubs in a kit table with Sign out,
Remove and, for Git, the clone folder and branch.

Everything is a command, so scripts, the control channel and MCP reach the same behaviour. Proposed
ids, in our own namespace:

| Command | What it does |
|---|---|
| `hub.add` | add a hub. From the toolbar it opens the Add window; with explicit parameters it adds it and never opens a dialog. |
| `hub.remove`, `hub.select`, `hub.sign_in`, `hub.sign_out` | |
| `hub.sync` | synchronize the current hub (or one named by id) |
| `hub.resolve` | settle a conflict with `mine`, `theirs` or `both` |
| `hub.reserve`, `hub.release` | only on hubs with `locks` |

Text goes through the message catalogs, in UK English, like every other label.

## Phasing and upstream

Smallest first. Each phase is useful on its own and ships behind the features table, so nothing
half-done shows up enabled.

| Phase | What | Depends on |
|---|---|---|
| 0 | **The interface.** Add `Features`, the new optional fields and intents to the provider, with tests that a host answering `Unavailable` greys the right controls. The Hub panel reads features instead of assuming the server. The prototype's mock becomes a test adapter. | the `teams-hub` work wiring the panel to our server |
| 1 | **Folder hub.** Reuse the local folder provider. No sign-in, no network. Proves list, open, save with the compare rule, rename, move, delete. | 0 |
| 2 | **Git, read-only, desktop.** Add an existing checkout. List the branch, show versions from `git log`, open an old version read-only, show sync state against the upstream. No network writes. | 0, `git` installed |
| 3 | **Git, write, desktop.** Save is a commit of that file; Synchronize is fetch, rebase, push; conflicts get the chooser. SSH and HTTPS through the person's own setup. Clone from a URL. | 2 |
| 4 | **Hosted sign-in.** GitHub (device code) and Gitea or Forgejo (PKCE or token); a host account lists repositories as projects. | 3 |
| 5 | **Browser.** GitHub and Gitea or Forgejo through their APIs, with the browser-side queue. | 4 |
| 6 | **LFS and locks.** LFS storage on the desktop, then Reserve and Release through the LFS locks API. The server gets the same intents. | 3 |
| alongside | **Server versions, reservations, then reviews**, behind the same intents. They can start any time after phase 0. | 0 |
| later | Branches and review-and-promote on Git, the geometric version compare, tags and releases with a BOM, WebDAV, S3, a shared storage contract if upstream picks one. | |

What upstream would need to agree on before any of this goes there:

1. **The Hub panel itself** (#30104): the button next to Home and the panel. That's Acidpix's ask and
   it's independent of storage.
2. **The hub source interface as the one boundary.** That fits what #7420 argued for (one contract,
   backends behind it, no second client per vendor), so it should be offered as that contract or as
   an adapter onto whatever contract maintainers choose, not as a competitor.
3. **Plain `.solidcraft` files on a branch**, versus #4838's split format. This is the biggest
   disagreement to settle with the #4839 author, and it should be settled before either lands.
4. **Where Git code lives.** Upstream has cloud and Git saves on hold (#4839, November 2026) until the
   maintainers decide how cloud works overall. Phases 0 and 1 don't touch cloud at all and could be
   offered whenever the panel is. Phases 2 and up wait for that decision, and may need to be a
   plugin or a separate crate rather than code in the main tree.
5. **#18151's asks**, and which of them this covers: local-first and a version per save (yes, phase
   3), reopen any version (yes, phase 2), file linking kept (yes, links are unchanged), assemblies
   following new versions (only as "latest", pinned versions need the link format to carry a
   version), merge (no, waits for #626), fork (a branch, later).

None of this needs a comment on an upstream issue now. When Anthony wants to offer it, the natural
places are #18151 (the Git hub idea) and #30104 (the panel).

## Open questions

1. Is a project a whole repository, or can one repository hold several projects as folders (like
   #4838)?
2. Plain `.solidcraft` files on a branch (this plan's choice), or #4838's split format?
3. Should every save push right away, or only on Synchronize? (Every save is a local commit either
   way.)
4. Who registers the OAuth app on GitHub (and offers one for Forgejo instances)? Without one,
   GitHub sign-in is paste-a-token only.
5. In the browser, may a pasted token be remembered on the device, or asked for every session?
6. Is LFS locking worth it for the teams we have in mind, or are conflict copies enough for now?
7. On the desktop, is requiring the system's `git` fine, or should we plan a pure-Rust Git library
   later?
8. When we offer this upstream, pitch it as the shared storage contract, or as an adapter onto
   whichever one maintainers pick?
9. Should our server grow versions and reservations next, before Git?
