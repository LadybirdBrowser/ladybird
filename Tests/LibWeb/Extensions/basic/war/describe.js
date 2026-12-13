// The JSON of what the promise resolves with, or the message of what it rejects with.
async function describe(promise) {
    try {
        return JSON.stringify(await promise);
    } catch (error) {
        return `error: ${error.message}`;
    }
}
