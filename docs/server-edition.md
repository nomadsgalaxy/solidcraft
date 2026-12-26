# Server edition: `solidcraft-cli serve`

Status: draft, for review. The cloud freeze still holds for everything this document doesn't
name.

The server edition is SolidCraft **self-hosted**: you run it on a machine of your own, and it
serves the browser app and your design files from a folder on that machine. It is open source like
the rest of the app (MIT or Apache-2.0, in this repository), in line with the split the project
already has: what runs on your own computers is open, and only our hosted sync service is the
closed, paid side. Its scope is one installation for one person or one team (single tenant).

## The case it is built for

A designs folder lives in a git repository on a small headless box, for example
`~/Sources/pi-case/mechanical` on a mini server on your tailnet. You start the server there when
you want it:

```sh
solidcraft-cli serve --dir ~/Sources/pi-case/mechanical --web ~/solidcraft-web
```

and open the app from a browser on any laptop. A folder browser shows that folder's subfolders and
designs; you open one, edit it in the browser, and **Save** writes it straight back to the same
file in the repository, in place, as an ordinary `.sc` file. `git status` on the box shows the
change like any other edit. Point `--dir` at one design instead, and that design opens at start:

```sh
solidcraft-cli serve --dir ~/Sources/pi-case/mechanical/case.sc --web ~/solidcraft-web
```

The same process serves MCP over HTTP, so an agent on the box or on the tailnet can model in the
same folder with the tools `solidcraft-cli mcp` gives it on stdio. The browser still models
locally, in WebAssembly, as the web app always has: the server keeps the files, and does the
modelling only for agents.

Docker is the second way to run it, for a long-running service with a volume ("Docker" below).

## Quick start

1. Get `solidcraft-cli` (it is in every desktop release package, and `cargo install --path
   apps/solidcraft-cli` builds it) and the web app, `solidcraft-web-<version>.zip` from the same
   release, unzipped into a folder (here `~/solidcraft-web`).
2. Make a token and keep it in a file only you can read:

   ```sh
   umask 077; openssl rand -hex 32 > ~/.solidcraft-token
   ```

3. Start the server on the folder:

   ```sh
   solidcraft-cli serve --dir ~/Sources/pi-case/mechanical --web ~/solidcraft-web --token-file ~/.solidcraft-token
   ```

   It listens on `127.0.0.1:8787`, this computer only.
4. **From another machine on your tailnet**, put Tailscale's HTTPS in front of it:

   ```sh
   tailscale serve --bg 8787
   ```

   and open `https://<machine>.<tailnet>.ts.net/`. The page asks for the token once and keeps it
   in that browser. (`--listen 100.x.y.z:8787`, the box's Tailscale address, also works, but it is
   plain HTTP: the browser app refuses to send the token over plain HTTP to another computer, so
   use `tailscale serve` for the browser and the address only for agents that accept the risk.)
5. **On the same computer only**, `--no-token` skips the token: it is refused with any `--listen`
   but a loopback address, and then only requests naming this computer (`localhost`,
   `127.0.0.1`, `[::1]`) in their `Host` are served.

## Shape

```text
     browser on a laptop                       agent (Claude Code, Codex, OpenCode, ...)
     app in WebAssembly, models locally        MCP over HTTP, token
            │ HTTPS (tailscale serve, Caddy, nginx)        │
┌───────────┴───────────────────────────────────────────────┴─────────────────────┐
│ solidcraft-cli serve --dir FOLDER --web DIR        listens on 127.0.0.1:8787      │
│                                                                                  │
│   GET  /                     the browser app (static files, no token)            │
│   GET  /api/v1/health        {"ok":true}  (no token; for health checks)          │
│   *    /api/v1/folder/...    the folder browser                (token)           │
│   *    /api/v1/files/...     read, save, delete design files   (token)           │
│   POST /mcp                  MCP streamable HTTP               (token)           │
│        ├── MCP session 1 ── thread ── solidcraft_mcp::Server ── headless design  │
│        └── ...  (at most --max-sessions, idle ones end after --session-idle)     │
│                                                                                  │
│   every file call (HTTP API and MCP tools) confined to FOLDER                     │
└──────────────────────────────────────────────────────────────────────────────────┘
```

- **One implementation of the tools.** Each MCP session is the same `solidcraft_mcp::Server` the
  stdio command runs, over a headless session. The HTTP layer only carries JSON-RPC messages in and
  out (`Server::handle_line`); no tool is written twice.
- **One thread per MCP session.** A headless session is not shared between threads, so each MCP
  session owns a thread and its own design; HTTP connections hand it messages over a channel. Two
  agents never edit each other's open design. They share the folder, like two people sharing a
  network drive.
- **No new runtime.** It is `std::net` with a thread per connection and caps on both, the way the
  app's control channel serves. No async runtime, no TLS library, and no crate that wasn't already
  in the dependency tree (the request head is parsed by hand, strictly; SHA-256 for the token).
