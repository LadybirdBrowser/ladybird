addEventListener(
    "message",
    async ({ data: host }) => {
        const options = { matches: [`http://${host}/*`], runAt: "document_start", allFrames: true };
        const registrations = [];
        for (const [name, flags] of [
            ["ordinary", {}],
            ["blank", { matchAboutBlank: true }],
            ["origin", { matchOriginAsFallback: true }],
        ]) {
            registrations.push(
                await browser.contentScripts.register({
                    ...options,
                    ...flags,
                    js: [{ code: `document.documentElement.dataset.${name} = "yes";` }],
                })
            );
        }
        await browser.scripting.registerContentScripts([
            {
                ...options,
                id: host,
                js: ["war/frame-marker.js"],
                matchOriginAsFallback: true,
                persistAcrossSessions: false,
            },
        ]);
        addEventListener(
            "message",
            async () => {
                await browser.scripting.unregisterContentScripts({ ids: [host] });
                for (const registration of registrations) await registration.unregister();
                parent.postMessage("done", "*");
            },
            { once: true }
        );
        parent.postMessage("ready", "*");
    },
    { once: true }
);
