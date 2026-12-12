// A content script that runs at document_end in a page that tabs.executeScript() put a script into before.
opener.postMessage({ url: location.href, script: `end (${document.readyState})` }, "*");
