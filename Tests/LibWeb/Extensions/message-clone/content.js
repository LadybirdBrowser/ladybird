async function run() {
    const rows = await exercise("runtime", sendRuntime);
    for (const reason of [undefined, null, "failure"]) {
        const message = {
            get a() {
                throw reason;
            },
        };
        const [reply] = await Promise.allSettled([api.runtime.sendMessage(message)]);
        const error = await new Promise(resolve =>
            api.runtime.sendMessage(message, () => resolve(api.runtime.lastError))
        );
        rows.push(
            `getter threw ${reason}: ${reply.status} ${reply.reason?.constructor === Error} ${reply.reason?.message}`
        );
        rows.push(`getter threw ${reason}: lastError ${error?.constructor === Error} ${error?.message}`);
    }
    rows.push(...(await exercisePort("runtime.connect", api.runtime.connect({ name: "clone" }))));
    rows.push(...(await sendRuntime({ run: true })));
    rows.push(...(await exercise("background.sendResponse", sendRuntime, true)));
    rows.push(...(await exercise("background.promise", sendRuntime, true)));
    const frame = document.createElement("iframe");
    const result = new Promise(resolve => {
        window.addEventListener("message", event => {
            if (event.source === frame.contentWindow) resolve(event.data);
        });
    });
    frame.src = api.runtime.getURL("page.html");
    document.body.appendChild(frame);
    rows.push(...(await result));
    return rows;
}

const button = document.querySelector("button");
const owner = button.dataset.extension;
if (!owner || owner === new URL(api.runtime.getURL("")).hostname) {
    api.runtime.onConnect.addListener(listen);
    api.runtime.onMessage.addListener((value, sender, respond) => {
        if (value?.response) return respondToSample(value, respond);
        describe(value).then(respond);
        return true;
    });

    button.addEventListener(
        "click",
        async () => {
            try {
                document.querySelector("pre").textContent = (await run()).join("\n");
            } catch (error) {
                document.querySelector("pre").textContent = String(error);
            }
        },
        { once: true }
    );
    button.disabled = false;
}
