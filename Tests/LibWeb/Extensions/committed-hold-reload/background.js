// Reloads the background page as a navigation of the test that loaded this copy of the extension commits, if its path
// asks for it.
browser.webNavigation.onCommitted.addListener(
    details => {
        const url = new URL(details.url);
        if (url.searchParams.get("id") !== browser.runtime.id) return;
        if (url.pathname.includes("restart")) location.reload();
    },
    { url: [{ hostSuffix: ".committedhold.localhost" }] }
);
