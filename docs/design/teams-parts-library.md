# Team files in the Parts library

Status: design for approval, 2026-12-10. This replaces the separate phase-2 Data panel and the earlier entry experiments. Team files belong in `Product::PartsLibrary`, alongside local folders and server folders. Both installed SolidCraft and the web app use the same provider-backed library.

This is design and scratch UI evidence only. No authentication service, web provider or production migration has shipped. The [mockup index](teams-parts-library-mockups/README.md) distinguishes real existing behavior from proposed compositions.

## Reuse references

The visual catalogue is on the local `ui-catalogue` branch, under `docs/design/ui-catalogue/`. The links below name those documents as they will live together; until integrated, open the sibling `tang` worktree. Component names also identify the source owner in this phase-2 snapshot.

| Reference | Existing component or binding rule |
| --- | --- |
| C1 | Catalogue `parts-library.md`, Layout and tokens; `panel_runtime/production.rs`, `Product::PartsLibrary`, retained controller, shared 32-point header, 28-point actions, 324 preferred width, 12/6 body insets. |
| C2 | Catalogue `parts-library.md`, States and gestures; kit `part_card`, `part_row`, `folder_button`, `PartCardSize`, scoped filter, sort, segmented size/dropdown, `catalog_footer`. |
| C3 | Catalogue `components.md#catalog_layout`, `#value_row`, `#section_heading`, `#menu`, `#menu_submenu`, `#window`, `#window_pages`; kit `CatalogLayout`, `Menu`/`Item`, `Window`, `Confirm`. |
| C4 | Catalogue `surfaces.md`, Home / Start page and Web server folder window; `start_page::Page`, `RailItem`, `file_view::recent_row`, `WebApp::server_panel`, `name_list`, breadcrumbs, Save Here and explicit replacement. |
| C5 | Catalogue `parts-library.md`, File preview; `file_preview`, `PreviewTextures`, existing terminal placeholder, backdrop and hover lift. |
| C6 | Catalogue `surfaces.md`, Review, comments and collaboration; `review_pins.rs`, Review list, model pins, thread card, Go there and Resolve/Reopen. |
| C7 | Catalogue `surfaces.md`, Attention badge, Viewport status, Tooltips and Toasts; `attention_mark`, `viewport_status`, `BackingTooltipExt`, `documents::tab_tip`, Messages. |
| C8 | Catalogue `parts-library.md`, Native app connecting to Team servers; Preferences page/section/field rows, Assistant sign-in/waiting precedent, host `Secrets` and native `Keychain`. UI Profiles are layouts, never identities. |
| R1 | Repository independence/assets rules: original icons, bundled fonts and example data only. No proprietary imagery or wording in these deliverables. |
| R2 | Everything is a command; explicit calls do not open dialogs. Accepted UI architecture D6/D15: command intents and typed drag payloads. |
| R3 | Thin UI, swappable hosts, wasm and async work: transports, filesystem and credentials stay in host adapters. |
| R4 | Per-document ownership: library navigation cannot replace a document binding or dirty state; acknowledged conditional saves decide when clean. |
| R5 | Shared containers, panels and measured app bar: extend shared pieces rather than copying them; no private chrome, camera handler or tooltip painter. |
| R6 | Capabilities come from the server, authorization is enforced there; missing data stays missing. No invented locks, presence or offline sync. |
| R7 | Text uses pending locale catalogs/glossary in production; shortcuts use the keymap; defaults need owner approval. |

Each decision below cites its reuse reference. The internal comparative research is deliberately not copied into this public-safe document.

## Providers replace paths at the UI boundary

Keep one `LibraryState` and one panel runtime registration. Separate `SourceId`, `AccountId`, opaque `LocationId` and `ItemId` from display labels and paths. A local folder, a plain server folder and a team location implement the same host-neutral provider protocol. A team location includes the canonical server origin, authenticated subject, team/project scope and item identity. Paths remain locators for today's API, not global identities. [C1, C2, R3, R4]

