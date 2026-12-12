// A content script that runs at document_start, in every frame of the pages it matches, and in their about:blank and
// about:srcdoc frames.
window.contentScriptValue = 1;
const inAboutFrame = location.protocol === "about:";
// NB: An about: frame in another one tells the URL of the first frame above that is not an about: frame.
let owner = window;
let depth = 0;
while (owner.location.protocol === "about:" && owner !== owner.parent) {
    owner = owner.parent;
    ++depth;
}
(window.opener || window.top).postMessage(
    {
        url: owner.location.href,
        script: inAboutFrame ? `start in ${location.href}${depth > 1 ? ` at depth ${depth}` : ""}` : "start",
        details: `${document.readyState}, root: ${document.documentElement?.localName}, doctype: ${document.doctype?.name}`,
    },
    "*"
);
