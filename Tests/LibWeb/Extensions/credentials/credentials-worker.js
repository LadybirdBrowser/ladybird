onmessage = async event => {
    try {
        postMessage({ text: await (await fetch(event.data)).text() });
    } catch (error) {
        postMessage({ error: error.name });
    }
};
