// A content script that runs at document_idle, in the top frame of the pages it matches.
(window.opener || window.parent).postMessage({ url: location.href, script: "idle", details: document.readyState }, "*");
