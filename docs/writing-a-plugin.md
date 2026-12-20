# Writing a plugin for SolidCraft Server

This guide is for anyone writing a program that talks to a SolidCraft server: an add-in for another
CAD program, a sync tool, a script that checks files in and out. It covers signing in, the calls a
plugin needs, and the errors it should expect. The full reference is the OpenAPI file every server
serves (see [Where the reference lives](#where-the-reference-lives)), and there's a small Python
client under `examples/plugin-client/` that does everything shown here.

## What a plugin can and can't do

A plugin acts for one person on one server. Once they've signed in, it can browse the Hub, download
files and old versions, reserve a file, save a new version with a note, release the reservation,
tell the server the file is open, and see who else has it open and which assemblies use it.

A plugin never sees the person's password. They sign in to the server in their own browser, and
the plugin gets a token for that one device. That token can only do what the person could do in
the web app, and less if they approved fewer scopes. If someone loses access to a team, their
plugin loses it on the next call, because every call is checked against the person's current role.

## The compatibility promise

Everything a plugin uses lives under `/api/v1/`, and within v1 we only add things:

- New routes, new optional parameters, new fields in answers and new error codes can appear in any release.
- A route or field is never removed or renamed, a field never changes type, and an optional parameter never becomes required.

That means two things for you. Ignore fields you don't know, and when you get an error `code` you
don't recognise, act on the HTTP status instead. A change that would break v1 goes to `/api/v2/`,
and v1 keeps working for at least 12 months after v2 ships. Anything on its way out is listed in
`deprecations` in the capabilities answer.

### What this server supports: `GET /api/v1/capabilities`

This call needs no sign-in, so it's the first thing to ask a server someone has typed in. A trimmed
answer:

```json
{"api": 4,
 "mode": "pdm",
 "versions": ["v1"],
 "server": {"id": "5f0c3a9e1b7d42c8a6e0f1d2c3b4a596",
            "version": "0.42.0", "commit": "9c41d0a"},
 "auth": {"methods": ["oauth_pkce", "device_code", "personal_token"],
          "issuer": "https://cad.example.org",
          "authorization_endpoint": "https://cad.example.org/oauth/authorize",
          "token_endpoint": "https://cad.example.org/oauth/token",
          "device_authorization_endpoint": "https://cad.example.org/oauth/device_authorization",
          "revocation_endpoint": "https://cad.example.org/oauth/revoke",
          "scopes": ["read", "write", "reserve"],
          "apps": "any"},
 "features": {"versions": true, "reservations": true,
              "pagination": {"max_limit": 200}, "etags": true,
              "note_on_save": true, "presence": true, "where_used": true},
 "deprecations": []}
```

- `mode` says which server this is. Only `pdm` has the Hub: Teams, versions, comments and where-used. `people` lets several people sign in but has none of those, and `simple` is one shared token and a folder. Reservations and presence work in all three (see [Presence and reservations without the PDM](#presence-and-reservations-without-the-pdm)). The person running the server chooses this when they install it (`serve --pdm on`), so if your plugin needs versions and it isn't `pdm`, tell the person the server doesn't have the Hub turned on.
- If `auth.methods` doesn't list `oauth_pkce` or `device_code`, the server runs with a single shared token (`["server_token"]`) and has no per-person sign-in. Tell the person and stop.
- `auth.apps` is `"listed"` (the default) when only apps an admin listed may sign in, so yours may need to be on that list first, or `"any"`.
- Check a feature in `features` before you show the matching button. A missing feature is the same as `false`.

`server.id` stays the same while the server keeps its folder and its token. It's how a client
knows it's still talking to the same server (see the next section).

In Python: `Client("https://cad.example.org").capabilities()`.

### Connecting by address

Not every server has a domain name and a certificate from a public authority. Someone hosting a
design for a few friends might give out `192.168.1.20:7990`, or put a self-signed certificate in
front of the server. Your plugin should take what the person types and handle these cases safely.
The reference client does all of this, and `examples/plugin-client/trust_test.py` checks it.

- **A bare address.** Accept `host:port` or `IP:port` with no scheme. Add `http://` when the host
  is this computer or the local network (a loopback or private address, a `.local` name or a
  name with no dots), and `https://` for anything else.
- **A self-signed certificate.** If the certificate doesn't check out, don't just give up and
  don't quietly accept it. Show the person its SHA-256 fingerprint (`AB:CD:...`), ask once
  whether they trust it, and pin that fingerprint for this server. From then on, check every
  connection against the pin. If the server ever shows a different certificate, stop: tell the
  person it changed and that this could be someone in between, and don't offer to carry on.
  Give them a way to remove the pin, so they can trust a new certificate on purpose after the
  server's owner tells them it changed.
- **Invites and share links** carry the fingerprint after the address, as
  `https://10.0.0.5:8443#sha256=AB:CD:...`. Anyone can send a link, so a fingerprint that arrives
  that way is never trusted by itself. If the server's certificate doesn't match it, stop. If it
  does, still show it and ask, as above: the link only fills in what the person checks. Skip the
  question only when the certificate matches a pin the person already accepted.
- **Plain http.** Allow it, with a plain warning: anyone between the person and the server can
  read what's sent, the token included. On this computer or the local network, ask once per
  server and remember the answer. For a public address, warn every time you connect.
- **The same server.** Before you send a token over plain http, ask `GET /api/v1/capabilities`
  (without following redirects) and compare `server.id` with the one you saw last time. If it
  changed, or the server doesn't give one, don't send the token. Remember the id the first time.
- **No redirects.** Never follow a redirect from an API call, and certainly not to another host or
  from https to http. A redirect usually means a sign-in page or a proxy is in the way. Tell the
  person rather than sending the token somewhere new.

In Python, `Pins(path)` keeps what the person trusted in a JSON file, and `confirm(kind, server,
detail)` is your dialog: `kind` is `"certificate"` (with the fingerprint to show) or `"http"`
(with `"loopback"`, `"lan"` or `"public"`), and it returns `True` to go on.

```python
c = Client("192.168.1.20:7990", app_id="org.example.cad-sync",
           pins=Pins(os.path.join(settings_dir, "servers.json")), confirm=ask_the_person)
```

When the person says no, or something's wrong, the client raises `ApiError` with no status and
one of these codes: `untrusted_certificate` (`details.fingerprint`), `certificate_changed`
(`details.pinned` and `details.seen`), `insecure_http`, `wrong_server` or `redirect`.
`c.forget_server()` removes the pin and everything else remembered about the server.

## Signing in

### Choose an app id

Your app id is how the server, the admin and the person tell your app apart. It's 3 to 64
characters of lower-case letters, digits, `.`, `_` and `-`, starting with a letter or digit. Use a
reverse-DNS name you control, such as `org.example.cad-sync`. There's no registration and no client
secret: a plugin runs on someone's computer, so a secret wouldn't stay secret. Keep the id the same
from release to release, because admins allow and block apps by it.

### Scopes

Ask for the least your plugin needs. Scopes only take away: the person's own role still decides
everything, so `write` doesn't let anyone write to a folder they can only read.

| Scope | Allows |
| --- | --- |
| `read` | every `GET` and `HEAD`, and the presence heartbeat |
| `write` | any other change: saving, moving, deleting, comments |
| `reserve` | reserving and releasing files |

There's no `admin` scope: an outside app never changes users, teams, access or settings, whoever
signs it in. Asking for `admin` is refused with `invalid_scope`. An app's token also can't use
MCP (`/mcp` answers 403 `app_not_on_mcp`) until MCP checks scopes per operation; use the HTTP API.

If you ask for nothing, you get `read`. A typical check-in, check-out plugin asks for
`read write reserve`. A call outside the token's scopes is refused with 403 `insufficient_scope`
before anything happens.

### Authorization code with PKCE (the normal way)

This is the flow to use when your plugin can open a browser. The person signs in on the server's
own page, approves your app, and the browser hands a one-use code back to a small listener your
plugin runs on the loopback address.

1. Make a code verifier: 43 to 128 random characters from `[A-Za-z0-9-._~]`. The code challenge is the base64url SHA-256 of it, without padding (43 characters).
2. Make a `state`: 16 to 256 random visible ASCII characters.
3. Listen on `127.0.0.1` (or `[::1]`) on any free port. The redirect URI is `http://127.0.0.1:<port>/<path>`, with an IP literal, never `localhost`.
4. Open the person's browser at the authorize endpoint:

```text
https://cad.example.org/oauth/authorize?response_type=code
  &client_id=org.example.cad-sync
  &redirect_uri=http%3A%2F%2F127.0.0.1%3A53682%2Fcallback
  &state=Xq3v...
  &code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
  &code_challenge_method=S256
  &scope=read%20write%20reserve
  &device_name=Workshop%20PC
```

5. The person signs in if they need to, and sees a page naming your app, the scopes and the device, with Allow and Deny. `device_name` is how this sign-in shows in their list of devices, so make it something they'll recognise.
6. The browser comes back to your listener as `GET /callback?code=<code>&state=<state>`, or `?error=access_denied&state=<state>` if they said no. Check that `state` is the one you sent, and show a short "You can close this tab" page.
7. Trade the code for tokens within 2 minutes:

```sh
curl https://cad.example.org/oauth/token \
  -d grant_type=authorization_code \
  -d code=4f1c... \
  -d redirect_uri=http://127.0.0.1:53682/callback \
  -d client_id=org.example.cad-sync \
  -d code_verifier=dBjftJeZ4CVP...
```

```json
{"access_token": "scdev_...", "token_type": "Bearer", "expires_in": 300,
 "refresh_token": "scdrt_...", "scope": "read write reserve",
 "device_id": "3f9a1c2b7d4e", "user": "alice"}
```

`redirect_uri` must be byte for byte the one you sent to the authorize page. Check `scope` in the
answer: it's what the person actually approved. From here on, send the access token as
`Authorization: Bearer scdev_...` on every `/api/v1/` call.

In Python, `client.sign_in_pkce("org.example.cad-sync", ["read", "write", "reserve"])` runs the
whole flow. It opens the browser with `webbrowser.open` unless you pass your own `open_browser`.

### The device flow (when you can't open a browser)

Some hosts can't run a loopback listener or open a browser, for example a plugin inside a locked-down
program or a tool on a headless machine. The device flow shows the person a short code to type on
any device where they're signed in.

```sh
curl https://cad.example.org/oauth/device_authorization \
  -d client_id=org.example.cad-sync \
  -d "scope=read write reserve" \
  -d "device_name=Workshop PC"
```

```json
{"device_code": "a81f...", "user_code": "BCDF-GHJK",
 "verification_uri": "https://cad.example.org/oauth/device",
 "expires_in": 600, "interval": 5}
```

Check that `verification_uri` is on the server you're signing in to, and refuse it if it isn't:
someone in the way could otherwise send the person to a look-alike page. Then show the person
`verification_uri` and `user_code`. The code is never part of an address (where history, logs and
`Referer` would keep it); the person types it on the page. They open the page, type the code and approve
your app on the same page the PKCE flow uses. Meanwhile, poll the token endpoint every `interval`
seconds:

```sh
curl https://cad.example.org/oauth/token \
  -d grant_type=urn:ietf:params:oauth:grant-type:device_code \
  -d device_code=a81f... \
  -d client_id=org.example.cad-sync
```

| Answer | What to do |
| --- | --- |
| 400 `authorization_pending` | they haven't approved yet: wait `interval` seconds and ask again |
| 400 `slow_down` | you asked too soon: add 5 seconds to your interval and keep going |
| 400 `access_denied` | they said no: stop |
| 400 `expired_token` | the 10 minutes ran out: start again if they still want to sign in |
| 200 | the same token answer as the PKCE flow |

In Python: `client.sign_in_device("org.example.cad-sync", ["read", "write", "reserve"])`. It prints
the code and address with `print` unless you pass your own `show`.

### Refreshing

An access token lasts 5 minutes (`expires_in: 300`). Before it runs out, or when a call answers
401, get a new one:

```sh
curl https://cad.example.org/oauth/token \
  -d grant_type=refresh_token \
  -d refresh_token=scdrt_... \
  -d client_id=org.example.cad-sync
```

The answer is the same shape as the sign-in, with a new refresh token. Every refresh ends the old
refresh token, so save the new one before you do anything else. Sending an old refresh token again
looks like theft: the server signs the whole device out and the person has to sign in again. So
refresh one call at a time, never from two threads at once, and if a refresh's answer gets lost on
the network, don't retry it with the same token. Sign in again instead.

The `client_id` on a refresh must be the app that signed in. A device also ends 30 days after its
last refresh, or 90 days after sign-in, whichever comes first.

On a server that signs people in itself (`--auth oidc`), a refresh also checks the person's groups
with the server's sign-in provider, so it can take a moment longer; give it at least 20 seconds
before you call it lost. A failed check never fails the refresh: the person's access stays as it
was last confirmed. What your app's token can reach follows any change in those groups from the
next call on.

Keep the refresh token where the operating system keeps secrets (a keychain or credential store),
not in a plain settings file. In Python, `client.refresh()` does this step for you.

### Signing out

Revoke the token when the person signs out of your plugin:

```sh
curl https://cad.example.org/oauth/revoke -d token=scdrt_...
```

Either token works, and it ends the whole device. The answer is always 200 with an empty body, so
forget the tokens whatever happens. In Python: `client.sign_out()`.

### What the person and admins see

Every sign-in is a device on the person's Tokens and devices page, with your app id, the name
an admin gave your app (if any), the scopes and when it was last used. They can revoke it there at
any time, and your next call answers 401. The same list is `GET /api/v1/tokens`, and
`DELETE /api/v1/tokens/{id}` revokes one.

Admins decide which apps may sign in, under Teams settings or with
`PATCH /api/v1/admin/settings`:

```json
{"apps": {"policy": "listed",
          "listed": [{"id": "org.example.cad-sync", "name": "CAD sync"}],
          "blocked": []}}
```

- `"policy": "listed"` (the default) lets only the apps in `listed` sign in. Their `name` is what
  people see. Listing an app means an admin reviewed it, not that anyone verified it: an app id
  is a name the app gives itself.
- `"policy": "any"` lets any app sign in except those in `blocked`.
- A blocked app, or an unlisted one under `listed`, can't sign in: the authorize page refuses it and the device flow answers 400 `unauthorized_client`. Tokens it already has answer 403 `app_blocked`.

If you're shipping a plugin to a company, tell their admin your app id so they can list it: by
default an app nobody listed can't sign in. A server without Teams has no list, so only the
SolidCraft desktop app signs in there.

## The main calls

Paths are relative to the server's folder, `/`-separated, with each part percent-encoded. Every
example below sends the access token:

```sh
H="Authorization: Bearer scdev_..."
S=https://cad.example.org
```

### Browse the Hub

Start with the sources: the person's teams and projects, folders granted to them, their home folder,
Recent and Shared with me.

```sh
curl -H "$H" "$S/api/v1/library"
```

```json
{"account": {"id": "alice", "name": "Alice"},
 "sources": [
   {"location": "path:teams/fixtures", "kind": "team", "name": "Fixtures", "role": "worker",
    "projects": [{"location": "path:teams/fixtures/jig-2027", "name": "Jig 2027", "private": false}]},
   {"location": "path:users/alice", "kind": "home", "name": null},
   {"location": "recent", "kind": "recent", "name": null},
   {"location": "shared", "kind": "shared", "name": null}],
 "unread": 3}
```

`name: null` means your plugin names it (Home, Recent, Shared with me) in its own language. Then ask
for one location a page at a time:

```sh
curl -H "$H" "$S/api/v1/library?location=path:teams/fixtures/jig-2027/Parts&limit=50"
```

The answer has `entries` (folders first, then files, each with `name`, `kind`, `path`, `modified`,
`size`, `etag`, `owner` and what the person `can` do with it), `ancestors` for breadcrumbs, and
`next_cursor`. Pass `next_cursor` back as `cursor` for the next page until it's `null`. Rows also
carry `opened_by` and, for a reserved file, `reserved_by`.

In Python: `client.library()` for the sources, then
`client.library(location="path:teams/fixtures/jig-2027/Parts", limit=50, cursor=...)`.

### File details, Opened by and Used in

```sh
curl -H "$H" "$S/api/v1/item/teams/fixtures/jig-2027/Parts/Bracket.solidcraft"
```

The answer carries the file's `etag`, what the person `can` do, its `versions`, and:

- `reserved_by`: who holds the reservation and `since` when (seconds since 1970), with `mine: true` if it's the signed-in person, or `null` when nobody holds it.
- `opened_by`: the people who have it open right now, each with `id`, `name` and `since`.
- `used_in`: the designs that insert this file, and `uses`, the files it inserts.

Someone the person isn't allowed to see by name is counted instead of listed: `opened_by_hidden`,
`used_in_hidden` and `uses_hidden` say how many. A reservation holder they can't see shows as
`{"hidden": true, "since": ...}`. Show these as "someone" rather than leaving them out.

In Python: `client.item(path)`, or `client.where_used(path)` when you only need Used in and Uses.

### Download

```sh
curl -H "$H" -D - -o Bracket.solidcraft "$S/api/v1/files/teams/fixtures/jig-2027/Parts/Bracket.solidcraft"
```

The `ETag` header is this version of the file. Keep it: you'll send it back when you save. An old
version is the same call with `?version=3`, and needs read access to the file.

In Python: `etag = client.download(path, "Bracket.solidcraft")`, or `version=3` for an old one.

### Versions

```sh
curl -H "$H" "$S/api/v1/versions/teams/fixtures/jig-2027/Parts/Bracket.solidcraft?limit=50"
```

Newest first, each with `version`, `size`, `time`, `by`, `note`, `restored_from` and `current`.
The answer also has the file's `etag`, `reserved_by`, and `version_can` (whether the person may
list, open, restore, reserve, release or break). Page through it with `limit` and `cursor` like the
library.

### Reserve

```sh
curl -H "$H" -X POST "$S/api/v1/reservations/teams/fixtures/jig-2027/Parts/Bracket.solidcraft"
```

While the person holds the reservation, nobody else can save, delete, move or restore the file.
Reserving a file you already hold is fine and keeps the original `since`. If someone else holds it,
you get 423 `reserved` (see [Errors](#errors)). Reserving needs the `reserve` scope and write access
to the file. Add `If-Match: <etag>` to reserve only if the file hasn't changed since you downloaded
it; if it has, you get 412 `stale` and should download again first.

In Python: `client.reserve(path)`.

### Save a new version

```sh
curl -H "$H" -X PUT -D - \
  -H 'If-Match: "7c2e..."' \
  --data-binary @Bracket.solidcraft \
  "$S/api/v1/files/teams/fixtures/jig-2027/Parts/Bracket.solidcraft?note=Thicker%20web&release=true"
```

- `If-Match` is the ETag you downloaded. If someone saved in the meantime, the server refuses with 412 `stale` and changes nothing, so you never overwrite their work without knowing.
- `note` is what changed, up to 500 characters with no control characters. It shows in the Versions list.
- `release=true` saves and lets go of your reservation in one step.
- For a brand new file, send `If-None-Match: *` instead of `If-Match`, so the save fails if the name is already taken.

The answer has the new `ETag` and the version number in `X-SolidCraft-Version`. Saving the exact
bytes already on top makes no new version.

In Python: `etag, version = client.upload(path, "Bracket.solidcraft", etag=etag, note="Thicker web", release=True)`.

### Release

```sh
curl -H "$H" -X DELETE "$S/api/v1/reservations/teams/fixtures/jig-2027/Parts/Bracket.solidcraft?mine=true"
```

`?mine=true` only ever ends the person's own reservation. Without it, a manager or admin would
break someone else's reservation, which notifies the holder and goes in the audit log. A plugin
shouldn't do that without asking, so always send `mine=true` unless the person pressed a Break
button. Releasing something that isn't reserved changes nothing and isn't an error.

In Python: `client.release(path)`.

### Presence: telling the server a file is open

While the person has a file open in your plugin, tell the server every 60 seconds:

```sh
curl -H "$H" -H 'Content-Type: application/json' \
  -d '{"path": "teams/fixtures/jig-2027/Parts/Bracket.solidcraft", "open": true}' \
  "$S/api/v1/presence"
```

When they close it, send the same with `"open": false`. The server forgets anyone it hasn't heard
from in 90 seconds, so a crashed plugin drops off on its own. The answer is who else has the file
open (`opened_by`, `opened_by_hidden`), which is handy for a "Also opened by Ann" note. Presence
needs only the `read` scope. It also keeps an old version you have open from being pruned: add
`"version": 3` when the open copy is an old version.

In Python: `client.presence(path)` while it's open and `client.presence(path, open=False)` on close.

### Presence and reservations without the PDM

A server started without `--pdm on` still keeps presence and reservations, so a plugin works the
same when someone hosts a design for a few friends. The calls and scopes are the ones above, with
three differences:

- The server keeps them in memory. A restart lets go of every reservation, so reserve again after
  you reconnect.
- The reservation answer is `{"path", "reserved_by"}`, with no versions list, and saving doesn't
  take `release=true`: send `DELETE .../reservations/{path}?mine=true` after the save instead.
- Whoever holds the server's own token is its admin and may break a reservation without `mine=true`.

A save or delete over someone else's reservation is still 423 `reserved`.

## Errors

Every error under `/api/` is JSON with the same shape:

```json
{"error": "Bracket.solidcraft is reserved by Ann", "code": "reserved",
 "details": {"path": "teams/fixtures/jig-2027/Parts/Bracket.solidcraft",
             "held_by": {"id": "ann", "name": "Ann"}, "since": 1796731512}}
```

`error` is words for a person, fine to show as is. `code` is for your plugin to act on, and
`details` is there when a code has more to say. The token endpoint is the exception: it keeps the
OAuth shape, `{"error": "invalid_grant", "error_description": "..."}`.

The codes a plugin should handle:

| Status | `code` | What to do |
| --- | --- | --- |
| 401 | `unauthorized` | refresh the token and try once more; if the refresh fails, sign in again |
| 403 | `insufficient_scope` | `details.needed` is the scope the call needs and `details.granted` what you have: ask the person to sign in again with it |
| 403 | `app_blocked` | an admin blocked `details.app`: sign out and tell the person to ask their admin |
| 403 | `forbidden` | the person's role doesn't allow it: say so, don't retry |
| 404 | `not_found` | no such file, or one the person can't see |
| 409 | `account_changed` | the signed-in account isn't the one you expected: stop and sign in again |
| 412 | `stale` | the file changed: `details.etag` is the current ETag (`null` if it's gone). Download again, or ask the person what to do |
| 423 | `reserved` | someone else holds it: show `details.held_by` and `details.since`. `held_by` is `null` when the person can't see who |
| 429 | `rate_limited` | slow down (see below) |
| 503 | `unavailable` | the server is busy: retry later |

For any other code, go by the status: 4xx means the request needs to change, 5xx means try again
later. On 500 and 503, retry with a growing wait (1, 2, 4, 8 seconds, then give up and tell the
person). Never retry a 4xx unchanged, and never retry a refresh (see [Refreshing](#refreshing)).

To be sure a call acts as the account you think, send `X-SolidCraft-Subject: <user id>` (the `user`
from the token answer). If someone else is signed in, the server answers 409 `account_changed` and
does nothing.

## ETags, pagination and rate limits

### ETags

A file's ETag changes whenever its bytes do. `GET`, `HEAD` and `PUT` on
`/api/v1/files/...` answer it as a header; `GET /api/v1/item/...` and `GET /api/v1/versions/...`
also carry it as `etag`. Send it back as `If-Match` on a save, a delete, a reserve or release, a
restore (`POST /api/v1/versions/{path}:promote`) or a move, and the server refuses with 412 `stale`
if the file changed in between. Treat ETags as opaque strings and send them back exactly, quotes
included.

### Pagination

Lists that can grow take `limit` (1 to 200) and `cursor`, and answer `next_cursor`: the library,
`GET /api/v1/files`, folders, versions, notifications, your tokens and, for admins, users.
A cursor is opaque: don't parse it, build it or keep it for later. `null` means that was the last
page. Without `limit`, a list answers the way it always has. If a library location changes while
you're paging through it, the next page is 409 `stale_cursor`: start again from the first page. On
the other lists a cursor the server doesn't recognise is 400 `stale_cursor`, and a row added or
removed between two pages can shift the next page by one, so don't treat a page boundary as exact.

### Rate limits on sign-in

More than 20 refused sign-in calls from one address in 10 minutes gets
429 `slow_down` from the token endpoint. In the device flow, polling faster than `interval` gets 400
`slow_down`: add 5 seconds to your interval each time. A plugin that refreshes only when it needs to
and polls at the given interval won't hit either.

## Where the reference lives

- `GET /api/v1/openapi.json` on any server is the full OpenAPI reference for that server's version. The same file is `docs/api/openapi.json` in the repository.
- `GET /api/docs` on any server shows this guide.
- `examples/plugin-client/solidcraft_client.py` is a reference client in one Python file: the `Client` class with every call above, written to be read and copied. Start there if you're writing a plugin in another language.
- The background on how Teams, sign-in and the library work is in [docs/teams-api.md](teams-api.md) and [docs/server-edition.md](server-edition.md).
