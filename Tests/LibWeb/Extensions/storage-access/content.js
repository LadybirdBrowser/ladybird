// Tells the window that opened the page what the storage of the extension answers it, and of each change it hears of,
// as the window asks for it by the ID of the extension.
(() => {
    const id = chrome.runtime.id;
    const report = (step, value) => opener?.postMessage({ id, step, value }, "*");
    const describe = promise =>
        promise.then(
            value => `resolved ${JSON.stringify(value)}`,
            error => `rejected: ${error.message}`
        );
    let changes = 0;
    chrome.storage.onChanged.addListener((changed, areaName) =>
        report(`change ${++changes}`, `${areaName} ${Object.keys(changed)}`)
    );
    // NB: The content scripts of other copies of the extension run in the page too.
    addEventListener("message", async event => {
        if (event.data?.id !== id) return;
        const step = event.data.step;
        if (step === "access levels") {
            const levels = chrome.storage.AccessLevel;
            report(step, `${levels?.TRUSTED_AND_UNTRUSTED_CONTEXTS}, ${levels?.TRUSTED_CONTEXTS}`);
        }
        if (step.startsWith("local.get")) report(step, await describe(chrome.storage.local.get(null)));
        if (step.startsWith("session.get")) report(step, await describe(chrome.storage.session.get(null)));
        if (step === "setAccessLevel")
            report(
                step,
                await describe(chrome.storage.local.setAccessLevel({ accessLevel: "TRUSTED_AND_UNTRUSTED_CONTEXTS" }))
            );
    });
    report("ready", true);
})();
