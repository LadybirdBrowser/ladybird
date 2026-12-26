// Reports what this extension page can do to the page that embeds it.
async function describe(promise) {
    try {
        return await promise;
    } catch (error) {
        return `${error.name}`;
    }
}

async function fetchText(url) {
    const response = await fetch(url);
    return `${response.status} ${response.headers.get("Content-Type")} ${(await response.text()).trim()}`;
}

function xhrText(url) {
    return new Promise((resolve, reject) => {
        const request = new XMLHttpRequest();
        request.open("GET", url);
        request.onload = () => resolve(`${request.status} ${request.responseText.trim()}`);
        request.onerror = () => reject(new TypeError("XHR failed"));
        request.send();
    });
}

function workerReply(url, options) {
    return new Promise((resolve, reject) => {
        const worker = new Worker(url, options);
        worker.onmessage = event => resolve(event.data);
        worker.onerror = () => reject(new TypeError("worker failed"));
    });
}

function loadScript(url) {
    return new Promise(resolve => {
        const script = document.createElement("script");
        script.src = url;
        script.onload = () => resolve(`loaded, ran: ${self.privateScriptRan === true}`);
        script.onerror = () => resolve("error");
        document.head.appendChild(script);
    });
}

(async () => {
    const results = {
        origin: location.origin,
        isSecureContext,
        ownScript: await loadScript("/private.js"),
        ownFile: await describe(fetchText("/private.txt")),
        ownFileThroughXHR: await describe(xhrText("/private.txt")),
        joinedPath: await describe(fetchText(browser.runtime.getURL("") + "/private.txt")),
        extraSlashes: await describe(xhrText(location.origin + "///war/exposed.txt")),
        generatedPage: await describe(fetch("/_generated_background_page.html").then(response => response.status)),
        generatedAlias: await describe(
            fetch(location.origin + "//_generated_background_page.html").then(response => response.status)
        ),
        trailingSlash: await describe(fetchText("/private.txt/")),
        missingFile: await describe(fetchText("/missing.txt")),
        directory: await describe(fetchText("/war/")),
        dynamicImport: await describe(import("./module.mjs").then(module => module.value)),
        worker: await describe(workerReply("worker.js")),
        moduleWorker: await describe(workerReply("module-worker.mjs", { type: "module" })),
    };
    parent.postMessage(results, "*");
})();
