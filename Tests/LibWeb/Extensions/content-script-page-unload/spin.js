parent.postMessage("spinning", "*");
const request = new XMLHttpRequest();
request.open("GET", location.pathname.replace(/[^/]*$/, "block-$&"), false);
request.send();
