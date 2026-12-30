onmessage = async ({ data: url }) => {
    try {
        const response = await fetch(url);
        postMessage(await response.text());
    } catch (error) {
        postMessage(String(error));
    }
};
