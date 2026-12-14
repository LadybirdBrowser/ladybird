const request = new XMLHttpRequest();
request.open("GET", decodeURIComponent(location.hash.slice(1)), false);
try {
    request.send();
} catch {}
parent.postMessage("done", "*");
