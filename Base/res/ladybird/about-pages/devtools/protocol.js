/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A client of the DevTools protocol, which Documentation/DevTools.md describes. Packets have no request ids: each actor
// answers in order, so one request at a time goes to each actor, and the next packet from it that is no event is the
// answer.

const EVENT_TYPES = new Set([
    "evaluationResult",
    "frameUpdate",
    "inspectObject",
    "layerPicker",
    "layersChanged",
    "newMutations",
    "pickerNodeCanceled",
    "pickerNodeHovered",
    "pickerNodePicked",
    "pickerNodePreviewed",
    "resources-available-array",
    "resources-updated-array",
    "root-available",
    "root-destroyed",
    "storesCleared",
    "storesUpdate",
    "styleSheetUpdated",
    "tabListChanged",
    "target-available-form",
    "target-destroyed-form",
]);

// The server never answers these.
const ONE_WAY_TYPES = new Set(["clearResources"]);

// Events that arrive before anybody listens to their actor wait, as an actor's name can follow its first event. Only an
// actor that nobody ever asks for fills this.
const MAXIMUM_UNCLAIMED_EVENTS = 10000;

/** An error reply, whose `code` is the protocol's name for it, as "tabInUse" or "unknownActor". */
export class ProtocolError extends Error {
    constructor(code, message, actor = null) {
        super(message || code);
        this.name = "ProtocolError";
        this.code = code;
        this.actor = actor;
    }
}

/** Whether an error only says that what the request was about has gone, as after a navigation. */
export function isGone(error) {
    return error?.name === "AbortError" || ["unknownActor", "connectionReset"].includes(error?.code);
}

export class Connection {
    #transport;
    #queues = new Map();
    #listeners = new Map();
    #unclaimed = new Map();
    #unclaimedCount = 0;
    #receivedCount = 0;
    #onGreeting;
    #greeting = null;

    /** `onGreeting(greeting)` runs each time the server starts a session, after everything before it was dropped. */
    constructor(transport, { onGreeting = null } = {}) {
        this.#transport = transport;
        this.#onGreeting = onGreeting;
        transport.onpacket = text => this.#receive(text);
    }

    get greeting() {
        return this.#greeting;
    }

    /**
     * Sends a request and resolves with its reply. An abort rejects at once. The actor still answers a request that was
     * sent, so the next one waits for that.
     */
    request(actor, type, args = {}, { signal = null } = {}) {
        if (signal?.aborted) return Promise.reject(signal.reason);
        if (!actor) return Promise.reject(new ProtocolError("unknownActor", `There is no actor for ${type}`));
        if (ONE_WAY_TYPES.has(type)) {
            this.#send({ packet: { ...args, to: actor, type } });
            return Promise.resolve({});
        }
        const { promise, resolve, reject } = Promise.withResolvers();
        const request = { actor, packet: { ...args, to: actor, type }, resolve, reject, signal, onAbort: null };
        let queue = this.#queues.get(actor);
        if (!queue) this.#queues.set(actor, (queue = []));
        if (signal) {
            request.onAbort = () => {
                reject(signal.reason);
                const index = queue.indexOf(request);
                if (index > 0) queue.splice(index, 1);
            };
            signal.addEventListener("abort", request.onAbort, { once: true });
        }
        queue.push(request);
        if (queue.length === 1) this.#send(request);
        return promise;
    }

    /** Listens to an event of an actor. Returns a function that stops it, as an abort of the signal does. */
    on(actor, type, callback, { signal = null } = {}) {
        if (!EVENT_TYPES.has(type)) throw new TypeError(`${type} is not an event of the protocol`);
        if (signal?.aborted) return () => {};
        let events = this.#listeners.get(actor);
        if (!events) this.#listeners.set(actor, (events = new Map()));
        let callbacks = events.get(type);
        if (!callbacks) events.set(type, (callbacks = new Set()));
        callbacks.add(callback);
        const stop = () => {
            callbacks.delete(callback);
            if (callbacks.size === 0) events.delete(type);
            if (events.size === 0 && this.#listeners.get(actor) === events) this.#listeners.delete(actor);
        };
        signal?.addEventListener("abort", stop, { once: true });
        // Let the caller add its other listeners first.
        if (this.#unclaimed.has(actor)) queueMicrotask(() => this.#deliverUnclaimed(actor));
        return stop;
    }

    /** Drops every request, listener and event, and starts again with a new session of the server. */
    reset(greeting) {
        const queues = this.#queues;
        this.#queues = new Map();
        this.#listeners = new Map();
        this.#unclaimed = new Map();
        this.#unclaimedCount = 0;
        this.#greeting = greeting;
        for (const queue of queues.values()) {
            for (const request of queue) this.#settle(request, { error: "connectionReset" });
        }
        this.#onGreeting?.(greeting);
    }

    #send(request) {
        // A half of a surrogate pair is no valid JSON text for the server.
        const text = JSON.stringify(request.packet, (key, value) =>
            typeof value === "string" ? value.toWellFormed() : value
        );
        this.#transport.send(text);
    }

    #receive(text) {
        ++this.#receivedCount;
        let packet;
        try {
            packet = JSON.parse(text);
        } catch {
            packet = null;
        }
        if (packet?.from === "root" && packet.applicationType) {
            this.#receivedCount = 1;
            this.reset(packet);
        } else if (packet && typeof packet === "object") {
            this.#dispatch(packet);
        }
        this.#transport.acknowledge?.(this.#receivedCount);
    }

