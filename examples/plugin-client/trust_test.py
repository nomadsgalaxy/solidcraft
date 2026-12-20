"""Checks how solidcraft_client.py connects by address: bare host:port, plain http, self-signed
certificates and redirects. Needs no SolidCraft server: it runs small stand-ins of its own.
The self-signed part needs the `openssl` command and is skipped, with a note, without it.

    python3 trust_test.py
"""

import http.server
import json
import os
import shutil
import ssl
import subprocess
import sys
import tempfile
import threading

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import solidcraft_client as sc  # noqa: E402
from solidcraft_client import ApiError, Client, Pins, normalize_server  # noqa: E402


class StandIn(http.server.BaseHTTPRequestHandler):
    """Answers capabilities with a server id, /me, and a redirect; remembers who sent a token."""

    server_id = "0123456789abcdef0123456789abcdef"
    tokens_seen = []

    def do_GET(self):
        if self.headers.get("Authorization"):
            StandIn.tokens_seen.append(self.path)
        if self.path == "/api/v1/redirect":
            self.send_response(302)
            self.send_header("Location", "https://elsewhere.example.org/api/v1/me")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = {"/api/v1/capabilities": {"api": 4, "server": {"id": StandIn.server_id}}, "/api/v1/me": {"id": "ann"}}.get(self.path)
        raw = json.dumps(body or {"error": "no such call", "code": "not_found"}).encode()
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def log_message(self, *args):
        pass


