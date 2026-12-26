// Runs the steps that the test page asks for on the privacy settings, and answers with what they gave.
const settle = async promise => {
    try {
        return `resolves ${JSON.stringify(await promise)}`;
    } catch (error) {
        return `rejects ${error.message}`;
    }
};
const { network, websites } = browser.privacy;
const changes = [];
network.networkPredictionEnabled.onChange.addListener(details => (details.value = "edited"));
network.networkPredictionEnabled.onChange.addListener(details => changes.push(JSON.stringify(details)));

const steps = {
    get: () => settle(network.networkPredictionEnabled.get({})),
    "get incognito": () => settle(network.networkPredictionEnabled.get({ incognito: true })),
    "get without details": () => settle(network.networkPredictionEnabled.get()),
    "get bad incognito": () => settle(network.networkPredictionEnabled.get({ incognito: "yes" })),
    "set misspelled scope": () => settle(network.networkPredictionEnabled.set({ value: true, scopes: "private" })),
    "set without value": () => settle(network.networkPredictionEnabled.set({})),
    "clear bad scope": () => settle(network.networkPredictionEnabled.clear({ scope: 1 })),
    "clear extra argument": () => settle(network.networkPredictionEnabled.clear({}, {})),
    "clear without details": () => settle(network.networkPredictionEnabled.clear()),
    "set false": () => settle(network.networkPredictionEnabled.set({ value: false })),
    "set true": () => settle(network.networkPredictionEnabled.set({ value: true })),
    clear: () => settle(network.networkPredictionEnabled.clear({})),
    "set private scope": () =>
        settle(network.networkPredictionEnabled.set({ value: false, scope: "incognito_persistent" })),
    "set number": () => settle(network.networkPredictionEnabled.set({ value: 0 })),
    "webRTC default": () => settle(network.webRTCIPHandlingPolicy.set({ value: "default" })),
    "webRTC public interface only": () =>
        settle(network.webRTCIPHandlingPolicy.set({ value: "default_public_interface_only" })),
    "webRTC get": () => settle(network.webRTCIPHandlingPolicy.get({})),
    "hyperlink auditing false": () => settle(websites.hyperlinkAuditingEnabled.set({ value: false })),
    "hyperlink auditing true": () => settle(websites.hyperlinkAuditingEnabled.set({ value: true })),
    "hyperlink auditing get": () => settle(websites.hyperlinkAuditingEnabled.get({})),
    // NB: The Hub tells of a change before the call that made it resolves, so the changes are here by now.
    changes: async () => changes.splice(0).join(", ") || "none",
};

addEventListener("message", async event => {
    const step = event.data;
    let value;
    try {
        value = await steps[step]();
    } catch (error) {
        value = `throws ${error.message}`;
    }
    opener.postMessage({ step, value }, "*");
});
opener.postMessage({ step: "ready" }, "*");
