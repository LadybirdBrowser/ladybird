// The popup tells the background page that it ran, and then closes itself once its page has loaded, so that the test
// leaves no popup open.
const told = browser.runtime.sendMessage("popup ran");
addEventListener("load", () => told.then(() => window.close()));
