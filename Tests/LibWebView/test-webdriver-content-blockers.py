#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import http.server
import importlib
import json
import os
import runpy
import sys
import tempfile
import threading

from pathlib import Path

network = importlib.import_module("test-webdriver-bidi")
helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))
request = helpers["request"]
hits = []
release_downloads = threading.Event()
release_stall = threading.Event()


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        hits.append(self.path)
        if self.path == "/favicon.ico":
            self.send_error(404)
            return
        if self.path.partition("?")[0] in ("/page", "/intercept"):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<!doctype html><body>")
            return
        if self.path == "/external.js":
            self.send_response(200)
            self.send_header("Content-Type", "text/javascript")
            self.end_headers()
            self.wfile.write(b"document.body.append('external')")
            return
        if self.path.partition("?")[0] == "/policy/import.js":
            self.send_response(200)
            self.send_header("Content-Type", "text/javascript")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            return
        if self.path.partition("?")[0] == "/policy/worker.js":
            self.send_response(200)
            self.send_header("Content-Type", "text/javascript")
            self.end_headers()
            self.wfile.write(
                b"""importScripts("/policy/import.js?version=2");
                self.addEventListener("fetch", event => {
                    if (new URL(event.request.url).pathname === "/policy/forward") {
                        event.respondWith(fetch(event.request).then(response =>
                            response.headers.has("Content-Security-Policy") ? new Response("already filtered") : response
                        ));
                    } else if (event.request.mode === "navigate") {
                        const html = "<!doctype html><body>worker<script>document.body.append('inline')</script>";
                        event.respondWith(new Response(html, { headers: { "Content-Type": "text/html" } }));
                    }
                });"""
            )
            return
        if self.path.startswith("/policy/"):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Cache-Control", "no-store")
            if self.path == "/policy/combined":
                self.send_header("Content-Security-Policy", "script-src 'self'")
            self.end_headers()
            self.wfile.write(
                b"<!doctype html><body>loaded<script>document.body.append('inline')</script>"
                b"<script src='/external.js'></script>"
            )
            if self.path == "/policy/main":
                self.wfile.write(b"<iframe src='/policy/frame'></iframe>")
            return
        if self.path.startswith("/source/"):
            content_type, body = {
                "image": ("image/svg+xml", b"<svg xmlns='http://www.w3.org/2000/svg'/>"),
                "frame": ("text/html", b"<!doctype html>"),
                "worker": ("text/javascript", b"postMessage('running')"),
                "nested-worker": ("text/javascript", b"postMessage('running')"),
                "shared-worker": ("text/javascript", b"onconnect = event => event.ports[0].postMessage('running')"),
            }[self.path.split("/")[3]]
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/before-stall":
            release_downloads.wait()
        if self.path == "/stall":
            self.send_response(200)
            self.send_header("Content-Length", "5")
            self.end_headers()
            self.wfile.write(b"!")
            self.wfile.flush()
            release_stall.wait()
            return
        status = int(self.path.rsplit("/", 1)[1]) if self.path.startswith("/redirect/") else 302
        self.send_response(200 if self.path in ("/list", "/before-stall", "/after-stall") else status)
        if self.path != "/missing":
            self.send_header(
                "Location",
                "file:///not-a-filter-list"
                if self.path == "/unsafe"
                else "../list"
                if self.path.startswith("/redirect/")
                else "/loop",
            )
        self.send_header("Content-Length", "5")
        self.end_headers()
        self.wfile.write(b"!list")

    def log_message(self, format, *args):
        pass


