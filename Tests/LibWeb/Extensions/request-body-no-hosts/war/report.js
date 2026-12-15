browser.runtime.sendMessage(location.hash.slice(1)).then(lines => parent.postMessage(lines, "*"));
