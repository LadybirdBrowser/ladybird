browser.runtime.onMessage.addListener(url => browser.identity.launchWebAuthFlow({ url, interactive: true }));
