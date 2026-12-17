if (new URL(location.href).searchParams.get("id") === browser.runtime.id) {
    const root = document.documentElement;
    root.dataset.runs = Number(root.dataset.runs || 0) + 1;
    parent.postMessage({ idle: document.readyState, parsed: root.dataset.parsed }, "*");
}
