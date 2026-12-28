// Loads the extensions, makes the requests of the cases from a page on api.authrequired.localhost, one after another,
// and prints what the page got, how often the server was asked, and what each extension reports. Each case is
// { method, host, options for the echo, init for fetch(), kind }, where kind "frame" loads the URL in an iframe and
// "image" in an image in place of fetch(), and "stream" posts a body that a stream gives. Its URL ends with its name and an ID of this copy of the test, as other
// copies may run at the same time.
async function runAuthRequiredTest(extensionNames, cases) {
    const ids = [];
    for (const name of extensionNames) ids.push(JSON.parse(await internals.loadTestExtension(name)).uuid);
    const server = httpTestServer();
    const token = crypto.randomUUID();
    const pageOrigin = new URL(server.baseURL);
    pageOrigin.hostname = "api.authrequired.localhost";
    const paths = {};
    const echo = async (method, name, host, options = {}) => {
        const url = new URL(
            await server.createEcho(method, `/${name}-${token}`, {
                status: 200,
                body: `ok ${name}`,
                ...options,
                headers: {
                    "Access-Control-Allow-Origin": "*",
                    "Cache-Control": "no-store",
                    "Content-Type": "text/plain",
                    ...options.headers,
                },
            })
        );
        paths[name] = url.pathname;
        url.hostname = `${host}.authrequired.localhost`;
        return url.href;
    };
    const authorization = `Basic ${btoa("user:secret")}`;
    const urls = {};
    const inits = {};
    const kinds = {};
    for (const [name, { method = "GET", host = "api", options = {}, init = {}, kind = "fetch" }] of Object.entries(
        cases
    )) {
        const resolved = typeof options === "function" ? await options({ echo, pageOrigin }) : options;
        urls[name] = await echo(method, name, host, { authorization, ...resolved });
        inits[name] = init;
        kinds[name] = kind;
    }
    const page = await echo("GET", "page", "api", {
        authorization: undefined,
        headers: { "Content-Type": "text/html" },
        body: `<script>
            const urls = ${JSON.stringify(urls)};
            const inits = ${JSON.stringify(inits)};
            const kinds = ${JSON.stringify(kinds)};
            const loaded = element => new Promise(resolve => {
                element.onload = element.onerror = event => resolve(event.type);
            });
            (async () => {
                const lines = [];
                for (const [name, url] of Object.entries(urls)) {
                    if (kinds[name] === "frame") {
                        const frame = document.createElement("iframe");
                        frame.src = url;
                        document.body.appendChild(frame);
                        const type = await loaded(frame);
                        lines.push(name + ": " + type + " " + (frame.contentDocument?.body.textContent ?? "cross-origin"));
                        frame.remove();
                        continue;
                    }
                    if (kinds[name] === "image") {
                        const image = new Image();
                        image.src = url;
                        lines.push(name + ": " + (await loaded(image)));
                        continue;
                    }
                    try {
                        const init =
                            kinds[name] === "stream"
                                ? {
                                      ...inits[name],
                                      method: "POST",
                                      body: new ReadableStream({ start: controller => controller.close() }),
                                      duplex: "half",
                                  }
                                : inits[name];
                        const response = await fetch(url, init);
                        lines.push(name + ": " + response.status + " " + (await response.text()));
                    } catch (error) {
                        lines.push(name + ": " + error.name);
                    }
                }
                opener.postMessage(lines, "*");
            })();
        <\/script>`,
    });
    const message = () =>
        new Promise(resolve => addEventListener("message", event => resolve(event.data), { once: true }));
    const fetched = message();
    const tab = window.open(page);
    for (const line of await fetched) println(line);
    for (const name of Object.keys(paths)) {
        if (name === "page") continue;
        const count = await (await fetch(`${server.baseURL}/recorded-request-count${paths[name]}`)).json();
        println(`${name}: ${count} requests`);
    }
    for (const id of ids) {
        const reported = message();
        const report = document.createElement("iframe");
        report.src = `moz-extension://${id}/war/report.html#${token}`;
        document.body.appendChild(report);
        // A fetch that fails at its response stops its request, which may have ended by then.
        for (const line of await reported) {
            const isStream = kinds[line.split(":")[0]] === "stream";
            println(isStream ? line.replace(/; (onCompleted \d+|onErrorOccurred)$/, "; ended") : line);
        }
        report.remove();
    }
    // Reading an opaque response's empty body can finish while the request is still in flight.
    // Wait for the reports above to see the last webRequest events before closing the tab.
    tab.close();
}
