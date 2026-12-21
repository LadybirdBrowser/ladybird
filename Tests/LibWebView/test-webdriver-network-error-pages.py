#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import http.server
import runpy
import shutil
import ssl
import subprocess
import tempfile
import threading
import time

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))

EVENT_TIMEOUT_SECONDS = 30
WEB_ELEMENT_IDENTIFIER = "element-6066-11e4-a52e-4f735466cecf"


class PageHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"<title>{self.path}</title>".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


class PageServer(helpers["LocalHTTPServer"]):
    # The browser drops a connection whose certificate it rejects, which fails the handshake.
    def handle_error(self, request, client_address):
        pass


def start_server(tls_context=None):
    server = PageServer(("127.0.0.1", 0), PageHandler)
    if tls_context is not None:
        # Run handshakes in request threads so an unfinished handshake cannot block other requests.
        server.socket = tls_context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def self_signed_tls_context(directory):
    certificate = Path(directory) / "certificate.pem"
    key = Path(directory) / "key.pem"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=127.0.0.1",
            "-keyout",
            str(key),
            "-out",
            str(certificate),
        ],
        check=True,
        capture_output=True,
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(certificate, key)
    return context


class Session:
    def __init__(self, port):
        self.port = port
        self.id = helpers["create_session"](port)

    def command(self, method, path, body=None):
        status, payload, raw = helpers["request"](self.port, method, f"/session/{self.id}/{path}", body)
        assert status == 200, raw
        return payload["value"]

    def navigate(self, url):
        self.command("POST", "url", {"url": url})

    def back(self):
        self.command("POST", "back", {})

    def page(self):
        return self.command("POST", "execute/sync", {"script": "return [document.URL, document.title];", "args": []})

    def wait_for_page(self, url, title=None):
        deadline = time.monotonic() + EVENT_TIMEOUT_SECONDS
        while True:
            page = self.page()
            if page[0] == url and (title is None or page[1] == title):
                return
            if time.monotonic() >= deadline:
                raise AssertionError(f"Expected {url} {title!r}, the page is {page}")
            time.sleep(0.05)

    def click(self, selector):
        element = self.command("POST", "element", {"using": "css selector", "value": selector})
        self.command("POST", f"element/{element[WEB_ELEMENT_IDENTIFIER]}/click", {})

    def history_length(self):
        return self.command("POST", "execute/sync", {"script": "return history.length;", "args": []})


def check_try_again(session):
    with PageServer(("127.0.0.1", 0), PageHandler, bind_and_activate=False) as server:
        server.server_bind()
        port = server.server_port
        url = f"http://127.0.0.1:{port}/try-again"
        session.navigate(url)
        session.wait_for_page("about:error", f"Can’t reach 127.0.0.1:{port}")
        server.server_activate()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            session.click("button[data-url]")
            session.wait_for_page(url, "/try-again")
        finally:
            server.shutdown()
    print("PASS: Try again on a network error page loads the page")


def check_go_back(session, https_url, http_origin):
    certificate_error = "Can’t connect securely to " + https_url.removeprefix("https://").removesuffix("/")

    session.navigate(f"{http_origin}/before")
    session.navigate(https_url)
    session.wait_for_page("about:error", certificate_error)
    session.click("#go-back")
    session.wait_for_page(f"{http_origin}/before", "/before")
    print("PASS: Go back on a certificate error page goes back to the previous page")

    # A new window isolates history. Add a forward entry so history.length cannot identify the first entry.
    window = session.command("POST", "window/new", {"type": "tab"})
    session.command("POST", "window", {"handle": window["handle"]})
    session.navigate(https_url)
    session.wait_for_page("about:error", certificate_error)
    session.navigate(f"{http_origin}/after")
    session.wait_for_page(f"{http_origin}/after", "/after")
    session.back()
    session.wait_for_page("about:error", certificate_error)
    assert session.history_length() == 2, session.history_length()
    session.click("#go-back")
    session.wait_for_page("about:blank")
    print("PASS: Go back on a certificate error page with no page before it opens a blank page")


def run_test(webdriver_binary):
    if shutil.which("openssl") is None:
        print("SKIP: openssl is needed to make a self-signed certificate")
        return

    with tempfile.TemporaryDirectory() as directory:
        https_server = start_server(tls_context=self_signed_tls_context(directory))
        http_server = start_server()
        process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", directory)
        try:
            session = Session(port)
            check_try_again(session)
            check_go_back(
                session,
                f"https://127.0.0.1:{https_server.server_port}/",
                f"http://127.0.0.1:{http_server.server_port}",
            )
            helpers["request"](port, "DELETE", f"/session/{session.id}")
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            for server in (https_server, http_server):
                server.shutdown()
                server.server_close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    args = parser.parse_args()

    run_test(args.webdriver_binary)


if __name__ == "__main__":
    main()
