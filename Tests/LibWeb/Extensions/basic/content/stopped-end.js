// A content script that runs at document_end in the page whose load stop.js stopped.
opener.postMessage({ url: location.href, script: "end" }, "*");
