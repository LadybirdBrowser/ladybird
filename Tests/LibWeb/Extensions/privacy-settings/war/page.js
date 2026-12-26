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
    opener.postMessage({ step: event.data, value: await steps[event.data]() }, "*");
});
opener.postMessage({ step: "ready" }, "*");
