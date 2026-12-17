(() => {
    const own = new URL(".", document.currentScript.src).href;
    const base = new URLSearchParams(location.search).get("base") ?? own;
    const api = globalThis.browser ?? globalThis.chrome;
    const settle = promise =>
        Promise.race([promise, new Promise(resolve => setTimeout(() => resolve("timeout"), 10000))]);
    const element = (tag, set) =>
        settle(
            new Promise(resolve => {
                const node = document.createElement(tag);
                node.onload = () => resolve("ok");
                node.onerror = () => resolve("refused");
                set(node);
                if (tag !== "img") document.head.append(node);
            })
        );
    const request = url =>
        settle(
            fetch(url).then(
                response => (response.ok ? "ok" : "status " + response.status),
                () => "refused"
            )
        );
    const xhr = url =>
        settle(
            new Promise(resolve => {
                const request = new XMLHttpRequest();
                request.onload = () => resolve("ok");
                request.onerror = () => resolve("refused");
                request.open("GET", url);
                request.send();
            })
        );
    addEventListener("message", async event => {
        if (event.data !== "again") return;
        const result = await request(base + "private.txt");
        top.postMessage({ probe: `${window.name} of the extension as it was: fetch private ${result}` }, "*");
    });
    (async () => {
        const origin = self.origin.startsWith("moz-extension:") ? "extension" : self.origin === "null" ? "null" : "web";
        const parts = [
            "origin " + origin,
            "api " + (typeof api?.runtime?.getURL === "function" ? "yes" : "no"),
            "style " + (await element("link", node => ((node.rel = "stylesheet"), (node.href = base + "private.css")))),
            "script " + (await element("script", node => (node.src = base + "private.js"))),
            "image " + (await element("img", node => (node.src = base + "private.svg"))),
            "fetch private " + (await request(base + "private.txt")),
            "fetch accessible " + (await request(base + "war.txt")),
            "xhr private " + (await xhr(base + "private.txt")),
        ];
        top.postMessage({ probe: window.name + ": " + parts.join(", ") }, "*");
    })();
})();
