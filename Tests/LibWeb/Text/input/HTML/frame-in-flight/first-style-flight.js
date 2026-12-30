// Has the first style update of this page itself in flight beside a task.
//
// besideFirstStyleUpdate() is called by an inline script in the body, before the page has been styled. A document is
// styled as it finishes loading, so the parser waits for a script until the test is over.
function haveParserWait() {
    // NB: The script is no JavaScript, but the token of a lock that the page holds.
    const { baseURL } = httpTestServer();
    const name = uniqueID();
    const request = new XMLHttpRequest();
    request.open("GET", `${baseURL}/lock/${name}`, false);
    request.send();
    document.write(`<script src="${baseURL}/lock/${name}"><\/script>`);
    return () => fetch(`${baseURL}/unlock/${name}?token=${request.responseText}`);
}

// Runs `during` in a task beside the held style update of the page's first rendering. `during` gets a function that
// releases the update and settles it, and one that runs a rendering update. Resolves with what `during` returns. Where
// `hold` is "", the style update isn't held, and `during` runs once the event loop lets a task of the document run.
function besideFirstStyleUpdate(during, hold = "style") {
    internals.setManualRenderingOpportunities(true);
    const letParserGoOn = haveParserWait();
    let now = performance.now();
    const settle = async () => {
        internals.releaseHeldFrame();
        do await nextTask();
        while (internals.frameSchedulerState() !== "idle");
    };
    const frame = async (callback, time = (now += 16)) => {
        await new Promise(resolve => {
            requestAnimationFrame(() => {
                callback?.();
                resolve();
            });
            internals.injectRenderingOpportunity(time);
        });
        await settle();
    };
    return new Promise((resolve, reject) => {
        let began = false;
        requestAnimationFrame(() => {
            began = true;
            if (hold) internals.holdNextFrame(hold);
            setTimeout(async () => {
                try {
                    resolve(await during(settle, frame));
                } catch (error) {
                    reject(error);
                } finally {
                    internals.releaseHeldFrame();
                    internals.setManualRenderingOpportunities(false);
                    letParserGoOn();
                }
            }, 0);
        });
        // NB: A rendering task that was queued before the page's style sheet was ready may take the first opportunity,
        //     and skips the page, as the sheet still blocks its rendering.
        (async () => {
            while (!began) {
                internals.injectRenderingOpportunity((now += 16));
                await nextTask();
            }
        })();
    });
}
