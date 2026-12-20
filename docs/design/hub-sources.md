# Hub sources: one Hub panel, several kinds of backend

Status: partly built. Our server's versions, reservations and version compare are in (see
[What's built](#whats-built-versions-reservations-compare)). Git is being built behind the team
server first ([Git behind the team server](#git-behind-the-team-server)); the desktop-only Git hub
and the other backends are still a plan.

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
- After the panel, our server gets versions and file reservations first. Git comes after that.
- One Git repository is one project. Nothing is pushed until the person presses Sync, the way code
  editing works. A conflict is a real state with a chooser, never a silent overwrite.
- For teams, Git sits **behind** the team server: Teams stays the file manager and the only place
  permissions are set, and a linked project keeps its history in a repository on the team's Git host.
  People who use Git directly (or a tool built on it) keep working on the same repository.
- Designs stay ordinary `.solidcraft` files, and people can keep any other files next to them.
  Opening the clone in a file manager shows the same files the panel shows.
- Two versions are compared in a side-by-side 3D viewer that highlights what moved by surface
  proximity, not by Booleans.
- Secrets live in the system keychain, never in settings files. In the browser a pasted token is
  forgotten when the tab closes unless the person ticks Remember.
- What our server lacks (versions, reservations, review and promotion, a geometric compare) follows
  designs that already work elsewhere for binary CAD files, described below on their own merits.
- Permissions on our server are inherited from the level above unless set explicitly lower down:
  [permissions.md](permissions.md).

## Contents

1. [Words](#words)
2. [The hub source interface](#the-hub-source-interface)
3. [Backends](#backends)
4. [Sign-in per backend](#sign-in-per-backend)
5. [The hub picker and adding a hub](#the-hub-picker-and-adding-a-hub)
6. [Comparing versions in 3D](#comparing-versions-in-3d)
7. [Phasing and upstream](#phasing-and-upstream)
8. [Open questions](#open-questions)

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

Picking two versions in the Versions tab shows what changed: the timeline and parameter changes
read from each version's design file, and a geometric compare in a side-by-side 3D viewer. Both are
backend-neutral; they only need two versions they can open. The viewer has its own section,
[Comparing versions in 3D](#comparing-versions-in-3d).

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
| Versions | `GET /api/v1/versions/…`, `GET /api/v1/files/…?version=N` (below) |
| Sync state | can be worked out from a cached copy's ETag against the listing's ETag: `ToReceive` when they differ. No offline queue, so no `ToSend`. |
| Reservations | `POST` and `DELETE /api/v1/reservations/…` (below) |
| Move, copy | not yet |
| Comments, share | yes (phase 2) |

#### Versions and reservations come first

These are the server's next two pieces, before any Git work, and they use the same intents every
other backend will:

- **Versions.** Every acknowledged save keeps the bytes it replaced as a numbered version, with who
  saved it, when, and an optional note from the Save dialog. `History` lists them newest first;
  `Open` with a `version` opens one read-only. Storage is by content hash, so an unchanged save keeps
  no new copy. History follows a rename or move (the server knows when it does one), so an item's
  versions don't vanish when its path changes. A version is never edited; restoring an old one is a
  new save of its bytes. Old versions are pruned only by an admin's retention setting, and the trash
  rules still apply to the item as a whole.
- **Reservations.** `Reserve` and `Release` on a file. A reservation is advisory while someone is
  offline and enforced when a save is published: a save of a path someone else holds is refused with
  who holds it and since when. Reserving again is fine for the same holder. Releasing someone else's
  needs a manager role (or admin) and writes its own audit line. A reservation shows in the listing
  (`Entry.lock`) and in the details card.
- Both are new rows in the server's operation table, show up in `/info` capabilities, and are
  covered by the same visibility rules as every other call (a hidden file is 404).
- Who may save, open an old version, reserve and break a reservation comes from the item's
  effective access, worked out by the permission model in [permissions.md](permissions.md)
  (inherited from the level above unless set lower down). Its resolver is meant to land before
  versions, so these calls ask about the item from day one.

Reviews (ask someone to accept a change) follow later on the same pattern.

#### What's built: versions, reservations, compare

This is what the server and both apps do now. Where it differs from the plan above, this wins.

- **A version is an explicit save.** Every `PUT /api/v1/files/…` that the server accepts keeps
  the bytes it was sent as the next numbered version. The app only PUTs when someone presses Save
  (or Save to team); autosave writes local recovery and never reaches the server, so autosave never
  makes a version. A save of the exact bytes already on top makes no new version. If the server
  finds bytes on disk that no version holds (a file copied in by hand, or saved before versions
  existed), it keeps them first as a version by the file's owner, so nothing saved is ever lost.
  The reply carries the new number in `X-SolidCraft-Version`.
- **Storage.** Version bytes live under the server's `state/versions/` by SHA-256, so identical
  bytes are stored once however many files or versions share them. The list per path is
  `state/versions.json`. Moving a file in the Hub moves its history and reservation with it. Files
  stay plain `.solidcraft` files where they always were; versions sit next to them, never inside.
- **List, open, make current.** `GET /api/v1/versions/{path}` lists them newest first (at most 200
  a reply). `GET /api/v1/files/{path}?version=N` downloads one; the app opens it as a separate,
  read-only copy named "Bracket (version 3)". `POST /api/v1/versions/{path}:promote {version,
  note?}` makes an old version current: it's a new save of the old bytes, so it makes a new version
  with `restored_from` and goes through the same reservation check as any save.
- **Reservations.** `POST /api/v1/reservations/{path}` reserves, `DELETE` releases. While someone
  else holds a file, a save, delete, move or make-current of it is refused with `423` and code
  `reserved`, naming who and since when. `PUT …?release=true` saves and releases in one go. The
  listing row and `GET /item` carry `reserved_by`, and the Hub shows "Reserved by Ann since 10:42"
  next to Opened by. A manager or admin who releases someone else's reservation is breaking it: the
  button says **Break reservation** in the danger style, the audit log gets a `reservation.break`
  line with who held it, and the holder gets a notification. Reservations live in the same
  `state/versions.json`, so they survive a restart.
- **Permissions.** Every one of these asks the resolver about the item (`Directory::may` with an
  `ItemAction`), the rules in [permissions.md](permissions.md#versions-and-reservations). There's no
  second permission path. The version list needs View, opening an old version needs Read, make
  current and reserve need Write, breaking needs `reservations.break`. A person's name (who saved a
  version, who holds a reservation) shows only to someone who'd see them in Opened by; everyone else
  sees "someone".
- **Compare.** Pick two versions in the Versions tab (or one, to compare it with the current one)
  and press Compare. `POST /api/v1/versions/{path}:compare {a, b}` starts a job on its own thread
  with the server's time limit (`[settings.versions] compare_seconds`, 60 by default); the app asks
  `GET /api/v1/compare/{job}` how far it got, shows that with a Cancel button (`DELETE` the job),
  and opens the result when it's done. The compare reads the preview meshes stored in both design
  files, matches bodies by name and then by shape, and returns each body's pieces marked unchanged,
  added, removed or changed. The app opens the result in a new read-only tab, side by side (A left,
  B right) or overlaid, with a legend in words and colours from the theme that follow a theme
  switch. A version saved without a preview, or a compare that runs out of time, ends with a message
  that names the version or the limit instead of a bare error.
- **Retention.** An admin sets how many versions a file keeps and for how long; pruning never takes
  the current version, one someone has open or one an insert reference pins, and each prune is
  audited (docs/server-edition.md, "Versions, retention and compare").
- **Release on save.** The File menu's **Release reservation when saving** shows only while you
  hold the open file's reservation, and is off until you turn it on.
- **Access.** While someone else holds a file you could write, the card's Access row says
  "Read-only for you: reserved by Ann" instead of Writable.
- `/info` capabilities gain `versions` and `reservations`, and the Hub only shows the Versions tab,
  Reserve and Compare when the server offers them.

Still to do, in rough order: a note field in the Save dialog, a "moved" class in compare,
linked cameras in two viewports, and compare in the browser without the server.

#### Presence and where used

Two lighter pieces sit next to versions and reservations. Both are built on the `hub-insert` branch.

- **Opened by.** The app tells the server which team files it has open (`POST /presence {path,
  open}`) and says it again every 30 seconds while the file stays open. The server keeps this in
  memory only and forgets anyone it hasn't heard from in 90 seconds, so a crashed app drops off on
  its own. The listing row and `GET /item` carry `opened_by` (who, since when), and the open design's
  window title says "Bracket (also opened by Ann)". Nothing is locked: anyone can still open and save.
  Reservations build on this later. A reservation is an "opened by" that also blocks someone else's
  save, so Reserve can be offered from that same line.
- **Used in and Uses.** Insert into assembly saves a reference with each linked component (backend,
  server, team path, revision). The server reads those references from the designs it holds and
  answers both directions in `GET /item`: `used_in` (designs that insert this file) and `uses`
  (files this design inserts). The details card shows them in its Uses and Used in tabs, and opening
  one opens that design. For now the server reads every design again after any file changes. That's
  fine for a team's server, but once servers hold tens of thousands of designs it should keep the
  index up to date one saved file at a time.
- **Permissions.** Both go through the resolver (`resolve.rs`), never team membership alone. A
  design is named when the viewer resolves to at least View at its path. A person is named when
  both of them resolve to at least View at the folder of the team the file is in, so a guest on one
  project, or someone with only a share, is counted rather than named (and sees others only as a
  count too). Everything else is counted: "Used in 2 designs you can't see", "Opened by someone you
  can't see". Saying you have a file open needs View at the file, so a hidden file is still a 404.

### Git behind the team server

This is the first Git we're building, because it's what a team with its own Git host needs: the
designs already live in repositories (one per project, organisations per department), people
already use plain Git and small tools on top of it, and we want the Hub to be where people work
without making them learn a second file manager. The desktop-only Git hub further down is still the
plan for someone working alone with their own repositories; it comes later and reuses the same
rules.

**Teams stays the file manager.** People browse, open, save, reserve, version, compare and share in
the Hub exactly as they do on an unlinked project. The resolver (permissions.md) stays the only
permission path: whether you may see, save, reserve or sync a file is decided by Teams, never by
the Git host. Git is where a linked project's history and storage live, and how the outside world
sees it.

#### What links to what

| Teams | Git host |
|---|---|
| Server config | one or more Git hosts (Forgejo or Gitea), named in `serve --git FILE` by the operator. The file holds the base URL, the service account and the files its token and webhook secret are read from, never the secrets themselves. |
| Team | may be linked to an organisation (`PUT /api/v1/teams/{team}/git`). That's a default for its projects' repositories and what import works from; it grants nothing. |
| Project | may be linked to one repository (`PUT /api/v1/teams/{team}/projects/{project}/git`) on one branch, the repository's default unless set |
| Project folder | the repository's working tree, on the server. The Git metadata lives in the server's state folder (`--state/git/`), so nothing extra appears in the project or in the repository. |
| Server version | a commit, once synced. The version keeps its commit id. |
| A commit from Git | a new server version of each file it changed, after a pull |

Linking clones the repository into an empty project, or adopts an empty repository for a project
that already has files (the first sync pushes them). A project with files can't be linked to a
repository that also has files: there's no way to tell which side is right, so the answer says to
import the repository as a new project instead.

#### Sync is explicit

Nothing is pushed when someone saves. Saves are server versions as today. **Sync** (on the project,
for anyone who may save in it) does, in order:

1. Fetch the branch.
2. Bring in what changed on the Git side since the last sync, one server version per commit that
   touched a file, by the commit's author. The author is matched to a Teams user by email, or by
   their login on the host when the email is the host's `<login>@noreply.<host>` kind.
3. Turn every server version saved since the last sync into a commit, oldest first, with the
   person who saved it as the author and the person syncing as the committer. The commit message
   is what they typed in **What did you change?** when they saved, or `Save <file>` when they
   left it empty. Files changed
   without a version (a move, a delete) go in one last commit by the person syncing.
4. Push, never forced. If someone pushed in the meantime, go back to 1 (three times at most).

**Pull** is the first two steps only. It runs on demand, on a timer (`pull_minutes`, ten by default)
and when the host's webhook says the branch moved, so changes made with plain Git or another tool
show up in the Hub as new versions without anyone pressing anything.

Pushes go out as the person syncing whenever the server has their own token for that host (their
OAuth sign-in to the host will store it; until that lands they can paste one). The service account
is only the fallback for people without one. Either way the commit's author is the person who saved.
Tokens go to Git as a Basic `login:token` header through `http.extraHeader` in the environment,
never in a URL or a config file.

#### When both sides changed a file

A `.solidcraft` file is binary, so the server never merges it. If a file changed on both sides
since the last sync, the server keeps both and marks the file **Conflict**: the Hub shows both
versions, the geometric compare works between them, and the person picks:

- **Keep mine**: the server's file goes out at the next sync, on top of theirs. Theirs stays in Git's
  history.
- **Take theirs**: theirs becomes the newest server version. Mine stays in the server's history.
- **Keep both**: theirs is saved next to mine as `<name> (conflict, <author>, <date>).<ext>`, and
  both go out at the next sync.

Until it's resolved, the file is left out of every sync in both directions.

**Reservations stay a server thing.** A pull never overwrites a file someone holds: the incoming
change is kept and shown on the file as waiting, the same chooser as a conflict. When the
reservation is released and the file hasn't changed, the next pull takes theirs on its own.

#### Rules for the repository

The rules for touching someone's repository (below) all apply. On top of them, because other
people and tools use these repositories directly:

- No files the users didn't save, no renames, no layout changes, no rewritten history, no force
  push. Commits change only the files people changed.
- **LFS** when the repository's `.gitattributes` says so, through the server's `git lfs`. If a file
  should be in LFS and the server has no `git lfs`, that file isn't synced and the reason is shown;
  it's never committed as a plain blob.
- Symbolic links and submodules are left alone and listed as skipped.
- No metadata or preview files go into a repository. Previews stay inside the `.solidcraft` file,
  and the Hub reads them from there.
- Files another tool writes next to a design (a `<name>.step` beside it, or a
  `<name> (<login> <date>).<ext>` copy someone kept) are plain files to us: they're versioned and
  synced like any other, and never renamed or removed.
- An empty repository gets its first commit from the host's `template` folder (a `.gitattributes`
  that puts CAD and image files in LFS as lockable, and a README), with the message
  `template_message` ("New CAD project" by default). With no template, the first sync is the first
  commit.
- Lockable files stay writable in the server's copy (`lfs.setlockablereadonly` off), and the
  server installs no Git hooks: it uploads LFS files itself (`git lfs push`) before each push.

#### Protected branches and reviews

Plenty of hosts protect the main branch: one approval, and only approvers merge. We follow the same
rules instead of working around them:

- A sync from someone who can't push to the branch goes to their own review branch,
  `<review_prefix><login>` (`work/<login>` by default), and opens a pull request to the branch, or
  adds to the one that's already open. Its body says whose changes are waiting.
- If that review branch already exists on the host (another tool pushed to it), the sync builds on
  its head and pushes a fast-forward. It's never forced and never reset. We picked this over a
  separate prefix so one person's waiting work stays in one place, whichever tool they used.
- A sync through the service account by someone who isn't a Teams manager goes to review too, so a
  shared account never lands work on a protected branch on someone's behalf.
- A host's `review_all` lists organisations (or `*`) where every change goes through review, a
  manager's included, for departments that want everything looked at.

**Review list.** The Hub lists open reviews in projects the person may approve (Teams managers and
admins, by the resolver), plus their own. Each one shows who, which files, and the geometric compare
between the branch and the review.

- **Approve** merges on the host as the approver when they have a token, records who approved, and
  releases the reservations and LFS locks the change was holding. It's refused when the branch moved
  since the change started and one of the same files changed there too, and the answer says which
  file. Changes to other files don't block it.
- **Send back** needs a note. The author is told and sees the note on the review. Their next sync
  puts it back in the list.
- **Withdraw** is the author's (or an admin's). It closes the pull request and releases what it held.

A pull request merged or closed on the host itself is noticed at the next pull, and its reservations,
locks and review state are released the same way.

#### Reservations, LFS locks and expiry

When the repository answers LFS lock calls, a reservation and a lock are the same thing:

- Reserving takes the lock, and releasing drops it. A manager breaking someone's reservation
  force-unlocks it.
- A file someone else locked on the host shows as **Reserved by** them, and saving over it is refused
  the same way.
- At every pull, a live reservation whose lock went missing gets it back. If someone else took it in
  the meantime, the file says so, so nobody is surprised at sync time.
- Locks are taken as the person when they have a token, and by the service account otherwise.

**Reservations end on their own.** Each team sets how many days a reservation lasts
(`reservation_days`, 7 by default, 0 for never). The server ends older ones itself, audits it,
tells the holder, and drops the matching lock. A reservation on a file whose change is waiting in
review is left alone until the review is done.

**Reserve on open.** A team can turn on **Reserve files when opened for editing** (off by default).
Then opening a team file to edit reserves it, and takes its lock on a linked project. Opening it
read-only doesn't. Closing the file, or saving with release on, lets it go, and expiry still applies.
If someone else holds it, it opens read-only and says who.

#### Saving with a note

Save has an optional **What did you change?** field, on the desktop and in the browser. It becomes
the version's note, and on a linked project it's the commit message at the next sync.

#### A STEP beside every design

Every design in a team keeps a STEP export next to it, `<name>.step` in the same folder, so people
and programs without SolidCraft can open it. When a save makes a new version of a design, the
server exports it with its own engine (it runs `solidcraft-cli run --in <design> --out <name>.step`
as a child process), keeps the STEP with that version, and writes it beside the design. On a
linked project the sync commits it in the same commit as the design.

- Only a new version makes a new STEP. Saving the same bytes again makes neither.
- One export runs at a time, within the compare time limit (`compare_seconds`). One that runs
  over is stopped, so a huge design can't stall the server.
- A failed export never blocks the save. The file's details say **STEP missing** and why, and the
  server tries again an hour later (three tries at most). Every ten minutes it also looks for
  designs whose newest version has no STEP yet, such as ones that came in from Git.
- A different STEP someone else saved beside the design (the dock applet writes one too) is left
  as it is, and the details say so. The server only replaces a STEP it made itself.
- A team can turn it off (`step_beside`, on by default).
- The Hub's details show the STEP's state and offer it for download.

#### Git-friendly design files (#626)

The upstream threads (#626, #18151, #11330) ask for a form of the design that Git tracks well: no
caches in what's tracked, stable key order, previews kept out, blobs named by SHA-256, one
formatter with no options, and a directory form with pack and unpack commands that round-trip.
That's a file-format change, and it's #626's to make. This phase doesn't change the format.

What we do now:

- We commit the exact bytes the person saved. The server never opens, rewrites or reformats a
  design, so what's in Git is byte for byte a server version, and its SHA-256 is the version's id.
- Previews and caches stay wherever the saving app put them. The `.solidcraft` file keeps its
  preview inside, and the server adds no preview, metadata or sidecar files to the repository.
- Conflicts are never merged. Both sides are kept, and the geometric compare shows the difference.

What waits for #626: stripping caches before a commit, a canonical key order, a directory form,
and pack and unpack. When #626 lands a tracked form, sync will commit that form instead. Nothing
added here assumes the file stays one opaque blob: versions, conflicts and reviews are all about
paths and hashes, so a directory form becomes more paths, not a new model.

#### Importing a host

An admin can bring a whole host in: **Import from Git** lists every organisation on the host (plus
the admin's own repositories when they use their own token) as the teams and projects they'd become.
It marks which already exist or are linked, and creates only what the admin ticks. It's a preview
first, and nothing is ever deleted on either side: an existing team is linked, not replaced, and a
project that already has files is skipped.

Members come along when the organisation's teams say who does what. The host's `roles` maps team
names to Teams roles (by default `Approvers` and `Owners` become managers and `Editors` become
workers), and people are matched by email or by their host login. Import only adds people who
aren't in the team yet. It never lowers or removes anyone. From then on, Teams permissions are
set in Teams.

#### What's in the API

`GET /api/v1/git/hosts`, `PUT|DELETE /api/v1/git/hosts/{host}/token`,
`GET /api/v1/git/hosts/{host}/repos?team=&org=`, the two link calls above,
`GET /api/v1/git/status/{project}?fetch=1`, `POST /api/v1/git/sync/{project}`,
`POST /api/v1/git/pull/{project}`, `POST /api/v1/git/resolve/{file}`,
`GET /api/v1/files/{file}?version=theirs`, `POST /api/v1/versions/{file}:compare` with
`b: "theirs"`, `"main"` or `"review:<branch>"`, `GET /api/v1/git/reviews`,
`POST /api/v1/git/review/{project}`, `PUT /api/v1/files/{file}?note=`,
`POST /api/v1/reservations/{file}?open=true`, `GET|POST /api/v1/admin/git/import`, and the webhook
at `POST /api/v1/git/hook/{host}`. They're in [teams-api.md](../teams-api.md).

### Git repository as a project

#### What maps to what

| Hub idea | Git |
|---|---|
| Hub | a Git host account (GitHub as alice, a Forgejo instance as alice), or one remote added by URL |
| Project | a repository: one repository is one project. A hub for a host account lists the repositories the account can push to or read; a hub added by URL has one project. |
| Folder | a directory in the repository, on one branch (the default branch unless the hub says otherwise) |
| Item | a file. `.solidcraft` designs, and any other files people keep next to them (drawings as PDF, STEP exports, notes, pictures). Other files list, download and open with the system's app, and Upload accepts them too. |
| Version | a commit that changed the file (`git log --follow -- <path>`). The label is the short commit id, the author and the commit message. |
| Upload, Save | a local commit of that one file. Never a push. |
| Sync | the person presses Synchronize: fetch, fast-forward or rebase local commits on top, then push |
| Sync state | from the working tree, the local branch and its upstream: `ToSend` (committed or saved here, not pushed), `ToReceive` (newer commit upstream touching this path), `Conflict` (both) |
| Abilities | push access gives `save`, `upload`, `create_folder`, `rename`, `move`, `delete`; read-only access gives `view`, `download` |
| Comments, share | not in Git; greyed out. Sharing is the host's job (collaborators on the host). |

Folders inside the repository are just folders. A team that wants two projects uses two
repositories.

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
- **Every save is a local commit**, which is what #18151 asks for ("a new version on every save").
  **Nothing is pushed on save.** Pushing happens only when the person presses Synchronize, the way
  they'd commit and then push when editing code. The footer's count says how many commits are
  waiting, and closing the app with unsent commits says so (they're safe, just not shared yet).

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

If `git` isn't installed, the Git hub types say so and link to how to install it.

#### Browser (wasm)

A browser can't run `git` or open an SSH connection, so #4838's plan is the right one here too: talk
to the **host's HTTPS API**.

- GitHub: the REST contents and Git Data APIs (read a tree, read a blob, create blobs and a commit,
  move the branch). GitHub's API answers browser requests (CORS).
- Gitea and Forgejo: their REST API has contents endpoints, including one call that changes
  several files in a commit. The instance has to allow browser requests from the app's origin
  (its `[cors]` setting); the Add hub form checks that and explains it if it fails.
- Plain Git over SSH or HTTPS: **not available in the browser.** The type is hidden there.
- Saves are kept in the browser's storage (IndexedDB for the list of pending commits, OPFS for file
  bytes), keyed by hub, account and path, the way #4838 planned. As on the desktop, nothing goes to
  the host until the person presses Synchronize, and "Synced" shows only after the host
  acknowledges the commit.
- The write rule is the same: a file update names the blob it replaces, and a refusal is a conflict.

#### Binary files and size

Designs are stored **as ordinary `.solidcraft` files**, and people can save any other file types
next to them as they like. There's no second storage format: the clone stays readable with any
tool, and a design opened from the checkout is the same file the hub shows. The cost is that each
save stores a whole new copy of the file. For typical part files (well under a few MB) that's fine.
If it stops being fine, the fix belongs in the `.solidcraft` format itself (#626's text form), where
every backend gains from it.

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

Git has no locks, so Git hubs start without them: conflicts are caught when Synchronize pushes and
handled with the chooser, and a conflict copy keeps both people's work. That's enough for small
teams.

Later, **Git LFS file locking** can add reservations: GitHub, Gitea and Forgejo implement the LFS
locks API when LFS is on, and `git lfs lock` / `unlock` works from the desktop. The panel would show
"Reserved by alice" and offer Reserve and Release, and hosts enforce it at push time for files
marked `lockable`.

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

### Side by side

| | SolidCraft server | Git, desktop | Git, browser | Folder |
|---|---|---|---|---|
| list, open | ✓ | ✓ | ✓ | ✓ |
| thumbnails | ✓ | from file | from file, lazily | from file |
| upload, save | ✓ | ✓ commit | ✓ commit via API | ✓ |
| create, rename, move, delete | partly | ✓ | ✓ | ✓ |
| versions | ✓ | ✓ commits | ✓ commits | – |
| sync, sync state | partial (ToReceive) | ✓ | ✓ | – |
| offline | – | ✓ (local commits) | ✓ (browser queue) | ✓ |
| locks | ✓ | later, with LFS | later, with LFS | later, advisory |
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
| GitHub | **paste a fine-grained token** first, with a link that opens GitHub's form with the right permission (Contents read and write) filled in. Token in the keychain. Later, once there's a registered OAuth app: the device flow (show a code, approve it on github.com). | paste a fine-grained token. GitHub's OAuth endpoints don't answer browser requests, so sign-in there stays a token. |
| Gitea, Forgejo | **paste an access token** first. Later, browser sign-in with PKCE on instances that have an OAuth app for SolidCraft. Token in the keychain. | paste an access token (and the instance must allow browser requests) |
| Git over SSH | the person's own SSH setup (agent, `~/.ssh/config`), used through `git`. The app never reads a private key. | not available |
| Git over HTTPS | the person's own credential helper first. If they'd rather the app keep it, a token in the keychain, handed to `git` through a credential helper for that one command, never on a command line or in the repository's config. | not available (use the host's API) |
| Folder | the operating system | none |

In the browser there's no keychain. A pasted token is kept in memory and forgotten when the tab
closes, unless the person ticks **Remember on this device**, which stores it in the browser's
storage for that hub. The checkbox says that's weaker than the desktop keychain, and Sign out
forgets it either way.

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
- **GitHub**: paste a token (with a link that pre-fills GitHub's form), then pick repositories, or
  let it list all of them.
- **Gitea or Forgejo**: the instance's address, then an access token.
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
| `hub.compare` | compare two versions of an item (see below) |

Text goes through the message catalogs, in UK English, like every other label.

## Comparing versions in 3D

The Versions tab's **Compare** opens a side-by-side 3D view of two versions of a design, with the
parts that changed highlighted. It's a Rust and egui port of a compare that's already proven on
real parts: surface proximity with adaptive subdivision, not Booleans.

### Why not Booleans

The obvious way to find what changed is a Boolean difference of the two versions. It doesn't work
well in practice: a parameter change regenerates the whole body, so the two versions share no faces
or edges, and Booleans between nearly coincident surfaces are the case they handle worst. Comparing
surfaces is immune to that.

### How it works

1. **Evaluate both versions** headlessly into meshes, without touching the open document.
2. **Match bodies** across the versions. First by the design's own persistent body names, which
   survive most edits. Bodies left over (renamed, or from imported files without names) are matched
   by a similarity score from volume, area, centroid and bounding box, best pairs first. A pair
   scoring below a threshold isn't the same body: it's one removed and one added.
3. **Classify each pair**: unchanged, moved (same shape, centroid shifted by more than a small
   fraction of the bounding-box diagonal), or modified.
4. **Find the changed surface of a modified pair.** A point of version A whose nearest point on
   version B's surface is further than the tolerance has changed, and the same the other way round.
   A flat face is often one or two huge triangles, so classifying whole triangles would paint the
   whole face. Instead, only triangles that straddle the boundary between near and far are
   subdivided, down to about twice the tolerance, so the highlight hugs a thin change such as a
   chamfer along one edge. Nearest-point queries use a spatial index over the other version's
   triangles.
5. **Summarise**: per body, added, removed, moved or modified, with the volume and area change.

The tolerance defaults to a small fraction of the part's size and has a slider.

### What the viewer shows

- Two viewports side by side, A on the left and B on the right, Z up, with **linked cameras**: orbit
  one and the other follows. The existing compare divider in the render workspace
  (`render_workspace_compare.rs`) is the starting point for the split and its controls.
- Unchanged surfaces in a quiet neutral; on A, removed material in one colour; on B, added material
  in another; moved bodies outlined. Colours come from `theme::Tokens`, and the legend says what
  each means in words, not only colour.
- A list under the views: one row per changed body, with what happened and the volume change. A
  click frames that body in both views.
- Entry points: pick two versions in the Versions tab, **Compare with previous** on a version, and
  **Compare my changes** on an open design (the unsaved state against the version it was opened
  from).
- Later: an overlay mode (both versions in one view), a section plane, and a parameter and timeline
  diff next to the geometry.

### What it needs from the engine

- **Evaluate a design file headlessly** into per-body triangle meshes with normals and body names,
  off the window thread, cancellable. The engine already does this for `solidcraft-cli eval`,
  snapshots and preview meshes; the compare needs it as a library call that takes bytes and a
  quality setting.
- **Mesh properties per body**: volume, area, centroid, bounding box (the measure code has them).
- **Persistent body names** across versions, as the design file keeps them.
- **A spatial index over triangles** for nearest-point queries. `solidcraft_geom` has a BVH.
- **Caps**, since both files are untrusted input: limits on triangles per body, subdivision depth,
  total output triangles and time, with a clear "too large to compare in detail" result instead of
  a hang. No panics; every number from the files is finite-checked.

### Where the code lives and runs

- The proximity maths (point to triangle distance, adaptive subdivision) is pure geometry and goes
  in `solidcraft_geom` (L0). Body matching and the summary go in the engine (L4), behind a
  `hub.compare` command that takes an item and two versions, returns the summary as JSON
  programmatically, and only opens the viewer from the toolbar. The viewer itself is UI (L5).
- **Desktop**: runs on a worker thread, like other long jobs, with progress and cancel.
- **Browser**: the same code built for wasm (everything below the app already must be). It runs off
  the frame in small steps so the page stays responsive; big parts may be slow, so the caps are
  lower there.
- **Server** (optional, later): the same command run headlessly by the server for a pair of versions
  it already stores, cached by the two content hashes and the tolerance, so a team member on a slow
  machine or in the browser gets the result instantly. Run in a separate process with a hard time
  limit, so a hostile file can't take the server down.

## Phasing and upstream

Smallest first. Each phase is useful on its own and ships behind the features table, so nothing
half-done shows up enabled.

| Phase | What | Depends on |
|---|---|---|
| 0 | **The interface.** Add `Features`, the new optional fields and intents to the provider, with tests that a host answering `Unavailable` greys the right controls. The Hub panel reads features instead of assuming the server. The prototype's mock becomes a test adapter. | the `teams-hub` work wiring the panel to our server |
| 1 | **Server versions.** Keep every saved version; History and open-an-old-version in the panel. | 0 |
| 2 | **Server reservations.** Reserve and Release, enforced when a save is published. | 1 |
| 3 | **Version compare.** The side-by-side 3D viewer, first on the desktop, then in the browser. | 1 |
| 4a | **Git behind the team server.** Link teams to organisations and projects to repositories, explicit Sync, pulls on a timer and by webhook, conflicts and held files with the chooser and compare, import a host. See [Git behind the team server](#git-behind-the-team-server). | 1, 2, 3, `git` on the server |
| 4 | **Git, read-only, desktop.** Add an existing checkout. List the branch, show versions from `git log`, open an old version read-only, show sync state against the upstream. No network writes. | 0, `git` installed |
| 5 | **Git, write, desktop.** Save is a local commit of that file; Synchronize is fetch, rebase, push; conflicts get the chooser and conflict copies. SSH and HTTPS through the person's own setup. Clone from a URL. | 4 |
| 6 | **Hosted Git hubs.** GitHub and Gitea or Forgejo with a pasted token; a host account lists repositories as projects. | 5 |
| 7 | **Browser Git.** GitHub and Gitea or Forgejo through their APIs, with the browser-side store. | 6 |
| any time | **Folder hub.** Reuses the local folder provider; no sign-in, no network. Small enough to slot in whenever there's room. | 0 |
| later | OAuth sign-in for GitHub and Forgejo, LFS storage and LFS locks on Git, server reviews, branches and review-and-promote, server-side compare, tags and releases with a BOM, WebDAV, S3, a shared storage contract if upstream picks one. | |

What upstream would need to agree on before any of this goes there:

1. **The Hub panel itself** (#30104): the button next to Home and the panel. That's Acidpix's ask and
   it's independent of storage.
2. **The hub source interface as the one boundary.** That fits what #7420 argued for (one contract,
   backends behind it, no second client per vendor), so it should be offered as that contract or as
   an adapter onto whatever contract maintainers choose, not as a competitor.
3. **Plain `.solidcraft` files on a branch.** #4838 stores designs in a split format of its own;
   this plan deliberately doesn't. That difference has to be talked through with the #4839 author
   before either lands.
4. **Where Git code lives.** Upstream has cloud and Git saves on hold (#4839, November 2026) until the
   maintainers decide how cloud works overall. The interface, the folder hub and the version compare
   don't touch cloud at all and could be offered whenever the panel is. The Git phases wait for that
   decision, and may need to be a
   plugin or a separate crate rather than code in the main tree.
5. **#18151's asks**, and which of them this covers: local-first and a version per save (yes, phase
   5), reopen any version (yes, phases 1 and 4), file linking kept (yes, links are unchanged), assemblies
   following new versions (only as "latest", pinned versions need the link format to carry a
   version), merge (no, waits for #626), fork (a branch, later).

### Upstream PDM work since RFC 0022 (#24799)

Where this plan stands against the PDM threads open upstream in December 2026:

- **A design's link to its record.** Today the team server knows a design by its path in the
  project, and a linked project knows it by the same path in the repository. Nothing is written into
  the design. If a design ever needs to carry its record's id (so a copy saved elsewhere still finds
  it), it goes in `document.metadata` under one reverse-DNS key, for example `org.example.pdm`. That
  key survives inserting the design as a component, Save As and packaging, so it doesn't have to wait
  for plugin storage (#35307).
- **Properties written into files.** The server doesn't write part numbers or descriptions into
  stored designs. If it ever does, every such change re-evaluates the design on its next open until
  the saved model cache stops keying on all of `document.json` (#35475). We won't work around that
  from outside the format.
- **Reading designs without evaluating them.** The server reads a design's links in one place,
  `references()` in `apps/solidcraft-cli/src/serve/teams/presence.rs`. When the CLI gets a JSON
  summary of properties, links and drawings (#35476), that function is the one to switch over.
- **Editor events in the browser** (#35470) matter once the web editor opens team files. Nothing to do
  before then.
- **Git as the Parts Library's backend** (#35211, #4838) clones a repository, pulls on start and
  branches on a conflict, so Git is the store the app talks to. Here SolidCraft stays the PDM: the
  team server holds versions, reservations and permissions, and Git sits behind it as a mirror the
  server syncs with when someone asks. Conflicts stay as two files for a person to choose between,
  with the compare, rather than a branch; reviews use the host's pull requests only when its main
  branch is protected. An upstream plan can offer both: the library reading a repository directly
  for people without a team server, and a team server's linked project for teams.

None of this needs a comment on an upstream issue now. When the project owner wants to offer it, the natural
places are #18151 (the Git hub idea) and #30104 (the panel).

## Open questions

1. When we offer this upstream, do we pitch it as the shared storage contract, or as an adapter onto
   whichever one maintainers pick?
2. Should the server keep versions forever by default, or prune after a set time (an admin
   setting either way)?
3. Should the server compute compares ahead of time for teams (faster, costs server time), or only
   when someone asks?
