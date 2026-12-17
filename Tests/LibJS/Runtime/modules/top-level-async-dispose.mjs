export const order = [];

using first = {
    [Symbol.dispose]() {
        order.push("sync");
    },
};
await using second = {
    async [Symbol.asyncDispose]() {
        order.push("before await");
        for (let i = 0; i < 10; ++i) await 0;
        order.push("after await");
    },
};
await using last = null;
Promise.resolve().then(() => order.push("queued"));
order.push("body");
export const passed = true;
