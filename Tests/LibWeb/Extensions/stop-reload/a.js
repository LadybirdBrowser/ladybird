// When the page asks for it, the background page inserts two module scripts that run in order, the first of which
// still loads, and the second of which needs no fetch, as it is imported here. It then reloads itself. The page that
// goes away fires no error event and runs no script, and the page after it starts as usual.
import "./s2.js";

browser.runtime.onMessage.addListener(message => {
    if (message === "ping")
        return Promise.resolve(`events of the old page: ${localStorage.getItem("events") ?? "none"}`);
    if (message !== "go") return;
    for (const name of ["s1", "s2"]) {
        const script = document.createElement("script");
        script.type = "module";
        script.async = false;
        script.src = browser.runtime.getURL(`${name}.js`);
        for (const type of ["error", "load"])
            script.addEventListener(type, () =>
                localStorage.setItem("events", `${localStorage.getItem("events") ?? ""}${name} ${type}; `)
            );
        document.head.append(script);
    }
    location.reload();
});
browser.runtime.sendMessage("started");
