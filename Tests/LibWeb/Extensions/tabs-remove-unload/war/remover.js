// A page in a tab that removes the tabs its opener names, and tells its opener of each answer.
const tabIdOf = async tab => {
    if (tab === "self") return (await browser.tabs.getCurrent()).id;
    const query = tab.title === undefined ? { url: tab } : { title: tab.title };
    return (await browser.tabs.query(query))[0].id;
};
addEventListener("message", async event => {
    const { key, remove, guard, fresh } = event.data;
    if (guard) {
        // NB: The page asks to stay open as it would unload, as a page with unsaved changes would.
        internals.setSystemVisibilityState("visible");
        internals.grantTransientActivation();
        addEventListener("beforeunload", event => event.preventDefault());
        opener.postMessage({ key, value: "guarded" }, "*");
        return;
    }
    const ids = fresh
        ? [(await browser.tabs.create({ url: fresh, active: false })).id]
        : await Promise.all(remove.map(tabIdOf));
    const value = await browser.tabs.remove(ids).then(
        () => "removed",
        error => `error: ${error.message}`
    );
    opener.postMessage({ key, value }, "*");
});
opener.postMessage({ key: "ready", value: browser.runtime.id }, "*");
