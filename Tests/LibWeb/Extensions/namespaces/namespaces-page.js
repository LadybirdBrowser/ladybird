// Tells the test that framed this page what the namespaces of an extension page lack.
parent.postMessage({ chrome: missingNames(browser, chrome), browser: missingNames(chrome, browser) }, "*");
