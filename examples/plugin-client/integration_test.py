#!/usr/bin/env python3
"""Runs solidcraft_client.py against a real SolidCraft server started with `--pdm on`.

    python3 integration_test.py --server http://127.0.0.1:PORT --proxy-secret SECRET --user member@example.org

The script plays the signed-in browser itself, sending the sign-in proxy's headers. It prints one
line per step and exits 1 on the first failure, naming the step.
"""

import argparse
import html
import http.client
import os
import re
import sys
import tempfile
import time
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from solidcraft_client import ApiError, Client, Heartbeat, Pins  # noqa: E402

# A one-box design, used when no --sample is given.
PLATE = b"""{
  "format": "solidcraft/40",
  "name": "plate",
  "units": "mm",
  "params": [],
  "next_id": 2,
  "features": [
    {"id": 1, "name": "Box1", "type": "box", "suppressed": false, "operation": "new_body", "body_names": ["Plate"],
     "corner": [0.0, 0.0, 0.0], "length": "30", "width": "20", "height": "10"}
  ]
}
"""


class Browser:
    """The person's browser behind the sign-in proxy."""

    def __init__(self, server, secret, user):
        self.server = server.rstrip("/")
        self.headers = {"X-Forwarded-Email": user, "X-Serve-Proxy-Secret": secret}

    def send(self, method, url, form=None, proxy=True):
        """One request, redirects not followed: (status, Location, body text)."""
        u = urllib.parse.urlsplit(url)
        headers = dict(self.headers) if proxy else {}
        body = None
        if form is not None:
            body = urllib.parse.urlencode(form)
            headers["Content-Type"] = "application/x-www-form-urlencoded"
            headers["Origin"] = self.server
        conn = http.client.HTTPConnection(u.hostname, u.port, timeout=30)
        try:
            conn.request(method, u.path + ("?" + u.query if u.query else ""), body=body, headers=headers)
            r = conn.getresponse()
            return r.status, r.getheader("Location"), r.read().decode("utf-8", "replace")
        finally:
            conn.close()

    def form(self, page, page_url):
        """The first form on a page: (absolute action URL, {hidden field: value})."""
        m = re.search(r'<form[^>]*\baction="([^"]*)"', page)
        action = urllib.parse.urljoin(page_url, html.unescape(m.group(1)) if m else page_url)
        fields = {}
        for tag in re.findall(r"<input[^>]*>", page):
            name = re.search(r'\bname="([^"]*)"', tag)
            value = re.search(r'\bvalue="([^"]*)"', tag)
            if name and value and 'type="hidden"' in tag:
                fields[html.unescape(name.group(1))] = html.unescape(value.group(1))
        return action, fields

    def approve(self, page_url):
        """Open a consent page and press Allow: the status and Location of the answer."""
        status, _, page = self.send("GET", page_url)
        assert status == 200, "consent page: %s %s" % (status, page[:300])
        action, fields = self.form(page, page_url)
        assert "request" in fields, "no `request` field on the consent page: %s" % page[:300]
        fields["decision"] = "allow"
        status, location, page = self.send("POST", action, fields)
        assert status in (200, 303), "allow: %s %s" % (status, page[:300])
        return status, location

    def open_authorize(self, url):
        """The client's `open_browser`: approve, then follow the 303 to the app's loopback listener."""
        status, location = self.approve(url)
        assert status == 303 and location, "allow answered %s, no redirect" % status
        status, _, _ = self.send("GET", location, proxy=False)
        assert status == 200, "the app's listener answered %s" % status

    def approve_device(self, uri, user_code, complete):
        """The device flow's `show`: the person opens the link and approves the code."""
        page_url = complete or uri + "?user_code=" + urllib.parse.quote(user_code)
        status, _, page = self.send("GET", page_url)
        assert status == 200, "device page: %s %s" % (status, page[:300])
        action, fields = self.form(page, page_url)
        if "request" not in fields:
            # A page asking for the code first: type it in.
            fields["user_code"] = user_code
            status, location, page = self.send("POST", action, fields)
            if status == 303 and location:
                page_url = urllib.parse.urljoin(action, location)
                status, _, page = self.send("GET", page_url)
            assert status == 200, "entering the code: %s %s" % (status, page[:300])
            action, fields = self.form(page, page_url)
        assert "request" in fields, "no `request` field on the device consent page: %s" % page[:300]
        fields["decision"] = "allow"
        status, _, page = self.send("POST", action, fields)
        assert status in (200, 303), "allow: %s %s" % (status, page[:300])


