
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
importScripts("../webcodecs/utils.js")
importScripts("../webcodecs/webgl-test-utils.js")
importScripts("../webcodecs/videoFrame-texImage.any.js");
done();
