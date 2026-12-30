addEventListener("message", event =>
    parent.postMessage({ answer: `${JSON.stringify(event.data)} ${event.data instanceof Object}` }, "*")
);
