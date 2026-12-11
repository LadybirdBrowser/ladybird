function elementCenter(element) {
    const boundingRect = element.getBoundingClientRect();
    return {
        x: boundingRect.left + boundingRect.width / 2,
        y: boundingRect.top + boundingRect.height / 2
    };
}

// The WPT runner only handles test driver messages once the test page has loaded.
// NB: This script runs before the page's own, so no listener the page adds can stop the load event before this one.
const pageLoaded = new Promise(resolve => {
    if (document.readyState === "complete")
        resolve();
    else
        window.addEventListener("load", resolve, { once: true, capture: true });
});

// And it stops handling them once the test is complete, so they cannot reach the test that comes after.
let testsComplete = false;
let completionHooked = false;
function hookTestCompletion() {
    if (completionHooked || !window.add_completion_callback)
        return;
    completionHooked = true;
    window.add_completion_callback(() => { testsComplete = true; });
}
// NB: The harness loads after this script, so hook it once the document is parsed, before it can complete in the
//     usual case, and again when a click is asked for earlier.
document.addEventListener("DOMContentLoaded", hookTestCompletion, { once: true, capture: true });

// WebDriver delivers a click after the task that asked for it, so a test that asks for a click before it adds its
// listeners still sees it. A click asked for during the load lands after it.
window.test_driver_internal.click = async function(element) {
    hookTestCompletion();
    await pageLoaded;
    await new Promise(resolve => setTimeout(resolve, 0));
    if (testsComplete)
        return;
    // What the click lands on can have changed while it waited, as test_driver.click() checked it before.
    const centerPoint = elementCenter(element);
    const target = element.getRootNode().elementFromPoint(centerPoint.x, centerPoint.y);
    if (!target || !element.contains(target))
        throw new Error("element click intercepted error");
    window.internals.click(centerPoint.x, centerPoint.y);
};

window.test_driver_internal.send_keys = function(element, keys) {
    window.internals.sendText(element, keys);
    return Promise.resolve();
}

window.test_driver_internal.get_computed_label = async function(element) {
    return await window.internals.getComputedLabel(element);
};

window.test_driver_internal.get_computed_role = async function(element) {
    return await window.internals.getComputedRole(element);
};

window.test_driver_internal.delete_all_cookies = function(context) {
    return window.internals.deleteAllCookies();
};

// A WebDriver session performs one action sequence at a time, so a sequence sent while another runs waits for it. And
// like the WPT runner, release what a pointer sequence left pressed before the next sequence. But a key-only sequence
// skips the release unless a key may still be pressed — the WPT runner's release takes a WebDriver round trip, but this
// one takes about 1ms, so its pointerup would come sooner than in the browsers the tests target.
let lastActionSequence = null;
let pendingActionSequences = 0;
let actionsMayBePressed = false;
let keysMayBePressed = false;

async function releaseActionsIfPressed() {
    if (!actionsMayBePressed)
        return;
    actionsMayBePressed = false;
    keysMayBePressed = false;
    await window.internals.releaseActions();
}

function leavesKeyPressed(source) {
    if (source.type !== "key" || !source.actions)
        return false;
    const pressedKeys = new Set();
    for (const action of source.actions) {
        if (action.type === "keyDown")
            pressedKeys.add(action.value);
        else if (action.type === "keyUp")
            pressedKeys.delete(action.value);
    }
    return pressedKeys.size > 0;
}

function queueActionSequence(perform) {
    const previous = lastActionSequence;
    ++pendingActionSequences;
    const sequence = (async () => {
        try {
            if (previous)
                await previous.catch(() => {});
            return await perform();
        } finally {
            --pendingActionSequences;
        }
    })();
    lastActionSequence = sequence;
    return sequence;
}

function sendKeyActions(actions) {
    // Modifier key codes from WebDriver spec
    const SHIFT = "\uE008";
    const CTRL = "\uE009";
    const ALT = "\uE00A";
    const META = "\uE03D";

    // Modifier flags matching Internals.idl
    const MOD_SHIFT = 4;
    const MOD_CTRL = 2;
    const MOD_ALT = 1;
    const MOD_SUPER = 8;

    let modifiers = 0;
    const target = document.activeElement;

    const tickCount = Math.max(0, ...actions.map(source => source.actions ? source.actions.length : 0));
    for (let tick = 0; tick < tickCount; tick++) {
        for (const source of actions) {
            if (source.type !== "key" || !source.actions || tick >= source.actions.length)
                continue;
            const action = source.actions[tick];
            if (action.type === "pause")
                continue;
            const key = action.value;
            const isKeyDown = action.type === "keyDown";

            // Update modifier state
            if (key === SHIFT) {
                modifiers = isKeyDown ? (modifiers | MOD_SHIFT) : (modifiers & ~MOD_SHIFT);
            } else if (key === CTRL) {
                modifiers = isKeyDown ? (modifiers | MOD_CTRL) : (modifiers & ~MOD_CTRL);
            } else if (key === ALT) {
                modifiers = isKeyDown ? (modifiers | MOD_ALT) : (modifiers & ~MOD_ALT);
            } else if (key === META) {
                modifiers = isKeyDown ? (modifiers | MOD_SUPER) : (modifiers & ~MOD_SUPER);
            } else if (isKeyDown) {
                // For non-modifier keys, only send on keyDown
                window.internals.sendText(target, key, modifiers);
            }
        }
    }
}

