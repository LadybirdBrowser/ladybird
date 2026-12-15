// Tells the page that names this extension what the namespaces of a content script lack.
if (new URL(location.href).searchParams.get("id") === browser.runtime.id) {
    document.documentElement.dataset.missing = JSON.stringify({
        chrome: missingNames(browser, chrome),
        browser: missingNames(chrome, browser),
    });
    document.dispatchEvent(new Event("namespaces-walked"));
}
