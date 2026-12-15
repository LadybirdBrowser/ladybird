parent.postMessage(
    { line: `idle: ${[typeof pageGlobal, document.title, typeof userGlobal, eval("2")].join(" ")}` },
    "*"
);
