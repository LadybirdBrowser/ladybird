const api = globalThis.browser ?? chrome;
const samples = {
    view: () => new Uint8Array([3, 5]),
    buffer: () => new Uint8Array([7, 11]).buffer,
    date: () => new Date(123),
    map: () =>
        new Map([
            ["b", 2],
            ["a", 1],
        ]),
    set: () => new Set([3, 1]),
    regexp: () => Object.assign(/ab/gi, { lastIndex: 2 }),
    bigint: () => 12345678901234567890n,
    undefined: () => undefined,
    members: () => ({ a: undefined, b: null }),
    nan: () => NaN,
    zero: () => -0,
    sparse: () => [, undefined, 3],
    cycle() {
        const value = {};
        value.self = value;
        return value;
    },
    error: () => new TypeError("oops"),
    blob: () => new Blob(["abc"], { type: "text/plain" }),
    file: () => new File(["xyz"], "a.txt", { lastModified: 7 }),
    getter() {
        let count = 0;
        return {
            get x() {
                return ++count;
            },
            get y() {
                return ++count;
            },
        };
    },
    instance: () =>
        new (class {
            x = 1;
        })(),
    toJSON: () => Object.defineProperty({ x: 1 }, "toJSON", { value: () => "called" }),
    bare: () => Object.assign(Object.create(null), { x: 1 }),
    large() {
        const value = new Uint8Array(4 * 1024 * 1024);
        value[0] = 3;
        value[value.length - 1] = 5;
        return value;
    },
    deep() {
        let value = 7;
        for (let i = 0; i < 160; ++i) value = { next: value };
        return value;
    },
    function: () => () => {},
    node: () => document.createElement("div"),
    symbol: () => Symbol(),
    proxy: () => new Proxy({ x: 1 }, {}),
    detached() {
        const buffer = new ArrayBuffer(8);
        structuredClone(buffer, { transfer: [buffer] });
        return buffer;
    },
    shared: () => new WebAssembly.Memory({ initial: 1, maximum: 1, shared: true }).buffer,
    mixed: () => ({ x: 1, bad: () => {} }),
};

const replySamples = {
    nested: () => ({ inner: { x: 1, bad: () => {} } }),
    inherited: () =>
        new (class {
            x = 1;
            get y() {
                throw new Error("inherited getter");
            }
        })(),
    arrayFunction: () => [1, () => {}, 3],
    mapFunction: () => new Map([["bad", () => {}]]),
};

function respondToSample({ response, key }, respond) {
    const value = (replySamples[key] ?? samples[key])();
    if (response.endsWith("promise")) return Promise.resolve(value);
    respond(value);
}

async function describe(value) {
    const tag = Object.prototype.toString.call(value).slice(8, -1);
    const name = value?.constructor?.name;
    const local =
        value === null ||
        typeof value !== "object" ||
        (value instanceof globalThis[name] && Object.getPrototypeOf(value) === globalThis[name].prototype);
    const type = tag + "/" + (name ?? "-") + (local ? "" : " foreign");
    if (value === null || typeof value !== "object") return type + " " + (Object.is(value, -0) ? "-0" : String(value));
    if (value instanceof ArrayBuffer) value = new Uint8Array(value);
    if (value instanceof Uint8Array) {
        if (value.length < 100) return type + " " + value.join(",");
        return (
            type + " " + value.length + " " + value[0] + "," + value.at(-1) + " sum=" + value.reduce((a, b) => a + b, 0)
        );
    }
    if (value instanceof Blob)
        return (
            type +
            " " +
            (value.name ?? "-") +
            " " +
            (value.lastModified ?? "-") +
            " " +
            (value.type || "-") +
            " " +
            (await value.text())
        );
    if (value instanceof Date) return type + " " + value.toISOString();
    if (value instanceof RegExp) return type + " " + value + " " + value.lastIndex;
    if (value instanceof Error) return type + " " + value.name + " " + value.message;
    if (value instanceof Map || value instanceof Set) return type + " " + JSON.stringify([...value]);
    if (value.inner) return type + " inner " + (await describe(value.inner));
    if (value.self === value) return type + " self";
    if ("next" in value) {
        let depth = 0;
        while (value?.next !== undefined) {
            ++depth;
            value = value.next;
        }
        return type + " " + depth + " " + value;
    }
    if (4194303 in value) return type + " keys=" + Object.keys(value).length + " " + value[0] + "," + value[4194303];
    const entries = Object.keys(value).map(key => key + "=" + value[key]);
    return type + " " + (Array.isArray(value) ? "length=" + value.length + " " : "") + "{" + entries.join(",") + "}";
}

function failure(how, error) {
    const name = error.constructor.name;
    return [how, name, error.name, error.message, error instanceof globalThis[name] ? "local" : "foreign"].join(" ");
}

async function exercise(channel, send, response = false) {
    const rows = [];
    let cases = samples;
    if (response) {
        cases = channel.startsWith("background")
            ? { getter: samples.getter, mixed: samples.mixed, ...replySamples }
            : { ...samples, ...replySamples };
    }
    for (const [key, make] of Object.entries(cases)) {
        let how = "construct";
        let result;
        try {
            const value = response ? { response: channel, key } : make();
            how = "throw";
            const pending = send(value);
            how = "reject";
            result = await pending;
            if (response) result = await describe(result);
            if (!response && key === "buffer" && value.byteLength !== 2) result += " transferred";
        } catch (error) {
            result = failure(how, error);
        }
        rows.push(channel + " " + key + " " + result);
    }
    if (!channel.endsWith(".connect")) {
        const value = response ? { response: channel, key: "mixed" } : samples.mixed();
        const result = await new Promise(resolve => {
            try {
                send(value, () => {
                    const error = api.runtime.lastError;
                    resolve(error ? failure("lastError", error) : "success");
                });
            } catch (error) {
                resolve(failure("throw", error));
            }
        });
        rows.push(channel + " callback " + result);
    }
    return rows;
}

function listen(port) {
    port.onMessage.addListener(async value => port.postMessage(await describe(value)));
}

async function exercisePort(channel, port) {
    let answer;
    port.onMessage.addListener(row => answer(row));
    port.onDisconnect.addListener(() => answer("disconnected"));
    const rows = await exercise(channel, value => {
        const result = new Promise(resolve => {
            answer = resolve;
        });
        port.postMessage(value);
        return result;
    });
    port.disconnect();
    return rows;
}

function sendRuntime(value, ...args) {
    return api.runtime.sendMessage(api.runtime.id, value, {}, ...args);
}
