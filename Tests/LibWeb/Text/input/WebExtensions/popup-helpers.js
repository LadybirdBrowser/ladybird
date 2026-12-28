// The state of the popup once the predicate holds for it, which only a change that the browser makes can bring.
async function popupState(predicate) {
    let state = internals.extensionPopupState();
    while (!predicate(JSON.parse(state))) state = await internals.extensionPopupStateChange(state);
    return JSON.parse(state);
}

// The popup sets a unique fragment with replaceState() so only it responds to the test's commands.
// The browser may still be applying that history update when it reports that the page has loaded.
function popupWithToken() {
    return popupState(state => state?.url && new URL(state.url).hash !== "");
}
