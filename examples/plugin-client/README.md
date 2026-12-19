# Plugin client for SolidCraft Server

`solidcraft_client.py` is a small reference client for SolidCraft Server's plugin API: the
`/api/v1/` calls and the OAuth sign-in an add-in for another CAD program uses to browse the Hub,
download and save files with version notes, reserve files and say which files are open.

It's one file for Python 3.9 or later and uses only the standard library: no third-party
packages, no asyncio and no global state. That makes it easy to drop into a CAD program that
embeds its own Python.

## Using it in your add-in

1. Copy `solidcraft_client.py` next to your add-in's code. Nothing else needs installing.
2. Give your add-in its own app id, in reverse-DNS style (for example `org.example.cad-sync`).
   People see it when they approve the sign-in, and admins can list or block it.
3. Store the tokens `on_tokens` hands you wherever your host keeps secrets, and pass them back to
   `Client` next time so the person doesn't have to sign in again.

```python
from solidcraft_client import ApiError, Client, Heartbeat

c = Client("https://cad.example.org", app_id="org.example.cad-sync", on_tokens=store)
c.sign_in_pkce(device_name="Workshop PC")   # opens the browser
# or, with no browser on this machine: c.sign_in_device()

path = c.me()["home"] + "/bracket.solidcraft"
etag = c.download(path, "bracket.solidcraft")
beat = Heartbeat(c, path).start()           # tells others the file is open
try:
    c.reserve(path, etag=etag)
    etag, version = c.upload(path, "bracket.solidcraft", etag=etag,
                             note="Thicker web", release=True)
except ApiError as e:
    print(e.status, e.code, e.message, e.details)
finally:
    beat.stop()
```

## How it behaves

- **Sign-in.** `sign_in_pkce` opens the system browser and waits for the answer on a one-off
  listener on `127.0.0.1`. `sign_in_device` shows a code for the person to type on another device.
  Both ask for the scopes `read`, `write` and `reserve` unless you pass others. Ask for only what
  your add-in needs: a viewer needs `read` alone.
- **Tokens.** Every call sends the access token. When the server answers 401, the client refreshes
  the tokens once and tries again. If the refresh fails too, you get the 401 as an `ApiError`, and
  the person needs to sign in again. `sign_out` revokes this device on the server.
- **Errors.** Every refused call raises `ApiError` with `status`, `code`, `message` and `details`
  from the server's answer. Act on `code` where you know it (`stale`, `reserved`,
  `insufficient_scope` and so on) and fall back to `status` for codes you don't know: the server
  may add new ones. A network failure has `status` set to `None` and `code` set to `network`.
- **Saving safely.** Pass the ETag you downloaded to `upload`, and the server refuses the save
  with 412 `stale` if someone saved in between (`details["etag"]` is the current one). Pass
  `etag="new"` to create a file that must not exist yet.
- **Connecting by address.** `Client` takes a bare `host:port` too. Plain http asks
  `confirm("http", server, where)` once per server on this computer or the local network and every
  time for a public address. Before a token goes over http, the client checks the server's id in
  `/api/v1/capabilities` against the last one. A self-signed certificate asks
  `confirm("certificate", server, fingerprint)` once and is then pinned in `Pins`. A changed
  certificate is refused outright. No call ever follows a redirect. Without a `confirm`, plain
  http and self-signed certificates are refused. See "Connecting by address" in
  `docs/writing-a-plugin.md`.
- **Heartbeat.** `Heartbeat` sends presence every 60 seconds from a background thread while the
  file is open, and says it's closed on `stop()`.

## Testing it

`integration_test.py` runs every call against a real server started with `--pdm on`. It plays
the signed-in browser itself, sending the sign-in proxy's headers:

```sh
python3 integration_test.py --server http://127.0.0.1:PORT --proxy-secret SECRET --user member@example.org
```

`trust_test.py` checks the connecting-by-address rules against small stand-in servers of its own.
It needs `openssl` for the self-signed part and skips that part without it:

```sh
python3 trust_test.py
```

`cargo test -p solidcraft-cli serve_plugin_client` starts a server and runs both for you.
