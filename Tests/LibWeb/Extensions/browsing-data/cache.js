const disk = location.search === "?disk";
internals.setHttpMemoryCacheEnabled(!disk);
const headers = disk ? { "X-Ladybird-Enable-Disk-Cache": "1" } : {};
browser.runtime.onMessage.addListener(url => fetch(url, { headers }).then(response => response.text()));
browser.runtime.sendMessage("ready");
