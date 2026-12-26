document.addEventListener("keydown", () => window.addEventListener("beforeunload", event => event.preventDefault()));

window.addEventListener("hashchange", () => {
    if (location.hash === "#move") history.pushState(null, "", "other.html?state");
    if (location.hash === "#disguise") history.pushState(null, "", "tab.html");
});
