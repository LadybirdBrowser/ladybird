importScripts("/private.js");
fetch("/private.txt")
    .then(response => response.text())
    .then(text => postMessage(`${self.origin} ${text.trim()} ${self.privateScriptRan === true}`));
