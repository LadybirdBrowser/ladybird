// Forward events even when another page of the extension created the notification.
const page = location.hash.slice(1);
const send = message => parent.postMessage({ page, ...message }, "*");
for (const event of ["onShown", "onClicked", "onClosed"])
    browser.notifications[event].addListener((...args) => send({ event, args }));

addEventListener("message", async ({ data: { method, args } }) => {
    try {
        let result;
        if (method === "shown") result = JSON.parse(internals.notificationsStateForTesting()).shown;
        else if (method === "click") internals.clickNotificationByIdForTesting(args[0]);
        else if (method === "hold") internals.holdNextNotificationShowForTesting();
        else if (method === "fail") internals.failHeldNotificationShowForTesting();
        else if (method === "createAndClear") {
            const creating = browser.notifications.create("pending", args[0]);
            const clearing = chrome.notifications.clear("pending");
            result = [await creating, await clearing];
        } else if (method === "createInvalidAndClear") {
            const creating = browser.notifications.create("pending", args[0]);
            const invalid = browser.notifications.create("invalid", { ...args[0], impossible: NaN }).then(
                () => false,
                () => true
            );
            const clearing = chrome.notifications.clear("pending");
            result = [await creating, await invalid, await clearing];
        } else if (method === "chromeCreate")
            result = await new Promise(resolve => chrome.notifications.create(...args, resolve));
        else result = await browser.notifications[method](...args);
        send({ method, result });
    } catch (error) {
        send({ method, error: error.message });
    }
});
send({ ready: true });
