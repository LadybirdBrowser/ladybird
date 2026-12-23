
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
importScripts("../webcodecs/videoFrame-utils.js")
importScripts("../webcodecs/video-encoder-utils.js")
importScripts("../webcodecs/videoFrame-copyTo-rgb.any.js");
done();
