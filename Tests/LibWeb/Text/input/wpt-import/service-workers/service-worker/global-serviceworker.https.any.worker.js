
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../../resources/testharness.js");
self.META_TITLE = "serviceWorker on service worker global";
importScripts("../../service-workers/service-worker/global-serviceworker.https.any.js");
done();
