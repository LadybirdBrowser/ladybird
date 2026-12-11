// A content script that runs at document_start, in every frame of the pages it matches, and in their about:blank and
// about:srcdoc frames.
window.contentScriptValue = 1;
const inAboutFrame = location.protocol === "about:";
(window.opener || window.top).postMessage(
    {
        url: inAboutFrame ? parent.location.href : location.href,
        script: inAboutFrame ? `start in ${location.href}` : "start",
        details: `${document.readyState}, root: ${document.documentElement?.localName}, doctype: ${document.doctype?.name}`,
    },
    "*"
);