// Pointer and wheel input goes through the UI process, as it does with WebDriver, so input the page asks for while
// handling an event (a pointer lock, e.g.) is answered before the next action's events arrive.
window.test_driver_internal.action_sequence = async function(actions, context) {
    // A touch or pen source's pauses are its own input, which WebDriver times.
    const hasPointerInput = source =>
        (source.type === "pointer" && ["touch", "pen"].includes(source.parameters?.pointerType)) ||
        ((source.type === "pointer" || source.type === "wheel") && source.actions?.some(action => action.type !== "pause"));
    if (!actions.some(hasPointerInput)) {
        if (pendingActionSequences === 0 && !actionsMayBePressed)
            return sendKeyActions(actions);
        return queueActionSequence(async () => {
            if (keysMayBePressed)
                await releaseActionsIfPressed();
            return sendKeyActions(actions);
        });
    }

    return queueActionSequence(async () => {
        await releaseActionsIfPressed();
        actionsMayBePressed = true;
        // A sequence that fails partway may leave any key it presses pressed.
        keysMayBePressed = actions.some(source => source.type === "key" && source.actions?.some(action => action.type === "keyDown"));
        // An element origin goes as a web element reference, so that its position is taken when its action runs.
        const converted = actions.map(source => ({ ...source, actions: source.actions.map(action => {
            if (!(action.origin instanceof Element))
                return action;
            return { ...action, origin: { "element-6066-11e4-a52e-4f735466cecf": window.internals.webElementReference(action.origin) } };
        }) }));
        const result = await window.internals.performActions(JSON.stringify({ actions: converted }));
        keysMayBePressed = actions.some(leavesKeyPressed);
        return result;
    });
};

window.test_driver_internal.set_permission = function(permission_params, context) {
    return window.internals.setPermission(permission_params.descriptor.name, permission_params.state);
};

// The WebDriver BiDi forms of the same, which the geolocation tests use.
window.test_driver_internal.bidi.permissions.set_permission = function(params) {
    return window.internals.setPermission(params.descriptor.name, params.state);
};

// An error override makes every request fail with POSITION_UNAVAILABLE, the one error WebDriver BiDi can emulate.
// Clearing the override (coordinates: null) puts back the position the harness emulates for every test.
window.test_driver_internal.bidi.emulation.set_geolocation_override = function(params) {
    if (params.error) {
        window.internals.setGeolocationEmulatedPositionUnavailable();
        return Promise.resolve();
    }
    const coordinates = params.coordinates ?? { latitude: 37.7647658, longitude: -122.4345892, accuracy: 100 };
    window.internals.setGeolocationEmulatedPosition(
        coordinates.latitude,
        coordinates.longitude,
        coordinates.accuracy ?? 100,
        coordinates.altitude ?? null,
        coordinates.altitudeAccuracy ?? null,
        coordinates.heading ?? null,
        coordinates.speed ?? null
    );
    return Promise.resolve();
};

// https://w3c.github.io/webauthn/#sctn-automation
function virtualAuthenticatorCommand(command, parameters) {
    const result = JSON.parse(window.internals.virtualAuthenticatorCommandForTesting(command, JSON.stringify(parameters)));
    if ("error" in result)
        return Promise.reject(new Error(result.error));
    return Promise.resolve(result.value);
}

window.test_driver_internal.add_virtual_authenticator = function(config, context) {
    return virtualAuthenticatorCommand("addVirtualAuthenticator", config);
};

window.test_driver_internal.remove_virtual_authenticator = function(authenticatorId, context) {
    return virtualAuthenticatorCommand("removeVirtualAuthenticator", { authenticatorId });
};

window.test_driver_internal.add_credential = function(authenticatorId, credential, context) {
    return virtualAuthenticatorCommand("addCredential", { ...credential, authenticatorId });
};

window.test_driver_internal.get_credentials = function(authenticatorId, context) {
    return virtualAuthenticatorCommand("getCredentials", { authenticatorId });
};

window.test_driver_internal.remove_credential = function(authenticatorId, credentialId, context) {
    return virtualAuthenticatorCommand("removeCredential", { authenticatorId, credentialId });
};

window.test_driver_internal.remove_all_credentials = function(authenticatorId, context) {
    return virtualAuthenticatorCommand("removeAllCredentials", { authenticatorId });
};

window.test_driver_internal.set_user_verified = function(authenticatorId, uv, context) {
    return virtualAuthenticatorCommand("setUserVerified", { authenticatorId, isUserVerified: typeof uv === "boolean" ? uv : uv.isUserVerified });
};
