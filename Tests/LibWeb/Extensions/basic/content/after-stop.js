// A content script that runs at document_start after stop.js.
opener.postMessage({ url: location.href, script: "after stop" }, "*");
