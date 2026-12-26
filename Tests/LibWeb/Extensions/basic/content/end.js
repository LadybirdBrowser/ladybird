// A content script that runs at document_end, in every frame of the pages it matches, and tells what it sees of the
// page: its style, the value that the page's script set on its window, and the value that start.js set.
(window.opener || window.parent).postMessage(
    {
        url: location.href,
        script: "end",
        details: [
            document.readyState,
            getComputedStyle(document.body || document.documentElement).color,
            `style sheets: ${document.styleSheets.length}`,
            `pageValue: ${typeof window.pageValue}`,
            `contentScriptValue: ${typeof window.contentScriptValue}`,
        ].join(", "),
    },
    "*"
);
