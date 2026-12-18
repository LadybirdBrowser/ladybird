async function run() {
    const rows = [];
    const query = { active: true, currentWindow: true };
    const [tab] = await chrome.tabs.query(query);
    const [same] = await requestWithCallback(done => chrome.tabs.query(query, done));
    rows.push(`active: ${tab.active}, callback: ${same.id === tab.id}`);
    const audible = await chrome.tabs.query({ audible: true, currentWindow: true });
    rows.push(`audible: ${audible.some(other => other.id === tab.id)}`);

    const details = { tabId: tab.id };
    const frames = await chrome.webNavigation.getAllFrames(details);
    const others = await requestWithCallback(done => chrome.webNavigation.getAllFrames(details, done));
    rows.push(`frames: ${frames.length}, callback: ${others.length}`);
    const name = frame => frame.url.split("/").pop();
    frames.sort((a, b) => (name(a) < name(b) ? -1 : 1));
    const send = (action, callback, frameId = 0, extra = {}) => {
        const request = { action, callback, ...extra };
        return callback
            ? requestWithCallback(done => chrome.tabs.sendMessage(tab.id, request, { frameId }, done))
            : chrome.tabs.sendMessage(tab.id, request, { frameId });
    };
    const describe = result => (result.status === "fulfilled" ? String(result.value) : result.reason.message);
    for (const callback of [false, true]) {
        const mode = callback ? "callback" : "promise";
        const replies = await Promise.allSettled(frames.map(frame => send("frame", callback, frame.frameId)));
        replies.forEach((reply, index) => rows.push(`${mode} ${name(frames[index])}: ${describe(reply)}`));
        for (const action of ["sync", "late", "settings", "decline", "ignore", "large"]) {
            const [reply] = await Promise.allSettled([send(action, callback)]);
            if (action === "large" && reply.status === "fulfilled") {
                const [bytes] = reply.value;
                rows.push(`${mode} large: ${bytes.length}, ${bytes.every((byte, i) => byte === i % 256)}`);
            } else {
                rows.push(`${mode} ${action}: ${describe(reply)}`);
            }
        }
        for (const action of ["throw", "reply then throw"]) {
            const [reply] = await Promise.allSettled([send(action, callback)]);
            rows.push(`${mode} ${action}: ${reply.status} ${describe(reply)}`);
        }
        for (const message of ["pass", "bytes", "throw"]) {
            const reply = await send("background", callback, 0, { message });
            rows.push(`${mode} background ${message}: ${reply}`);
        }
    }

    const port = chrome.tabs.connect(tab.id, { frameId: 0 });
    function next() {
        return new Promise(resolve => {
            function receive(message) {
                port.onMessage.removeListener(receive);
                resolve(message);
            }
            port.onMessage.addListener(receive);
        });
    }
    await next();
    let settled = 0;
    const count = () => ++settled;
    for (const action of ["never", "hold"]) {
        for (const callback of [false, true]) {
            const waiting = next();
            send(action, callback).then(count, count);
            await waiting;
            rows.push(`${callback ? "callback" : "promise"} ${action}: ${settled} settled`);
        }
    }
    await send("rows", false, 0, { rows });
    window.close();
}

run().catch(async error => {
    try {
        await chrome.storage.local.set({ error: String(error) || "Popup failed" });
    } finally {
        window.close();
    }
});