The library emits asynchronous intents: `List`, `Thumbnail`, `Describe`, `ResolveOpen`, `ResolveInsert`, `PickDestination` and `Refresh`. Each carries a request ID, source/account generation and bounded arguments. The host returns `Listing`, `Picture`, `Detail`, `ResolvedDocument`, `ResolvedInsert`, `Destination` or a typed error. UI rendering never waits for network, disk, keychain or mesh work. Cancel when navigating, but also reject stale results by generation because cancellation can arrive too late. [C2, C5, R3]

A listing contains its canonical location, server-filtered breadcrumb ancestors, entries, optional next cursor and actual capabilities. Entries contain name, kind, optional modified time/size/count/thumbnail revision, and permissions. Keep current virtualization, six placeholders, filtering, card sizing and refresh semantics. Fetch bounded pages, deduplicate by ID and cap retained items. No synchronous wasm filesystem fallback. Search is explicitly within the current folder unless a separate server-search mode and scope are selected. [C2, R3, R6]

Native local providers retain folder picking and filesystem jobs. A browser advertises only storage it supports; it must not show a fictitious “This computer” folder tree. Browser file selection can still open/upload a file using the host picker. Both hosts provide server and team adapters, thumbnail decoding and a document resolver. Plain server mode retains token auth where supported; Teams credentials are separate. Library availability means at least one supported source or an available Connect action, outside Home. Removing `cfg(wasm)` alone is insufficient. [C4, C8, R3]

Production command registrations should cover source selection/connect/disconnect, refresh, navigation, describe, open/insert, destination selection and Review comments. Reuse existing `view.parts_library`, file and component commands where their meaning matches; register additions with our own `library.*` and `teams.*` IDs. Interactive pickers return targets to commands. API/MCP calls with explicit targets return results without opening UI. Network services return intents/results to these owners. Sign-in uses BeginAuth/CancelAuth/RefreshAuth intents; a programmatic BeginAuth returns the authorization challenge and status, while the interactive host opens the browser. It does not silently open an account dialog. [R2, R3, R7]

## Source chooser, navigation and files

The existing documents app-bar item still toggles Parts library. The wordmark stays passive. The dock starts below the ribbon; no new column above the application bar. Preserve saved placement, collapse, close, float and pop-out. Keep the current closed default, including on a team server, until a separate default change is approved. [C1, R5, R7]

Add a source button at the start of the library body, using `folder_button`/menu button plus a kit `Menu` of `Item`s. Replace the header's Choose another folder action with Choose source; local Choose folder remains inside that menu. This is a new composition, not an existing source selector. Its grouped rows are local folder roots, then server/account headings and visible teams, plus Connect to team server. Show the selected source and its connection state. Account identity belongs in the group heading so equally named teams on different servers are distinguishable. No server credentials in labels or tooltips. [C1, C2, C3, C8]

Below that source row, preserve the current order: breadcrumb and count, scoped filter, size control, scrolling cards/list, catalog footer. Team root shows Recent, Shared with me and project folder cards. A project opens its folders and files in place. Recent means this account's successfully opened team files, not project-wide activity; Shared with me uses server-filtered shares, including a directly shared file without fetching hidden parent/team metadata. Pseudo-folders have labels, not made-up child counts. Breadcrumbs never navigate above the permitted scope. A shared item's full location is shown only to the extent the server authorizes it. [C2, C4, R6]

Keep Name/Modified ascending/descending and Small/Medium/Large/List. The narrow size control already becomes a dropdown; do not add a Team-specific view mode. Scoped filter state and navigation are remembered per source/account. Returning to a source restores its last folder; changing source does not open or save anything. [C1, C2, R4]

All file pictures go through `PreviewTextures` and `file_preview`. Fetch thumbnails through the authenticated adapter, keyed by origin, subject, item and revision. Bound decoded dimensions and byte sizes, drop textures on sign-out, and use the existing placeholder for absent/failed previews. Do not repeatedly retry an absent thumbnail. Folder cards retain their existing folder face. A source button or metadata card does not introduce a second file renderer. [C2, C5, R3, R6]

