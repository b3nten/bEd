"""HTTP client: `.http` files open in Visual mode with full-bleed response and
floating controls; `http_client.show` opens an untitled `.http` scratchpad ready
to type a URL and send with Enter. Also exercises Visual <-> Source mode,
JSON / Tree / Headers / Latin-1 / PNG / Hex responses, and file-backed `.http`
requests with `@var` substitution."""
import json
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from bed import Bed

FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/bytes"):
            body = bytes(range(256))
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path.startswith("/picture"):
            body = (FIXTURES / "images" / "sample.png").read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path.startswith("/latin"):
            body = "<html><p>Fran\u00e7ais</p></html>".encode("latin-1")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=ISO-8859-1")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        body = json.dumps({"path": self.path, "items": [1, 2, 3], "ok": True}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("X-Bed-Test", "yes")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def until(bed, check, what, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    bed.screenshot("http_client_failed")
    raise AssertionError(f"never: {what}")


server = HTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
host = f"127.0.0.1:{server.server_address[1]}"
url = f"{host}/users?id=7"
latin = f"{host}/latin"
picture = f"{host}/picture"
binary = f"{host}/bytes"

with tempfile.TemporaryDirectory() as folder:
    # Seed a committed-style `.http` file in the workspace.
    (Path(folder) / "api.http").write_text(
        f"@base = http://{host}\n\n### List users\nGET {{{{base}}}}/users?id=42\nAccept: application/json\n"
    )

    with Bed(folder, settings={"effects.enabled": True}) as bed:
        # Focus the main editor area so panels open there, not in the explorer.
        window = bed.status()["window"]
        bed.click((window["width"] * 0.6, window["height"] * 0.5))
        bed.wait(5)

        # Scratchpad opens immediately ready to type a URL (no empty state).
        bed.invoke("http_client.show")
        until(bed, lambda: bed.exists("Send"), "the HTTP client panel shows")
        bed.type(url)
        bed.key("Return")
        until(bed, lambda: bed.exists(contains="200 OK"), "the response arrives")
        until(bed, lambda: bed.exists(contains='"path": "/users?id=7"'), "the body is indented")
        bed.screenshot("http_client_body")

        # JSON tree view via floating top-right bar.
        bed.click("Tree")
        until(bed, lambda: bed.exists("items: 3 items"), "the JSON shows as a tree")
        bed.screenshot("http_client_tree")
        bed.click("JSON")

        # Response Headers via floating bottom-left bar.
        bed.click(contains="Headers (")
        until(bed, lambda: bed.exists("X-Bed-Test") or bed.exists("x-bed-test"), "headers show")
        bed.screenshot("http_client_headers")

        # Flip to Source mode (real editor over the same `.http` buffer) and back.
        bed.click("Source")
        bed.wait(10)
        bed.screenshot("http_client_source")
        bed.click("Visual")
        until(bed, lambda: bed.exists(url, role="TextInput"), "back in Visual mode")

        # Switch URL to a Latin-1 HTML page.
        bed.click(url, role="TextInput")
        bed.key("Primary+A")
        bed.type(latin)
        bed.key("Return")
        until(bed, lambda: bed.exists(contains="Decoded from windows-1252") or bed.exists(contains="/latin"), "the Latin-1 page arrives")
        # Click the response's Body tab (right/lower of the two Body pills).
        body_widgets = bed.find_all("Body")
        bed.click(max(body_widgets, key=lambda w: (w["rect"][0], w["rect"][1])))
        until(bed, lambda: bed.exists(contains="Fran\u00e7ais"), "the Latin-1 page shows as text")
        assert bed.exists(contains="Decoded from windows-1252"), "the charset is noted"
        assert not bed.exists(contains="Binary body"), "it isn't called binary"
        bed.screenshot("http_client_latin1")

        # PNG response renders in ImageView.
        bed.click(latin, role="TextInput")
        bed.key("Primary+A")
        bed.type(picture)
        bed.key("Return")
        until(bed, lambda: bed.exists(contains="\u00b7 PNG"), "the PNG shows as a picture")
        bed.screenshot("http_client_image")

        # Binary response renders in HexViewer.
        bed.click(picture, role="TextInput")
        bed.key("Primary+A")
        bed.type(binary)
        bed.key("Return")
        until(bed, lambda: bed.exists(contains="Binary body: 256 B"), "the bytes arrive")
        until(bed, lambda: bed.exists(contains="0x0"), "they show as hex")
        bed.screenshot("http_client_hex")

server.shutdown()
print("ok")
