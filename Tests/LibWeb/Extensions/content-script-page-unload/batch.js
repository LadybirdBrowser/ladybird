if (location.search === "?" + new URL(browser.runtime.getURL("/")).host) window.wrappedJSObject.batch = "ran";