with tempfile.TemporaryDirectory() as directory:
    profile = Path(directory)
    (profile / "config").mkdir()
    (profile / "config" / "Settings.json").write_text(
        json.dumps(
            {
                "contentBlockers": {"enabled": True, "builtInLists": {"easyList": False}},
            }
        )
    )
    server = helpers["LocalHTTPServer"](("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    process, port = helpers["launch_webdriver"](
        sys.argv[1],
        "--headless",
        "--profile-path",
        directory,
        env={**os.environ, "LADYBIRD_CONTENT_BLOCKER_LIST_UPDATE_TIMEOUT_MS": "5000"},
    )
    session = None
    try:
        status, payload, raw = request(
            port,
            "POST",
            "/session",
            {"capabilities": {"alwaysMatch": {"ladybird:headless": True, "webSocketUrl": True}}},
        )
        assert status == 200, raw
        session = payload["value"]["sessionId"]
        websocket_url = payload["value"]["capabilities"]["webSocketUrl"]

        def command(path, body):
            status, payload, raw = request(port, "POST", f"/session/{session}/{path}", body)
            assert status == 200, raw
            return payload["value"]

        def settings(name="loadCurrentSettings", data=None, wait_for_idle=True):
            return command(
                "execute/async",
                {
                    "script": """
                const [name, data, waitForIdle, done] = arguments;
                const receive = event => {
                    if (event.detail.name !== 'loadSettings') return;
                    // Wait for the requested full snapshot rather than a partial broadcast.
                    if (!Object.hasOwn(event.detail.data, 'firstRunComplete')) return;
                    if (waitForIdle && event.detail.data.contentBlockerListUpdateInProgress) {
                        setTimeout(() => ladybird.sendMessage('loadCurrentSettings'), 50);
                        return;
                    }
                    document.removeEventListener('WebUIMessage', receive);
                    done(event.detail.data);
                };
                document.addEventListener('WebUIMessage', receive);
                ladybird.sendMessage(name, data);
                if (name !== 'loadCurrentSettings') ladybird.sendMessage('loadCurrentSettings');
            """,
                    "args": [name, data, wait_for_idle],
                },
            )

        command("timeouts", {"script": 60000})
        status, payload, raw = request(port, "GET", f"/session/{session}/window")
        assert status == 200, raw
        settings_window = payload["value"]
        page_window = command("window/new", {"type": "tab"})["handle"]
        command("window", {"handle": page_window})
        command("url", {"url": f"http://127.0.0.1:{server.server_port}/page"})
        command(
            "execute/sync",
            {
                "script": """
                window.popup = window.open('about:blank');
                for (const page of [window, popup]) {
                    const advertisement = page.document.createElement('div');
                    advertisement.className = 'advertisement';
                    page.document.body.append(advertisement);
                }
            """,
                "args": [],
            },
        )
        command("window", {"handle": settings_window})
        command("url", {"url": "about:about"})
        command("url", {"url": "about:settings#privacy"})
        settings()
        command("back", {})
        assert command("execute/sync", {"script": "return location.href", "args": []}) == "about:about"
        command("url", {"url": "about:settings#blocking"})
        state = settings()
        assert command(
            "execute/sync",
            {
                "script": """
                const tab = document.querySelector('[aria-selected="true"]');
                const panel = document.querySelector('#tab-blocking');
                const lists = panel.querySelector('#content-blocker-lists');
                const heading = panel.querySelector('.list-section .list-heading');
                const details = lists.querySelector('.item-name .description');
                const form = panel.querySelector('#add-filter-list-form');
                return location.hash === '#blocking' && tab.textContent.trim() === 'Content blocking'
                    && heading.getBoundingClientRect().left === lists.getBoundingClientRect().left
                    && getComputedStyle(details).fontSize === '12px' && !details.textContent.includes('easylist.to')
                    && form.hidden
                    && ['label', 'summary', 'textarea'].every(selector =>
                        getComputedStyle(panel.querySelector(selector)).fontSize === '13px');
            """,
                "args": [],
            },
        )
        for enabled in (False, True):
            settings("setServicesNetworkAccessEnabled", enabled)
            assert command(
                "execute/sync",
                {
                    "script": """
                    const toggle = document.querySelector('#filter-list-updates');
                    const label = document.querySelector('label[for="filter-list-updates"]');
                    return toggle.disabled === !arguments[0]
                        && getComputedStyle(label).opacity === (arguments[0] ? '1' : '0.5')
                        && getComputedStyle(toggle).opacity === '1';
                """,
                    "args": [enabled],
                },
            )
        for rules, display in [("##.advertisement", "none"), ("", "block")]:
            settings("setCustomContentBlockerFilters", rules)
            command("window", {"handle": page_window})
            assert command(
                "execute/sync",
                {
                    "script": "return [window, popup].map(page => page.getComputedStyle(page.document.querySelector('.advertisement')).display)",
                    "args": [],
                },
            ) == [display, display]
            command("window", {"handle": settings_window})
        command("window", {"handle": page_window})
        command("execute/sync", {"script": "popup.close()", "args": []})
        command("window", {"handle": settings_window})
        settings("setCustomContentBlockerFilters", "/page$removeparam=ref_campaign\n/page?blocked$xhr")
        command("window", {"handle": page_window})
        command("url", {"url": f"http://127.0.0.1:{server.server_port}/page?ref_campaign=x&a=1#section"})
        assert "/page?a=1" in hits and "/page?ref_campaign=x&a=1" not in hits
        assert (
            command("execute/sync", {"script": "return location.search + location.hash", "args": []}) == "?a=1#section"
        )
        bidi = network.BiDiConnection(websocket_url)
        try:
            origin = f"http://127.0.0.1:{server.server_port}"
            start = origin + "/intercept"
            contexts = bidi.command("browsingContext.getTree", {})["contexts"]
            context = next(item["context"] for item in contexts if item["url"].startswith(origin))
            bidi.command("session.subscribe", {"events": ["network.beforeRequestSent", "network.responseCompleted"]})
            intercept = bidi.command(
                "network.addIntercept",
                {"phases": ["beforeRequestSent"], "urlPatterns": [{"type": "string", "pattern": start}]},
            )["intercept"]
            for query in ["blocked", "ref_campaign=x&blocked"]:
                pending = network.send_fetch(bidi, context, start)
                event = network.intercepted_event(bidi, "network.beforeRequestSent", start)
                target = "/page?" + query
                bidi.command(
                    "network.continueRequest", {"request": event["request"]["request"], "url": origin + target}
                )
                result = bidi.response(pending)
                assert result["result"]["type"] == "exception", result
                assert target not in hits and "/page?blocked" not in hits, hits
            pending = bidi.send("browsingContext.navigate", {"context": context, "url": start, "wait": "complete"})
            event = network.intercepted_event(bidi, "network.beforeRequestSent", start)
            target = "/page?ref_campaign=x&navigation=1"
            bidi.command("network.continueRequest", {"request": event["request"]["request"], "url": origin + target})
            assert bidi.response(pending)["type"] == "success"
            assert target not in hits and "/page?navigation=1" in hits, hits
            assert bidi.evaluate(context, "location.search")["result"]["value"] == "?navigation=1"
            completed = bidi.event("network.responseCompleted")
            while completed["request"]["request"] != event["request"]["request"]:
                completed = bidi.event("network.responseCompleted")
            assert completed["request"]["url"] == origin + "/page?navigation=1", completed
            pending = network.send_fetch(bidi, context, start)
            event = network.intercepted_event(bidi, "network.beforeRequestSent", start)
            command("window", {"handle": settings_window})
            settings("setCustomContentBlockerFilters", "/intercept$xhr")
            bidi.command("network.continueRequest", {"request": event["request"]["request"]})
            result = bidi.response(pending)
            assert result["result"]["type"] == "exception", result
            assert "/intercept" not in hits, hits
            bidi.command("network.removeIntercept", {"intercept": intercept})
        finally:
            bidi.close()
        command("window", {"handle": settings_window})
        settings(
            "setCustomContentBlockerFilters",
            "/policy/blocked.js$script,redirect=noopjs\n"
            "/policy/$script,removeparam=version\n"
            "/policy/forward$csp=script-src 'none'\n"
            "/policy/synthetic$csp=script-src 'none'\n"
            "/policy/main$csp=script-src 'none'\n"
            "/policy/frame$csp=script-src 'self' data:\n"
            "/policy/combined$csp=script-src 'unsafe-inline'\n"
            "/policy/except$csp=script-src 'none'\n"
            "@@/policy/except$csp\n"
            "/policy/control$domain=example.com,csp=script-src 'none'",
        )
        command("window", {"handle": page_window})
        for path, expected in [
            ("main", "loaded"),
            ("combined", "loaded"),
            ("except", "loadedinlineexternal"),
            ("control", "loadedinlineexternal"),
        ]:
            command("url", {"url": f"http://127.0.0.1:{server.server_port}/policy/{path}"})
            text = command("execute/sync", {"script": "return document.body.innerText", "args": []})
            assert text.strip() == expected, (path, text)
            if path == "main":
                assert "/external.js" in hits
                frame_text = command("execute/sync", {"script": "return frames[0].document.body.innerText", "args": []})
                assert frame_text == "loadedexternal", frame_text
        assert (
            command(
                "execute/async",
                {
                    "script": """
                    const done = arguments[0];
                    navigator.serviceWorker.register("/policy/blocked.js")
                        .then(registration => registration.unregister().then(() => done("registered")),
                              () => done("blocked"));
                """,
                    "args": [],
                },
            )
            == "blocked"
        )
        assert "/policy/blocked.js" not in hits
        assert (
            command(
                "execute/async",
                {
                    "script": """
                    const done = arguments[0];
                    navigator.serviceWorker.register("/policy/worker.js?version=2")
                        .then(() => navigator.serviceWorker.ready)
                        .then(registration => registration.update())
                        .then(() => done(true), error => done(String(error)));
                """,
                    "args": [],
                },
            )
            is True
        )
        for script in ["/policy/worker.js", "/policy/import.js"]:
            assert hits.count(script + "?version=2") >= 2 and script not in hits, hits
        for path, expected in [("unrestricted", "workerinline"), ("forward", "loaded"), ("synthetic", "worker")]:
            command("url", {"url": f"http://127.0.0.1:{server.server_port}/policy/{path}"})
            text = command("execute/sync", {"script": "return document.body.innerText", "args": []})
            assert text.strip() == expected, (path, text)
        command(
            "execute/async",
            {
                "script": "navigator.serviceWorker.ready.then(r => r.unregister()).then(arguments[0])",
                "args": [],
            },
        )
        command("window", {"handle": settings_window})
        settings("setCustomContentBlockerFilters", "/policy/frame$frame,redirect=noopframe")
        frame_hits = hits.count("/policy/frame")
        command("window", {"handle": page_window})
        command("url", {"url": f"http://127.0.0.1:{server.server_port}/policy/main"})
        assert hits.count("/policy/frame") == frame_hits
        assert command(
            "execute/sync",
            {"script": "return [frames[0].document.contentType, frames[0].document.body.innerText]", "args": []},
        ) == ["text/html", ""]
        command("window", {"handle": settings_window})
        settings(
            "setCustomContentBlockerFilters",
            "/source/any/\n/source/third-party/$third-party\n/source/domain/$domain=localhost",
        )
        command("window", {"handle": page_window})
        command("url", {"url": f"http://localhost:{server.server_port}/page"})
        assert (
            command(
                "execute/async",
                {
                    "script": """
                const done = arguments[0];
                const requests = kind => ["any", "third-party", "domain"].map(rule => {
                    const url = type => `${location.origin}/source/${rule}/${type}/${kind}`;
                    return `<img src="${url("image")}"><iframe src="${url("frame")}"></iframe>`;
                }).join("");
                const dataURL = html => `data:text/html,${encodeURIComponent(html)}`;
                const kinds = {
                    page: null,
                    data: { src: dataURL(requests("data")) },
                    blob: {
                        src: dataURL(`<!doctype html><body><script>
                            const frame = document.createElement("iframe");
                            const html = ${JSON.stringify(requests("blob"))};
                            frame.src = URL.createObjectURL(new Blob([html], { type: "text/html" }));
                            document.body.append(frame);
                        <\\/script>`),
                    },
                    srcdoc: { srcdoc: requests("srcdoc") },
                    sandboxed: { sandbox: "", srcdoc: requests("sandboxed") },
                    nested: { srcdoc: `<!doctype html><iframe srcdoc='${requests("nested")}'></iframe>` },
                    blank: {
                        srcdoc: `<!doctype html><iframe></iframe><script>
                            const { body } = frames[0].document;
                            body.innerHTML = ${JSON.stringify(requests("blank"))};
                            const loads = [...body.children].map(child => new Promise(resolve => {
                                child.onload = child.onerror = resolve;
                            }));
                            parent.blankFrameLoaded = Promise.all(loads);
                        <\\/script>`,
                    },
                };
                const loads = [];
                for (const [kind, attributes] of Object.entries(kinds)) {
                    const container = document.createElement("div");
                    if (attributes) {
                        const frame = Object.assign(document.createElement("iframe"), attributes);
                        attributes.element = frame;
                        container.append(frame);
                    } else
                        container.innerHTML = requests(kind);
                    for (const child of container.children)
                        loads.push(new Promise(resolve => (child.onload = child.onerror = resolve)));
                    document.body.append(container);
                }
                Promise.all(loads).then(() => window.blankFrameLoaded).then(() => {
                    const windows = {
                        srcdoc: kinds.srcdoc.element.contentWindow,
                        blank: kinds.blank.element.contentWindow[0],
                    };
                    const results = [];
                    for (const [kind, { Worker, SharedWorker, Blob, URL }] of Object.entries(windows)) {
                        for (const rule of ["any", "third-party", "domain"]) {
                            const url = type => `${location.origin}/source/${rule}/${type}/${kind}`;
                            const outerScript = `const worker = new Worker("${url("nested-worker")}");
                                worker.onmessage = worker.onerror = () => postMessage("done");`;
                            const shared = new SharedWorker(url("shared-worker"));
                            const workers = [
                                new Worker(url("worker")),
                                new Worker(URL.createObjectURL(new Blob([outerScript]))),
                            ];
                            results.push(new Promise(resolve => (shared.onerror = shared.port.onmessage = resolve)));
                            for (const worker of workers)
                                results.push(new Promise(resolve => (worker.onmessage = worker.onerror = resolve)));
                        }
                    }
                    return Promise.all(results);
                }).then(() => done(true));
            """,
                    "args": [],
                },
            )
            is True
        )
        # A frame's document that has no host is third-party to every request it makes.
        expected = {
            f"/source/{rule}/{type}/{kind}"
            for rule, kinds in [
                ("third-party", ["page", "srcdoc", "sandboxed", "nested", "blank"]),
                ("domain", ["data", "blob"]),
            ]
            for kind in kinds
            for type in ["image", "frame"]
        } | {
            f"/source/third-party/{type}/{kind}"
            for kind in ["srcdoc", "blank"]
            for type in ["worker", "nested-worker", "shared-worker"]
        }
        requested = {path for path in hits if path.startswith("/source/")}
        assert requested == expected, sorted(requested ^ expected)
        command("window", {"handle": settings_window})
        settings("setCustomContentBlockerFilters", "")
        command(
            "execute/sync",
            {
                "script": """
            const editor = document.querySelector('#custom-content-blocker-filters');
            editor.value = 'unsaved rules';
            editor.dispatchEvent(new Event('input', {bubbles: true}));
            document.querySelector('#tab-button-privacy').click();
        """,
                "args": [],
            },
        )
        settings("setContentBlockerListEnabled", {"identifier": "easyPrivacy", "enabled": False})
        assert (
            command(
                "execute/sync",
                {"script": "return document.querySelector('#custom-content-blocker-filters').value", "args": []},
            )
            == "unsaved rules"
        )
        command(
            "execute/sync",
            {
                "script": """
                document.querySelector('#save-custom-content-blocker-filters').click();
                const editor = document.querySelector('#custom-content-blocker-filters');
                editor.value = 'edits made while saving';
                editor.dispatchEvent(new Event('input', {bubbles: true}));
            """,
                "args": [],
            },
        )
        assert settings()["contentBlockers"]["customFilters"] == "unsaved rules"

        for path in [f"/redirect/{status}" for status in (301, 302, 303, 307, 308)] + ["/loop", "/unsafe", "/missing"]:
            url = f"http://127.0.0.1:{server.server_port}{path}"
            state = settings("addCustomContentBlockerSubscription", url)
            identifier = next(item["identifier"] for item in state["contentBlockerLists"] if item["url"] == url)
            cached = profile / "data" / "ContentBlocking" / "Lists" / f"{identifier}.txt"
            if path.startswith("/redirect/"):
                assert cached.read_text() == "!list"
            else:
                assert not cached.exists(), path
        assert hits.count("/loop") == 21, hits
        duplicate = settings("addCustomContentBlockerSubscription", f"http://127.0.0.1:{server.server_port}/missing")
        assert len(duplicate["contentBlockerLists"]) == len(state["contentBlockerLists"])
        assert (
            command(
                "execute/sync",
                {
                    "script": "return document.querySelector('#custom-content-blocker-subscription-status').textContent",
                    "args": [],
                },
            )
            == "Subscription already added."
        )
        for path in ("/before-stall", "/stall", "/after-stall"):
            settings("addCustomContentBlockerSubscription", f"http://127.0.0.1:{server.server_port}{path}", False)
        release_downloads.set()
        state = settings()
        for item in state["contentBlockerLists"]:
            if item["url"] and item["url"].endswith(("/before-stall", "/stall", "/after-stall")):
                cached = profile / "data" / "ContentBlocking" / "Lists" / f"{item['identifier']}.txt"
                assert cached.exists() == (not item["url"].endswith("/stall"))

        for character, count in (
            ("a", 64 * 1024 * 1024),
            ("\0", 11 * 1024 * 1024),
            ("\r", 11 * 1024 * 1024),
            ("\f", 11 * 1024 * 1024),
            ("!", 1),
        ):
            status = command(
                "execute/async",
                {
                    "script": """
                const [character, count, done] = arguments;
                const status = document.querySelector('#local-content-blocker-list-status');
                status.textContent = '';
                const observer = new MutationObserver(() => {
                    observer.disconnect();
                    done(status.textContent);
                });
                observer.observe(status, {childList: true, characterData: true, subtree: true});
                const files = new DataTransfer();
                files.items.add(new File([character.repeat(count)], 'import.txt'));
                const picker = document.querySelector('#local-content-blocker-list-picker');
                picker.files = files.files;
                picker.dispatchEvent(new Event('change'));
            """,
                    "args": [character, count],
                },
            )
            assert status == ("import.txt imported." if count == 1 else "The encoded list is too large to import."), (
                status
            )
            settings()
        lists_directory = profile / "data" / "ContentBlocking" / "Lists"
        backup_directory = lists_directory.with_name("Lists-backup")
        lists_directory.rename(backup_directory)
        lists_directory.write_text("Not a directory")
        try:
            settings("importLocalContentBlockerList", {"name": "failed-import.txt", "contents": "!"})
            assert command(
                "execute/sync",
                {
                    "script": "return document.querySelector('#local-content-blocker-list-status').textContent",
                    "args": [],
                },
            ).startswith("Unable to import list:")
        finally:
            lists_directory.unlink()
            backup_directory.rename(lists_directory)
        assert (
            command(
                "execute/sync",
                {"script": "return document.querySelector('#custom-content-blocker-filters').value", "args": []},
            )
            == "edits made while saving"
        )
    finally:
        release_downloads.set()
        release_stall.set()
        if session:
            request(port, "DELETE", f"/session/{session}")
        process.terminate()
        process.wait(timeout=10)
        server.shutdown()
