if (location.href === browser.runtime.getURL("tab.html?source=new#start") && browser.tabs && history.length === 1)
    document.title = "Extension new tab";