One click selects, a second click or Escape clears; double-click Open opens the document. Context Open and Insert keep their existing meanings. Drag the card into the assembly to insert a linked component. Resolve an authorized download into an engine-owned VFS/cache scope first; the UI never passes a server URL as a filesystem path. A drop records intent and placement, fetches asynchronously and inserts only if the target document and command context are still valid. Cancellation or a failed fetch changes neither geometry nor dirty state. Persist the source item's origin/identity in the link contract, not an expiring cache filename or token. Until the link format can preserve remote identity on reopen, disable linked insertion with a reason rather than silently producing a broken link. [C2, R2, R3, R4]

Capabilities distinguish preview-only, readable and writable. Preview-only Open routes to the existing mesh viewer; it cannot acquire editable/downloadable content. Readable Open may create a read-only editing document; Insert requires downloadable source plus an editable target. Hide irrelevant future actions; for familiar actions that are unavailable, use shared disabled rows with a reason. Recheck on the server. [C2, C3, R6]

## Selected-file detail card

Add one selected-file detail region below the listing, within the same panel body. This is new file content composed from `CatalogLayout`'s separately scrolling body/footer, `section_heading`, readout/value rows and normal Open/Insert actions. It is not a second panel or a popover that obscures cards. Keep caption/actions reachable while metadata scrolls. Selection alone may load metadata but does not open the document. [C2, C3, R4]

Show name, kind, authorized location, modified time/author when supplied, and readable/writable state. Offer Open and Insert through the same commands as the card. Do not show fake “currently open by” information, empty Versions/Uses/Used in tabs or an owner as if they were the last editor. Closing/clearing selection restores the list's space. A narrow panel keeps the detail card stacked, with wrapping readouts. [C3, R6]

## Open, Save and document identity

File > Open and Home's Open action lead to the existing server-picker composition extended with provider destinations. Local native dialogs remain host-owned. Reuse `Window`, project/page navigation, folder breadcrumbs, Parent/New folder/Refresh, `name_list` and the pinned From this computer action. On narrow hosts use the existing page/navigation dropdown. The same target resolver backs library Open; the picker is task-oriented selection, not a new permanent data browser. [C3, C4, R2]

Save As uses the same destination browser with a name field and explicit Save Here. Existing-file replacement goes through `Confirm` and a conditional write. Save uses the open document's binding, never the library's current folder. Home retains its existing New/Open/Recent/Recover/Export rail and narrow dropdown; team files join its existing Recent rows with location text. No Team files rail entry. [C4, R4, R5]

A document binding records origin, authenticated subject, item/path, acknowledged ETag and write capability independently for every tab. A successful Save As updates that tab's binding only after acknowledgment. Source changes, sign-out or another account signing in never retarget it. A binding owned by alice does not silently save as bob. Reauthenticate as the bound account or explicitly Save As with the other account. Keep recovery data and dirty buffers when access is lost. [C4, R4]

Retain the existing queued conditional-write behavior: new file uses `If-None-Match: *`, replacement/save uses the last acknowledged `If-Match`. A failed/412 write remains dirty. Show “A newer save exists” with actions to inspect/reload after dirty confirmation or Save As; never retry an overwrite unconditionally. Out-of-order acknowledgments cannot mark newer edits clean. Local recovery is not an offline synchronization promise. [C4, C7, R4]

## Review, attention and location

Comments on an open team file use Review's list, model pins and thread card. A `ReviewStore` boundary supplies either existing local markups or server comments keyed to the active document binding; library selection never changes the thread. Reuse Go there, selection, attachments and Resolve/Reopen where supported. Keep local and server IDs distinct. Translate limits and states explicitly, not by truncating text or inventing a Rejected state that the server cannot store. Mention identities need a server-approved lookup; plain text remains plain text. [C6, R2, R6]

