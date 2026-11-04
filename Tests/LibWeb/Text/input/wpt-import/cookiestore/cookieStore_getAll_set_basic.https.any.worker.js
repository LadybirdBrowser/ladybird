
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
self.META_TITLE = "Cookie Store API: Interaction between cookieStore.set() and cookieStore.getAll()";
importScripts("../cookiestore/cookieStore_getAll_set_basic.https.any.js");
done();
