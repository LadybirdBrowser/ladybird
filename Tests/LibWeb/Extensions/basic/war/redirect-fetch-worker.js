// Fetches each URL that the page gives, and answers with what each fetch got.
addEventListener("message", async event => {
    const results = {};
    for (const [name, url] of Object.entries(event.data)) {
        results[name] = await fetch(url).then(
            response => `${response.status}`,
            () => "refused"
        );
    }
    postMessage(results);
});