Phase-2 comments have different limits/persistence from sidecar markups. Proposed first delivery uses the server's resolved/open states, 4,000-character notes and the existing Review reply UI with a 280-character client limit, unless the owner approves extending the shared reply editor. Preserve longer existing server replies in readouts. Unsupported pin/attachment actions are unavailable with a reason; existing comments must not be rewritten on read. See the API addendum for snapshot/pin mapping. [C6, R6]

Use `attention_mark` on the library entry and source control for unread notifications; its menu lists server-filtered events with Open and Mark read/Mark all read. Mark an item read only on the explicit read action or successful opening of its target, not because a popup was displayed. Disconnected unread counts are stale and labelled as such. No new bell or jobs panel in this proposal. Transient work reports through toasts/Messages; persistent document problems use viewport status pills. [C7, R5, R6]

Tab tooltips retain full document name, authorized server/team/project/folder location, bound account and dirty/save state. On touch, the same location is reachable in the document status/details card. Viewport pills expose Read only, Connection lost or A newer save exists with a Details/Retry action. A selected card's location never replaces the active tab's location. Presence is absent until its lease contract exists; it will not imply a lock. [C7, R4, R6]

## Native sign-in and account controls

Connect to team server is available from the source menu and Settings > Team accounts. Use a shared Window with Preferences-style fields and host async status. Keep account controls under the existing Settings control; add a Team accounts submenu containing server, signed-in identity, Manage devices in browser, Connect and Sign out. Retain direct Preferences access. If Settings is hidden, File > Preferences exposes Team accounts. This adds menu content, not a floating avatar, a new bar strip or a UI Profile identity. Owner approval is needed because Settings activation gains a menu. [C3, C8, R5, R7]

1. Enter a server URL. Show the canonical HTTPS origin before continuing; refuse credentials in URLs and unexpected cross-origin endpoint redirects. Report unsupported native sign-in explicitly.
2. Continue in browser starts a temporary IP-literal loopback listener on an ephemeral port, creates state and a PKCE S256 challenge, then opens the system browser. Show Waiting for sign-in with Open browser again and Cancel. Keep CAD usable.
3. The browser authenticates through the server's approved identity provider and asks to authorize this SolidCraft device. No embedded login form in the CAD app. Receive a one-use code on loopback, verify the transaction and exchange it with the verifier at the original server.
4. Store the device refresh credential using host `Secrets` in a dedicated Teams namespace, scoped by canonical origin and subject. Hold short-lived access credentials in memory. Never store them in preferences, documents, logs, crash reports, previews or links. Show Connected with server/account and Done only when secure storage succeeds.
5. Cancelling, timeout or mismatch closes the listener and discards the transaction. A keychain failure shows Unlock keychain/Try again; it must not silently fall back to a plaintext token. If an issued device credential cannot be retained and the person cancels, revoke that device when reachable and discard the credential. A browser completion after cancellation cannot connect the account.

