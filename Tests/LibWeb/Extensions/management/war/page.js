// Reports what management.getAll() and management.get() tell of this extension and of the basic test extension.
(async () => {
    const lines = [];
    const settle = promise =>
        promise.then(
            value => `resolved ${JSON.stringify(value)}`,
            error => `rejected ${error.message}`
        );
    const describe = info =>
        [
            info.name,
            info.shortName,
            info.description,
            info.version,
            info.type,
            info.installType,
            info.enabled,
            info.mayDisable,
            info.optionsUrl.replace(location.origin, "<origin>"),
            info.homepageUrl,
            JSON.stringify(info.permissions),
        ].join(", ");
    const all = await browser.management.getAll();
    const self = all.find(info => info.id === browser.runtime.id);
    lines.push(`getAll(), self: ${describe(self)}`);
    const getSelf = await browser.management.getSelf();
    const manifest = browser.runtime.getManifest();
    lines.push(`options URL in manifest: ${manifest.options_ui.page === getSelf.optionsUrl}`);
    const icons = getSelf.icons?.map(icon => `${icon.size} ${icon.url.replace(location.origin, "<origin>")}`);
    lines.push(`icons: ${icons?.join(", ")}`);
    lines.push(`icon URLs in manifest: ${getSelf.icons.every(icon => manifest.icons[icon.size] === icon.url)}`);
    const actionIcons = manifest.browser_action.default_icon;
    lines.push(`action icons: ${actionIcons[16] === manifest.icons[16]}, ${actionIcons[48] === manifest.icons[48]}`);
    lines.push(`page action icon: ${manifest.page_action.default_icon === manifest.icons[16]}`);
    lines.push(`update URL: ${getSelf.updateUrl}`);
    lines.push(
        `getSelf() is get(): ${JSON.stringify(getSelf) === JSON.stringify(await browser.management.get(self.id))}`
    );
    const basic = all.find(info => info.id === "basic@extensions.tests.ladybird.org");
    lines.push(`getAll(), other extension: ${basic.name}, ${basic.enabled}, ${basic.installType}`);
    lines.push(`get(), other extension: ${(await browser.management.get(basic.id)).name}`);
    lines.push(`get(), missing: ${await settle(browser.management.get("missing@example.com"))}`);
    for (const [label, name, ...args] of [
        ["get(), not a string", "get", 1],
        ["get(), boxed ID", "get", new String(basic.id)],
        ["get(), extra argument", "get", basic.id, {}],
        ["getAll(), extra argument", "getAll", { enabled: false }],
    ]) {
        try {
            await browser.management[name](...args);
            lines.push(`${label}: resolved`);
        } catch (error) {
            lines.push(`${label}: rejected ${error.message}`);
        }
    }
    lines.push(`setEnabled(): ${await settle(browser.management.setEnabled(basic.id, false))}`);
    parent.postMessage(lines, "*");
})();
