addEventListener("message", async ({ data, source }) => {
    if (source !== parent) return;
    try {
        const results = [];
        const report = (name, value) => results.push(`${name}: ${value}`);
        const launch = (url, interactive = false) => browser.identity.launchWebAuthFlow({ url, interactive });
        const outcome = promise => promise.catch(error => error.message);
        const callback = url =>
            new Promise(resolve =>
                chrome.identity.launchWebAuthFlow({ url }, result =>
                    resolve(chrome.runtime.lastError?.message ?? result)
                )
            );
        const base = browser.identity.getRedirectURL();
        report("redirect origin", base === data.base && chrome.identity.getRedirectURL() === base);
        report("encoded path", browser.identity.getRedirectURL("a b?#") === base + "a%20b%3F%23");
        report("leading slash", chrome.identity.getRedirectURL("/done") === base + "done");
        const invocationError = f => {
            try {
                f()?.catch?.(() => {});
                return "accepted";
            } catch (error) {
                return error.message;
            }
        };
        report(
            "invalid path",
            invocationError(() => browser.identity.getRedirectURL(1))
        );
        report(
            "invalid scheme",
            invocationError(() => browser.identity.launchWebAuthFlow({ url: "about:blank" }))
        );
        report(
            "invalid interactive",
            invocationError(() => browser.identity.launchWebAuthFlow({ url: data.never, interactive: 1 }))
        );
        report("silent callback", (await callback(data.direct)) === data.final);
        const surrogate = data.surrogate.replace("%EF%BF%BD", "\uD800");
        report("lone surrogate", await outcome(launch(surrogate).then(url => url === data.final)));
        report("callback error", await callback(data.never));
        report("unrelated redirect", await outcome(launch(data.other)));
        report("silent redirect loop", await outcome(launch(data.loop)));
        report("silent path mismatch", await outcome(launch(data.wrongPath)));
        report("interactive path mismatch", await outcome(launch(data.wrongPath, true)));
        report("invalid redirect", await outcome(launch(data.invalid)));
        report("foreign redirect", await outcome(launch(data.disallowed, true)));
        report("loopback", (await launch(data.loopback)) === data.loopbackFinal);
        report("silent script", await outcome(launch(data.script)));
        report("interactive 302", (await launch(data.direct, true)) === data.final);
        const [meta, script] = await Promise.all([launch(data.meta, true), launch(data.script, true)]);
        report("meta refresh", meta === data.final);
        report("script navigation", script === data.second);

        const loaded = url =>
            new Promise(resolve => {
                const listener = (id, change, tab) => {
                    if (change.status !== "complete" || tab.url !== url) return;
                    browser.tabs.onUpdated.removeListener(listener);
                    resolve(id);
                };
                browser.tabs.onUpdated.addListener(listener);
            });
        for (const interactive of [false, true]) {
            const mode = interactive ? "interactive" : "silent";
            report(mode + " default port", (await launch(data.explicitDefault, interactive)) === data.loopbackFinal);
            report(mode + " nondefault redirect_uri port", await outcome(launch(data.invalidPort, interactive)));
            const hop = interactive && loaded(data.otherPort);
            const result = outcome(launch(data.portHop, interactive));
            if (interactive) {
                const first = await Promise.race([hop, result]);
                if (typeof first === "number") await browser.tabs.remove(first);
            }
            report(mode + " nondefault port hop", await result);
        }
        const clicked = loaded(data.click);
        const signIn = launch(data.click, true);
        const tabId = await clicked;
        const [exposure] = await browser.tabs.executeScript(tabId, {
            code: "[typeof browser.identity, document.cookie]",
        });
        report("content script", exposure[0]);
        report("shared cookie", exposure[1] === "identity=shared");
        browser.tabs.executeScript(tabId, { code: "document.querySelector('button').click()" }).catch(() => {});
        report("click", (await signIn) === data.final);

        const waiting = loaded(data.never);
        const canceled = outcome(launch(data.never, true));
        await browser.tabs.remove(await waiting);
        report("tab closed", await canceled);
        parent.postMessage({ results }, "*");
    } catch (error) {
        parent.postMessage({ results: [error.message] }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
