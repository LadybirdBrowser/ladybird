
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
importScripts("../webcodecs/videoFrame-orientation-utils.js")
importScripts("../webcodecs/videoFrame-orientation-imageBitmap.any.js");
done();
