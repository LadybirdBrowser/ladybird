
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../../resources/testharness.js");

importScripts("../../service-workers/service-worker/no-dynamic-import.any.js");
done();
