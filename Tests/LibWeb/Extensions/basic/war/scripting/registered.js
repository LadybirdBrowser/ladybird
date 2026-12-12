browser.runtime.sendMessage({
    kind: "registered",
    href: location.href,
    color: getComputedStyle(document.body).color,
    pageGlobal: typeof pageGlobal,
});
