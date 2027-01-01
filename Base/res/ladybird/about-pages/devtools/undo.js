/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

const MAXIMUM_LENGTH = 200;

/**
 * The changes that the user made to the page. A change is `{ apply, revert }`, two functions that may take their time.
 * One runs after the other, as each counts on what the one before it did.
 */
export class UndoStack {
    #done = [];
    #undone = [];
    #last = Promise.resolve();
    #generation = 0;
    #onError;

    /** `onError(error)` hears of a change that could not be taken back or made again. */
    constructor(onError) {
        this.#onError = onError;
    }

    /** Makes a change, and keeps it if it did not fail. */
    perform(change) {
        return this.#run(async () => {
            const generation = this.#generation;
            await change.apply();
            if (generation === this.#generation) this.#keep(change);
        });
    }

    /** Keeps a change that was made already. */
    add(change) {
        return this.#run(() => this.#keep(change));
    }

    undo() {
        return this.#move(this.#done, this.#undone, "revert");
    }

    redo() {
        return this.#move(this.#undone, this.#done, "apply");
    }

    /** Forgets everything, as when the page goes away. */
    clear() {
        ++this.#generation;
        this.#done = [];
        this.#undone = [];
    }

    #keep(change) {
        this.#done.push(change);
        if (this.#done.length > MAXIMUM_LENGTH) this.#done.shift();
        this.#undone.length = 0;
    }

    #move(from, to, direction) {
        return this.#run(async () => {
            const change = from.pop();
            if (!change) return;
            try {
                await change[direction]();
                to.push(change);
            } catch (error) {
                // What came before may count on it as well, and fails by itself then.
                this.#onError(error);
            }
        });
    }

    #run(step) {
        const generation = this.#generation;
        const result = this.#last.then(() => (generation === this.#generation ? step() : undefined));
        this.#last = result.catch(() => {});
        return result;
    }
}
