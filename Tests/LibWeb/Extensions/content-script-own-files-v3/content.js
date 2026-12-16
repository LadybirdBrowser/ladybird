// A content script that fetches, also with XMLHttpRequest, a file of its own extension and one of the extension that
// the page names, neither of them web-accessible, and tells the window that opened the page what it read. It acts only
// in a page that names its extension, as other copies of the test load the extension too.
(async () => {
    const parameters = new URLSearchParams(location.search);
    const ownURL = new URL(browser.runtime.getURL("data.json"));
    if (parameters.get("for") !== ownURL.host) return;
    const otherURL = `${ownURL.protocol}//${parameters.get("other")}/manifest.json`;
    const read = async (url, mode) => {
        try {
            const response = await fetch(url, { mode });
            return `${response.status} ${response.type} ${(await response.text()).trim()}`;
        } catch (error) {
            return `${error.name}: ${error.message}`;
        }
    };
    const readWithXHR = url =>
        new Promise(resolve => {
            const request = new XMLHttpRequest();
            request.onload = () => resolve(`${request.status} ${request.responseText.trim()}`);
            request.onerror = () => resolve("error");
            request.open("GET", url);
            request.send();
        });
    const lines = [];
    for (const mode of ["same-origin", "cors"]) lines.push(`own file, ${mode}: ${await read(ownURL.href, mode)}`);
    lines.push(`own file, XMLHttpRequest: ${await readWithXHR(ownURL.href)}`);
    for (const mode of ["same-origin", "cors"])
        lines.push(`other extension's file, ${mode}: ${await read(otherURL, mode)}`);
    window.opener.postMessage({ world: "content script", lines }, "*");
})();