- **The web app is the same build** the static image and solidcraft.io serve. The server serves
  its files with the caching rules of `packaging/docker/nginx.conf` (no-cache for `index.html`,
  `sw.js`, `build.json`; a year for Trunk's hashed files).

## Configuration

```text
solidcraft-cli serve --dir FOLDER|DESIGN.sc [--listen ADDR:PORT] [--web DIR] [--token-file FILE | --no-token]
                     [--max-sessions N] [--session-idle MINUTES] [--max-upload SIZE]
                     [--allow-origin ORIGIN]... [--allow-plugins] [--param-check off|warn|strict] [--compact] [--all-tools]
```

| Option | Default | What it does |
| --- | --- | --- |
| `--dir FOLDER` | required | The folder served: any existing folder, a git checkout included. Every design the server reads or writes is in it. `--data` is another name for it (the Docker image uses `--data /data`). |
| `--dir DESIGN.sc` | | Serve the design's folder, and open that design at start: in the browser app, and in every new MCP session. |
| `--listen ADDR:PORT` | `127.0.0.1:8787` | Where to listen. Loopback unless you say otherwise; a Tailscale address, or `0.0.0.0:8787` in a container. |
| `--web DIR` | none | The browser app's files (the release's `solidcraft-web-<version>.zip`, unzipped, or `dist/web`). Without it, `/` answers 404 and only the API and MCP are served. With one token these files need none, so this folder may not be the same as the one served (or `--state`), nor lie inside it or around it: the server won't start. |
| `SOLIDCRAFT_SERVE_TOKEN` / `--token-file FILE` | required | The access token (see below). There is no `--token`: arguments are visible to every user in the process list. |
| `--no-token` | off | No token, for use on this computer only (see the quick start). |
| `--max-sessions N` | 4 | MCP sessions at once. Each has its own design in memory. A session that was ended while it worked on a call counts until that call is done. |
| `--session-idle MINUTES` | 30 | An MCP session with no request for this long ends, and its unsaved design with it. |
| `--max-upload SIZE` | 256MB | The largest file the HTTP API takes in one request. |
| `--public-origin URL` | none | With the PDM on: the address people and apps reach this server at, such as `https://cad.example.org`. Every sign-in address the server gives out (the issuer, the authorize, token and device pages) is built on it, and the browser's sign-in pages open only there. Without it, sign-in works only on this computer (`http://127.0.0.1:PORT`): the server never builds one from the `Host` a client sent, which anyone can set. |
| `--allow-origin ORIGIN` | none | Another origin the server takes requests from (see the threat model). It is for a proxy, not for a page on another site: the server sends no CORS headers, so a browser won't let such a page call it. Behind a reverse proxy that rewrites `Host`, give each public origin here, such as `--allow-origin https://cad.example.com`; a proxy that passes `Host` on needs none. |
| `--allow-plugins` | off | Let MCP sessions list, install and run plugins (see "MCP over HTTP"). |
| `--param-check`, `--compact`, `--all-tools` | as `mcp` | The same as for `solidcraft-cli mcp` (docs/mcp.md). |

The server runs in the folder (it is the working folder), so an agent can say `open case.sc` as
well as the full path.

### The token

The server will not start without one, unless `--no-token` on loopback. It reads
`SOLIDCRAFT_SERVE_TOKEN`, or the first line of `--token-file FILE`. A token shorter than 32
characters is refused at start-up; `openssl rand -hex 32` makes a good one.

Every request to `/api/v1/` (but `health`) and to `/mcp` must carry it as
`Authorization: Bearer <token>`. Both the token given and the server's are hashed with SHA-256 and
the digests compared without an early exit, so the time a refusal takes says nothing about how
much of a guess was right. A refused request gets `401` with `WWW-Authenticate: Bearer` and
nothing else, after a short wait that makes guessing slower still.

The browser app asks for the token once, keeps it in that browser's storage for this server's
origin, and sends it as the same header, only over HTTPS or to this computer. There are no cookies,
so a page on another site can't make the browser use the token (no CSRF).

## The PDM switch (`--pdm on|off`)

Everything that makes this a PDM sits behind one switch, chosen when you install the server: people
signing in, Teams, versions, compare, where-used, comments and shares, and outside apps (plugins)
signing in. It's off by default. Presence and reservations aren't part of it: every server has them.

- **Off** (the default, or `--pdm off`): the simple server. One token and the folder, plus presence
  and reservations, which it keeps in memory (a restart lets go of every reservation). None of the
  PDM's calls exist (they answer 404), nothing PDM-shaped is written to `--state`, and the browser
  app shows no Teams pages.
- **On** (`--pdm on`, or `SOLIDCRAFT_PDM=on` in the environment, which is how the Docker and other
  install scripts should set it): several people sign in and Teams is on. People sign in either
  through serve's own OpenID Connect sign-in (`--auth oidc`, the default front door) or at a
  sign-in proxy in front (`--auth proxy`). Without `--auth`, serve uses `oidc` when an
  `--oidc-issuer` is given and `proxy` otherwise, so a server that ran behind a proxy before keeps
  doing so. It still needs the sign-in options below, because people have to sign in somewhere.
  `--no-teams` keeps the people and the access file without Teams, the way servers ran before
  Teams; it works with `--auth proxy` only.

Asking for a PDM piece while the switch is off (`--auth oidc`, `--auth proxy`, `--teams`,
`--access` and the other sign-in options) is an error rather than a server that quietly runs without it, and so is `--pdm
on` with `--auth token`. A build without the `teams` cargo feature can't turn the PDM on.

`GET /api/v1/capabilities` (no sign-in) and `GET /api/v1/info` say which server it is as `mode`:
`simple`, `people` (`--pdm on --no-teams`) or `pdm`. The API description (`/api/v1/openapi.json`)
lists, for each call, the modes it exists in.

**Upgrading a server that uses Teams or `--auth proxy` today:** add `--pdm on` to its command line
(or `SOLIDCRAFT_PDM=on` to its environment) before you upgrade. Without it the new release refuses
to start with `--auth proxy`, so nobody gets the simple server by surprise; with it, nothing else
changes and your `--state` is used as before.

## Several people

Off by default: `--auth token` (one token, everyone is the same person) stays the default and
needs none of this. With the PDM on (`--pdm on`), people sign in and `serve` decides what each
person may reach. There are two front doors:

- **`--auth oidc`**, the default: `serve` signs people in itself through an OpenID Connect provider
  (Keycloak, Authentik, Gitea, Google Workspace, Microsoft Entra ID and the like). Nothing else
  sits between the TLS proxy and `serve`.
- **`--auth proxy`**: a sign-in proxy in front (oauth2-proxy and the like) signs people in and
  names them in a header. It's the hardened option for sites that already run one, or that need
  something the provider can't do alone.

### Built-in sign-in (`--auth oidc`)

