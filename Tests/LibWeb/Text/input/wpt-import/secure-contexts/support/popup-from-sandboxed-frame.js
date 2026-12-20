// The popup escapes the sandbox so that the frame can access it.
const sandbox = "allow-scripts allow-popups allow-popups-to-escape-sandbox";
const secure = location.protocol === "https:";
const open_popup = `<script>
const popup = window.open();
parent.postMessage(popup.isSecureContext, "*");
popup.close();
<\/script>`;

const data_url = html => "data:text/html," + encodeURIComponent(html);
const next_message = iframe => new Promise(resolve => addEventListener("message", function handler(e) {
  if (e.source !== iframe.contentWindow)
    return;
  removeEventListener("message", handler);
  resolve(e.data);
}));

function append_sandboxed_frame(attributes) {
  const iframe = document.createElement("iframe");
  Object.assign(iframe, { sandbox, ...attributes });
  document.body.append(iframe);
  return iframe;
}

const https_frame = append_sandboxed_frame({ src: https_dir + "support/popup-tests.html" });
fetch_tests_from_window(https_frame.contentWindow);

function popup_test(attributes, name) {
  promise_test(async t => {
    const iframe = append_sandboxed_frame(attributes);
    t.add_cleanup(() => iframe.remove());
    assert_equals(await next_message(iframe), secure);
  }, `a popup opened by ${name}`);
}

popup_test({ srcdoc: open_popup }, "a srcdoc frame");
popup_test({ src: data_url(open_popup) }, "a data: frame");

// Wait a task so the next navigation doesn't replace the history entry.
const loaded = (t, iframe) => new Promise(resolve => iframe.onload = () => t.step_timeout(resolve, 0));

function revisit_test(revisit, name) {
  promise_test(async t => {
    const iframe = append_sandboxed_frame({
      src: data_url(`${open_popup}<script>onmessage = () => location.reload();<\/script>`)
    });
    t.add_cleanup(() => iframe.remove());
    await Promise.all([loaded(t, iframe), next_message(iframe)]);

    const message = next_message(iframe);
    await revisit(t, iframe);
    assert_equals(await message, secure);
  }, `a popup opened by ${name}`);
}

revisit_test((t, iframe) => iframe.contentWindow.postMessage("reload", "*"), "a data: frame that is reloaded");
revisit_test(async (t, iframe) => {
  iframe.src = "/common/blank.html";
  await loaded(t, iframe);
  history.back();
}, "a data: frame that is navigated back to");