def step(name, fn):
    try:
        out = fn()
    except (AssertionError, ApiError, KeyError, TypeError, ValueError, OSError) as e:
        print("FAIL %s: %s: %s" % (name, type(e).__name__, e), flush=True)
        sys.exit(1)
    print("ok   %s" % name, flush=True)
    return out


def expect_error(fn, status, code):
    try:
        fn()
    except ApiError as e:
        assert (e.status, e.code) == (status, code), "expected %s %s, got %s %s: %s" % (status, code, e.status, e.code, e.message)
        return e
    raise AssertionError("expected %s %s, the call succeeded" % (status, code))


def pages(call):
    """Every row of a paged listing, following next_cursor; asserts there was more than one page."""
    rows, cursor, count = [], None, 0
    while True:
        page = call(cursor)
        count += 1
        rows.append(page)
        cursor = page.get("next_cursor")
        if not cursor:
            break
        assert count < 50, "next_cursor never ends"
    assert count >= 2, "limit=1 over two files gave one page: %s" % rows[0]
    return rows


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--server", required=True)
    ap.add_argument("--proxy-secret", required=True)
    ap.add_argument("--user", required=True)
    ap.add_argument("--sample", help="a .solidcraft file to upload (default: a one-box design)")
    a = ap.parse_args()
    sample = open(a.sample, "rb").read() if a.sample else PLATE
    browser = Browser(a.server, a.proxy_secret, a.user)
    saved = []
    # The test server is plain http on this computer: the person says yes once, for every client.
    pins = Pins()
    ok = lambda kind, server, detail: kind == "http" and detail == "loopback"
    c = Client(a.server, app_id="org.example.cad-sync", on_tokens=saved.append, pins=pins, confirm=ok)
    tmp = tempfile.TemporaryDirectory()
    v1_file, v2_file, got_file = (os.path.join(tmp.name, n) for n in ("v1.solidcraft", "v2.solidcraft", "got.solidcraft"))
    with open(v1_file, "wb") as f:
        f.write(sample)
    with open(v2_file, "wb") as f:
        f.write(sample + b"\n")
    s = {}

    def capabilities():
        caps = c.capabilities()
        assert caps["api"] >= 4, caps
        assert "oauth_pkce" in caps["auth"]["methods"] and "device_code" in caps["auth"]["methods"], caps["auth"]

    step("capabilities", capabilities)

    def pkce():
        t = c.sign_in_pkce(scopes=("read", "write", "reserve"), device_name="plugin test", open_browser=browser.open_authorize)
        assert c.access_token and c.refresh_token, t
        assert set(t["scope"].split()) == {"read", "write", "reserve"}, t
        assert saved and saved[-1]["access_token"] == c.access_token, "on_tokens wasn't called"

    step("sign in with PKCE", pkce)

    def me():
        s["home"] = c.me()["home"]
        assert s["home"], "no home"
        s["dir"] = s["home"] + "/plugin-test"
        s["path"] = s["dir"] + "/part.solidcraft"

    step("me", me)

    def upload_new():
        s["etag1"], s["v1"] = c.upload(s["path"], v1_file, etag="new")
        assert s["etag1"], "no ETag"
        c.upload(s["dir"] + "/second.solidcraft", v1_file, etag="new")
        expect_error(lambda: c.upload(s["path"], v1_file, etag="new"), 412, "stale")

    step("upload a new file", upload_new)

    def library():
        assert any(src.get("kind") == "home" for src in c.library()["sources"]), "no home source"
        rows = pages(lambda cur: c.library("path:" + s["dir"], limit=1, cursor=cur))
        names = sorted(e["name"] for p in rows for e in p["entries"])
        assert names == ["part.solidcraft", "second.solidcraft"], names

    step("library, paged", library)

    def folder():
        rows = pages(lambda cur: c.folder(s["dir"], limit=1, cursor=cur))
        names = sorted(f["name"] for p in rows for f in p.get("files", []))
        assert names == ["part.solidcraft", "second.solidcraft"], names

    step("folder, paged", folder)

    def item():
        it = c.item(s["path"])
        assert it["path"] == s["path"], it
        assert it.get("etag") == s["etag1"], (it.get("etag"), s["etag1"])
        used = c.where_used(s["path"])
        assert isinstance(used["opened_by"], list) and isinstance(used["used_in"], list), used
        assert isinstance(used["opened_by_hidden"], int) and isinstance(used["used_in_hidden"], int), used

    step("item and where used", item)

    def download():
        etag = c.download(s["path"], got_file)
        assert etag == s["etag1"], (etag, s["etag1"])
        assert open(got_file, "rb").read() == sample, "downloaded bytes differ"

    step("download", download)

    def reserve():
        c.reserve(s["path"], etag=s["etag1"])
        assert c.item(s["path"]).get("reserved_by"), "not reserved"

    step("reserve", reserve)

    def new_version():
        s["etag2"], v2 = c.upload(s["path"], v2_file, etag=s["etag1"], note="plugin test: second save", release=True)
        assert s["etag2"] and s["etag2"] != s["etag1"], (s["etag1"], s["etag2"])
        assert v2 is not None and v2 > (s["v1"] or 1), (s["v1"], v2)
        listed = c.versions(s["path"])["versions"]
        mine = [v for v in listed if v["version"] == v2]
        assert mine and mine[0]["note"] == "plugin test: second save", listed
        assert not c.item(s["path"]).get("reserved_by"), "release=true left the reservation"

    step("upload a new version with a note, releasing", new_version)

    def presence():
        beat = Heartbeat(c, s["path"], every=60).start()
        time.sleep(0.5)
        beat.stop()
        assert beat.error is None, beat.error

    step("presence open then closed", presence)

    def stale():
        e = expect_error(lambda: c.upload(s["path"], v1_file, etag=s["etag1"]), 412, "stale")
        assert e.details.get("etag") == s["etag2"], e.details

    step("stale etag is 412", stale)

    def refresh():
        old = c.access_token
        c.refresh()
        assert c.access_token != old, "same access token after refresh"
        assert c.me()["home"] == s["home"]

    step("refresh", refresh)

    def sign_out():
        old = c.access_token
        c.sign_out()
        assert c.access_token is None and c.refresh_token is None
        expect_error(lambda: Client(a.server, access_token=old, pins=pins).me(), 401, "unauthorized")

    step("sign out", sign_out)

    reader = Client(a.server, app_id="org.example.cad-viewer", pins=pins)

    def device():
        t = reader.sign_in_device(scopes=("read",), device_name="plugin test reader", show=browser.approve_device, timeout=120)
        assert t["scope"].split() == ["read"], t
        assert reader.me()["home"] == s["home"]

    step("sign in with a device code", device)

    def read_only():
        assert reader.item(s["path"])["path"] == s["path"]
        e = expect_error(lambda: reader.reserve(s["path"]), 403, "insufficient_scope")
        assert e.details.get("needed") == "reserve", e.details
        reader.sign_out()

    step("read-only token can't reserve", read_only)
    tmp.cleanup()
    print("all passed")


if __name__ == "__main__":
    main()
