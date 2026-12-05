
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
import "../../resources/testharness.js";

import "../../service-workers/service-worker/no-dynamic-import-in-module.any.js";
done();
