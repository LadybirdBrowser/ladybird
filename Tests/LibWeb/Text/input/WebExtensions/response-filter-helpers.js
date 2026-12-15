// The setup of the tests of webRequest.filterResponseData(). Other copies of a test may run at the same time, so each
// loads extensions of its own, which filter only the requests that name them in their "f" parameter.
async function setUpResponseFilterTest(extensionNames) {
    const extensions = {};
    for (const name of extensionNames) extensions[name] = JSON.parse(await internals.loadTestExtension(name));
    const server = httpTestServer();
    const token = crypto.randomUUID();
    const echo = async (name, body, options = {}) => {
        const url = new URL(
            await server.createEcho("GET", `/${name}-${token}`, {
                status: 200,
                headers: {
                    "Cache-Control": "no-store",
                    "Content-Type": options.contentType ?? "text/plain",
                    "Access-Control-Allow-Origin": "*",
                    ...options.headers,
                },
                body,
                body_encoding: options.encoding,
            })
        );
        url.hostname = `${name}.responsefilter.localhost`;
        url.search = options.query ?? "";
        return url.href;
    };
    const id = extensions["response-filter"]?.id;
    const make = (name, mode, body, options = {}) =>
        echo(name, body, { ...options, query: `?f=${id}&mode=${mode}&name=${name}${options.query ?? ""}` });

    const messages = [];
    let wake;
    addEventListener("message", event => {
        messages.push(event.data);
        wake?.();
    });
    const message = async predicate => {
        for (;;) {
            const index = messages.findIndex(predicate);
            if (index !== -1) return messages.splice(index, 1)[0];
            await new Promise(resolve => (wake = resolve));
        }
    };

    // NB: One frame of each extension asks its background page for what a filter saw, by the name of the request.
    const reportFrames = new Map();
    const report = async (extensionName, name) => {
        let frame = reportFrames.get(extensionName);
        if (!frame) {
            frame = document.createElement("iframe");
            frame.src = `moz-extension://${extensions[extensionName].uuid}/war/report.html`;
            document.body.appendChild(frame);
            await message(data => data === "ready");
            reportFrames.set(extensionName, frame);
        }
        frame.contentWindow.postMessage(name, "*");
        for (const line of await message(data => Array.isArray(data))) println(`    ${line}`);
    };

    // NB: An extension sees the requests of the documents of its hosts only, so a page there makes them.
    const driver = window.open(
        await echo(
            "driver",
            `<script>
                const run = async ({ op, url, integrity }) => {
                    if (op === "fetch") return await (await fetch(url)).text();
                    if (op === "cache") return internals.setDiskCacheEnabledForNavigations(url);
                    if (op === "json") return (await (await fetch(url)).json()).value;
                    if (op === "xhr") {
                        const xhr = new XMLHttpRequest();
                        xhr.open("GET", url);
                        xhr.responseType = "json";
                        await new Promise(resolve => {
                            xhr.onload = resolve;
                            xhr.send();
                        });
                        return xhr.response.value;
                    }
                    if (op === "frame") {
                        const frame = document.createElement("iframe");
                        const text = new Promise(resolve =>
                            addEventListener("message", event => event.source === frame.contentWindow && resolve(event.data))
                        );
                        frame.src = url;
                        document.body.appendChild(frame);
                        const result = await text;
                        frame.remove();
                        return result;
                    }
                    if (op === "script") {
                        const script = document.createElement("script");
                        script.src = url;
                        script.crossOrigin = "anonymous";
                        script.integrity = integrity;
                        window.sriValue = "none";
                        return await new Promise(resolve => {
                            script.onload = () => resolve(window.sriValue);
                            script.onerror = () => resolve("blocked");
                            document.body.appendChild(script);
                        });
                    }
                };
                addEventListener("message", async event => {
                    if (event.source !== opener) return;
                    let result;
                    try {
                        result = await run(event.data);
                    } catch (error) {
                        result = error.name;
                    }
                    opener.postMessage({ step: event.data.step, result }, "*");
                });
                opener.postMessage({ step: "ready" }, "*");
            <\/script>`,
            { contentType: "text/html" }
        )
    );
    await message(data => data.step === "ready");
    let steps = 0;
    const run = async (op, url, integrity) => {
        const step = ++steps;
        driver.postMessage({ step, op, url, integrity }, "*");
        return (await message(data => data.step === step)).result;
    };
    const done = async () => {
        driver.close();
        for (const frame of reportFrames.values()) frame.remove();
        // NB: An extension that the test unloaded itself answers with an error, which is fine here.
        for (const extension of Object.values(extensions)) await internals.unloadExtension(extension.id);
    };
    return { extensions, token, echo, make, message, report, run, done };
}
