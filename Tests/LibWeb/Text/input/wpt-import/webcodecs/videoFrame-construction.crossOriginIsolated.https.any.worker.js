
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
importScripts("../webcodecs/utils.js")
importScripts("../webcodecs/videoFrame-utils.js")
importScripts("../webcodecs/videoFrame-construction.crossOriginIsolated.https.any.js");
done();
