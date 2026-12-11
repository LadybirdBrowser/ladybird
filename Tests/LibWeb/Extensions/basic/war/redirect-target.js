// A page of the extension that a navigation was redirected to, which tells the extension's other pages that it loaded.
browser.runtime.sendMessage({ kind: "redirect target loaded", path: location.pathname, query: location.search });