class Quiet(http.server.ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        pass  # the client's certificate probes hang up on purpose


def serve(tls=None):
    s = Quiet(("127.0.0.1", 0), StandIn)
    if tls:
        s.socket = tls.wrap_socket(s.socket, server_side=True)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s, s.server_address[1]


def refused(call, code):
    try:
        call()
    except ApiError as e:
        assert e.code == code, "wanted %s, got %s: %s" % (code, e.code, e.message)
        return e
    raise AssertionError("wanted %s, it went through" % code)


class Asked:
    """A confirm() that says `answer` and remembers what it was asked."""

    def __init__(self, answer=True):
        self.answer = answer
        self.asked = []

    def __call__(self, kind, server, detail):
        self.asked.append((kind, detail))
        return self.answer


def addresses():
    assert normalize_server("127.0.0.1:7990") == ("http://127.0.0.1:7990", None)
    assert normalize_server("localhost:7990")[0] == "http://localhost:7990"
    assert normalize_server("192.168.1.20:7990")[0] == "http://192.168.1.20:7990"
    assert normalize_server("[::1]:7990")[0] == "http://[::1]:7990"
    assert normalize_server("cad.example.org")[0] == "https://cad.example.org"
    assert normalize_server("http://cad.example.org/")[0] == "http://cad.example.org"
    url, pin = normalize_server("https://10.0.0.5:8443#sha256=" + "ab" * 32)
    assert url == "https://10.0.0.5:8443" and pin == ":".join(["AB"] * 32), (url, pin)
    for host, kind in [("127.0.0.1", "loopback"), ("::1", "loopback"), ("10.1.2.3", "lan"), ("fe80::1", "lan"),
                       ("printer.local", "lan"), ("8.8.8.8", "public"), ("2001:4860::8888", "public")]:
        assert sc.where(host) == kind, (host, sc.where(host))
    for bad in ["ftp://x.example.org", "https://", "https://x.example.org#sha256=12"]:
        try:
            normalize_server(bad)
        except ValueError:
            continue
        raise AssertionError("accepted %r" % bad)


def plain_http():
    s, port = serve()
    try:
        addr = "127.0.0.1:%d" % port
        # Nobody to ask: refused, and nothing was sent with a token.
        refused(lambda: Client(addr, access_token="t").me(), "insecure_http")
        assert not StandIn.tokens_seen
        # On this computer: asked once, then remembered.
        pins, ask = Pins(), Asked()
        assert Client(addr, access_token="t", pins=pins, confirm=ask).me() == {"id": "ann"}
        assert Client(addr, access_token="t", pins=pins, confirm=ask).me() == {"id": "ann"}
        assert ask.asked == [("http", "loopback")], ask.asked
        # A different server at the same address: refused before the token goes out.
        StandIn.tokens_seen.clear()
        StandIn.server_id = "ffffffffffffffffffffffffffffffff"
        e = refused(lambda: Client(addr, access_token="t", pins=pins, confirm=ask).me(), "wrong_server")
        assert e.details["seen"] == StandIn.server_id and not StandIn.tokens_seen, e.details
        # Forgetting the server trusts the new one, after asking again.
        c = Client(addr, access_token="t", pins=pins, confirm=ask)
        c.forget_server()
        assert c.me() == {"id": "ann"} and len(ask.asked) == 2
        # A public address over http: asked every time, never remembered.
        real = sc.where
        sc.where = lambda host: "public"
        try:
            ask = Asked()
            Client("http://" + addr, access_token="t", pins=pins, confirm=ask).me()
            Client("http://" + addr, access_token="t", pins=pins, confirm=ask).me()
            assert ask.asked == [("http", "public"), ("http", "public")], ask.asked
        finally:
            sc.where = real
        # A redirect is never followed.
        c = Client(addr, access_token="t", pins=pins, confirm=Asked())
        refused(lambda: c._json("GET", "redirect"), "redirect")
    finally:
        s.shutdown()


def self_signed(openssl):
    tmp = tempfile.TemporaryDirectory()
    key, cert = os.path.join(tmp.name, "key.pem"), os.path.join(tmp.name, "cert.pem")
    subprocess.run([openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=cad.example.org",
                    "-keyout", key, "-out", cert], check=True, capture_output=True)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    with open(cert, encoding="ascii") as f:
        fingerprint = sc._fingerprint(ssl.PEM_cert_to_DER_cert(f.read()))
    s, port = serve(tls)
    try:
        addr = "https://127.0.0.1:%d" % port
        # Said no to: refused, with the fingerprint to show.
        e = refused(lambda: Client(addr, access_token="t", confirm=Asked(False)).me(), "untrusted_certificate")
        assert e.details["fingerprint"] == fingerprint
        # Said yes to once: pinned, and not asked again.
        pins, ask = Pins(os.path.join(tmp.name, "pins.json")), Asked()
        assert Client(addr, access_token="t", pins=pins, confirm=ask).me() == {"id": "ann"}
        assert Client(addr, access_token="t", pins=Pins(pins.path), confirm=ask).me() == {"id": "ann"}
        assert ask.asked == [("certificate", fingerprint)], ask.asked
        # An invite's fingerprint is never trusted by itself: the person is still asked, and saying
        # no (or having nobody to ask) refuses it and pins nothing.
        ask = Asked()
        assert Client(addr + "#sha256=" + fingerprint, access_token="t", confirm=ask).me() == {"id": "ann"}
        assert ask.asked == [("certificate", fingerprint)], ask.asked
        invited = Pins()
        refused(lambda: Client(addr + "#sha256=" + fingerprint, access_token="t", pins=invited, confirm=Asked(False)).me(), "untrusted_certificate")
        refused(lambda: Client(addr + "#sha256=" + fingerprint, access_token="t", pins=invited).me(), "untrusted_certificate")
        assert not invited.get(Client(addr).server), "a link alone pinned its certificate"
        # A link naming another certificate is a hard stop, before anyone is asked.
        ask = Asked()
        e = refused(lambda: Client(addr + "#sha256=" + ":".join(["11"] * 32), access_token="t", confirm=ask).me(), "certificate_changed")
        assert e.details["seen"] == fingerprint and not ask.asked
        # A changed certificate is a hard stop: nobody is asked.
        pins.set(Client(addr).server, sha256=":".join(["00"] * 32))
        ask = Asked()
        e = refused(lambda: Client(addr, access_token="t", pins=pins, confirm=ask).me(), "certificate_changed")
        assert e.details["seen"] == fingerprint and not ask.asked
        # Removing the pin lets the person decide again.
        pins.remove(Client(addr).server)
        assert Client(addr, access_token="t", pins=pins, confirm=ask).me() == {"id": "ann"} and len(ask.asked) == 1
    finally:
        s.shutdown()


def main():
    addresses()
    print("ok  addresses")
    plain_http()
    print("ok  plain http")
    openssl = shutil.which("openssl")
    if openssl:
        self_signed(openssl)
        print("ok  self-signed certificates")
    else:
        print("skipped  self-signed certificates: openssl isn't on PATH")


if __name__ == "__main__":
    main()