```sh
solidcraft-cli serve --pdm on --auth oidc --dir /srv/designs --web /srv/solidcraft-web \
  --state /var/lib/solidcraft --public-origin https://cad.example.com \
  --oidc-issuer https://id.example.com/realms/cad --oidc-client-id solidcraft \
  --oidc-client-secret-file /etc/solidcraft/oidc-secret --oidc-scope openid --oidc-scope email \
  --oidc-scope profile --oidc-scope groups --oidc-scope offline_access
```

| Option | Default | What it does |
| --- | --- | --- |
| `--oidc-issuer URL` | required | The provider's issuer. serve reads its `/.well-known/openid-configuration` and keys when someone first signs in, and again every hour. |
| `--oidc-client-id ID` | required | The client registered for this server at the provider. |
| `--oidc-client-secret-file FILE` | none | The client's secret, first line of the file. Leave it out for a public client: the sign-in uses PKCE either way. |
| `--public-origin URL` | required | The address people use. The provider sends them back to `<URL>/auth/callback`, which is the redirect URI to register; serve never builds it from a request's `Host`. |
| `--oidc-scope SCOPE` | `openid`, `email`, `profile` | The scopes asked for, given once each. Add `offline_access` (or what your provider calls it) so serve gets a refresh token for checking groups, and the scope that puts groups in the ID token if your provider needs one. |
| `--oidc-groups-claim NAME` | `groups` | The ID token claim that lists the person's groups (a list, or one comma-separated string). |
| `--trusted-proxy IP` | `127.0.0.1`, `::1` | The TLS proxy's address, whose `X-Forwarded-For` is believed for rate limits. |

How it works:

- **Signing in.** A page without a session sends the browser to `/auth/login`, which sends it on
  to the provider with the authorization code flow, PKCE, a nonce, and a state tied to the browser
  by a short-lived cookie. At `/auth/callback` serve exchanges the code, checks the ID token's
  signature against the provider's keys, its issuer, audience, expiry and nonce, and starts a
  session. The session cookie is `HttpOnly`, `SameSite=Lax`, and `Secure` when the public origin
  is `https://`. Sessions last 12 hours and are kept in `--state DIR/oidc-sessions.json` as
  digests, readable by serve's account only. serve never follows a redirect from the provider and
  reads at most 1 MiB of any answer.
- **Who someone is** is the provider's issuer and subject (`sub`), not their email: emails change
  and can be handed to someone else. Each Teams user keeps the sign-ins linked to them (`logins`).
  A sign-in linked to a user is that user, whatever email it names later.
- **Linking sign-ins.** A sign-in that isn't linked yet is matched once, by email:
  - when the provider says the email is verified (`email_verified` is `true`) and exactly one
    active user has it, and that user has no sign-in at this provider yet, serve links it and
    writes a `user.link` line to the audit log;
  - when no one has the email and the provider says it's verified, it's a new person, made by the
    sign-up rules (auto-accept domains, approval, or closed) and already linked;
  - anything else waits for an admin: several users or a disabled one with the email, a user who
    already has another sign-in at this provider, or an email the provider doesn't vouch for. The
    person sees 403 `link_needed` (or `email_unverified` when no one has the email), and the audit
    log gets a `user.link_refused` line. An admin links the sign-in with
    `PATCH /api/v1/admin/users/{id}` and `{"logins": [{"issuer": "...", "sub": "..."}]}` (the list
    replaces the old one), taking the issuer and subject from that audit line. Only an admin may
    change `logins`.

  A provider that never sends `email_verified` (Microsoft Entra ID is one) can't link or sign up
  anyone by email: an admin links each person once, or the provider is set up to send the claim.
- **Signing out** is a form post from serve's own page (`/auth/logout`, which `/oauth2/sign_out`
  also shows), so a link on another site can't sign anyone out. It ends the session on this
  server; the person stays signed in at the provider.
- **Waiting for approval.** Someone whose sign-up waits for approval still gets a session: their
  pages say they're waiting, and the first admin claims the role signed in (below).
- **Changes from a browser** need this server's own origin, as behind a proxy ("The Origin rule" in
  docs/teams-api.md). A request with an `Authorization` header never reads the session cookie.

### Behind a sign-in proxy (`--auth proxy`)

People sign in at a reverse proxy in front of `serve`, which names them in a header.

- **Who someone is** comes from the proxy, in `--user-header` (default `X-Forwarded-Email`), and
  their groups in `--groups-header` (default `X-Forwarded-Groups`, comma-separated: an OIDC
  provider's `groups` claim). Both are believed only from a `--trusted-proxy` address (default
  `127.0.0.1` and `::1`) that also sends the secret from `--proxy-secret-file` in
  `X-Serve-Proxy-Secret`. A name from anywhere else is refused (403), never ignored. A request
  that carries an `Authorization` header is its token's alone: the identity headers are never
  read for it, secret or not.
- **Nothing may reach `serve` except through the proxy.** Listen on loopback (the default
  `--listen 127.0.0.1:8787`) or on an address only the proxy can reach, and keep the proxy secret
  readable only by the proxy and `serve`. Anyone who can talk to `serve` directly and knows the
  secret can be whoever they like.

An oauth2-proxy in front, for an OIDC provider (Gitea here), with a TLS proxy such as Caddy before
it:

```sh
oauth2-proxy --http-address 127.0.0.1:4180 --upstream http://127.0.0.1:8787 \
  --provider oidc --oidc-issuer-url https://git.example.com --client-id … --client-secret-file … \
  --scope "openid profile email groups" --code-challenge-method S256 --oidc-groups-claim groups \
  --email-domain '*' --cookie-secret-file … --cookie-secure --redirect-url https://cad.example.com/oauth2/callback \
  --pass-user-headers --skip-auth-route '^/mcp' --skip-auth-route '^/api/v1/health$' \
  --alpha-config … # or a static header: X-Serve-Proxy-Secret
solidcraft-cli serve --pdm on --dir /srv/designs --web /srv/solidcraft-web --access /etc/solidcraft/access.toml \
  --state /var/lib/solidcraft --proxy-secret-file /etc/solidcraft/proxy-secret --public-origin https://cad.example.com
```

