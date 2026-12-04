
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("/resources/testharness.js");
importScripts("/wasm/jsapi/wasm-module-builder.js")
importScripts("/wasm/jsapi/jspi/testharness-additions.js")
importScripts("/wasm/jsapi/jspi/rejects.any.js");
done();
