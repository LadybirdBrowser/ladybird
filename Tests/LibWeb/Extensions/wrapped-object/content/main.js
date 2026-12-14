// A content script of the page's world that tells the window that framed the page what the content script of the
// extension's world saw, and what the page's world sees afterwards, once that script ran.
if (document.documentElement.dataset.wrapped !== undefined) {
    parent.postMessage(
        {
            wrapped: {
                seen: JSON.parse(document.documentElement.dataset.wrapped),
                mainWorldHas: "wrappedJSObject" in window,
                getterCalls: window.getterCalls,
                number: window.pageNumber,
                objectKept: typeof window.pageObject,
                marker: window.markerOfTheInlineScript,
            },
        },
        "*"
    );
}
