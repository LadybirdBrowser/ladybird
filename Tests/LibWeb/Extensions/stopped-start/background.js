// The second start stops the load of the page, and adds no listener.
const starts = Number(localStorage.getItem("starts")) + 1;
localStorage.setItem("starts", starts);
if (starts === 2) {
    window.stop();
} else {
    browser.webRequest.onBeforeRequest.addListener(
        () => ({ cancel: true }),
        { urls: ["*://*/*stopped-start-blocked-*"] },
        ["blocking"]
    );
}
