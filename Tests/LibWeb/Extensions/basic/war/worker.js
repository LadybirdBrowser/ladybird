importScripts("/private.js");
// Grammalecte joins its base URL (already ending in a slash) to an absolute path.
const request = new XMLHttpRequest();
request.open("GET", self.origin + "//war/exposed.txt", false);
request.send();
fetch("/private.txt")
    .then(response => response.text())
    .then(text =>
        postMessage(`${self.origin} ${text.trim()} ${self.privateScriptRan === true} ${request.responseText.trim()}`)
    );
