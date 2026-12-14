browser.tabs.getCurrent().then(tab => browser.runtime.sendMessage({ target: tab.id }));
