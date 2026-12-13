// Keeps the messages that the window gets until a test takes them. nextMessage() takes the first one that matches the
// predicate, and waits for one if there is none yet.
function messageQueue() {
    const messages = [];
    let waiter = null;
    addEventListener("message", event => {
        messages.push(event.data);
        waiter?.();
    });
    const nextMessage = async predicate => {
        for (;;) {
            const index = messages.findIndex(predicate);
            if (index !== -1) return messages.splice(index, 1)[0];
            await new Promise(resolve => (waiter = resolve));
        }
    };
    return { messages, nextMessage };
}