    #dispatch(packet) {
        const actor = packet.from;
        if (typeof packet.type === "string" && EVENT_TYPES.has(packet.type)) {
            if (this.#listeners.has(actor)) this.#emit(packet);
            else this.#keepUnclaimed(packet);
            return;
        }
        const queue = this.#queues.get(actor);
        const request = queue?.shift();
        if (!request) return;
        if (queue.length) this.#send(queue[0]);
        else this.#queues.delete(actor);
        this.#settle(request, packet);
    }

    #settle(request, reply) {
        if (request.onAbort) request.signal.removeEventListener("abort", request.onAbort);
        if (reply.error) request.reject(new ProtocolError(reply.error, reply.message, request.actor));
        else request.resolve(reply);
    }

    #emit(packet) {
        const callbacks = this.#listeners.get(packet.from)?.get(packet.type);
        if (!callbacks) return;
        for (const callback of [...callbacks]) {
            // One listener's failure must not keep the packet from the others.
            try {
                callback(packet);
            } catch (error) {
                reportError(error);
            }
        }
    }

    #keepUnclaimed(packet) {
        if (this.#unclaimedCount >= MAXIMUM_UNCLAIMED_EVENTS) {
            const [oldest, packets] = this.#unclaimed.entries().next().value;
            this.#unclaimedCount -= packets.length;
            this.#unclaimed.delete(oldest);
        }
        const packets = this.#unclaimed.get(packet.from);
        if (packets) packets.push(packet);
        else this.#unclaimed.set(packet.from, [packet]);
        ++this.#unclaimedCount;
    }

    #deliverUnclaimed(actor) {
        const packets = this.#unclaimed.get(actor);
        if (!packets || !this.#listeners.has(actor)) return;
        this.#unclaimed.delete(actor);
        this.#unclaimedCount -= packets.length;
        for (const packet of packets) this.#emit(packet);
    }
}

/**
 * The page's channel to the browser. Packets go over it as text, and the browser's window has its own messages, which
 * `sendMessage` and `onmessage(name, data)` carry.
 */
export class LadybirdTransport {
    onpacket = null;
    onmessage = null;
    #acknowledged = 0;
    #received = 0;
    #isAcknowledging = false;
    #waiting = [];

    constructor() {
        document.addEventListener("WebUIMessage", ({ detail: { name, data } }) => {
            if (name === "packet") this.onpacket?.(data);
            else this.onmessage?.(name, data);
        });
        document.addEventListener("WebUILoaded", () => {
            for (const [name, data] of this.#waiting.splice(0)) this.sendMessage(name, data);
        });
    }

    send(text) {
        this.sendMessage("packet", text);
    }

    sendMessage(name, data = null) {
        if (window.ladybird) window.ladybird.sendMessage(name, data);
        else this.#waiting.push([name, data]);
    }

    /** Tells the browser how many packets the page is done with, once for all that arrive together. */
    acknowledge(count) {
        // The count starts again with each session.
        if (count <= this.#received) this.#acknowledged = 0;
        this.#received = count;
        if (this.#isAcknowledging) return;
        this.#isAcknowledging = true;
        setTimeout(() => {
            this.#isAcknowledging = false;
            if (this.#received === this.#acknowledged) return;
            this.#acknowledged = this.#received;
            this.sendMessage("packets-received", this.#received);
        }, 0);
    }
}

/**
 * Plays the server from a script, so the developer tools run on a plain page. `handlers` maps a request type, or
 * "<actor>/<type>" for one actor, to a reply or to a function of the packet that gives one, now or later. A function
 * may give an array of packets to send, of which the first is the reply.
 */
export class FakeTransport {
    onpacket = null;
    onmessage = null;
    requests = [];
    messages = [];
    acknowledged = 0;
    #handlers;

    constructor(handlers = {}) {
        this.#handlers = handlers;
    }

    /** Starts a session. */
    greet() {
        this.receive({ from: "root", applicationType: "browser", traits: {} });
    }

    /** Gives the client a packet, as from the server. */
    receive(packet) {
        this.onpacket?.(JSON.stringify(packet));
    }

    /** Gives the page a message, as from the browser's window. */
    receiveMessage(name, data = null) {
        this.onmessage?.(name, data);
    }

    async send(text) {
        const packet = JSON.parse(text);
        this.requests.push(packet);
        if (ONE_WAY_TYPES.has(packet.type)) return;
        const handler = this.#handlers[`${packet.to}/${packet.type}`] ?? this.#handlers[packet.type];
        await null;
        let reply = { error: "unrecognizedPacketType", message: `There is no reply for ${packet.type}` };
        if (handler !== undefined) reply = typeof handler === "function" ? await handler(packet, this) : handler;
        for (const message of Array.isArray(reply) ? reply : [reply ?? {}])
            this.receive({ from: packet.to, ...message });
    }

    sendMessage(name, data = null) {
        this.messages.push([name, data]);
    }

    acknowledge(count) {
        this.acknowledged = count;
    }
}