The system-browser and loopback design follows [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252); the challenge/exchange follows [RFC 7636](https://www.rfc-editor.org/rfc/rfc7636). Refresh-token rotation and replay handling follow [RFC 9700](https://www.rfc-editor.org/rfc/rfc9700). These are protocol requirements for implementation, not features proved by the mockups. [C8, R3]

Web uses its same-origin authenticated host session and the same provider result model. It does not open a loopback listener or use the desktop keychain. A web page connecting to another server requires an explicitly supported origin/auth flow; do not enable unrestricted credentialed CORS or copy native refresh credentials into local storage to imitate native. The initial web acceptance target is its own team server. [C8, R3, R6]

Sign out cancels account jobs, clears private listings/textures, deletes local credentials and asks the server to revoke this device. If offline, say that the device may still be authorized on the server and expose Manage devices when reachable; local sign-out still completes and forgets the secret. Keep open designs and dirty work, with a signed-out status and Save As to another authorized destination. Do not keep the refresh secret merely to retry revocation. Switching accounts uses separate generations and never reuses another subject's private cache. [C7, C8, R4]

## Connection and permission states

| State | Existing composition and action |
| --- | --- |
| No configured server | Source menu Connect; local folders keep working. [C2, C8] |
| Signed out | Source identity retained, private listing removed; Sign in. [C2, C8] |
| Sign-in pending | Shared Window status, reopen browser, Cancel; no blocked UI thread. [C3, C8] |
| Connected | Source/account heading and normal cards. [C1, C2] |
| Network unavailable | Inline source notice, explicitly stale last listing for this session, Try again; fetch/open/insert unavailable. Dirty document pill stays visible. No offline edit/download promise. [C2, C7] |
| Session expired/revoked | Clear private navigation cache, Sign in again; open buffers remain dirty as needed. [C7, C8, R4] |
| Pending approval/disabled | Explain the server's state; retry or manage account in browser. No endless login loop. [C8, R6] |
| Permission removed/hidden | Remove inaccessible item from listings; generic unavailable target, no hidden-parent disclosure. Existing tab retains its buffer and shows read-only/access lost. [C2, C7, R6] |
| Preview only | Shared picture/viewer, disabled download/insert with reason. [C5, R6] |
| Keychain unavailable | Connection form error, Unlock/Try again/Cancel. [C3, C8] |
| Empty/no match/loading | Existing library states, clear filter and six placeholders. Empty does not mean permission failure. [C2] |
| Failed or stale save | Persistent document pill + Messages, Retry for transient failure, conflict handling for 412, retain dirty state. [C4, C7, R4] |

## Migration and phase boundaries

Retire `data_panel.rs`'s separate panel host, entry strip, selection-following comments and duplicate browsing controls. Remove the prototype's wordmark and Home Team files entry. Keep transport DTOs and useful API/error handling behind providers, not as a second UI. Keep server-side enforcement, audit, comments, shares, activity and notifications. Administrative membership, policy and permissions editing stays in the browser portal, reached with capability-gated links. [C1, C6, R3, R5, R6]

Implement in reviewable steps: provider DTOs/generations and local adapter parity; web/server listing and thumbnails; Open/Save binding integration; native auth and device management; Review store; notifications and migration of preferences. Each step needs native/web acceptance before retiring its old route. Migrate the old team location only when unambiguous for the signed-in origin/subject; otherwise open the source menu. Never carry a selected row into an unrelated active document. Preserve local library folders and preferences. [C2, C4, R3, R4]

Phase 3 owns versions, milestones, reservation/locks, where-used and durable presence leases. Versions get a shared Window/table, not the modeling History strip. Locks require acquisition, renewal, expiry and conflict APIs; ETag saves remain authoritative in phase 2. No placeholder lock/version buttons or fake presence now. Remote linked insert needs a durable identity/serialization contract before it can be enabled; if a pending design-format field is required it follows the repository's one-new-pending-file process. [C3, C7, R6]

## Approval decisions

1. Approve the source button inside the existing library and the stacked selected-file detail card. Both are new compositions of shared pieces; the panel and CAD gestures stay familiar. [C1, C2, C3]
2. Approve Settings > Team accounts, with server/identity and Sign out, retaining Preferences. This avoids a new account icon but changes Settings activation; the alternative is a direct Preferences Team accounts page. [C8, R7]
3. Approve attention marks on the library entry/source instead of a new notifications app-bar item. Keep the library closed by default. [C7, R7]
4. Choose whether to retain Review's 280-character reply editor initially or extend the shared editor to the server limit. Open/resolved mapping and longer existing replies must work either way. [C6]

Team files in Parts library, dual native/web support and system-browser native sign-in are already decided. The [API addendum](teams-parts-library-api.md) records the backend work this design requires. Approval covers the design direction; it does not claim implementation, browser/touch acceptance or security validation.
