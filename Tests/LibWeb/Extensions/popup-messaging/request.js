function requestWithCallback(send) {
    return new Promise((resolve, reject) => {
        send(value => {
            const error = chrome.runtime.lastError;
            if (error) reject(new Error(error.message));
            else resolve(value);
        });
    });
}
