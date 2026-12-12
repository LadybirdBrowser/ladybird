// A content script that runs at document_start and stops the load of the document, which makes it interactive at once.
opener.postMessage({ url: location.href, script: "stop" }, "*");
window.stop();