The proxy must overwrite any `X-Forwarded-Email`, `X-Forwarded-Groups` and `X-Serve-Proxy-Secret`
a client sends. Grants are read at start, so restart `serve` after changing them.

### What people reach, tokens and the audit log

These apply to both front doors.

- **What they reach** comes from the access file (`--access FILE`, TOML, outside the data
  folder). Each person writes their own `users/<id>/`, made at their first sign-in. Grants give
  folders to `*`, to a person, or to a `group:NAME` (a `[groups]` list, or a provider group such as
  a Gitea team `group:org:team`), to `read` or to `write`. Admins write everything. Listings show
  only what a person can reach, and everything else is refused with 403. `admins` names people:
  without Teams, a `group:NAME` or `*` there makes no one an admin, and serve says so at start.
- **One person, several emails.** A `[users.ID]` lists the emails one person signs in with, and an
  optional display `name`. Any of them, in any case, is that person: one home folder,
  `users/ID/`, and the same grants. Grants, admins and groups name them as `user:ID` or by any of
  their emails. An id is one folder name without `@`. An email under two users stops `serve` at
  start. An email listed nowhere is its own person, `users/<email>/`, as before. With Teams,
  `admins` is read once, when the access file is first imported: each person it names, and each
  member of a `[groups]` list it names, becomes an admin by name. A provider group or `*` there
  makes no one an admin, since a sign-in group gives team roles only.

  ```toml
  admins = ["user:ann"]

  [users.ann]
  name = "Ann"
  emails = ["ann@example.com", "ann@example.cz"]

  [[grant]]
  path = "library"
  who = ["*"]
  can = "read"

  [[grant]]
  path = "projects/fixtures"
  who = ["group:cad:fixtures", "bob@example.com"]
  can = "write"
  ```
- **The first admin.** While no one is an admin, `serve` prints a one-time code at start. The
  person who should run the server signs in, opens `/teams/first-admin` and gives the code; they
  become the admin even if their sign-up was waiting for approval. The code works once, and a
  restart prints a new one until someone has claimed it. The operator can also name the admin
  from the server's own computer with its token:
  `SOLIDCRAFT_SERVE_TOKEN=… solidcraft-cli serve admin grant ann@example.com --listen 127.0.0.1:8787`.
  Either way leaves a line in the audit log. After that, admins give roles in Teams > People.
- **Read-only folders hold for agents too.** A person's MCP sessions get the same reach. A folder
  they only read is open to `open` but refused to `save`, exports and anything else that writes,
  even after a design from it is opened.
- **Agents** can't follow a browser sign-in, so `/mcp` takes only a token. A signed-in person makes
  personal access tokens in the app (Files on this server > Tokens for agents), each lasting 90
  days. A token can't make or revoke another.
- **Sign-in groups are checked again at every connect, not on a timer.** A browser sign-in brings
  the person's groups (the provider's ID token with `--auth oidc`, the proxy's groups header with
  `--auth proxy`). With `--auth oidc`, each time a desktop app or an outside app refreshes its
  token, serve asks the provider again with the refresh token it kept from the person's last
  browser sign-in, and takes the groups from the fresh ID token. When the provider can't be
  reached or refuses, the person keeps the last groups it confirmed: the audit log gets a
  `groups.unconfirmed` line, and `GET /api/v1/admin/users` shows admins `groups_unconfirmed_since`
  until the next confirmation. With `--auth proxy` there's no provider to ask, so the groups of the
  last browser sign-in stand until the next one. A personal access token always uses the last
  confirmed groups. Without Teams (`--no-teams`) there's nowhere to keep them, so a token gets no
  sign-in groups: give an agent's folders to its person by name.
  Tokens and MCP sessions belong to the person, not the email: one made signed in with one alias
  is listed, revoked and used the same from the others.
  Only digests are kept, in `--state DIR` (outside the data folder). A session answers only the
  person who started it, and `--user-sessions` (default 2) caps each person's sessions.
- `SOLIDCRAFT_SERVE_TOKEN` or `--token-file`, if given, is an admin token for the operator's own
  agents.
- **Audit log.** Every change (`PUT`, `POST`, `DELETE` under `/api/`, refused or not) is a JSON
  line in `--state DIR/audit.log`: `time`, `user` (the id), `email` (the one they signed in with,
  `null` for a token), `source`, `method`, `path` and `status`. MCP saves aren't in it yet.

## Moving from oauth2-proxy to built-in OIDC

A live server behind oauth2-proxy can move to `--auth oidc` without losing anyone's account,
files, tokens or devices. People keep their Teams accounts: each is linked to their provider
sign-in the first time they sign in.

1. **Register serve at the provider.** Make a new client (or change oauth2-proxy's) with the
   redirect URI `<public origin>/auth/callback`, such as `https://cad.example.com/auth/callback`,
   the authorization code flow, and refresh tokens allowed. Ask for the scopes your users' groups
   need, and `offline_access` or your provider's equivalent.
2. **Check the email claim.** serve links an existing account by email only when the ID token says
   `email_verified: true`. Check that your provider sends it; if it doesn't, plan to link people
   yourself (step 5).
3. **Change serve's command line.** Replace `--auth proxy`, `--proxy-secret-file`,
   `--user-header` and `--groups-header` with `--auth oidc`, `--oidc-issuer`, `--oidc-client-id`,
   `--oidc-client-secret-file` and the `--oidc-scope` and `--oidc-groups-claim` your provider
   needs. Keep `--state`, `--public-origin`, `--access` and `--trusted-proxy`. `--no-teams` can't
   move: the built-in sign-in keeps people in Teams.
4. **Restart serve.** Everyone signs in again once, through the new sign-in. Personal access tokens
   and desktop devices keep working. Until a device's person has signed in again, serve has no
   provider refresh token to check their groups with, so each refresh keeps the groups they had
   and notes them as unconfirmed; their first sign-in fixes that.
5. **Link anyone left over.** Someone whose sign-in can't be linked by itself sees "ask an admin
   to link it". Find their `user.link_refused` line in the audit log (Teams > Audit, or
   `GET /api/v1/admin/audit?action=user.link_refused`), check it's really them, and add the issuer
   and subject to their account with `PATCH /api/v1/admin/users/{id}` `{"logins": [...]}`.
