# Teams provider and native account API additions

This is a proposed extension to [teams-api.md](../teams-api.md), not the current server contract. The [design](teams-parts-library.md) supplies the UI owners and reuse references. Keep today's per-request permission checks, hidden-item 404 behavior, proxy Origin protection, audit and conditional writes.

## Native public client

The server must become an authorization broker for installed SolidCraft, or delegate these endpoints to an authorization server with an explicitly registered native public client. The existing browser proxy cookie and personal-token creation route alone are not a desktop OAuth flow. The native client has no embedded client secret. It authenticates a device for a person, never a global administrator token by default. [Design C8, R3, R6]

Proposed discovery under `/.well-known/oauth-authorization-server` advertises issuer, authorization, token and revocation endpoints, PKCE S256 and supported public-client authentication. Also advertise Teams/native support in server health/capabilities so an old server can say “This server doesn't support desktop sign-in” without starting a broken browser loop. Pin the issuer/origin to the server selected by the person; validate metadata and redirects. [C8]

| Proposed route | Contract |
| --- | --- |
| `GET /oauth/authorize` | `response_type=code`, registered `client_id=solidcraft-native`, `redirect_uri=http://127.0.0.1:<port>/oauth/callback` (or registered IPv6 loopback equivalent), random `state`, `code_challenge`, `code_challenge_method=S256`, requested scopes and a non-secret device label. Authenticate through the existing browser identity setup, including pending/disabled checks, and show device approval. |
| `POST /oauth/token` | Authorization-code grant with code, identical redirect URI, client ID and verifier; public client, no secret. Answer short-lived access token, rotating refresh token, `expires_in`, token type, granted scope and non-secret device ID. One-use code, short expiry, bound to subject/client/challenge/redirect. |
| `POST /oauth/token` | Refresh-token grant rotates the credential atomically. Reuse revokes the token family. Serialize client refreshes; define recovery after a lost rotation response so callers do not repeatedly replay an old token. |
| `POST /oauth/revoke` | Revoke this device's refresh family and related access credentials; idempotent. No need to distinguish an unknown token. |
| `GET /api/v1/me/devices` | Device IDs/labels, issued/last-used/expiry/revoked metadata, current-device marker; no bearer secrets. |
| `DELETE /api/v1/me/devices/{id}` | Revoke one device owned by the caller; admin revocation remains separately authorized/audited. |

Final endpoint names, access/refresh lifetimes, rotation recovery and deployment support are implementation decisions to review with the server owner. Recommended initial limits are a 2-minute one-use code, 5-minute access token and 30-day idle device expiry with a 90-day absolute lifetime. These are proposed policy values, not existing behavior or settled commitments. Device scope cannot exceed current user reach; permissions, account disablement and group freshness are rechecked server-side on calls/refresh, not frozen at device creation. Refresh credentials are stored hashed at rest and removed by device revoke. [R6]

The browser authorizes the device; the native app receives only a code on its temporary loopback listener. Listen only on loopback, allow an ephemeral port for the registered redirect shape, match the path/state exactly, cap requests/bytes/time, reject unsolicited or repeated callbacks, and close on cancel/success/timeout. An authorization failure is a normal typed result. Never log query strings containing codes, verifiers or tokens. Do not send credentials across origins, accept an arbitrary callback supplied by another client, use an embedded webview or add a bundled secret. [C8, R3]

