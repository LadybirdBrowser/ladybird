// Fetches the URL that the page's URL ends with from a worker of the page, and tells the parent what came of it.
const worker = new Worker("worker-fetch-worker.js");
worker.onmessage = event => parent.postMessage({ workerFetch: event.data }, "*");
worker.postMessage(decodeURIComponent(location.hash.substring(1)));