6. **Remove oauth2-proxy.** Point the TLS proxy straight at serve (in Caddy,
   `reverse_proxy 127.0.0.1:8787` for the whole site), drop the routes that skipped sign-in, and
   stop oauth2-proxy. Delete the proxy secret file, since nothing should send it any more.

To go back, start serve with `--auth proxy` and its old options again: the links stay in the
directory and do no harm there.

## HTTP API

Outside apps, such as an add-in for another CAD program, use this same API and sign in the way the
desktop app does, with their own app id and only the scopes they need.
[Writing a plugin](writing-a-plugin.md) walks through it, and every server shows that guide at
`/api/docs`.

All under `/api/v1/`, JSON unless the call moves a file's bytes. Paths are relative to the
folder, `/`-separated, percent-encoded in the URL. Hidden files and folders (`.git`, `.env`, any
name starting with a dot) are never listed, read or written, not even through a link; links are not
listed.

| Call | Answer |
| --- | --- |
| `GET /api/v1/health` | `200 {"ok": true}`. No token, no other detail. |
| `GET /api/v1/info` | `{"version", "commit", "mcp", "max_upload", "extensions", "open", "auth", "user"}`; `open` is the design `--dir` named, or `null`; `user` is `{"id", "email", "name", "source", "admin", "home", "write", "read"}`, where `email` is the one signed in with (`null` for a token). |
| `GET /api/v1/folder/{path}` | One folder, for the folder browser: `{"path", "folders": [{"name", "path"}], "files": [{"name", "path", "size", "modified", "etag"}], "truncated"}`, each sorted by name. `GET /api/v1/folder` is the top. |
| `PUT /api/v1/folder/{path}` | New folder: makes `path` inside a folder that exists (`201`; `200` when it is already there). |
| `GET /api/v1/files` | Every design file in the folder and below (at most 10,000, 16 levels deep), sorted by path, for agents and scripts: `{"files": [{"path", "size", "modified", "etag"}], "truncated"}`. |
| `GET /api/v1/files/{path}` | The file's bytes, `application/octet-stream`, with `ETag`. |
| `PUT /api/v1/files/{path}` | Save the request body as the file. With `If-Match: <etag>` it saves only when the file is still that version (`412` otherwise), so a browser never silently overwrites a save made meanwhile; `If-None-Match: *` saves only a new file (Save As to a name that is free). Answers `{"path", "size", "modified", "etag"}`. |
| `DELETE /api/v1/files/{path}` | Delete the file (`If-Match` as for `PUT`). Folders are never deleted. |

`truncated` is `true` when a listing may leave something out: there are more than 10,000 entries, or
the server couldn't read part of the folder (a subfolder it has no permission for, for example).