Protocol basis: external browser and loopback in [RFC 8252](https://www.rfc-editor.org/rfc/rfc8252), S256 binding in [RFC 7636](https://www.rfc-editor.org/rfc/rfc7636), and refresh-token replay defenses in [RFC 9700](https://www.rfc-editor.org/rfc/rfc9700). The proposed device inventory is SolidCraft product/API work, not an OAuth-standard endpoint.

Native host credentials use `Secrets`/`Keychain` with a dedicated service name such as `solidcraft.teams` and an encoded key derived from canonical issuer + subject + device ID. Preferences retain non-secret server/subject/device IDs only. Browser sessions stay same-origin and HttpOnly where cookie-backed; web does not persist native refresh tokens. Tokens, callback URLs and authorization headers must be redacted before crash/replay diagnostics. Account switching invalidates every pending account-scoped response. A cancelled sign-in after token issuance revokes the newly issued device when reachable and drops the secret, including when keychain storage failed. [C8, R3, R4]

## Provider-shaped listings

Current `/me`, `/teams`, `/teams/{team}`, `/folder/{path}`, `/item/{path}`, `/thumbnail/{path}` and `/files/{path}` can populate an adapter, but naive per-card `/item`/owner requests cause N+1 latency and stale capability mixtures. Add one bounded, authorized listing envelope. Keep existing endpoints for compatibility. [C2, C5, R3, R6]

Proposed `GET /api/v1/library?location=<opaque>&cursor=<opaque>&limit=100&sort=name&order=asc&filter=<text>` returns:

```json
{
  "location": {"id":"loc-parts", "kind":"folder", "name":"Parts"},
  "ancestors": [
    {"id":"team-example", "name":"Example Team"},
    {"id":"project-fixture", "name":"Fixture Project"},
    {"id":"loc-parts", "name":"Parts"}
  ],
  "can": {"list":true, "create_folder":true, "save":true},
  "entries": [{
    "id":"item-bracket", "name":"Bracket.solidcraft", "kind":"design",
    "locator":"teams/example/fixture/Parts/Bracket.solidcraft",
    "modified":"2026-12-10T15:24:00Z", "modified_by":"alice",
    "size":4096, "etag":"example-revision-7",
    "thumbnail_revision":"example-revision-7",
    "can":{"view":true,"download":true,"edit":true,"comment":true}
  }],
  "next_cursor":null,
  "listing_revision":"example-listing-12"
}
```

The JSON uses example opaque IDs, not shipped ID syntax. The client constructs authenticated thumbnail/download routes from the trusted origin and validated locator/ID; never follow a server-supplied arbitrary URL with authorization attached. IDs should remain stable through rename/move. If the first implementation can only supply path identity, advertise that limitation, invalidate affected links/listings on move and do not promise durable remote linked insertion. Unknown size, time, author or count is `null`/absent. An owner field is not a last-editor field. ETags are opaque and transported exactly as HTTP validators. [C5, R4, R6]

The server sorts/filter-paginates authorized records with a stable ID tiebreaker and binds cursors to account, scope, filter, sort and snapshot. Set maximum page size 200, maximum filter/ID/path lengths, response bytes and a client retained-item cap initially 2,000. Cursor expiry gives a restartable typed result; a changed listing must not silently duplicate/skip files. Folder filtering is named and scoped; global search requires a distinct route and permission-aware pagination. The UI must not infer permissions, parse text error messages or rank records with keyword heuristics. [C2, R3, R6]

Proposed roots include `teams`, `team:<id>`, `project:<id>`, `shared-with-me` and `recent`. These are typed scopes, not slash paths assembled from labels. Shared listings return the authorized item even when its parents are hidden, with only safe breadcrumb ancestors. Counts apply only to visible children; listing hidden parents is never required to Open a direct share. [C2, R6]

Recent records are per subject/server and track successful opens. A proposed `POST /api/v1/me/recent {item_id}` records that event, idempotently, only after an authorized Open; `GET /api/v1/library?location=recent` resolves current capabilities and removes now-hidden items. Browsing, selecting and downloading a thumbnail do not count as opening. Reuse `/me.shared` for a first Shared adapter; the provider-shaped endpoint should page it without exposing hidden teams. [C4, R6]

`Describe` reuses `/item` with optional modified-by, authorized location and supported actions. `ResolveOpen` and `ResolveInsert` recheck download reach and return content + ETag into a bounded host-owned cache/VFS. The engine operates on its own safe paths. Auth scope and remote identity accompany the in-memory binding, never a cache path as permanent design identity. [R3, R4]

## Review and notifications

Reuse current comments routes, pin point/normal/view fields, permission checks and resolve calls. Add a capability/version describing supported states, maximum note/reply lengths, attachment support and camera snapshot shape, so the Review adapter does not guess. A Review thread needs stable IDs, revision/ETag or equivalent conflict detection, paging and deterministic order. Resolve/reopen and edit/delete failures retain the draft and report through the existing UI. Local sidecar writes never duplicate a server post. [C6, R6]

Attachments and saved views need an explicit upload/read contract before enabling the corresponding Review actions. Retain server geometry anchors and original text; mark an unresolvable face with Review's existing gone-face state. Do not claim local markup persistence and server comments are already interchangeable. [C6]

Use existing `/notifications?all=` and `/notifications:read {seq}`. Preserve server filtering, account scope and the returned unread count. Notifications can name only targets currently visible to the subject. A removed target opens an unavailable notice, not a guessed parent folder. Poll with bounded backoff and cancellation; later push delivery can feed the same result model. No presence or lock field is derived from this feed. [C7, R6]

## Required implementation acceptance

These are follow-up gates, not checks claimed by the design captures:

- Native and wasm: stale list/thumbnail after source/account switch, cancellation, bounded paging, failed preview placeholder and a direct share with hidden parents.
- Native OAuth: real system browser, valid callback, wrong state/verifier/issuer, duplicate callback, cancel/timeout, keychain locked, token rotation/replay, remote revoke and sign-out offline.
- Saves: two documents/two servers, navigation while dirty, account change, 412 conflict, out-of-order acknowledgments and Save As binding only after successful write.
- Open/Insert: preview-only/read-only/writable roles, remote linked design reopen, revoked source, failed drop leaves geometry untouched, target tab changes during fetch.
- Review: active-document store switching, preserve unsent reply on error, unsupported state/attachment, mention lookup visibility and server conflict.
- UI: shared-container and layer gates, wasm build, pending strings, normal keyboard/focus paths, four theme/width captures and real browser/touch interaction tests. Full CI before any production commit.
