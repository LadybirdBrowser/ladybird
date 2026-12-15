// Tries string compilation in a page of the extension, asks the background page what it got there, and tells the test
// which opened this page. With a script URL in the query, it also says whether a script from that URL ran, and with
// inline scripts in the page, whether they ran.
let page;
try {
    page = new Function('return "allowed"')();
} catch (error) {
    page = error.name;
}
const scriptURL = new URLSearchParams(location.search).get("script");
const remote = new Promise(resolve => {
    if (scriptURL === null) return resolve("");
    const script = document.createElement("script");
    script.src = scriptURL;
    script.onload = () => resolve(`, remote script ${window.remoteScriptRan ? "ran" : "loaded"}`);
    script.onerror = () => resolve(", remote script blocked");
    document.head.appendChild(script);
});
const inline = document.querySelector("script:not([src])")
    ? `, hashed inline script ${window.hashedRan ? "ran" : "blocked"}, other inline script ${window.otherRan ? "ran" : "blocked"}`
    : "";
Promise.all([browser.runtime.sendMessage("result"), remote]).then(([background, remote]) =>
    opener.postMessage({ result: `page ${page}, background ${background}${remote}${inline}` }, "*")
);
