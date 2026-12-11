// A content script that sends a message as its document starts, before the document is active, and tells the window
// that opened the top-level page what it got back. It runs in the pages whose path has "early" in it, and their frames.
const isTop = window === window.top;
const answer = browser.runtime.sendMessage({ kind: "echo", value: "early" }).then(
    echo => `${echo.message}, sender url ${echo.sender.url === location.href}`,
    error => `error: ${error.message}`
);
answer.then(text => window.top.opener.postMessage({ script: "early", url: location.href, isTop, text }, "*"));
