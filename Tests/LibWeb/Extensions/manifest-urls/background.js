// Some extensions use the URL in the manifest to tell the background page apart from their other pages.
if (window === top) {
    browser.runtime.onMessage.addListener(() =>
        Promise.resolve({
            matches: browser.runtime.getManifest().background.page === location.href,
            search: location.search,
            hash: location.hash,
        })
    );
} else {
    browser.runtime.sendMessage("check background").then(matches => parent.postMessage(matches, "*"));
}
