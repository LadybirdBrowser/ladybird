parent.postMessage(
    [prefs.start, prefs.options.size, prefs.enabled, typeof browser, typeof window.chrome?.runtime].join(","),
    "*"
);
