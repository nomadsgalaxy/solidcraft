"""A small client for SolidCraft Server's plugin API (/api/v1, OAuth sign-in).

One file, Python 3.9 or later, standard library only: copy it into your add-in.

    from solidcraft_client import Client, ApiError, Heartbeat

    c = Client("https://cad.example.org", app_id="org.example.cad-sync",
               on_tokens=save_tokens)          # keep tokens wherever your host keeps secrets
    c.sign_in_pkce(device_name="Workshop PC")  # opens the browser; or c.sign_in_device()
    home = c.me()["home"]
    etag = c.download(home + "/bracket.solidcraft", "bracket.solidcraft")
    beat = Heartbeat(c, home + "/bracket.solidcraft").start()   # "open" while you edit
    try:
        c.reserve(home + "/bracket.solidcraft", etag=etag)
        etag, version = c.upload(home + "/bracket.solidcraft", "bracket.solidcraft",
                                 etag=etag, note="Thicker web", release=True)
    except ApiError as e:
        print(e.status, e.code, e.message, e.details)   # e.g. 412 stale, 423 reserved
    finally:
        beat.stop()
"""

import base64
import hashlib
import http.server
import json
import os
import secrets
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser

__all__ = ["ApiError", "Client", "Heartbeat"]


class ApiError(Exception):
    """A refused call. `status` is the HTTP status (None when nothing came back from the server)."""

    def __init__(self, status, code, message, details=None):
        super().__init__("%s %s: %s" % (status if status is not None else "-", code, message))
        self.status = status
        self.code = code
        self.message = message
        self.details = details or {}


def _error(status, raw, reason=""):
    """An ApiError from an error body: the API's {"error","code","details"} or OAuth's {"error","error_description"}."""
    try:
        body = json.loads(raw.decode("utf-8"))
    except (ValueError, UnicodeDecodeError):
        body = None
    if not isinstance(body, dict):
        return ApiError(status, None, reason or "HTTP %s" % status)
    if "code" in body:
        return ApiError(status, body.get("code"), body.get("error") or reason, body.get("details"))
    # OAuth endpoints keep RFC 6749's shape: `error` is the machine word.
    return ApiError(status, body.get("error"), body.get("error_description") or body.get("error") or reason)


