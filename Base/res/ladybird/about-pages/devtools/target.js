/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The inspected tab. A navigation replaces the whole target with all of its actors, so everything a panel keeps about
// the page hangs on a Target and ends with its signal.

import { gripActors } from "./grip.js";
import { ProtocolError, isGone } from "./protocol.js";

const TARGET_ACTORS = {
    target: "actor",
    accessibility: "accessibilityActor",
    console: "consoleActor",
    cssProperties: "cssPropertiesActor",
    inspector: "inspectorActor",
    styleSheets: "styleSheetsActor",
    thread: "threadActor",
};

export class Target {
    #connection;
    #controller = new AbortController();
    #fronts = new Map();
    #highlighters = new Map();
    #highlight = { isSending: false, wanted: null, shown: null };
    #heldCounts = new Map();
    #toRelease = [];
    #releaseTimer = 0;

    constructor(connection, form) {
        this.#connection = connection;
        this.form = form;
        this.url = form.url ?? "";
        this.title = form.title ?? "";
    }

    /** Aborts when the page goes away. */
    get signal() {
        return this.#controller.signal;
    }

    /**
     * Sends a request to a part of the target by name: "target", "console", "inspector", "thread", "styleSheets",
     * "cssProperties", "accessibility", "walker", "pageStyle" or "layout".
     */
    async request(frontName, type, args = {}, { signal = null } = {}) {
        return this.requestActor(await this.front(frontName), type, args, { signal });
    }

    /** Sends a request to an actor that the server named, as the one of a DOM node or of an object. */
    requestActor(actor, type, args = {}, { signal = null } = {}) {
        const either = signal ? AbortSignal.any([signal, this.signal]) : this.signal;
        return this.#connection.request(actor, type, args, { signal: either });
    }

