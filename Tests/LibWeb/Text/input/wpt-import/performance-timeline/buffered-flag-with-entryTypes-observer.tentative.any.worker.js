
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");

importScripts("../performance-timeline/buffered-flag-with-entryTypes-observer.tentative.any.js");
done();
