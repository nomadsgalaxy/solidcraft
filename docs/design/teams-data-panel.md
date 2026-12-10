# Teams in the Data panel

The Data panel brings server files into the CAD workspace. `/teams` remains the full administration and browser page. The panel lives in `crates/ui-egui` and receives data and asynchronous actions from a host adapter, so the browser implementation works now and a desktop server adapter can use the same panel later.

## Screens and placement

A collapsible Data panel docks at the left edge, beside the model tree. It uses the shared `ui_kit::Container` with the Panel surface and the workspace surface policy. On a phone it takes the available content width while open; closing it returns the space to the drawing. The Data button remains reachable by keyboard. Opening Data does not replace or discard the current design.

The top-level view lists teams, Recent and Shared with me. Selecting a team lists its projects; selecting a project or folder shows the current path, a parent-folder action, and folders and files with thumbnails. A guest sees the single project returned by the server and has no team settings or membership controls. Each file offers Open, Share and details according to `item.can`. Preview-only access opens the meshes viewer; editable designs open in the normal CAD view. Existing dirty-design confirmation remains in charge.

Save keeps the current server path and ETag. Save as reuses the server destination picker, starting in the current Data folder, with its existing overwrite confirmation and conditional save queue. Its controls use the locale catalogs. There is no automatic save or upload when the panel opens.

The selected design’s File tab contains Comments and Activity. Comments show text, one-level threads and selectable 3D pins; the viewport supplies a world point through the pin bridge. Activity contains only server-filtered records. The panel header exposes unread notifications. Members shows effective role and its source and links to `/teams/permissions` for full administration.

Share reuses the portal's capability model and server endpoints. Opening it fetches metadata only. The form offers expiry, optional password and download only when allowed; only the explicit Create link action posts. The returned URL is shown once and links can be revoked.

## Reuse and boundary

`apps/solidcraft-web/src/server.rs` already supplies server detection, folder listings, breadcrumbs, design opening, save destination selection, ETags and queued conditional uploads. `files.rs` supplies the browser file service, asynchronous completion and dirty-state handling. Keep those as the browser adapter; do not duplicate the HTTP save path in the UI crate or put browser types there.

The UI crate owns typed panel state, rows, selections and an action queue. Its host supplies results and drains actions for browse, open, save as, share, comments, activity and notifications. It can show loading and errors without blocking frames. All controls use the UI kit and locale catalogs.

Phase 2's existing API supplies teams/projects, folders, `item.can`, comments, links, activity, notifications and effective members. Recent initially means files opened successfully in this session; there is no new history API. Shared with me comes from `/me.shared`. Folder listings use `?with=can`, so rows receive their capabilities in one request; selecting a file refreshes its item metadata. No new backend API is needed for this first panel. A future desktop adapter needs connection settings and a credential service, which remain outside this change.

## Verification

Cover capabilities, guests, dirty-document handoff, conditional Save as and explicit link creation in host and UI tests. Capture desktop and phone widths, keyboard focus and the comments pin flow in the real browser. Run the UI kit guard, locale checks, native tests, strict native clippy and the wasm check through the build host slot.

The copied reference describes the browser flows and explicitly leaves its desktop Data Panel section for a later pass. This design follows the supplied Data panel requirements and SolidCraft's UI rules. It does not claim a desktop reference review.
