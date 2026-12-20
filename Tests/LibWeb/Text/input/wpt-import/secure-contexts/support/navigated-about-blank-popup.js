promise_test(async t => {
  const popup = window.open("/common/blank.html");
  t.add_cleanup(() => popup.close());
  await new Promise(resolve => popup.onload = resolve);

  popup.location = "about:blank";
  // The navigation replaces the Window, so we can't wait for its load event.
  await t.step_wait(() => popup.location.href === "about:blank");

  assert_equals(popup.isSecureContext, location.protocol === "https:");
}, "a same-origin popup navigated to about:blank");
