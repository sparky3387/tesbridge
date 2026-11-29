#!/usr/bin/env python3
"""Answer the connectivity check a car makes before it will keep a network.

A Tesla joining this access point asks whether the internet is there before it
will stay: connman fetches http://connman.vn.tesla.services/online/status.html
and the dash fetches the address that name resolved to. A failure on either is
reported to the driver as "The Internet is unreachable" and the network is
dropped - lease released, association torn down, nothing to reach the frontend
over.

There is no uplink here to answer with, so this answers for it. Nothing is
proxied and nothing leaves the Pi; the reply says only that the internet is
there, which is all the car wants to hear before it keeps a network whose one
purpose is to carry the frontend.
"""

import http.server
import os
import socketserver

# ConnMan reads a 200 without this header as a captive portal and goes looking
# for a browser to sign in with; with it, the service goes straight to ONLINE.
HEADER = ("X-ConnMan-Status", "online")
PORT = int(os.environ.get("PORT", "80"))


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def reply(self, body):
        self.send_response(200)
        self.send_header(*HEADER)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body:
            self.wfile.write(body)

    def do_GET(self):
        self.reply(b"OK\n")

    def do_HEAD(self):
        self.reply(b"")

    def log_message(self, fmt, *args):
        print(
            f"{self.address_string()} {self.requestline} "
            f"Host={self.headers.get('Host')} UA={self.headers.get('User-Agent')}",
            flush=True,
        )


socketserver.ThreadingTCPServer.allow_reuse_address = True
with socketserver.ThreadingTCPServer(("0.0.0.0", PORT), Handler) as httpd:
    httpd.serve_forever()
