// When the page asks for it, the background page inserts two module scripts that run in order, the first of which
// loads, and the second of which needs no fetch, as it is imported here, and a modulepreload that loads. It then stops
// itself. The call that stops it returns before the error events of the loads fire and before the second script loads.
import "./s2.js";

browser.runtime.onMessage.addListener(message => {
    if (message !== "go") return;
    const order = [];
    return new Promise(resolve => {
        let pending = 2;
        const record = entry => {
            order.push(entry);
            if (entry === "s2 load" || entry.startsWith("preload ")) {
                if (--pending === 0) resolve(order.join(", "));
            }
        };
        for (const name of ["s1", "s2"]) {
            const script = document.createElement("script");
            script.type = "module";
            script.async = false;
            script.src = browser.runtime.getURL(`${name}.js`);
            script.onerror = () => record(`${name} error`);
            script.onload = () => record(`${name} load`);
            document.head.append(script);
        }
        const link = document.createElement("link");
        link.rel = "modulepreload";
        link.href = browser.runtime.getURL("p.js");
        link.onerror = () => record("preload error");
        link.onload = () => record("preload load");
        document.head.append(link);
        window.stop();
        order.push("stop returned");
    });
});
