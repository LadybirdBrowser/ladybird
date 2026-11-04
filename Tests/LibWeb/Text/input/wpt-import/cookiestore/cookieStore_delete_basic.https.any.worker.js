
self.GLOBAL = {
  isWindow: function() { return false; },
  isWorker: function() { return true; },
  isShadowRealm: function() { return false; },
};
importScripts("../resources/testharness.js");
self.META_TITLE = "Cookie Store API: cookieStore.delete() return type";
importScripts("../cookiestore/cookieStore_delete_basic.https.any.js");
done();
