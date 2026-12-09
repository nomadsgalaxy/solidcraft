# SolidCraft Server

SolidCraft Server is the self-hosted, several-people version of SolidCraft as one product: the
server edition (`solidcraft-cli serve`), users and their folders, and SolidCraft Teams, plus what a
deployment needs so nothing else has to sit in front of it. It's all Rust, and it ships as one
binary with the browser app built in, so a Docker container or an LXC with that binary is the whole
install.

It lives on the `solidcraft-server` branch of the nomadsgalaxy/solidcraft fork. It may become the
official line later; for now it's the fork's product branch.

## How it relates to upstream

- [#19199](https://github.com/tangency-labs/solidcraft/issues/19199) is the server edition
  itself: `serve` offers a folder of designs to the browser app and to agents over MCP. Its draft
  pull request is [#28982](https://github.com/tangency-labs/solidcraft/pull/28982) (branch
  `server-edition-takeover`).
- Users (`--auth proxy`), Teams and everything below build on that and haven't been offered
  upstream. If #28982 lands, this branch rebases onto it and gets smaller.

## The branches

| Branch | What it holds |
|---|---|
| `server-edition-takeover` | The server edition alone; the head of upstream's draft #28982. |
| `server-edition-users` | Several people behind a sign-in proxy (`--auth proxy`), aliases, tokens for agents. |
| `teams-phase1` | SolidCraft Teams phase 1 (docs/teams-api.md), on top of users. |
| `solidcraft-server` | The product line: all of the above, squashed into a few commits, plus native sign-in, TLS, background jobs and packaging. Long-lived. |

The older branches stay as they are; new work goes on `solidcraft-server` or on a topic branch off
it.

### Rebasing on upstream main

```sh
git fetch upstream
git switch solidcraft-server
git rebase upstream/main
# Conflicts are almost always Cargo.lock and the lists many PRs add to:
#   Cargo.lock: take upstream's, then `cargo update -p solidcraft-cli --offline`
#   lists: `cargo xtask lists --fix`
cargo xtask ci
git push --force-with-lease origin solidcraft-server
```

Force-pushing is fine on this branch (it's ours and rebased by design); never on `main`. Check
`git ls-files` for `plan/` and `target*/` before pushing, as the repo's rules say.

## What's in it beyond the server edition

### Sign-in without a proxy: `--auth oidc`

serve signs people in itself through any OpenID Connect provider (Gitea, Keycloak, Authentik,
Google, Entra ID…). It's the [`openidconnect`](https://crates.io/crates/openidconnect) crate with
the authorization code flow and PKCE.

- **Discovery and keys:** the provider's metadata and signing keys come from its
  `/.well-known/openid-configuration` and are cached for an hour. A token signed with a key the
  cache doesn't know makes serve fetch them again (at most once a minute), so key rotation works.
- **What's checked:** the ID token's signature, issuer, audience (the client id), expiry and
  nonce; the `state` must match a cookie set in the same browser and works once; the email must
  be verified and in an allowed domain.
- **Sessions:** a random session id in an `HttpOnly`, `SameSite=Lax` cookie (`Secure` when the
  redirect URL is https), and only its SHA-256 on the server, in `--state/oidc-sessions.json`. So
  sessions survive a restart. `--oidc-session-hours` sets how long they last (12 by default).
- **Same identity as proxy mode:** a signed-in person is the same `Identity` the proxy mode makes
  (email, groups from the `groups` claim), so the access file, aliases, Teams, tokens for agents
  and the audit log work unchanged. `/api/v1/health` still says `"auth": "proxy"` (the app's
  word for "people sign in, there's no token to ask for") and adds `"sign_in": "oidc"`.
- **CSRF:** a change made with the session cookie must come from this server's own origin (the
  `Origin` rule Teams already uses), with or without Teams.
- **Pages:** without a session the app's pages redirect to `/auth/login` and come back to where
  they started. `/auth/logout` (and the app's existing `/oauth2/sign_out` link) ends the session.

| Flag | |
|---|---|
| `--oidc-issuer URL` | The provider's issuer URL. |
| `--oidc-client-id ID` | The client registered for this server. |
| `--oidc-client-secret-file FILE` | Its secret, first line of the file (none for a public client). |
| `--oidc-redirect-url URL` | `https://HOST/auth/callback`; repeat it for several host names (the one matching the request's Host is used). |
| `--oidc-email-domain D` | Domains allowed to sign in; repeat it, or `*` for any verified address. |
| `--oidc-groups-claim NAME` | The claim with the groups (`groups`); a list or a comma-separated string. |
| `--oidc-scope S` | Scopes to ask for (default `email profile groups`; `openid` is always asked). |
| `--signup-domain D` | Teams: domains that become active users at once. Set at every start, so an install needs no `PATCH /admin/settings`. |

Agents still use personal access tokens, which a signed-in person makes in the app.

### TLS in serve: standalone

serve stays plain HTTP by default, for a reverse proxy in front. For a box with nothing in front:

- `--tls-cert FILE --tls-key FILE`: a PEM certificate chain and key (rustls). serve checks the
  certificate file once a minute and reads it again when it changed, so `step ca renew --daemon`
  or certbot renewals need no restart. A half-written file is ignored until it's whole.
- `--acme-domain HOST` (repeatable): certificates from an ACME CA, ordered and renewed on their own
  thread ([`rustls-acme`](https://crates.io/crates/rustls-acme)). Let's Encrypt by default;
  `--acme-directory URL` points at another CA, such as an internal step-ca
  (`https://ca.internal:9000/acme/acme/directory`), and `--acme-ca-file` gives the root that CA's
  own HTTPS is checked with. The challenge is TLS-ALPN-01 on serve's own port, so the name must
  reach serve on 443 and there's still only one port. The account and certificates are kept in
  `--state/acme`.

### Background jobs

Optional, each on its own thread, never in a request's way.

- **History** (`--history-every MINUTES`): when `--dir` is a git checkout, `git add -A` and one
  commit per round when something changed ("Autocommit: N path(s) changed", with the first 40
  paths). `--history-author "Name <email>"` sets who commits. It calls the `git` program. This is
  the stopgap until Teams' own version history (a later Teams phase, docs/teams-api.md) lands;
  when it does, that replaces this job.
- **Import** (`--import-command PROGRAM`): files with `--import-ext` extensions under
  `--import-from` are converted to designs under `--import-to` (the same tree) by an external
  converter, such as Dutchman, called as a separate program with `--import-arg` arguments where
  `{in}` and `{out}` are filled in. A source converts again only when its content changes; a
  failed conversion publishes nothing; a design someone edited after its import is never
  replaced; the converter writes to a hidden file that's renamed into place. What was converted is
  kept in `--state/imports.json`.
- `--jobs-lock FILE`: the history round skips while another program holds this lock (an rsync
  into the folder, say), and import holds it while it publishes.

### The config file

`serve --config FILE` reads the settings from TOML instead of a long command line. Each key is a
flag without its dashes; a table adds its name in front (`[oidc] issuer` is `--oidc-issuer`); a
list repeats the flag; `true` turns a switch on. A flag on the command line overrides the file.
`apps/solidcraft-cli/server/server.toml` is a commented example. Secrets stay in files the config names.

## Deploying it

### Docker, standalone

One container, its own sign-in and its own TLS, nothing else:

```sh
cp apps/solidcraft-cli/server/server.toml my-server.toml    # set [oidc], [acme] and [signup]
printf '%s' "$CLIENT_SECRET" > packaging/server/oidc-secret && chmod 600 packaging/server/oidc-secret
SOLIDCRAFT_CONFIG=$PWD/my-server.toml docker compose -f packaging/server/compose.yaml up -d --build
```

The image (`packaging/server/Dockerfile`) is a multi-stage build: Rust and Trunk build the web app
and then `solidcraft-cli` with the app built in (`--features embed-web`); the runtime is
`debian:bookworm-slim` with `ca-certificates` and `git`, a non-root user (uid 10001), designs in
`/data`, server state in `/state`, one port (8443, which compose.yaml maps to 443) and a `HEALTHCHECK` that runs
`solidcraft-cli serve health` against `/api/v1/health` (over TLS or not). The image is about 1.2 GB
(about 580 MB compressed). Nearly all of it is the binary: the engine and kernels, the web app built
in, and its line tables (kept, compressed, so crash reports name file:line).

### Docker, behind your own reverse proxy

`compose.proxy.yaml` publishes the container on `127.0.0.1:8787` only. Leave `[acme]` and `[tls]`
out of the config, point your proxy at it with the Host header passed through, and use the
proxy's `https://` address in `--oidc-redirect-url`. With a sign-in proxy of your own instead,
use `auth = "proxy"` and its settings (docs/server-edition.md).

### LXC or bare metal

```sh
# The binary from a build with the app built in (or the image's /usr/local/bin/solidcraft-cli).
sudo ./solidcraft-cli serve install
sudoedit /etc/solidcraft/server.toml
sudo install -d -o solidcraft -g solidcraft /srv/designs
sudo systemctl daemon-reload && sudo systemctl enable --now solidcraft-server
```

`serve install` copies itself to `/usr/local/bin/solidcraft-cli`, writes
`/etc/systemd/system/solidcraft-server.service` (apps/solidcraft-cli/server/solidcraft-server.service:
sandboxed, `CAP_NET_BIND_SERVICE` for 443, state in `/var/lib/solidcraft`), writes an example
`/etc/solidcraft/server.toml` unless one is there, and makes the `solidcraft` system user.

To build the single binary yourself:

```sh
(cd apps/solidcraft-web && trunk build --release)
SOLIDCRAFT_WEB_DIST=$PWD/dist/web cargo build --release -p solidcraft-cli --features embed-web
```

## What still isn't Rust, and why

- **The browser's service worker and the page's small inline scripts** (`apps/solidcraft-web/sw.js`,
  `index.html`): browsers only run service workers as JavaScript. The repo's rules already allow
  exactly these.
- **`git`**, for the history job: it's a program serve calls, not code we write. Teams' own
  version history will replace the job.
- **The external converter** for import (Dutchman, or any other): a separate tool by design,
  called as a subprocess and optional.
- **A deployment's own conversion scripts.** A site may have a converter wrapper with
  site-specific bookkeeping (manifests, per-source reports, mesh inventories). That logic belongs
  to the deployment, not to serve, so it isn't ported here; the generic import job covers the
  part every deployment needs (convert on change, never clobber an edit, publish atomically).
- **Your reverse proxy**, if you choose the proxy shape. Standalone needs none.

Caddy and oauth2-proxy aren't needed any more: `--acme-domain` or `--tls-cert` replace Caddy's
TLS, and `--auth oidc` replaces oauth2-proxy.

## Checks

- `apps/solidcraft-cli/tests/serve_oidc.rs` runs serve against a mock OpenID Connect provider on
  loopback (RSA keys made at test time, no network): the whole sign-in, groups reaching the access
  file, tokens for agents, sign-out, and refusals for a forged, expired or misaddressed ID token, a
  wrong issuer or nonce, a replayed or foreign state, a domain or unverified address that isn't
  allowed, and a cross-site change.
- `apps/solidcraft-cli/tests/no_site_values.rs` fails when a deployment's own domains, hosts or
  sign-in names appear in the server's public files. Examples use example.com, example.org and
  example.net with neutral names; a real deployment's values live in its own config.
