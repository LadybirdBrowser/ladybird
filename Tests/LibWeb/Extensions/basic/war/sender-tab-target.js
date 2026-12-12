// A page of the extension in a tab, which sends a message with the ID that its URL ends with.
browser.runtime.sendMessage({ kind: "sender tab target", id: location.hash.substring(1) });
