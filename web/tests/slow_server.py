"""A server for downloads_test.c and blockers_test.c: /picture, a page
showing /pic.png; /popups, a link and a script opening windows;
/scriptlets, a page whose scripts say what scriptlets_test.c's
scriptlets changed for them; /file.bin, 3 MB whose every byte is its
offset's low byte, sent slowly (64 KB every 50 ms) so that a download is
still going when the test pauses it, with Range answered (206) as a
server that lets a download go on does. Prints its port, then serves."""

import http.server
import sys
import time

SIZE = 3 * 1024 * 1024
BODY = bytes(i & 0xFF for i in range(SIZE))
ETAG = '"saule-test-1"'
# A picture of one pixel, for blockers_test.c's page.
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d49444154789c6360000002000154a24f5d0000000049454e44ae426082"
)

# Each script says what it saw in window.seen, as scriptlets_test.c reads
# it: the page's own, run after the scriptlets.
SCRIPTLETS_PAGE = b"""<!doctype html><html><body><div id=b disabled class=dl>x</div>
<script>window.seen = {}; window.adBlock = true; seen.set = String(window.adBlock);</script>
<script>seen.aopr = 'ran'; var x = window.adProbe; seen.aopr = 'not stopped';</script>
<script>seen.acs = 'ran'; var y = atob(String.fromCharCode(89, 81, 61, 61)); seen.acs = 'not stopped';</script>
<script>var w = window.open('https://ads.example/pop'); seen.nowoif = w === null ? 'null' : typeof w;</script>
<script>document.addEventListener('click', function pop() { seen.aeld = 'listened'; });
document.dispatchEvent(new Event('click')); seen.aeld = seen.aeld || 'defused';</script>
<script>setTimeout(function adCheck() { seen.nostif = 'ran'; }, 10);</script>
<script>seen.json = Object.keys(JSON.parse('{"ads": 1, "keep": 2}')).join(',');</script>
<script>fetch('/ad-beacon').then(function (r) { return r.text(); }).then(function (t) { seen.fetch = 'got ' + t.length; });</script>
</body></html>"""


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        if self.path == "/pic.png":
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(PNG)))
            self.end_headers()
            self.wfile.write(PNG)
            return
        if self.path == "/scriptlets":
            # scriptlets_test.c's: what each scriptlet is to change, as the
            # page's own scripts would see it.
            page = SCRIPTLETS_PAGE
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)
            return
        if self.path == "/ad-beacon":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", "6")
            self.end_headers()
            self.wfile.write(b"beacon")
            return
        if self.path == "/popups":
            # blockers_test.c's: a link opening in a new window on the
            # left half, a script opening one on a click on the right.
            page = (b"<body style='margin:0'><a href='/picture' target=_blank "
                    b"style='position:fixed;left:0;top:0;width:400px;height:600px'>link</a>"
                    b"<div style='position:fixed;left:400px;top:0;width:400px;height:600px' "
                    b"onclick=\"window.open('http://ads.example/pop')\">ad</div></body>")
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)
            return
        if self.path == "/picture":
            page = (b"<img id=i src='/pic.png' onload=\"window.pic='loaded'\" "
                    b"onerror=\"window.pic='blocked'\">")
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)
            return
        if self.path == "/":
            page = b"<a id=f href='/file.bin'>file</a>"
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(page)))
            self.end_headers()
            self.wfile.write(page)
            return
        start = 0
        wanted = self.headers.get("Range", "")
        if wanted.startswith("bytes=") and self.headers.get("If-Range", ETAG) == ETAG:
            start = int(wanted[6:].split("-")[0])
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{SIZE - 1}/{SIZE}")
        else:
            self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Disposition", "attachment; filename=file.bin")
        self.send_header("ETag", ETAG)
        self.send_header("Content-Length", str(SIZE - start))
        self.end_headers()
        sys.stderr.write(f"slow_server: from {start}\n")
        try:
            for at in range(start, SIZE, 64 * 1024):
                self.wfile.write(BODY[at:at + 64 * 1024])
                self.wfile.flush()
                time.sleep(0.05)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(server.server_address[1], flush=True)
server.serve_forever()
