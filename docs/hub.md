# Hub panel

The nine-square button next to Home opens Hub beside the Start page or design. The panel stays
closed until you open it. Parts library keeps its local-folder view.

A hub is a connected server account. Its top level shows the teams and projects you can reach,
Home, Recent and Shared with me. Choose a folder through its row or the path above the list.
Large, compact, grid and tree views use the same items and permissions. Tree folders load when
expanded. Search walks accessible library pages with a bounded request budget; the panel says
when some items are not shown. Refresh updates the listing and, at the top, discovers accounts'
current teams and projects again.

The details arrow shows the item's owner, modification time, size, location and access. The
server supplies an owner, not a last editor. Version history, Uses and Drawings stay disabled
until a provider supplies those capabilities. A missing thumbnail uses the file placeholder.

Double-click a design to open it. The context menu offers Open, Insert, Rename and Delete where
allowed. Delete asks for confirmation. Rename changes a path identity, so selection and cached
rows are resolved again; an open tab never silently follows the renamed file.

## Accounts and saves

Settings > Team accounts adds a server, signs in or out, and opens device management in the
server portal. Desktop sign-in uses the system browser, OAuth PKCE and a one-use loopback
callback. The device's refresh credential stays in the OS keychain. The browser app uses its
existing server session. Device management uses the browser account, which may differ from
the app's account.

Each open tab keeps its own account, server, path and acknowledged ETag. Choosing another hub
or folder does not change that binding. Open and Save As use the server picker in team mode.
A failed save stays dirty. Browser requests bound to an account send X-SolidCraft-Subject, so
changing browser accounts cannot write as a different person.

Review comments use the open file's account and permissions. Notes and replies accept up to
4,000 characters. Preview-only files can be reviewed when their permissions allow comments;
they cannot be saved or exported as a design copy.

## Linked insertion

Insert uses the existing Insert Design command with downloaded saved-design bytes (`design_data`).
It keeps container assets, including canvas images, through the same reader used for files. It makes a linked
component, keeping its geometry embedded and recording an opaque backend, source, item and
revision. It stores no account credential or device cache filename. The first server adapter
inserts the source as one component with its bodies together.

The reference survives a save and reopen. File-based Update Links does not resolve provider
references; it leaves their geometry intact and reports that a provider resolver is required.
Provider-managed source refresh is a remaining host integration, not a new server endpoint.
Break Link keeps the component's geometry as usual.

## Provider boundary

Hub drawing code uses a backend-neutral catalog: hubs, folders and items, effective item
abilities and optional capabilities. Numeric row IDs belong to rendering; commands take opaque
item keys. The SolidCraft-server adapter handles HTTP operations, account scopes and library
pages. It reuses the phase-3a provider controller's request tickets, generations, account checks
and stale-response gate. Credentials stay in native or browser host adapters.

Providers own their catalogs and request queues. Refreshing the server provider cannot replace
another provider's catalog or consume its requests. Git and plain-folder backends are not
implemented here. Future sources can implement the same catalog and request interface.

`hub.inspect {}` returns the current host catalog and opaque item keys. `hub.action` validates
explicit actions, including browse, search, open, insert, create_folder, rename and delete.
`hub.connect` opens account settings only through the interactive start route. Headless engine
execution validates or returns an intent and never opens a dialog.

## Current limits

Versions, upload, copy, destination-based move, drawings and synchronization counts are disabled
or hidden. Refresh reads current server data; it does not claim that files are synchronized.
The adapter caps retained items and search work. An interrupted or failed request never changes
the account of an open tab or clears its unsaved changes.
