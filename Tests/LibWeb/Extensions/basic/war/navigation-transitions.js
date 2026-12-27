addEventListener("message", async ({ data: { first, second, redirect } }) => {
    const { tabs, webNavigation } = browser;
    const { id } = await tabs.create({ url: "about:blank", active: false });
    const lines = [];
    const go = async (label, action, event = "onCommitted") => {
        const next = name =>
            new Promise(resolve => {
                const listen = details => {
                    if (details.tabId !== id || details.frameId !== 0 || !details.url.startsWith("http:")) return;
                    webNavigation[name].removeListener(listen);
                    resolve(details);
                };
                webNavigation[name].addListener(listen);
            });
        const transition = next(event);
        const completed = event === "onCommitted" ? next("onCompleted") : null;
        await action();
        const { transitionType, transitionQualifiers } = await transition;
        lines.push(`${label}: ${event} ${transitionType} [${transitionQualifiers}]`);
        await completed;
    };
    const run = code => tabs.executeScript(id, { code });
    try {
        await go("load", () => tabs.update(id, { url: first }));
        await go("reload", () => tabs.reload(id));
        await go("navigate", () => tabs.update(id, { url: second }));
        await go("hash", () => run('location.hash = "fragment"'), "onReferenceFragmentUpdated");
        await go("push", () => run('history.pushState(null, "", "/pushed")'), "onHistoryStateUpdated");
        await go("back", () => tabs.goBack(id), "onHistoryStateUpdated");
        await go("back", () => tabs.goBack(id), "onReferenceFragmentUpdated");
        await go("back", () => tabs.goBack(id));
        await go("forward", () => tabs.goForward(id));
        const submit = url =>
            run(`{
                const form = document.body.appendChild(document.createElement("form"));
                form.action = ${JSON.stringify(url)};
                form.submit();
            }`);
        await go("form", () => submit(first));
        await go("reload form result", () => tabs.reload(id));
        await go("redirect", () => tabs.update(id, { url: redirect }));
        await go("redirect after form", () => submit(redirect));
        await go("reload destination", () => tabs.reload(id));
        await go(
            "replace",
            () => run(`history.replaceState(null, "", ${JSON.stringify(redirect)})`),
            "onHistoryStateUpdated"
        );
        await go("reload through redirect", () => tabs.reload(id));
    } catch (error) {
        lines.push(error.message);
    } finally {
        await tabs.remove(id);
    }
    parent.postMessage(lines, "*");
});
