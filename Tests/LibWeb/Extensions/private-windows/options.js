if (location.search === "?open") browser.runtime.openOptionsPage();
else browser.runtime.sendMessage({ options: browser.extension.inIncognitoContext });