Errors are `{"error": "<what went wrong, in words>"}` with `400` (a bad path or request), `401`,
`403` (an origin not allowed), `404`, `409` (a folder where a file was named, or the other way),
`411` (no `Content-Length`), `412`, `413` (too large), `415` (not a design file's extension), `503`
(too many connections or sessions).

**Saves are in place and atomic.** The body goes to a new hidden temporary file in the same folder
(`.upload-…`), is flushed to disk, then renamed over the file. A crash or a dropped
connection mid-upload leaves the old file as it was, and a failed save removes its temporary file.
The result is the same file name with new contents, so git sees an ordinary change.

Only design and model files are served and saved: `.sc` (and the older design extension), STEP
(`.step`, `.stp`), `.stl`, `.3mf`, `.obj`, `.gltf`/`.glb`, `.dxf`, `.svg`, `.fcstd`, `.3dm`.
Anything else answers `415`, so a repository's code, keys or notes are never served.

## Versions, retention and compare (Teams)

With Teams on (`--pdm on`), every save through the API keeps the bytes it was
sent as a numbered version, and people can reserve a file so nobody else saves over it.
[docs/design/hub-sources.md](design/hub-sources.md#whats-built-versions-reservations-compare) has
the whole picture. This is the part an admin sets up.

**Retention.** By default the server keeps every version, up to 10,000 per file. An admin can
change that in the admin console (Teams, Settings, Versions), with `PATCH /api/v1/admin/settings`,
or by hand in `--state/directory.toml`:

```toml
[settings.versions]
keep = 50           # newest versions kept per file; 0 keeps them all (up to 10,000)
days = 365          # days a version is kept; 0 keeps it for good
compare_seconds = 60
```

A version goes once it's past either limit. Pruning never lets go of:

- a file's current version,
- a version someone has open (the app says so in its presence heartbeat, so a version stays while
  it's open and for 90 seconds after the app goes quiet), or
- a version an insert reference pins: an assembly that inserted the file names the file's ETag
  at that save as its revision, and that version stays as long as a design on the server names it.

While a design or folder can't be read (no permission, or a design over 64 MiB), nothing is pruned,
because that design may be the one that needs a version. The server says so on its error output.

A save prunes its own file right away. Every file is pruned when an admin changes the setting, and
again at most once an hour after that, on the next save. Each prune writes a `versions.prune` line
to the audit log with the file, the version numbers that went, how many were held back, and the
rule. Bytes no version names any more are deleted from `--state/versions/` once they're ten
minutes old, so a save that's staging the same bytes never loses them.

**Compare.** `POST /api/v1/versions/{path}:compare {a, b, tolerance?}` doesn't block: it starts a
job on a thread of its own and answers `{"job", "state": "running", "progress", "elapsed",
"limit"}`. `GET /api/v1/compare/{job}` says how far it got; once it's `done` the reply carries the
`result`, given once, and the job is gone. `DELETE /api/v1/compare/{job}` cancels it. Only the
person who started a job can see or cancel it. Two compares run at once; a third gets `503` with
code `busy`. A compare that runs past `compare_seconds` (60 by default, 5 to 600) stops and answers
`failed` with code `timeout` and a message that says so. A version saved without a preview answers
code `no_preview`, naming the version and what to do about it. A result over 64 MB, from parts
with a lot of bodies, answers code `too_large` instead of a reply the app can't read. The app
shows the progress with a
Cancel button and opens the result in its own tab.

**Release on save.** `PUT /api/v1/files/{path}?release=true` saves and lets go of your own
reservation in one step. The app's File menu has **Release reservation when saving**, shown only
while you hold the open file's reservation and off until you turn it on. After the save it sends
`DELETE /api/v1/reservations/{path}?mine=true`, which only ever ends your own reservation, never
breaks someone else's.

## The browser app with a server

For browsing and desktop sign-in, see [Hub panel](hub.md).

When the page comes from `serve` (it asks `GET api/v1/health` at start; the static image and
solidcraft.io answer 404 there), it gets a **folder browser** for the server's folder, the way a
desktop app has a file dialog:

- the first time, it asks for the server's token and keeps it in this browser for this origin
  (**Forget token** removes it). It sends it only over HTTPS or to this computer;
- it shows one folder at a time: its subfolders (click to go in, a path bar to go back up) and its
  designs (click to open). `.git` and other hidden entries never show;
- **New folder** makes a folder where you are;
- **File › Open** shows the folder browser for a design, with a way on to the browser's own files
  and the computer's;
- **File › Save As** shows it to pick the folder, with the name to save under; a name already
  taken there asks before it replaces that file;
- **Save** on a design opened from the server writes it back to the same file (`PUT` with
  `If-Match`). If someone saved that file meanwhile (another browser, an agent, a `git pull`), the
  save is refused, the design stays unsaved, and the message says to Save As under another name:
  it never overwrites their change silently;
- with `--dir DESIGN.sc`, that design opens when the page starts.

Designs read from the server live under `/server/` in the engine's virtual filesystem, with a
separate path and version for each opened tab. Writes to those paths are forwarded to the server
(`apps/solidcraft-web/src/server.rs`). Files picked from the computer use `/disk/<id>/<name>`
(`apps/solidcraft-web/src/disk.rs`). The service worker
leaves `api/` requests alone. Without a server nothing changes: designs stay in the browser's
storage, exactly as now.

## MCP over HTTP

`/mcp` follows the MCP streamable-HTTP transport (protocol revisions 2025-06-18 and 2025-03-26):

- `POST /mcp` with one JSON-RPC message (or a batch) as `application/json`. A request is answered
  with `200` and the JSON-RPC response as `application/json`; a notification or a response gets
  `202` and no body. The server never opens an SSE stream: every tool runs to its end and answers
  in the same reply, as on stdio.
- `initialize` starts a session. Its reply carries `Mcp-Session-Id`, and every later request must
  send it back. A request without it (other than `initialize`) gets `400`; an ended or unknown
  session gets `404`, which tells the client to initialize again.
- `DELETE /mcp` with `Mcp-Session-Id` ends that session: it takes no more requests. A call it is
  already working on still finishes, a save included, and the session counts towards
  `--max-sessions` (and its person's `--user-sessions`) until then. The same goes for a session an
  admin ends, or one that ends because its person's access changed.
- `GET /mcp` answers `405`: there is no server-to-client stream.

The tools, their arguments and their results are those of docs/mcp.md, headless. What differs:

- **Files.** Tool calls reach only the folder (and the server's private scratch folder, where
  `screenshot` without a `path` draws). It is `--allow-path FOLDER` plus `--require-allow-path`,
  with the same resolution: `..` and links that lead out are refused, and a new file must go into
  a folder that exists. Hidden files and folders (`.git`, `.env`) are out of reach here too, for an
  admin's agent as well. `--allow-any-path` does not exist here. The recovery folder is left out,
  so the `doc.recovery_*` commands answer that it is out of reach.
- **Plugins** are off unless the server was started with `--allow-plugins`: `plugin.*` commands
  are refused, through `execute`, `batch` and scripts alike, no plugin tools are listed, and no
  plugins folder is read. With `--allow-plugins`, plugins work as in a headless `mcp` session, in
  `--plugins-dir DIR` (or the service user's own plugins folder).
- **Screenshots** are drawn as `mcp --headless` draws them: on a GPU when the server has one
  (`SOLIDCRAFT_GPU` picks), otherwise on the CPU rasterizer, which the container uses.
- **Network.** A design that names a network path reaches nothing: the server's network policy is
  the default one, which allows no host (docs/mcp.md).

### Connecting an agent

Any MCP client that speaks streamable HTTP and can send a header connects with the URL and the
token. With the token in `SOLIDCRAFT_TOKEN` in the agent's environment, and the server at
`https://box.tailnet.ts.net` (an agent on the box itself can use `http://127.0.0.1:8787/mcp`):

Claude Code (`claude mcp add`, or `.mcp.json` in a project):

```sh
claude mcp add --transport http solidcraft https://box.tailnet.ts.net/mcp \
  --header "Authorization: Bearer $SOLIDCRAFT_TOKEN"
```

```json
{
  "mcpServers": {
    "solidcraft": {
      "type": "http",
      "url": "https://box.tailnet.ts.net/mcp",
      "headers": { "Authorization": "Bearer ${SOLIDCRAFT_TOKEN}" }
    }
  }
}
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.solidcraft]
url = "https://box.tailnet.ts.net/mcp"
bearer_token_env_var = "SOLIDCRAFT_TOKEN"
```

OpenCode (`opencode.json`):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "solidcraft": {
      "type": "remote",
      "url": "https://box.tailnet.ts.net/mcp",
      "headers": { "Authorization": "Bearer {env:SOLIDCRAFT_TOKEN}" }
    }
  }
}
```

A client that only speaks stdio can reach it through a bridge such as `mcp-remote`; this project
doesn't ship one, and doesn't run agents itself.

## Docker

For a long-running service rather than a folder you serve on demand. The image builds from the
same `packaging/docker/Dockerfile` with `--target server`: the CLI built for Linux, the web app
baked in at `/srv/solidcraft`, running as an unprivileged user (uid 10001) as

```sh
solidcraft-cli serve --dir /data --listen 0.0.0.0:8787 --web /srv/solidcraft
```

with the token from `SOLIDCRAFT_SERVE_TOKEN`. `packaging/docker/compose.yaml` gets a second
service, `solidcraft-server`, under the `server` profile, so `docker compose up` keeps starting
only the static app:

```yaml
  solidcraft-server:
    profiles: [server]
    build: {context: ../.., dockerfile: packaging/docker/Dockerfile, target: server}
    env_file: [{path: server.env, required: true}]   # SOLIDCRAFT_SERVE_TOKEN=...
    ports: ["127.0.0.1:${SOLIDCRAFT_SERVER_PORT:-8787}:8787"]
    volumes: [solidcraft-data:/data]                  # or a bind mount of a checkout
    read_only: true
    tmpfs: [/tmp]
    security_opt: [no-new-privileges:true]
    cap_drop: [ALL]
volumes:
  solidcraft-data:
```

The port is published on the host's loopback, for a reverse proxy or `tailscale serve` on the same
host. The existing `solidcraft-web` image and service are unchanged. The book's "Self-hosting with
Docker" gets a section on the server, with a Caddy example.

## Threat model

**What it protects.** The design files in the folder, everything else on the machine (the rest
of the repository included: code, keys, `.git`), and the machine itself.

**Who it trusts.** Whoever holds the token can do everything the server can: read, change and
delete every design in the folder, and run any modelling command. There is one token and no
users. The operator of the machine and the reverse proxy are trusted.

**Who it doesn't.** Everyone else who can reach the port: the tailnet or LAN, the internet if it
is exposed, other web pages open in a token holder's browser, and the contents of design files
(they are data from other people).

| Threat | Answer |
| --- | --- |
| A request without the token | Refused (`401`) before its body is read, on every route but the static files and `health`. The server won't start when the folder of static files overlaps the folder of designs or `--state`. |
| Guessing the token | 256 bits from `openssl rand`; at least 32 characters required; digests compared without an early exit; a wait after each refusal. |
| Sniffing the token or the designs | The server speaks plain HTTP and binds to loopback by default. Reach it through HTTPS (`tailscale serve`, Caddy, nginx); the browser app refuses to send the token over plain HTTP to anything but loopback. |
| `--no-token` reached from elsewhere | Refused at start with any `--listen` but loopback; then only requests whose `Host` names this computer are served, so a web page that reached it through a DNS name it controls (DNS rebinding) is refused. |
| Reading or writing outside the folder | Every path is judged as text: no `..`, `.`, empty, hidden (`.x`) or backslash segments, no NUL or `:`, a design file's extension. Then it is resolved (links followed) and must still lie in the folder (`vfs::PathScope`, the same check `--allow-path` uses), and a save never writes through a link at the final name (it renames a new file over it). MCP tools go through the same scope. Tests cover `..`, encoded `..`, absolute paths, hidden files, `.git`, and links inside the folder that lead out. |
| The rest of a repository | Hidden entries (`.git`, `.env`) are never listed, read or written, and a link that leads to one is refused; files without a design extension (source, keys, notes) are never served. |
| A malicious design file | It is opened by the same engine as on the desktop, in a session that can reach only the folder and no network host. A failure in one MCP session's thread ends that session, not the server. |
| A web page in the user's browser calling the server (CSRF, DNS rebinding) | With one token there are no cookies, so the browser never adds the token on its own. With `--auth oidc` the session cookie is `HttpOnly` and `SameSite=Lax`, and every change a browser sends (and signing out) must come from the server's own origin. Requests with an `Origin` header must come from the server's own origin (its `Host`) or an `--allow-origin`, as the MCP transport requires. |
| Memory or disk exhaustion | Request heads at most 16 KiB and 64 headers; MCP bodies at most the stdio line limit; uploads at most `--max-upload`; no chunked request bodies (`411`), which also rules out request smuggling through a proxy; at most 64 connections and `--max-sessions` sessions; 30 s for a request head, and for a body 30 s plus a second for each 64 KiB it announces (just over an hour for 256 MB); a read that gets nothing for 30 s ends the request. The time to answer isn't limited. The disk is the operator's to size. |
| Running programs | No shell, no subprocesses: `serve` runs nothing but its own engine. Plugins are off unless `--allow-plugins`. |
| Designs leaving the server | They go only to the client that asked, in the reply to its request. The server makes no outgoing connections: no telemetry, no update check, no crash upload. |
| The container | Read-only root file system, all capabilities dropped, `no-new-privileges`, an unprivileged user, `/tmp` as tmpfs, the data volume the only writable path. |

**Not in scope.** Audit of MCP saves, per-design permissions,
TLS inside the process, and protection from someone who has the token: see the open questions.
A local process on the box that swaps a folder for a link between the check and the write could
redirect one call (the same limit `--allow-path` documents); it already has the user's access.

SECURITY.md says MCP's allowed folders aren't a security boundary, because an agent there has a
shell of its own. A network client of `serve` has no shell, so its folder *is* a boundary, and
getting a tool call or an API call past it is a security issue; SECURITY.md says so.

## Testing

`apps/solidcraft-cli/tests/serve.rs` starts the real binary on a free loopback port with a
temporary folder and checks, over real HTTP:

- a request with no token, a wrong one and another scheme is refused (`401`), on the API and on
  `/mcp`; a start without a token, with a short one, or with `--token` is refused;
- path escapes are refused: `..`, percent-encoded `..`, an absolute path, a hidden file, and links
  inside the folder that lead out or to a hidden file, through the HTTP API and through the MCP
  `save` and `open` tools;
- the folder browser on a git checkout: `.git`, dotfiles and non-design files never show, folders
  list and are made, and a save in place leaves the same file name with no temporary file beside it;
- an MCP session over HTTP: `initialize`, then a tool call that builds a box and `save`s it into
  the folder; the file is then on disk, and plugins are refused;
- `--dir DESIGN.sc` serves the design's folder, `info` names it, and MCP sessions start with it;
- `--no-token` serves loopback, refuses another `Host` and a foreign `Origin`, and won't start on
  `0.0.0.0`;
- a save and load round trip: `PUT`, `GET` the same bytes, `If-Match` with a stale ETag refused;
  an upload over `--max-upload` (`413`) and a chunked body (`411`) write nothing.

The Docker image gets `packaging/docker/smoke-test-server.sh`: it runs read-only, the app and its
caching headers are served, `health` answers, the API and MCP refuse a request without the token,
and a design saved with it is listed and reads back.

## Upgrade path

- **The folder is just files**: `.sc` designs in folders, often in git. Back it up, move it, or
  open the same files in the desktop app. A newer release opens older designs as the desktop app
  does; a design saved by a newer release opens in an older one with the desktop app's warning (it
  never refuses to open).
- **The API is versioned in its path** (`/api/v1/`); a change that breaks a client gets
  `/api/v2/`, with v1 kept for at least a release. The browser app and the server come from the
  same release, so they agree; agents speak MCP, which negotiates its own protocol version.
- **The Docker image** updates with `docker compose pull && docker compose up -d`. MCP sessions
  end on restart; saved designs don't.
- **Tokens** change by editing the file or env file and restarting the server.
- **The PDM switch** is off by default from this release: a server started with `--auth proxy`
  needs `--pdm on` (or `SOLIDCRAFT_PDM=on`) added before the upgrade (see "The PDM switch").
- **Outside apps** sign in only once an admin lists them (`apps.policy` is `listed` by default; a
  server that saved `"any"` keeps it), they can't have the `admin` scope, and their tokens can't
  use MCP. A device token made earlier with `admin` keeps working without its admin rights.
- **`--public-origin`** is needed from this release for desktop and app sign-in on any server
  people reach from another computer: add the address they use, such as
  `--public-origin https://cad.example.com`. Until it's there, `/.well-known/oauth-authorization-server`
  answers 400 and apps can't sign in. Device sign-in no longer gives a `verification_uri_complete`,
  and its page takes the code in a form post rather than in the address.
- **Sign-in groups no longer expire after 7 days.** A personal access token or a device used to
  lose its person's sign-in groups 7 days after their last browser sign-in. Now groups are
  checked again at every connect (see "Sign-in groups are checked again at every connect"), and
  between checks the last confirmed groups stand. Without Teams (`--no-teams`), a personal access
  token no longer carries the groups its person had when they made it: give its folders to the
  person by name.
- **The built-in sign-in (`--auth oidc`)** is new and is the default front door for new servers.
  A server behind a proxy keeps `--auth proxy` (it's what `--pdm on` means without `--oidc-issuer`)
  and can move when it suits (see "Moving from oauth2-proxy to built-in OIDC").
- **Server roles come only from the person's own account.** A sign-in group no longer makes its
  members admin, auditor or user-manager. Before you upgrade, open Teams > Settings, note each
  group's role under "Sign-in group roles", and give that role to each person who should keep it
  (Teams > People > the person > Direct global roles). The upgraded server logs each group rule it
  ignores at start, and drops them with the next change it saves.
- **Without Teams (`--no-teams`), `admins` in the access file names people only.** A
  `group:NAME` or `*` there no longer makes anyone an admin, whether the group is a `[groups]` list
  or a provider group. Before you upgrade, replace each one with the people who should stay admins,
  by `user:ID` or email (`admins = ["user:ann", "bob@example.com"]`). Until you do, serve logs each
  entry it ignores at start.
- **A lost refresh answer no longer signs the desktop out.** If an app sends the refresh token it
  just used again within 60 seconds, it gets the same answer once, with a `refresh.replayed` audit
  line, instead of having its device revoked. Nothing to change; a reuse after that still revokes
  the device.

## Open questions for the owner

1. **Several users.** One token means one shared identity. Do we want users (each with their own
   token, and a name on each save) in a first release, or is one token per server enough for now?
2. **Auth beyond one token.** Answered: `serve` signs people in through OpenID Connect itself
   (`--auth oidc`), and a sign-in proxy in front (`--auth proxy`) stays as the hardened option.
3. **Read-only tokens.** A second, read-only token (browse and open only, MCP sessions that can't
   save) would cover viewers. Worth it in the first cut?
4. **Git.** Saves are plain files, so git sees them. Should the server ever commit, or show what
   changed since the last commit? This draft leaves git to the user.
5. **Shared editing.** Two people editing the same design: last save wins, with `If-Match`
   stopping a silent overwrite. Locking a design while someone has it open, as the desktop app's
   "open elsewhere" lock does, is a possible next step.
6. **Image name and channel.** `ghcr.io/tangency-labs/solidcraft-server`, published with each
   release like `solidcraft-web`, or built from source only until it is out of draft?
7. **TODO (your message was cut off):** "we'd need a way to do the…": to be filled in with the
   rest of what you asked for.
