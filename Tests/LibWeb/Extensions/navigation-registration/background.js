const registrations = new Map();
function registration(url) {
    if (!registrations.has(url)) registrations.set(url, Promise.withResolvers());
    return registrations.get(url);
}
browser.webNavigation.onBeforeNavigate.addListener(
    ({ url }) => {
        const { hostname, searchParams } = new URL(url);
        if (searchParams.get("id") !== browser.runtime.id) return;
        const common = {
            matches: [`http://${hostname}/*`],
            allFrames: true,
            matchOriginAsFallback: true,
            runAt: "document_start",
        };
        registration(url).resolve(
            Promise.all([
                browser.contentScripts.register({ ...common, world: "MAIN", js: [{ code: "window.mainRan = true;" }] }),
                browser.contentScripts.register({
                    ...common,
                    world: "ISOLATED",
                    js: [{ code: 'document.documentElement.dataset.isolated = "yes";' }],
                }),
            ])
        );
    },
    { url: [{ hostSuffix: ".registration.localhost" }] }
);

browser.webRequest.onBeforeRequest.addListener(
    async ({ url }) => {
        if (new URL(url).searchParams.get("id") !== browser.runtime.id) return;
        await registration(url).promise;
        return {};
    },
    { urls: ["http://*.registration.localhost/*"], types: ["main_frame", "sub_frame"] },
    ["blocking"]
);
