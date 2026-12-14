// The first background script inserts scripts, which run after all the background scripts, whether they run as soon
// as possible or in order.
globalThis.order = ["a"];
globalThis.insertedScriptsRan = Promise.all(
    ["c.js", "e.js"].map(
        (src, index) =>
            new Promise(resolve => {
                const script = document.createElement("script");
                script.src = src;
                script.async = index === 0;
                script.onload = resolve;
                document.head.appendChild(script);
            })
    )
);
