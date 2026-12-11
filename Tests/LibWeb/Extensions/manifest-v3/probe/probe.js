// Reports what the extension's API says of the manifest, and what the background module answers.
(async () => {
    const manifest = browser.runtime.getManifest();
    parent.postMessage(
        {
            manifestVersion: manifest.manifest_version,
            hostPermissions: manifest.host_permissions,
            popup: manifest.action.default_popup,
            background: await browser.runtime.sendMessage("background"),
        },
        "*"
    );
})();