def _b64url(raw):
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def _quote_path(path):
    """Percent-encode each segment of a server path, keeping the slashes."""
    return urllib.parse.quote(path.strip("/"), safe="/")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class Client:
    """One person's connection to one SolidCraft server. Safe to share between threads."""

    def __init__(self, server, access_token=None, refresh_token=None, app_id="org.example.cad-sync", on_tokens=None):
        self.server = server.rstrip("/")
        self.access_token = access_token
        self.refresh_token = refresh_token
        self.app_id = app_id
        self.on_tokens = on_tokens
        self.timeout = 60
        self.scope = None
        self._lock = threading.Lock()
        # An API call is never redirected: a redirect would mean a sign-in proxy in the way.
        self._opener = urllib.request.build_opener(_NoRedirect)

    # -- plumbing -----------------------------------------------------------------------------

    def _send(self, method, url, data=None, headers=None):
        """One request; the open response, or ApiError."""
        req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
        req.add_header("User-Agent", self.app_id)
        try:
            return self._opener.open(req, timeout=self.timeout)
        except urllib.error.HTTPError as e:
            raw = e.read()
            e.close()
            raise _error(e.code, raw, e.reason) from None
        except (urllib.error.URLError, OSError) as e:
            raise ApiError(None, "network", "could not reach %s: %s" % (self.server, getattr(e, "reason", e))) from None

    def _open(self, method, path, query=None, body=None, headers=None, auth=True):
        """An /api/v1 call with the bearer token, refreshing once on a 401. `body` is bytes or a
        callable giving a fresh file object (closed afterwards)."""
        query = {k: v for k, v in (query or {}).items() if v is not None}
        url = self.server + "/api/v1/" + path + ("?" + urllib.parse.urlencode(query) if query else "")
        for attempt in (0, 1):
            h = {"Accept": "application/json"}
            h.update(headers or {})
            used = self.access_token
            if auth and used:
                h["Authorization"] = "Bearer " + used
            data = body() if callable(body) else body
            try:
                return self._send(method, url, data, h)
            except ApiError as e:
                if not (auth and e.status == 401 and attempt == 0 and self.refresh_token):
                    raise
                with self._lock:
                    # Another thread may have refreshed meanwhile: refresh tokens rotate, so a second
                    # refresh with the old one would sign the device out.
                    if self.access_token == used:
                        try:
                            self.refresh()
                        except ApiError as r:
                            raise e from r
            finally:
                if hasattr(data, "close"):
                    data.close()
        raise ApiError(401, "unauthorized", "still refused after refreshing the token")

    def _json(self, method, path, query=None, payload=None, headers=None, auth=True):
        h = dict(headers or {})
        body = None
        if payload is not None:
            body = json.dumps(payload).encode("utf-8")
            h["Content-Type"] = "application/json"
        with self._open(method, path, query, body, h, auth) as r:
            raw = r.read()
        return json.loads(raw.decode("utf-8")) if raw.strip() else {}

    def _oauth(self, endpoint, form):
        """A form POST to /oauth/<endpoint>; the parsed answer."""
        data = urllib.parse.urlencode(form).encode("ascii")
        headers = {"Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"}
        with self._send("POST", self.server + "/oauth/" + endpoint, data, headers) as r:
            raw = r.read()
        return json.loads(raw.decode("utf-8")) if raw.strip() else {}

    def _take(self, tokens):
        """Keep a token answer and tell the host."""
        self.access_token = tokens.get("access_token")
        self.refresh_token = tokens.get("refresh_token") or self.refresh_token
        self.scope = tokens.get("scope", self.scope)
        if self.on_tokens:
            self.on_tokens(dict(tokens, refresh_token=self.refresh_token))
        return tokens

    def _forget(self):
        self.access_token = self.refresh_token = self.scope = None
        if self.on_tokens:
            self.on_tokens({"access_token": None, "refresh_token": None})

    # -- sign-in --------------------------------------------------------------------------------

    def capabilities(self):
        """What the server supports. Needs no sign-in."""
        return self._json("GET", "capabilities", auth=False)

    def sign_in_pkce(self, scopes=("read", "write", "reserve"), device_name=None, open_browser=webbrowser.open, timeout=300):
        """Sign in through the system browser (authorization code + PKCE, loopback redirect)."""
        verifier = _b64url(secrets.token_bytes(32))
        challenge = _b64url(hashlib.sha256(verifier.encode("ascii")).digest())
        state = secrets.token_urlsafe(24)
        got = {}
        done = threading.Event()

        class Callback(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                url = urllib.parse.urlsplit(self.path)
                if url.path != "/callback" or done.is_set():
                    self.send_error(404)
                    return
                got.update({k: v[0] for k, v in urllib.parse.parse_qs(url.query).items()})
                page = b"<!doctype html><meta charset=utf-8><title>Signed in</title><p>You can close this tab now.</p>"
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(page)))
                self.end_headers()
                self.wfile.write(page)
                done.set()

            def log_message(self, *args):
                pass

        listener = http.server.HTTPServer(("127.0.0.1", 0), Callback)
        redirect = "http://127.0.0.1:%d/callback" % listener.server_address[1]
        thread = threading.Thread(target=listener.serve_forever, daemon=True)
        thread.start()
        try:
            params = {
                "response_type": "code",
                "client_id": self.app_id,
                "redirect_uri": redirect,
                "state": state,
                "code_challenge": challenge,
                "code_challenge_method": "S256",
                "scope": " ".join(scopes),
            }
            if device_name:
                params["device_name"] = device_name
            open_browser(self.server + "/oauth/authorize?" + urllib.parse.urlencode(params, quote_via=urllib.parse.quote))
            if not done.wait(timeout):
                raise ApiError(None, "timeout", "no answer from the browser within %d s" % timeout)
        finally:
            listener.shutdown()
            listener.server_close()
        if not secrets.compare_digest(got.get("state", ""), state):
            raise ApiError(None, "state_mismatch", "the browser's answer doesn't belong to this sign-in")
        if "error" in got:
            raise ApiError(None, got["error"], got.get("error_description") or "the sign-in was refused")
        if "code" not in got:
            raise ApiError(None, "invalid_response", "the browser's answer has no code")
        form = {
            "grant_type": "authorization_code",
            "code": got["code"],
            "redirect_uri": redirect,
            "client_id": self.app_id,
            "code_verifier": verifier,
        }
        return self._take(self._oauth("token", form))

    def sign_in_device(self, scopes=("read", "write", "reserve"), device_name=None, show=print, timeout=600):
        """Sign in with a code the person types on another device (RFC 8628)."""
        form = {"client_id": self.app_id, "scope": " ".join(scopes)}
        if device_name:
            form["device_name"] = device_name
        start = self._oauth("device_authorization", form)
        show(start["verification_uri"], start["user_code"], start.get("verification_uri_complete"))
        interval = int(start.get("interval", 5))
        deadline = time.monotonic() + min(timeout, int(start.get("expires_in", timeout)))
        poll = {"grant_type": "urn:ietf:params:oauth:grant-type:device_code", "device_code": start["device_code"], "client_id": self.app_id}
        while True:
            time.sleep(interval)
            try:
                return self._take(self._oauth("token", poll))
            except ApiError as e:
                if e.code == "slow_down":
                    interval += 5
                elif e.code != "authorization_pending":
                    raise
            if time.monotonic() + interval > deadline:
                raise ApiError(None, "timeout", "the code wasn't approved in time")

    def refresh(self):
        """Trade the refresh token for new tokens (both rotate)."""
        if not self.refresh_token:
            raise ApiError(None, "not_signed_in", "no refresh token")
        form = {"grant_type": "refresh_token", "refresh_token": self.refresh_token, "client_id": self.app_id}
        return self._take(self._oauth("token", form))

    def sign_out(self):
        """Revoke this device on the server and forget the tokens."""
        token = self.refresh_token or self.access_token
        if token:
            self._oauth("revoke", {"token": token})
        self._forget()

    # -- the API ----------------------------------------------------------------------------------

    def me(self):
        """Who is signed in: id, name, home, teams."""
        return self._json("GET", "me")

    def library(self, location=None, limit=50, cursor=None):
        """The sources (no location), or one page of a location such as "path:users/ann"."""
        if location is None:
            return self._json("GET", "library")
        return self._json("GET", "library", {"location": location, "limit": limit, "cursor": cursor})

    def folder(self, path="", limit=None, cursor=None):
        """One folder: its folders, then its files."""
        p = _quote_path(path)
        return self._json("GET", "folder/" + p if p else "folder", {"limit": limit, "cursor": cursor})

    def item(self, path):
        """A file or folder: what you may do with it, its versions, reservation and links."""
        return self._json("GET", "item/" + _quote_path(path))

    def where_used(self, path):
        """Who has the file open and which designs insert it."""
        it = self.item(path)
        return {k: it.get(k) for k in ("opened_by", "opened_by_hidden", "used_in", "used_in_hidden")}

    def versions(self, path):
        """The file's saved versions, newest first."""
        return self._json("GET", "versions/" + _quote_path(path))

    def download(self, path, to, version=None):
        """Save the file (or one old version) to `to`; returns its ETag."""
        part = to + ".part"
        with self._open("GET", "files/" + _quote_path(path), {"version": version}, headers={"Accept": "*/*"}) as r:
            etag = r.headers.get("ETag")
            with open(part, "wb") as f:
                while True:
                    chunk = r.read(1 << 16)
                    if not chunk:
                        break
                    f.write(chunk)
        os.replace(part, to)
        return etag

    def upload(self, path, src, etag=None, note=None, release=False):
        """Save the file at `src` as `path`. etag: the one you read (If-Match), "new" (must not
        exist yet) or None (overwrite). Returns (etag, version number or None)."""
        headers = {"Content-Type": "application/octet-stream", "Content-Length": str(os.path.getsize(src))}
        if etag == "new":
            headers["If-None-Match"] = "*"
        elif etag:
            headers["If-Match"] = etag
        query = {"note": note, "release": "true" if release else None}
        with self._open("PUT", "files/" + _quote_path(path), query, lambda: open(src, "rb"), headers) as r:
            r.read()
            version = r.headers.get("X-SolidCraft-Version")
            return r.headers.get("ETag"), int(version) if version and version.isdigit() else None

    def reserve(self, path, etag=None):
        """Reserve the file so only you can save it. etag: refuse (412 stale) if it changed."""
        return self._json("POST", "reservations/" + _quote_path(path), headers={"If-Match": etag} if etag else None)

    def release(self, path):
        """Release your reservation."""
        return self._json("DELETE", "reservations/" + _quote_path(path))

    def presence(self, path, open=True):
        """Tell the server you have the file open (send every 60 s) or closed it."""
        return self._json("POST", "presence", payload={"path": path.strip("/"), "open": open})


class Heartbeat:
    """Sends presence for one open file every `every` seconds from a daemon thread."""

    def __init__(self, client, path, every=60):
        self.client = client
        self.path = path
        self.every = every
        self.error = None  # the last ApiError the thread saw, if any
        self._stop = threading.Event()
        self._thread = None

    def start(self):
        self._stop.clear()
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()
        return self

    def _run(self):
        while not self._stop.is_set():
            try:
                self.client.presence(self.path, True)
                self.error = None
            except ApiError as e:
                self.error = e
            self._stop.wait(self.every)

    def stop(self):
        """Stop the thread and tell the server the file is closed."""
        self._stop.set()
        if self._thread:
            self._thread.join(self.client.timeout)
            self._thread = None
        self.client.presence(self.path, False)