    /** The name of a part's actor. The ones that the server makes on demand are made once. */
    async front(frontName) {
        const member = TARGET_ACTORS[frontName];
        if (member) return this.form[member];
        if (frontName === "walker") return (await this.walker()).actor;
        if (frontName === "pageStyle") {
            return this.#once(
                "pageStyle",
                async () => (await this.request("inspector", "getPageStyle")).pageStyle?.actor
            );
        }
        if (frontName === "layout") {
            return this.#once("layout", async () => (await this.request("walker", "getLayoutInspector")).actor?.actor);
        }
        throw new TypeError(`A target has no ${frontName}`);
    }

    /** The DOM walker, as `{ actor, root }` with the latest form of the document's node. */
    walker() {
        return this.#once("walker", async () => {
            const { walker } = await this.request("inspector", "getWalker");
            if (!walker) throw new ProtocolError("noDocument", "The page has no document");
            // The server starts over with the document when the page changes faster than anyone can follow.
            this.#connection.on(walker.actor, "root-available", ({ node }) => node && (walker.root = node), {
                signal: this.signal,
            });
            return walker;
        });
    }

    /** Listens to an event of one of the target's parts until the target goes away. */
    async on(frontName, type, callback) {
        const actor = await this.front(frontName);
        return this.#connection.on(actor, type, callback, { signal: this.signal });
    }

    /**
     * Highlights a DOM node in the page, or nothing for null. Only the latest wish goes out while an earlier one is on
     * its way, so this can follow the pointer.
     */
    async highlight(node, { type = "BoxModelHighlighter", options = {} } = {}) {
        const state = this.#highlight;
        state.wanted = node ? { node, type, options } : null;
        if (state.isSending) return;
        state.isSending = true;
        try {
            while (state.wanted !== state.shown) {
                const { wanted, shown } = state;
                if (shown && shown.type !== wanted?.type) await this.#highlighterRequest(shown.type, "hide");
                if (wanted)
                    await this.#highlighterRequest(wanted.type, "show", { node: wanted.node, options: wanted.options });
                state.shown = wanted;
            }
        } catch {
            // The node or the page has gone, and the highlight with it.
            state.shown = state.wanted;
        } finally {
            state.isSending = false;
        }
    }

    /** How many actors `hold` and `release` keep. */
    get heldCount() {
        return this.#heldCounts.size;
    }

    /**
     * Keeps objects until as many calls of `release`. The server has one actor for an object, however many messages and
     * properties have it.
     */
    hold(actors) {
        for (const actor of actors) this.#heldCounts.set(actor, (this.#heldCounts.get(actor) ?? 0) + 1);
    }

    /** Lets the server forget objects that nothing else holds. */
    release(actors) {
        for (const actor of actors) {
            const count = this.#heldCounts.get(actor) ?? 0;
            if (count > 1) this.#heldCounts.set(actor, count - 1);
            else {
                this.#heldCounts.delete(actor);
                this.#toRelease.push(actor);
            }
        }
        if (!this.#releaseTimer) this.#releaseSome();
    }

    // Each one is a request, and a cleared console can have thousands of them.
    #releaseSome() {
        this.#releaseTimer = 0;
        for (const actor of this.#toRelease.splice(0, RELEASED_AT_ONCE)) {
            // A later message may have the object again.
            if (!this.#heldCounts.has(actor)) this.requestActor(actor, "release").catch(() => {});
        }
        if (this.#toRelease.length) this.#releaseTimer = setTimeout(() => this.#releaseSome(), 0);
    }

    end() {
        clearTimeout(this.#releaseTimer);
        this.#toRelease = [];
        this.#heldCounts.clear();
        this.#controller.abort(new DOMException("The page went away", "AbortError"));
    }

    async #highlighterRequest(typeName, type, args) {
        let highlighter = this.#highlighters.get(typeName);
        if (!highlighter) {
            highlighter = this.request("inspector", "getHighlighterByType", { typeName });
            this.#highlighters.set(typeName, highlighter);
        }
        const actor = (await highlighter).highlighter?.actor;
        if (actor) await this.requestActor(actor, type, args);
    }

    #once(name, start) {
        let front = this.#fronts.get(name);
        if (!front) {
            front = start();
            this.#fronts.set(name, front);
            // A later request may try again.
            front.catch(() => this.#fronts.delete(name));
        }
        return front;
    }
}

// The server names some of its actors with a form, and some with the name alone.
const actorIn = form => (typeof form === "string" ? form : form?.actor);

const SESSION_ACTORS = {
    breakpoints: ["getBreakpointListActor", reply => actorIn(reply.breakpointList)],
    blackboxing: ["getBlackboxingActor", reply => actorIn(reply.blackboxing)],
    layers: ["getLayersActor", reply => actorIn(reply.layers)],
    network: ["getNetworkParentActor", reply => actorIn(reply.network)],
    targetConfiguration: ["getTargetConfigurationActor", reply => actorIn(reply.configuration)],
    threadConfiguration: ["getThreadConfigurationActor", reply => actorIn(reply.configuration)],
};

// What the page logged and loaded belongs to the document that did it, so it goes when the next one starts to load. The
// rest names actors of the target, and goes with them.
const LOG_TYPES = new Set(["console-message", "error-message", "evaluation", "network-event"]);
const WATCHED_FROM_THE_START = ["document-event", "console-message", "error-message", "network-event"];

const MAXIMUM_RESOURCES = 10000;
const EVICTED_AT_ONCE = 1000;
const RELEASED_AT_ONCE = 200;

/**
 * What the browser keeps for the site of the page: breakpoints, watches and what ran in the prompt. That is code, which
 * must not run on another site, so the browser only gives out and takes that of the page that the tab shows.
 */
class SiteSettings {
    #site = null;
    #target = null;
    #values = {};
    #isLoaded = false;
    #listeners = new Set();
    #work = Promise.resolve();
    #session;

    constructor(session) {
        this.#session = session;
        session.onTarget(target => this.#do(() => this.#load(target)));
    }

    /** Resolves once the values are those of the page that the tab shows. */
    get ready() {
        return this.#work;
    }

    /** Runs `callback(values)` once the values are there, and again when the tab shows another site. */
    onSite(callback) {
        this.#listeners.add(callback);
        if (this.#isLoaded) callback(this.#values);
        return () => this.#listeners.delete(callback);
    }

    /** Sets a value to what `change` makes of the present one, which may come from the tools of another tab. */
    update(key, change) {
        const { target } = this.#session;
        this.#do(async () => {
            if (target !== this.#target || this.#site === null) return;
            const { site, values } = await this.#read(target);
            if (site !== this.#site) return;
            values[key] = change(values[key]);
            this.#values = values;
            await target.request("target", "setSavedState", { site, state: JSON.stringify(values) });
        });
    }

    async #load(target) {
        // A server that keeps nothing says so with an error.
        const { site, values } = await this.#read(target).catch(() => ({ site: null, values: {} }));
        if (target.signal.aborted) return;
        this.#target = target;
        if (this.#isLoaded && site === this.#site) return;
        this.#isLoaded = true;
        this.#site = site;
        this.#values = values;
        for (const callback of [...this.#listeners]) callback(values);
    }

    async #read(target) {
        const { site, state } = await target.request("target", "getSavedState");
        let values = null;
        try {
            values = JSON.parse(state);
        } catch {}
        const isObject = typeof values === "object" && values !== null && !Array.isArray(values);
        return { site: site ?? null, values: isObject ? values : {} };
    }

    // One thing at a time, so that each change goes to the site that it was made for.
    #do(task) {
        this.#work = this.#work.then(task).catch(() => {});
    }
}

/** The objects that a message or a result has. */
function gripsOfResource(type, resource) {
    if (type === "console-message") return gripActors(resource.arguments);
    if (type === "evaluation") return gripActors([resource.reply?.result, resource.reply?.exception]);
    return [];
}

class ResourceStore {
    resources = [];
    byId = new Map();
    listeners = new Set();
}

/**
 * A session with the server about one tab. It keeps what the server reported, so a panel that opens late still gets all
 * of it. Values in kept console messages are released when the messages go.
 */
export class TabSession {
    #connection;
    #controller = new AbortController();
    #fronts = new Map();
    #targetCallbacks = new Set();
    #navigationCallbacks = new Set();
    #stores = new Map();
    #watched = new Set();
    #toWatch = new Set();
    #evaluations = new Map();
    #evaluationResults = new Map();
    #nextResourceId = 1;
    #keptTypes = new Set();

    /** The current target, which is null until the server named the first one. */
    target = null;
    /** The paused frame that evaluations run in, if any. The debugger's panel sets it. */
    frameActor = null;

    /** Opens a session for the tab that the connection may inspect. Fails with the code "tabInUse" when another client has it. */
    static async open(connection) {
        const session = new TabSession(connection);
        await session.#start();
        return session;
    }

    constructor(connection) {
        this.#connection = connection;
        this.siteSettings = new SiteSettings(this);
    }

    get signal() {
        return this.#controller.signal;
    }

    close() {
        this.#controller.abort(new DOMException("The session is over", "AbortError"));
        this.target?.end();
    }

    /**
     * Sends a request to a part of the session by name: "tab", "watcher", "breakpoints", "blackboxing", "layers",
     * "network", "targetConfiguration" or "threadConfiguration".
     */
    async request(frontName, type, args = {}) {
        return this.requestActor(await this.front(frontName), type, args);
    }

    requestActor(actor, type, args = {}) {
        return this.#connection.request(actor, type, args, { signal: this.signal });
    }

    async front(frontName) {
        if (this.#fronts.has(frontName)) return this.#fronts.get(frontName);
        const [request, actorOf] = SESSION_ACTORS[frontName];
        const front = this.request("watcher", request).then(actorOf);
        this.#fronts.set(frontName, front);
        front.catch(() => this.#fronts.delete(frontName));
        return front;
    }

    /** Listens to an event of any actor until the session ends. */
    on(actor, type, callback) {
        return this.#connection.on(actor, type, callback, { signal: this.signal });
    }

    /** Runs `callback(target, previousTarget)` for the current target, if there is one, and for each later one. */
    onTarget(callback) {
        this.#targetCallbacks.add(callback);
        if (this.target) callback(this.target, null);
        return () => this.#targetCallbacks.delete(callback);
    }

    /** Runs `callback(url)` when the tab starts to load another page. The target changes later. */
    onNavigation(callback) {
        this.#navigationCallbacks.add(callback);
        return () => this.#navigationCallbacks.delete(callback);
    }

    /**
     * Listens to the resources of a type, as "network-event" or "source", or the client's own "evaluation". `available`
     * gets those so far at once. An update changes the same object, and `updated` gets it. `removed` gets those that
     * left, which is all of them after a navigation.
     *
     * Some types cost the page something to watch. With `watch: false` this only listens while another one watches.
     */
    onResource(type, { available = null, updated = null, removed = null }, { watch = true } = {}) {
        const store = this.#store(type);
        const listener = { available, updated, removed };
        store.listeners.add(listener);
        if (store.resources.length) available?.([...store.resources]);
        if (watch) this.#watch(type);
        return () => store.listeners.delete(listener);
    }

    resources(type) {
        return this.#store(type).resources;
    }

    resource(type, resourceId) {
        return this.#store(type).byId.get(resourceId) ?? null;
    }

    /** Says that a resource is no longer as the server described it, because these tools changed it. */
    resourceChanged(type, resourceId) {
        this.#update(type, [{ resourceId }]);
    }

    clearResources(...types) {
        for (const type of types) this.#remove(type, this.#store(type).resources.length, { release: true });
        // The server keeps the details of each request.
        if (types.includes("network-event"))
            this.request("watcher", "clearResources", { resourceTypes: ["network-event"] }).catch(() => {});
    }

    /** Whether the resources of a type stay when the tab loads another page. */
    keepOnNavigation(type, keep) {
        if (keep) this.#keptTypes.add(type);
        else this.#keptTypes.delete(type);
    }

    /**
     * Runs code in the page, or in the paused frame, and resolves with `{ result, exception, hasException }`. The input
     * and its result also become an "evaluation" resource, unless `silent` is set.
     */
    async evaluate(input, { silent = false, frameActor = this.frameActor } = {}) {
        const target = this.target;
        if (!target) throw new ProtocolError("noDocument", "The page has no document");
        const resource = {
            resourceId: `evaluation-${this.#nextResourceId++}`,
            input,
            timeStamp: Date.now(),
            reply: null,
        };
        if (!silent) this.#add("evaluation", [resource]);
        const finish = reply => {
            if (silent) return reply;
            target.hold(gripsOfResource("evaluation", { reply }));
            if (resource === this.resource("evaluation", resource.resourceId))
                this.#update("evaluation", [{ resourceId: resource.resourceId, resourceUpdates: { reply } }]);
            // The console was cleared before the result came.
            else target.release(gripsOfResource("evaluation", { reply }));
            return reply;
        };
        try {
            const { resultID } = await target.request("console", "evaluateJSAsync", {
                text: input,
                ...(frameActor ? { frameActor } : {}),
            });
            return finish(await this.#evaluationResult(resultID, target.signal));
        } catch (error) {
            finish({
                result: null,
                exception: null,
                hasException: true,
                exceptionMessage: isGone(error) ? "The page went away" : error.message,
            });
            throw error;
        }
    }

    /** Completions for console input, in the form that `Completions` takes. */
    async complete(input, cursor) {
        if (!this.target || input.slice(0, cursor).trim() === "") return null;
        const { matches, matchProp } = await this.target.request("console", "autocomplete", { text: input, cursor });
        if (!matches?.length || (matches.length === 1 && matches[0] === matchProp)) return null;
        return { matches, length: matchProp?.length ?? 0 };
    }

    async #start() {
        // The server only lists the tab that the connection may inspect.
        const { tabs } = await this.#connection.request("root", "listTabs", {}, { signal: this.signal });
        const tab = tabs?.find(candidate => candidate.selected) ?? tabs?.[0];
        if (!tab) throw new ProtocolError("noTab", "There is no tab to inspect");
        this.tab = tab;
        this.#fronts.set("tab", tab.actor);
        const { actor: watcher, traits } = await this.request("tab", "getWatcher");
        this.#fronts.set("watcher", watcher);
        this.traits = traits ?? {};
        this.on(watcher, "target-available-form", ({ target }) => target && this.#setTarget(target));
        this.on(
            watcher,
            "target-destroyed-form",
            ({ target }) => this.target?.form.actor === target?.actor && this.target?.end()
        );
        this.#listenForResources(watcher);
        await this.request("watcher", "watchTargets", { targetType: "frame" });
        for (const type of WATCHED_FROM_THE_START) this.#watch(type);
    }

    #setTarget(form) {
        // The first target is announced again when the client asks for targets twice.
        if (this.target?.form.actor === form.actor) return;
        const previous = this.target;
        previous?.end();
        this.frameActor = null;
        for (const type of this.#stores.keys()) {
            if (!LOG_TYPES.has(type)) this.#remove(type, this.#store(type).resources.length);
        }

        const target = new Target(this.#connection, form);
        this.target = target;
        this.#listenForResources(form.actor, target.signal);
        this.#connection.on(
            form.consoleActor,
            "evaluationResult",
            result => {
                const resolve = this.#evaluations.get(result.resultID);
                this.#evaluations.delete(result.resultID);
                // A result can come before the code that waits for it ran.
                if (resolve) resolve(result);
                else this.#evaluationResults.set(result.resultID, result);
            },
            { signal: target.signal }
        );
        // The server reports that the new page finished loading after this request only.
        target.request("target", "listFrames").catch(() => {});
        for (const callback of [...this.#targetCallbacks]) callback(target, previous);
    }

    #evaluationResult(resultId, signal) {
        const result = this.#evaluationResults.get(resultId);
        if (result) {
            this.#evaluationResults.delete(resultId);
            return Promise.resolve(result);
        }
        return new Promise((resolve, reject) => {
            if (signal.aborted) return reject(signal.reason);
            this.#evaluations.set(resultId, resolve);
            signal.addEventListener("abort", () => this.#evaluations.delete(resultId) && reject(signal.reason), {
                once: true,
            });
        });
    }

    #listenForResources(actor, signal = this.signal) {
        const each = (packet, callback) => {
            if (!Array.isArray(packet.array)) return;
            for (const entry of packet.array) {
                if (Array.isArray(entry) && Array.isArray(entry[1])) callback(entry[0], entry[1]);
            }
        };
        this.#connection.on(
            actor,
            "resources-available-array",
            packet => each(packet, (type, resources) => this.#available(type, resources)),
            { signal }
        );
        this.#connection.on(
            actor,
            "resources-updated-array",
            packet => each(packet, (type, updates) => this.#update(type, updates)),
            { signal }
        );
    }

    #available(type, resources) {
        if (type === "document-event") {
            for (const event of resources) this.#documentEvent(event);
        } else if (type === "thread-state") {
            if (resources.at(-1)?.state !== "paused") this.frameActor = null;
            // Only the last state is of use.
            this.#remove(type, this.#store(type).resources.length);
            this.#add(type, resources.slice(-1));
            return;
        }
        this.#add(type, resources, type !== "document-event");
    }

    #documentEvent(event) {
        if (event.name !== "will-navigate") return;
        for (const type of LOG_TYPES) {
            if (!this.#keptTypes.has(type)) this.#remove(type, this.#store(type).resources.length);
        }
        for (const callback of [...this.#navigationCallbacks]) callback(event.newURI ?? "");
    }

    #store(type) {
        let store = this.#stores.get(type);
        if (!store) this.#stores.set(type, (store = new ResourceStore()));
        return store;
    }

    #add(type, resources, keep = true) {
        const store = this.#store(type);
        if (keep) {
            for (const resource of resources) {
                resource.resourceId ??= `${type}-${this.#nextResourceId++}`;
                store.byId.set(resource.resourceId, resource);
                store.resources.push(resource);
                this.target?.hold(gripsOfResource(type, resource));
            }
        }
        for (const listener of [...store.listeners]) listener.available?.(resources);
        if (store.resources.length > MAXIMUM_RESOURCES) {
            this.#remove(type, store.resources.length - MAXIMUM_RESOURCES + EVICTED_AT_ONCE, { release: true });
        }
    }

    #update(type, updates) {
        const store = this.#store(type);
        const updated = new Set();
        for (const update of updates) {
            const resource = store.byId.get(update?.resourceId);
            if (!resource) continue;
            Object.assign(resource, update.resourceUpdates);
            updated.add(resource);
        }
        if (updated.size === 0) return;
        for (const listener of [...store.listeners]) listener.updated?.([...updated]);
    }

    // The objects of a page that is going away go with it, so only the others need a release.
    #remove(type, count, { release = false } = {}) {
        if (count === 0) return;
        const store = this.#store(type);
        const removed = store.resources.splice(0, count);
        for (const resource of removed) store.byId.delete(resource.resourceId);
        for (const listener of [...store.listeners]) listener.removed?.(removed);
        if (release) for (const resource of removed) this.target?.release(gripsOfResource(type, resource));
    }

    // Types that are asked for together go in one request.
    #watch(type) {
        if (type === "evaluation" || this.#watched.has(type)) return;
        this.#watched.add(type);
        this.#toWatch.add(type);
        if (this.#toWatch.size > 1) return;
        queueMicrotask(() => {
            const resourceTypes = [...this.#toWatch];
            this.#toWatch.clear();
            this.request("watcher", "watchResources", { resourceTypes }).catch(error => {
                if (!isGone(error)) for (const failed of resourceTypes) this.#watched.delete(failed);
            });
        });
    }
}
