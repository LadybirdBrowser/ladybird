
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
importScripts("../webcodecs/videoFrame-alpha-discard-utils.js")
importScripts("../webcodecs/videoFrame-alpha-discard.any.js");
done();
