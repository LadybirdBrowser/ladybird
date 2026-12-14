order.push("d");
// NB: The inserted scripts become ready in an order of their own, so they are listed sorted.
const report = () => [...order.slice(0, 3), ...order.slice(3).sort()].join(", ");
browser.runtime.onMessage.addListener(async () => {
    await insertedScriptsRan;
    const listed = report();
    // A script that is inserted once the page has loaded runs as soon as it is ready.
    await new Promise(resolve => {
        const script = document.createElement("script");
        script.src = "f.js";
        script.onload = resolve;
        document.head.appendChild(script);
    });
    return `${listed}, then ${order.at(-1)}`;
});
