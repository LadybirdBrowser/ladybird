internals.setHttpMemoryCacheEnabled(true);
browser.runtime.onMessage.addListener(url => fetch(url).then(response => response.text()));
browser.runtime.sendMessage("ready");
