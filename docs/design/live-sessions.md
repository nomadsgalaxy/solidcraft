# Live sessions: several people in one team design at once

Status: design only, nothing is built. This is an outline to argue with, not a settled plan. It
comes after the PDM work it depends on: server versions and reservations, Git behind the team server
with review and reservation expiry, and the plugin API, all of them live
([hub-sources.md](hub-sources.md), [permissions.md](permissions.md)).

The short version:

- A **live session** is one shared working copy of one team design, held by the team server. Open a
  design someone else is editing and you join them: you see their edits land as they make them,
  where they're working and what they have selected. Creators edit the shared copy; Workers propose
  changes that a Creator accepts, as upstream planned.
- It's **not** a real-time merge of separate copies. There's one copy, one order of changes, one
  reservation and one Git LFS lock, held by the session for everyone in it. Designs don't merge like
  code, so we never ask them to.
- **Save** works as it does now: it makes a server version with a note, and Git sync and review run
  as already designed. Nothing in a session is a version until someone saves.
- It builds on upstream's live co-editing work (#5184, claim #7547): changes travel as **effects**
  (what a command changed, from the design compare in #7683), never as commands to replay; roles
  are #7684's **Creator, Worker and Viewer**; meshes travel in #7685's codec. The server side,
  where Teams decides who's in and the server keeps the order, is ours.
- Outside the session, people see "Live: Ann, Bob" next to Opened by and Reserved by, and the file
  is read-only for them until they join. Git users see the LFS lock. A plugin for another CAD
  program can see all of that but can't join.

## Contents

1. [What it is, and what it isn't](#what-it-is-and-what-it-isnt)
2. [Words](#words)
3. [How it sits on upstream's direction](#how-it-sits-on-upstreams-direction)
4. [The server's part](#the-servers-part)
5. [Locks and Git](#locks-and-git)
6. [Desktop, web and plugins](#desktop-web-and-plugins)
7. [Phases](#phases)
8. [Decided](#decided)
9. [Open questions](#open-questions)
10. [Risks](#risks)

## What it is, and what it isn't

The people who keep CAD in Git today asked for one thing: editing that works like a shared online
document, where you see other people's edits as they happen. They also told us how they work now,
and that's the constraint this design keeps:

- **One hard requirement:** a Git LFS lock is held while someone has the file open, so nobody
  outside can push a change to it.
- **Nobody edits one file at the same time today.** When a lock has expired and a late change turns
  up anyway, it's kept as a separate fork, because two versions of a design can't be merged line by
  line the way code can.

A live session keeps both rules and removes the waiting. The file still has one lock and one copy.
What changes is that the copy lives on the server instead of on one person's computer, so several
people can be in it at once, and the server puts their changes in one order.

What it is:

- One shared working copy per design, held by the team server, joined by opening the design.
- Each change is one undo step, sent as the effect it had on the design, checked by the server and
  passed on to everyone in the session in one order.
- Presence: who's in, what they're editing, what they've selected, and their view when they share it.
- One reservation and one LFS lock for the whole session, so the outside world sees one editor.
- Save makes a server version. Git sync, review branches and pull requests work as they do now.

What it isn't:

- **Not a real-time merge of separate copies.** Two people editing their own copies offline and
  merging later is upstream's branch-and-merge work (#626 Phase 3), and it's a different feature. A
  session never merges two diverged designs. A change made on an old state of the design is either
  re-run on the current state or refused, never merged silently.
- **Not a CRDT.** The server is the one place changes are ordered and checked, which is what #5184
  proposed and what every comparable tool its research found does.
- **Not a new history.** The session's changes aren't commits or versions. History is still server
  versions, and Git behind them.
- **Not for every file.** Only `.solidcraft` designs on a team server. Local files, plain Git hubs and
  folder hubs don't go live, and nor do other file types (drawings exported as PDF, STEP, files from
  other CAD programs).

## Words

Words from the PDM RFC (#24799) where they mean the same thing, so the two read together.

| Word | Meaning |
|---|---|
| **Session** | One live, shared working copy of one design, held by the team server. At most one per design. |
| **Member** | Someone in a session: a person in the app or the browser, or an agent. Each has a role. |
| **Creator, Worker, Viewer** | The session roles from #7684. Worked out per person from Teams access ([Who can join](#who-can-join)). |
| **Change** | One undo step's effect on the design: the design compare of before and after (#7683), with the base it was made on. Never the command itself. |
| **Head** | The session's current state: the version it started from plus every change accepted since. |
| **Proposal** | A Worker's changes, kept apart from the head and shown to everyone as a ghost until a Creator accepts or declines them. Upstream's "own changeset" for a Worker. |
| **Claim** | "Ann is editing Sketch 3": a short-lived mark that keeps others from starting to edit the same feature or sketch at the same time. |
| **Parked** | A session nobody is in any more that still has unsaved changes. It keeps its reservation and lock. |
| **Fork** | A design saved next to the original, as `<name> (live session, <date>).solidcraft`, rather than on top of it. The same thing as the conflict chooser's Keep both. |
| **Reservation** | Our server's check-out ([hub-sources.md](hub-sources.md#whats-built-versions-reservations-compare)). The RFC's "check-out" is the same idea. |
| **Version** | A server version, made by an explicit Save. The RFC's "revision" maps on to it once release states exist. |

## How it sits on upstream's direction

### Where upstream is (as of 19 December 2026)

- **#5184** is the research issue. Its first proposal was "one shared working copy": one peer puts
  the changes in order, checks each one the way opening a file would, and passes it on, with changes
  sent as the effect a command had, because the same command can mean something different on
  another machine (evaluation isn't bit-identical across platforms and builds).
- **The direction a maintainer then set** is built on version control: each change a commit, one
  changeset per person, merged deliberately, with a live layer that streams the author's meshes as
  a translucent ghost so nobody rebuilds per edit. The plan around it adds a version gate in the
  handshake, signed and hash-chained frames, three kinds of message (ephemeral, state, chained),
  64 KiB frames over a WebSocket on port 443, and a relay that forwards sealed frames and never
  reads or orders them.
- **Slices:** #7682 (the testkit crate) has landed. #7683 (design compare), #7684 (roles) and #7685
  (mesh codec) are open drafts that nothing calls yet. The claim (#7547) says live co-editing is
  paused while the network side is made safe.
- **Nearby:** #626 (stable text form, semantic diff, three-way merge per feature), #1017 and #1134
  (ids that don't collide, references by id), #4838 and #4839 (Git cloud saves, on hold), and the
  #1989 control-channel work, which established that an agent's slow command is computed again for
  the design as it is when a person edits meanwhile.

### What we take as it is

| Piece | Upstream | What a session uses it for |
|---|---|---|
| Changes as effects | #5184, point 1 | A change on the wire is what one undo step changed, never a command to replay. |
| Design compare | #7683, `design_diff::diff`, `Touched`, `overlaps` | Builds each change, decides whether a change made on an old base still applies, and decides whether an undo would undo someone else's work. |
| Roles | #7684, `Access`, Creator / Worker / Viewer, `may_present` | Each member's role, checked in the app and again by the server. The Viewer's allow-list of commands is used unchanged. |
| Mesh codec | #7685, `solidcraft-collab-wire` | The author's meshes go out with each change so others see it before they've evaluated it; Viewers get only meshes. |
| Wire and `Link` | the 30 October plan: message kinds, frame size, WebSocket on 443 | The server is one more `Link` endpoint. Same frames, same caps, same decoders. |
| Presence | the 30 October plan and the review notes on #5184 | Badge as the bubble, no animation, faint where the model hides it, a cap with a count, a marker at the screen edge, camera shared only while someone watches. |
| Version gate | the handshake | Everyone editing runs the same SolidCraft release as each other ([Ordering](#ordering)). |
| Re-run on the current design | #1989 | A change made on an old base is re-run for the design as it is, as an agent's command already is. |

### Where the server side is ours

- **The server hosts and orders.** Upstream's relay never reads or orders anything, because the
  design lives with the people editing it. On a team server the design already lives on the server,
  the server already decides who may read and write it, and it already holds reservations and
  versions. So it takes the ordering role #5184 described ("one peer puts the changes in order") as
  a member of the session with its own key. The frames stay upstream's, so an app-hosted session
  through upstream's relay and a server-hosted one can share the same client code.
- **Membership comes from Teams, not a member list in a repository.** Upstream's trust anchor is a
  signed `collaboration/members.json` in the design's repository. Ours is the Teams resolver: the
  server works out each person's role when they join and again whenever access changes, and signs
  the session's member list with its own key. The app already trusts that server through its sign-in.
- **History is server versions with Git behind them**, not one jj bookmark per person. A session's
  changes never become commits; a Save does, through the sync that already exists.
- **Workers match upstream.** Upstream settled on one changeset per person, merged deliberately:
  a Worker edits in their own changeset and a Creator merges it. A session does the same by default.
  A Worker's changes are a proposal, shown to everyone as a ghost, and they reach the shared copy
  only when a Creator accepts them ([Workers' proposals](#workers-proposals)). Creators edit the
  shared copy directly, which is the one place a session goes beyond upstream's per-person changesets.
- **Direct editing for Workers is a team setting.** A team that wants Workers to edit the shared copy
  as Creators do turns on `may_edit_shared`, a per-member switch beside #7684's `may_present`. It's off
  by default. A Teams worker can save a version outside a session with nobody's approval, so some
  teams will want it on; that's their call, not the default.

None of this needs anything from upstream that it isn't already building, and nothing here asks
upstream to change direction. If upstream's per-person changesets land, they're the merge path for
work done outside a session and the format of a Worker's proposal inside one.

**Offering it upstream.** Two things are worth offering once upstream picks live co-editing up again,
and not before: `may_edit_shared` on #7684, and the team server as a `Link` host on #5184. Nothing is
posted now.

## The server's part

### Where the session lives

Two ways to run it, both behind the same `Link` interface:

| | The server hosts (proposed) | An app hosts, the server relays |
|---|---|---|
| Who orders changes | the team server | the first person's app |
| When the host leaves | nothing happens; the session goes on | the session moves to someone else's app, or ends |
| Server restart | the session reloads from its journal | the session survives if the host's app does; the relay reconnects |
| Saving | the server already has the head; Save is a server write | the host's app uploads, as a Save does today |
| Reservation and LFS lock | the server holds them for the session | the host's app holds them, so they move when the host does |
| Browser members | join over `wss://` on the server's own origin | the same, through the relay |
| The server sees the design | yes, as it already does | it doesn't need to (sealed frames) |
| Server work | applying changes to the design's JSON and checking them; no geometry | forwarding frames |

The server holding the session wins for Teams because everything that has to survive a person
leaving (the lock, the copy, the order) is already on the server. The relay mode matters for people
working without a team server, and that's upstream's job, so we'd only keep the client compatible
with it.

**The server doesn't evaluate geometry at first.** It applies each change to the design's JSON,
checks it the way opening a file does (the same reader, caps and finite checks), and passes it on.
The apps evaluate. Viewers get meshes from an editor's app, as upstream planned ("made for them by a
Creator who's online"). Evaluating on the server, with the same headless engine the server compare
already runs in its own process, is a later phase for Viewers who join when no editor is online.

### Who can join

Anyone who may see the file may join. The role comes from the resolver, worked out on join and again
whenever access changes:

| Teams access on the file | Session role | What they get |
|---|---|---|
| Write, plus the new ability `live.lead` (by default: team `creator`, and `manager` when they also have write) | **Creator** | edit; accept proposals; present; end the session; remove a member from the session |
| Write (team `worker`, a share with write, a guest with write) | **Worker** | propose changes for a Creator to accept; edit the shared copy directly only when the team turns on `may_edit_shared` for them; present when a Creator allows it |
| Read (team `viewer` with `files.read`, a read share, the auditor) | **Viewer** | meshes only, as #7684 and #7685 have it; may still download the last saved version, as they can today |
| View only (team `viewer`) | **Viewer** | meshes only, and nothing they couldn't already preview |
| Manager without write | **Viewer**, plus | may end the session and break its reservation (`reservations.break`), with the same audit line and notice as today |

- An agent joins with the role of the person whose token it uses. Upstream's rule stays: inviting,
  changing a role, removing someone, sharing and merging ask a person first, whatever the agent's role.
- If someone loses access mid-session, the server removes them within one heartbeat and their app
  drops to a read-only copy of the last state they saw, kept in local recovery.
- A person's name shows under the existing presence rule ([hub-sources.md](hub-sources.md#presence-and-where-used)):
  named to people who'd see them in Opened by, counted for everyone else.
- The server re-checks every change against the author's role and refuses one a Viewer sent, so the
  app's checks are never the only guard.

### Presence and cursors

Presence grows out of Opened by, which the server already keeps in memory with a 90-second timeout.

- **What's shared:** who's in, their colour, and what they have open, selected and are editing, named
  by persistent ids (features, sketches, components, and faces and edges by persistent name where
  they have one). It's latest-wins, never stored, never a version, never an undo step.
- **The camera** is shared only while someone watches or follows you, and you always see "Ann is
  watching you" with a Stop. Presenting (everyone follows one person, each asked first) follows
  #7684's `may_present`.
- **Claims:** opening a sketch, or an edit dialog for a feature, claims it. Others see it outlined in
  that person's colour and can't start editing the same feature until the claim is let go or times
  out. Editing other features goes on as normal. That's the answer to upstream's question 7 ("two
  people in one sketch") for the first phases: not at the same time.
- **Colour:** one per member per team, kept across sessions, from the theme's tokens and following
  the colour-vision modes.
- **How it looks** follows the notes on #5184 rather than inventing new ones (above).

### Ordering

Every change carries the head it was made on (its base). The server keeps one counter, in the
session's journal on disk and nowhere else, so there's never an in-memory count that can drift from
the stored one after a restart.

1. **The base is the head:** the server checks the change, gives it the next number, writes it to the
   journal and sends it to everyone. This is the common case: a change takes one round trip.
2. **The base is older** (someone else's change landed in between): at first, the server refuses it
   and says why. The author's app takes the new head, re-runs the command on it (the #1989 rule) and
   sends the new change. That's invisible when it works. When the command no longer makes sense (the
   face it picked has gone), the author sees "Ann changed Extrude 2 first" and their edit is undone
   locally.
3. **Later:** when the change doesn't overlap anything that landed since its base (#7683's
   `overlaps`), the server applies it field by field without a re-run. That needs ids that never
   collide (#1017) and the per-feature merge rules of #626 Phase 3, so it waits for them.

Each app shows its own change straight away, applies everyone else's off the window thread, and
combines a burst into one evaluation, as #5184 point 4 proposed. The author's meshes come with each
change (#7685), so others see the result before their own evaluation finishes.

**Version gate.** Everyone who edits runs the same SolidCraft release. Upstream asked whether to gate
on the exact build or on the kernel version. For a team server the admin decides which release
people use, so the release is the gate. Someone on another release joins as a Viewer, with a message
saying which release the session needs. The saved file is whatever the design's JSON says, so a
geometric difference between platforms (#5184's seed 67 builds one body on Linux and two on Windows)
can't change what's saved, only what each person sees.

### Workers' proposals

- A Worker edits as normal in their own app. Each change goes to the server as part of their
  proposal, with its base, instead of into the head. The server keeps it in the journal, so a
  proposal survives a drop or a restart like everything else.
- Everyone sees a proposal as a ghost in the Worker's colour, from the meshes that come with each
  change (#7685), and the Creators get a notice. The Worker sees their own proposal as a normal model.
- A Creator opens it in What changed (#7683's compare against its base) and **accepts** or
  **declines** it. Accepting applies it to the head as one change, through the same ordering rule
  as any other: if the head has moved since its base, the Worker's app re-runs the proposal on the
  current head first, and if that fails the Creator sees what got in the way. Declining keeps the
  proposal with the Worker, who can rework it or save it as a fork.
- A proposal counts as unsaved work for parking and expiry, so it's never dropped; on expiry it's
  saved as a fork like the rest.
- With `may_edit_shared` on, that Worker's changes skip the proposal and go straight to the head.

### Undo per person

Undo in a session undoes **my** last change, never the session's.

- It's sent as a new change: the reverse of mine, made against the current head.
- It's refused if anything that landed since touches the same thing (#7683's `overlaps`), with
  "Ann has changed Extrude 2 since. Undoing yours would undo hers too." Redo works the same way.
- Joining a session is an undo boundary. Saving isn't.
- Going back further than one person's steps is a Creator's job, and it's the one that already
  exists: make an old version current.
- Outside a session, undo is unchanged.

### When someone drops, or the server restarts

- **An app drops.** Its presence and claims time out (90 seconds, as Opened by does now). The session
  goes on. When the app comes back it sends its last number, and the server sends what it missed,
  or the whole head if that's shorter.
- **Edits made while disconnected** are kept locally and sent on reconnect like any change on an old
  base: re-run if they still make sense, otherwise offered as a fork. They're never dropped and never
  forced in. The app says "Reconnecting, your edits will be sent" while it's offline.
- **The server restarts.** The session reloads from its journal (the version it started from plus
  every accepted change, written before each change is passed on), and the apps reconnect. The
  journal lives in the server's state folder, keyed by the file's stable id, never its path.
  The file can't be renamed or moved during a session anyway, because the reservation already
  blocks that.
- **The journal isn't a version.** It's the session's recovery, like the app's own local recovery.
  It goes when the session ends.

## Locks and Git

### One reservation and one lock for everyone

- **Starting a session reserves the file for the session.** The Hub shows "Reserved by live session
  (Ann, Bob)". If Ann had already reserved the file, her reservation becomes the session's, and she's
  its lead.
- **The LFS lock comes from the existing mirror:** reserving takes the host's LFS lock when the
  repository has locking. For a session it's taken as the server's service account, with
  `ours` recording the session, rather than as one person. A lock taken as Ann would have to be
  unlocked and taken again as Bob when Ann leaves, and in that gap someone outside could take it.
- **One lead at a time.** The lead is whoever started the session, then the longest-present editor
  when they leave. The lead's name is what other people see first, and who gets the notices. It
  doesn't change who holds the lock.

### When the last person leaves

- **Nothing unsaved:** the session ends, and the reservation and LFS lock are released. If someone
  had reserved the file before the session started, it goes back to them.
- **Unsaved changes:** the session parks. The reservation and lock stay, shown as "Reserved: unsaved
  live changes (Ann, Bob)". Anyone with write who opens the design rejoins the parked copy and can
  save it. The last editors get a notification.
- A parked session never saves itself, because a version is always an explicit save. It stays
  parked until someone saves it or it expires ([Decided](#decided)).

### Saving

- Anyone who can edit presses **Save**. The server writes the head as a new server version, with the
  person who saved as its author, the note from the Save dialog, and the session's members since the
  last save recorded with the version. The session goes on with that version as its new base.
- **Git** works as designed: Sync turns the version into a commit, with the person who saved as the
  author. If they can't push to the branch, it goes to a review branch and pull request as it does now.
- **The push has to pass the host's lock check.** A host refuses a push that changes a lockable file
  someone else holds the lock on. If the service account holds the session's lock, a sync that
  includes that file pushes as the service account, with the person who saved still the commit's author.
- **Release on save** keeps its meaning for one person alone. In a session with others in it, it's
  hidden.

### Expiry

- **A live session's reservation never expires.** Each heartbeat from a member with write refreshes
  it, so expiry can't drop a lock under people who are working.
- **A parked session's clock starts when it parks.** On expiry, the server saves the parked head as a
  fork next to the original, makes a version of it, releases the reservation and the lock, and
  notifies the last editors. Nothing is thrown away. That's the same rule people already follow by
  hand: a late change becomes a separate fork.
- **A late change after expiry** (an app reconnecting with edits after its session's lock is gone)
  is offered as a fork too, never applied on top.

### What someone outside the session sees

| Who | What they see | What they can do |
|---|---|---|
| A Teams member in the Hub | "Live: Ann, Bob" beside Opened by; "Reserved by live session" | Join, if they may see the file; otherwise nothing new |
| Someone on an older SolidCraft release | Reserved by, as today | Open a read-only copy of the last saved version |
| Someone with View only | the badge and a count, under the presence naming rule | Join as a Viewer |
| A plain Git user | the LFS lock, held by the server's service account | Nothing: the host refuses their push to the file until it's released |
| The plugin API | `live` on the item: members (named or counted), since, unsaved yes or no, last saved version | Read, download the last saved version, show the state. Saves and reservations get `423 reserved` as today. |

The listing and `GET /item` gain one optional field, `live`, so older clients keep working and just
see Reserved by.

## Desktop, web and plugins

- **Desktop app:** a full member. Opening a design from the Hub joins its session if there is one.
  The Collaboration window from upstream's plan lists members with their roles, claims and the show
  and hide switches. Local files never go live.
- **Web app:** joins over `wss://` on the server's own origin, so there's no mixed-content problem.
  The engine is the same code built for wasm, so it evaluates the same way, only slower: it shows
  the author's meshes first and its own evaluation when that's ready. On a design too big for the
  browser it can join as a Viewer.
- **Agents** (MCP, the control channel, the agent chat) join as members, as above.
- **Plugins for other CAD programs** (the add-in for Fusion, for example) can't join. They edit their
  own program's files, not SolidCraft designs, and they couldn't apply a SolidCraft change if they
  were sent one. What they get is the same PDM API they use now, plus the `live` field:
  - in a listing, a SolidCraft design in a session shows as live and reserved, with who's in it under
    the naming rule;
  - they can download the last saved version, read-only;
  - a save, reserve or move of it gets `423 reserved`, naming the session, as any reservation does;
  - their own files work as they do now: reservations (check-out), versions, Git sync. Live sessions
    don't apply to them.

## Phases

The starting point is the PDM done and live: server versions and reservations, Git behind the team
server with LFS lock mirroring, review branches and reservation expiry, and the plugin API. Each
phase is useful on its own.

| Phase | What | Needs from the PDM | Needs from upstream |
|---|---|---|---|
| L0 | **Live state in the API.** `live` on items and listings, "Live: …" in the Hub, the plugin API's new field and its `423`. No sessions yet, only the field and the rules for showing it. | presence (Opened by), reservations, the plugin API | nothing |
| L1 | **Watch someone edit.** One person edits as today, holding the reservation. Others who open the design follow live, read-only: changes and meshes from the editor, through the server. Presence and claims shown. This is already useful for design reviews, and it's what the community server in upstream discussion #19513 found people needed first ("the second person watches and takes over when it's free"). | reservations, presence | #7683 (changes), #7685 (meshes), the wire envelope and `Link` |
| L2 | **Pass the pen.** A session holds the reservation and LFS lock; one editor at a time, handed over by request. Journal, restart, parking, expiry to a fork, Save from the session, Git sync and review from a session's versions. | reservations with expiry, LFS lock mirroring, versions, Git sync and review | #7684 (roles, `may_present`) |
| L3 | **Several editors.** Creators edit the shared copy together; Workers propose and a Creator accepts or declines. Changes on an old base re-run or refused, claims on features and sketches, undo per person, the version gate. | as L2 | #7683's `Touched` and `overlaps`, and What changed for reviewing a proposal; #7684's Worker rules; per-person undo in the engine (#5184 point 3) |
| L4 | **Web, Viewers and the team setting.** Browser members, Viewers on meshes only from an editor's app, and `may_edit_shared` for teams that let Workers edit directly. | as L2, plus the team settings page | #7684's Viewer list for the browser build; `may_edit_shared` in #7684 if upstream takes it (we carry it ourselves until then) |
| L5 | **Fewer re-runs.** A change on an old base that overlaps nothing since is applied without a re-run. | as L3 | #626 Phase 3, #1017, #1134 |
| later | Server-side evaluation for Viewers when no editor is online; app-hosted sessions through upstream's relay for people without a team server; a second look at CRDTs once ids are stable everywhere, as the #5184 thread suggested. | | |

## Decided

Settled on 19 December 2026:

- **Workers propose by default,** as upstream plans: their changes go to a Creator to accept.
  Letting a Worker edit the shared copy directly is the team setting `may_edit_shared`, off by default.
- **A session with unsaved changes stays parked until expiry.** It never saves a version by itself;
  on expiry it becomes a fork.
- **The server's service account holds the session's Git LFS lock,** so there's no gap when people
  leave.
- **Upstream, later:** offer `may_edit_shared` on #7684 and the team server as a `Link` host on #5184
  once upstream resumes live co-editing, not before. Nothing is posted now.

## Open questions

1. **The commit for a version saved in a session:** the person who saved as the author (proposed),
   with the other members as `Co-authored-by` lines, or only the one author?
2. **Expiry for a parked session:** the same expiry as any reservation, or its own setting? And
   should a Creator be able to save the fork somewhere other than next to the original?
3. **Two people in one sketch:** not at the same time in the first phases (claims). Is that enough
   for how the team works, or is it the first thing people will ask for?
4. **The version gate:** the exact release for everyone who edits (proposed), with anyone else as a
   Viewer?

## Risks

- **Upstream changes direction or stays paused.** L0 to L2 need only the compare, the roles and the
  codec, which are written and tested as drafts. If they don't land, we'd carry them in our fork,
  which is a maintenance cost, and they could move under us.
- **Evaluation differs between platforms.** People on Windows and Linux can see different geometry
  from the same design. The saved JSON is the truth either way, but "what I saw isn't what Ann saw"
  will confuse people. The author's meshes help; server evaluation in a later phase settles it.
- **Re-runs feel bad under load.** If three people edit the same part fast, re-runs and refusals
  happen often. Claims keep most of them apart; the rest show "Ann changed it first".
- **The service account's lock.** Every Git user sees the server's account as the holder, and a
  sync of a locked file has to push as that account. If the host's lock check and our push identity
  get out of step, syncs will be refused.
- **The server becomes a bigger target.** It now holds working copies, not only saved files. The
  journal lives with the rest of the state and gets the same backups, permissions and caps, and the
  decoders are the ones upstream fuzzes.
- **A long parked session blocks people.** Until expiry, a parked design is read-only for everyone
  who wasn't in it. Clear notices to the last editors and a Creator's "save as fork and release"
  keep it from turning into a silent block.
