// Helpers for tests of Web Locks between documents. A test runs functions in its other documents, which are all
// web-locks-page.html, and the functions can use what is in this file there.

const urlOfThisScript = document.currentScript.src;
const releaseFunctions = new Map();
const outcomes = new Map();

// Requests the lock, and holds it from when it is granted, which the returned promise waits for, until release().
function hold(name, options = {}) {
    return new Promise(resolve => {
        const released = navigator.locks.request(
            name,
            options,
            () =>
                new Promise(release => {
                    releaseFunctions.set(name, release);
                    resolve();
                })
        );
        outcomes.set(
            name,
            released.then(
                () => "released",
                error => error.name
            )
        );
    });
}

// What became of a lock that was requested with hold(), once it is no longer held.
function outcome(name) {
    return outcomes.get(name);
}

function release(name) {
    releaseFunctions.get(name)();
    return outcome(name);
}

function isAvailable(name) {
    return navigator.locks.request(name, { ifAvailable: true }, lock => lock !== null);
}

async function lockState() {
    const { held, pending } = await navigator.locks.query();
    const describe = list =>
        list
            .map(({ name, mode }) => `${name} (${mode})`)
            .sort()
            .join(", ") || "none";
    return `held: ${describe(held)}; pending: ${describe(pending)}`;
}

// Waits until other documents can see what this one requested before. A query is answered after the requests before it.
async function requestsHaveArrived() {
    await navigator.locks.query();
}

function processId() {
    return internals.webContentProcessId();
}

class OtherPage {
    #target;
    #calls = new Map();
    #lastCallId = 0;
    #becomesReady;

    constructor(target) {
        this.#target = target;
        this.ready = new Promise(resolve => (this.#becomesReady = resolve));
    }

    receive({ ready, callId, result, error }) {
        if (ready) return this.#becomesReady();
        const { resolve, reject } = this.#calls.get(callId);
        this.#calls.delete(callId);
        if (error) reject(new Error(error));
        else resolve(result);
    }

    // Calls the function in the other page, and resolves with what it returns there.
    run(f, ...args) {
        const callId = ++this.#lastCallId;
        this.#target.postMessage({ callId, source: f.toString(), args });
        return new Promise((resolve, reject) => this.#calls.set(callId, { resolve, reject }));
    }
}

// The other end of OtherPage.
function runFunctionsFor(owner, source) {
    source.addEventListener("message", async ({ data: { callId, source, args } }) => {
        if (!source) return;
        try {
            owner.postMessage({ callId, result: await (0, eval)(`(${source})`)(...args) });
        } catch (error) {
            owner.postMessage({ callId, error: String(error) });
        }
    });
    owner.postMessage({ ready: true });
}

function urlOfOtherPage(hostname, parameters = {}) {
    const url = new URL("web-locks-page.html", urlOfThisScript);
    url.hostname = hostname;
    url.search = new URLSearchParams(parameters);
    return url.href;
}

// The window of a page can be one of another origin, so it's spoken to with messages.
function otherPageInWindow(getWindow) {
    const page = new OtherPage({ postMessage: message => getWindow().postMessage(message, "*") });
    addEventListener("message", event => {
        if (event.source === getWindow()) page.receive(event.data);
    });
    return page;
}

async function embedPage(hostname) {
    const frame = document.createElement("iframe");
    const page = otherPageInWindow(() => frame.contentWindow);
    page.frame = frame;
    frame.src = urlOfOtherPage(hostname);
    document.body.append(frame);
    await page.ready;
    return page;
}

async function openPopup(hostname) {
    let popup = null;
    const page = otherPageInWindow(() => popup);
    popup = open(urlOfOtherPage(hostname));
    await page.ready;
    return page;
}

// Opens a page of this origin that is in a tab and in a process of its own.
async function openTabInAnotherProcess() {
    const channelName = crypto.randomUUID();
    const channel = new BroadcastChannel(channelName);
    const page = new OtherPage(channel);
    channel.onmessage = ({ data }) => {
        if (!data.source) page.receive(data);
    };
    // A tab's first navigation stays in the process of its opener, so the tab gets here over a page of another site.
    const url = urlOfOtherPage(location.hostname, { channel: channelName });
    open(urlOfOtherPage(`${crypto.randomUUID()}.localhost`, { continue: url }), "_blank", "noopener");
    await page.ready;
    return page;
}
