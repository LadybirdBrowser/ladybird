// Reports what the alarms API does. Other pages of the extension may have alarms at the same time, so this page uses
// names of its own and looks only at those.
(async () => {
    const lines = [];
    const report = line => lines.push(line);
    const failure = async promise => {
        try {
            await promise;
            return "fulfilled";
        } catch (error) {
            return error.message;
        }
    };
    const prefix = `alarms-page-${Math.random().toString(36).slice(2)}-`;
    const ownNames = alarms =>
        alarms
            .filter(alarm => alarm.name.startsWith(prefix))
            .map(alarm => alarm.name.slice(prefix.length))
            .sort()
            .join(", ");

    report(`create(): ${await browser.alarms.create(`${prefix}later`, { delayInMinutes: 60 })}`);
    const later = await browser.alarms.get(`${prefix}later`);
    const delay = later.scheduledTime - Date.now();
    report(
        `get(): about an hour away: ${delay > 59 * 60 * 1000 && delay < 61 * 60 * 1000}, period: ${later.periodInMinutes}`
    );
    await browser.alarms.create(`${prefix}repeating`, { when: Date.now() + 60 * 60 * 1000, periodInMinutes: 5 });
    report(`get() of a repeating alarm: period: ${(await browser.alarms.get(`${prefix}repeating`)).periodInMinutes}`);
    report(`get() of a missing alarm: ${await browser.alarms.get(`${prefix}missing`)}`);
    report(`getAll(): ${ownNames(await browser.alarms.getAll())}`);
    report(`create() without a time: ${await failure(browser.alarms.create(`${prefix}bad`, {}))}`);
    report(
        `create() with a time that is not a number: ${await failure(browser.alarms.create(`${prefix}bad`, { when: "soon" }))}`
    );
    await new Promise(resolve =>
        chrome.alarms.get(`${prefix}later`, alarm => {
            report(`chrome callback: ${alarm.name.slice(prefix.length)}, lastError: ${chrome.runtime.lastError}`);
            resolve();
        })
    );
    report(`clear(): ${await browser.alarms.clear(`${prefix}later`)}`);
    report(`clear() again: ${await browser.alarms.clear(`${prefix}later`)}`);
    report(`clear() of the repeating alarm: ${await browser.alarms.clear(`${prefix}repeating`)}`);
    report(`getAll() after clear(): "${ownNames(await browser.alarms.getAll())}"`);

    // An alarm whose time has passed fires at once, and only once.
    const fired = new Promise(resolve => {
        browser.alarms.onAlarm.addListener(function listener(alarm) {
            if (alarm.name !== `${prefix}past`) return;
            browser.alarms.onAlarm.removeListener(listener);
            resolve(alarm);
        });
    });
    await browser.alarms.create(`${prefix}past`, { when: 1000 });
    const alarm = await fired;
    report(`onAlarm: ${alarm.name.slice(prefix.length)}, scheduledTime: ${alarm.scheduledTime}`);
    report(`get() after it fired: ${await browser.alarms.get(`${prefix}past`)}`);

    parent.postMessage(lines, "*");
})();
