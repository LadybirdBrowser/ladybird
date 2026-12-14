// A page of the extension, which tells the window that framed it whether its global has wrappedJSObject.
parent.postMessage({ extensionPageHas: "wrappedJSObject" in self }, "*");
