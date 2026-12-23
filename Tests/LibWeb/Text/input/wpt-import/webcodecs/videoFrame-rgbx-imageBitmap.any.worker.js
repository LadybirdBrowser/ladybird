
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
importScripts("../webcodecs/videoFrame-rgbx-utils.js")
importScripts("../webcodecs/videoFrame-rgbx-imageBitmap.any.js");
done();
