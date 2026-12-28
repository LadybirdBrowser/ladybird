#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import http.server
import json
import os
import runpy
import shutil
import ssl
import subprocess
import sys
import tempfile
import threading

from pathlib import Path
from urllib.parse import urlsplit

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))
request = helpers["request"]

requests = []
redirects = {
    "https://list.test/to-other-host": "//other.test/list",
    "https://list.test/to-http": "http://other.test/list",
    "https://list.test/to-http-in-two-steps": "/to-http",
    "https://list.test/via-authority": "//list.test/to-http",
    "https://list.test/to-https-then-http": "https://list.test/to-http",
}


class ProxyHandler(http.server.BaseHTTPRequestHandler):
    """Answers for every host itself, since names within .test have no address."""

    tls_context: ssl.SSLContext
    scheme = "http"
    protocol_version = "HTTP/1.1"

    def do_CONNECT(self):
        self.send_response(200)
        self.end_headers()
        self.connection = self.tls_context.wrap_socket(self.connection, server_side=True)
        self.rfile = self.connection.makefile("rb", self.rbufsize)
        self.wfile = self.connection.makefile("wb", 0)
        self.scheme = "https"
        self.close_connection = False

    def do_GET(self):
        url = f"{self.scheme}://{self.headers['Host']}{urlsplit(self.path).path}"
        if not url.endswith("/favicon.ico"):
            requests.append(url)
        location = redirects.get(url)
        body = b"!list"
        self.send_response(302 if location else 200)
        if location:
            self.send_header("Location", location)
        if url == "https://list.test/page":
            body = b"<!doctype html>"
            self.send_header("Content-Type", "text/html")
            self.send_header("Strict-Transport-Security", "max-age=3600")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def make_certificate(directory):
    certificate = Path(directory) / "certificate.pem"
    key = Path(directory) / "key.pem"
    subprocess.run(
        [
            *("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=list.test"),
            *("-addext", "subjectAltName=DNS:list.test,DNS:other.test"),
            *("-keyout", str(key), "-out", str(certificate)),
        ],
        check=True,
        capture_output=True,
    )
    return certificate, key


def run_test(webdriver_binary, directory):
    certificate, key = make_certificate(directory)
    profile = Path(directory) / "profile"
    (profile / "config").mkdir(parents=True)
    (profile / "config" / "Settings.json").write_text(
        json.dumps({"contentBlockers": {"enabled": True, "builtInLists": {"easyList": False}}})
    )

    ProxyHandler.tls_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ProxyHandler.tls_context.load_cert_chain(certificate, key)
    server = helpers["LocalHTTPServer"](("127.0.0.1", 0), ProxyHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    proxy = f"http://127.0.0.1:{server.server_port}"
    environment = {name: value for name, value in os.environ.items() if not name.lower().endswith("_proxy")}
    webdriver, port = helpers["launch_webdriver"](
        webdriver_binary,
        "--headless",
        "--profile-path",
        str(profile),
        "--certificate",
        str(certificate),
        env={**environment, "http_proxy": proxy, "https_proxy": proxy},
    )
    session = None
    try:
        session = helpers["create_session"](port)

        def command(path, body):
            status, payload, raw = request(port, "POST", f"/session/{session}/{path}", body)
            assert status == 200, raw
            return payload["value"]

        def subscribe(url):
            state = command(
                "execute/async",
                {
                    "script": """
                const [url, done] = arguments;
                document.addEventListener('WebUIMessage', function receive(event) {
                    const {name, data} = event.detail;
                    if (name !== 'loadSettings' || !data.contentBlockerLists?.some(list => list.url === url)) return;
                    if (!Object.hasOwn(data, 'firstRunComplete')) return;
                    if (data.contentBlockerListUpdateInProgress) {
                        setTimeout(() => ladybird.sendMessage('loadCurrentSettings'), 50);
                        return;
                    }
                    document.removeEventListener('WebUIMessage', receive);
                    done(data);
                });
                ladybird.sendMessage('addCustomContentBlockerSubscription', url);
                ladybird.sendMessage('loadCurrentSettings');
            """,
                    "args": [url],
                },
            )
            identifier = next(item["identifier"] for item in state["contentBlockerLists"] if item["url"] == url)
            return (profile / "data" / "ContentBlocking" / "Lists" / f"{identifier}.txt").exists()

        command("timeouts", {"script": 60000})
        command("url", {"url": "https://list.test/page"})
        command("url", {"url": "about:settings#blocking"})

        for url, expected_requests, is_saved in (
            (
                "http://list.test/via-authority",
                ["https://list.test/via-authority", "https://list.test/to-http", "http://other.test/list"],
                True,
            ),
            ("http://list.test/list", ["https://list.test/list"], True),
            ("http://list.test/to-other-host", ["https://list.test/to-other-host", "https://other.test/list"], True),
            ("http://list.test/to-http", ["https://list.test/to-http", "http://other.test/list"], True),
            (
                "http://list.test/to-http-in-two-steps",
                ["https://list.test/to-http-in-two-steps", "https://list.test/to-http", "http://other.test/list"],
                True,
            ),
            (
                "http://list.test/to-https-then-http",
                ["https://list.test/to-https-then-http", "https://list.test/to-http"],
                False,
            ),
            ("https://list.test/to-http", ["https://list.test/to-http"], False),
        ):
            requests.clear()
            was_saved = subscribe(url)
            assert requests == expected_requests, (url, requests)
            assert was_saved == is_saved, url
            print(f"PASS: {url}")
    finally:
        if session:
            request(port, "DELETE", f"/session/{session}")
        webdriver.terminate()
        webdriver.wait(timeout=10)
        server.shutdown()


if __name__ == "__main__":
    if shutil.which("openssl") is None:
        print("SKIP: openssl is needed to make a certificate")
        sys.exit(0)
    with tempfile.TemporaryDirectory() as directory:
        run_test(sys.argv[1], directory)
