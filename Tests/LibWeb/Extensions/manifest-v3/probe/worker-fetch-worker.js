onmessage = async event => {
    try {
        const response = await fetch(event.data);
        postMessage(await response.text());
    } catch (error) {
        postMessage(error.name);
    }
};
