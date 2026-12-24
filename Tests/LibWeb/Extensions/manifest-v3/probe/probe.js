// Reports what the extension's API says of the manifest, and what the background module answers.
(async () => {
    const manifest = browser.runtime.getManifest();
    const port = location.hash.slice(1);
    const loopbackFetch = await fetch(`http://127.0.0.1:${port}/common/blank.html`).then(
        response => `${new URL(response.url).protocol} ${response.status}`,
        error => error.name
    );
    parent.postMessage(
        {
            manifestVersion: manifest.manifest_version,
            callback: await new Promise(resolve => browser.runtime.getPlatformInfo(info => resolve(typeof info.os))),
            hostPermissions: manifest.host_permissions,
            loopbackFetch,
            popup: manifest.action.default_popup,
            background: await browser.runtime.sendMessage("background"),
            containsContentScriptHost: await browser.permissions.contains({
                origins: ["*://a.content-script-host.localhost/*"],
            }),
            containsOtherHost: await browser.permissions.contains({ origins: ["*://other.localhost/*"] }),
            origins: (await browser.permissions.getAll()).origins,
        },
        "*"
    );
})();
