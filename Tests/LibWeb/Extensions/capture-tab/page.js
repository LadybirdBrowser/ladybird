const { tabs } = browser;
const rejected = async operation => {
    try {
        await operation();
        return false;
    } catch {
        return true;
    }
};

const click = operation =>
    new Promise((resolve, reject) => {
        const listener = () => {
            browser.browserAction.onClicked.removeListener(listener);
            operation().then(resolve, reject);
        };
        browser.browserAction.onClicked.addListener(listener);
        parent.postMessage({ click: true }, "*");
    });

async function describe(dataURL, width, height) {
    const image = new Image();
    image.src = dataURL;
    await image.decode();
    const canvas = document.createElement("canvas");
    const context = canvas.getContext("2d");
    context.drawImage(image, 0, 0);
    const [r, g, b, a] = context.getImageData(12, 12, 1, 1).data;
    const color =
        a === 0 ? "transparent" : r > 240 && g < 15 && b < 15 ? "red" : b > 240 && r < 15 && g < 15 ? "blue" : "other";
    const format = dataURL.split(";")[0];
    const size = image.naturalWidth === width && image.naturalHeight === height;
    return `${format}, size: ${size}, color: ${color}`;
}

addEventListener("message", async ({ data: { width, height, otherURL } }) => {
    const lines = [];
    let other;
    try {
        const tab = await tabs.getCurrent();
        const visible = tabs.captureVisibleTab;
        const named = tabs.captureTab;
        lines.push(`before click: ${await rejected(() => visible(tab.windowId))}`);
        const png = await click(() => visible(tab.windowId));
        lines.push(`after click: ${await describe(png, width, height)}`);
        // A frame painted during a resize can show a different layout even if the size matches again on delivery.
        const pending = visible(tab.windowId);
        internals.resizeWindow(width + 80, height);
        internals.resizeWindow(width, height);
        lines.push(`resized and restored: ${await rejected(() => pending)}`);
        const unchanged = visible(tab.windowId);
        internals.resizeWindow(width, height);
        lines.push(`same size: ${await describe(await unchanged, width, height)}`);
        lines.push(`named tab with activeTab: ${await rejected(() => named(tab.id))}`);
        // The red strip is above the viewport. A document crop needs <all_urls>.
        const rect = { x: 55, y: 25, width: 93, height: 89 };
        lines.push(`document crop with activeTab: ${await rejected(() => visible({ rect }))}`);
        const jpeg = await new Promise((resolve, reject) => {
            chrome.tabs.captureVisibleTab(null, { format: "jpeg", quality: 90 }, image => {
                if (chrome.runtime.lastError) reject(new Error(chrome.runtime.lastError.message));
                else resolve(image);
            });
        });
        lines.push(`callback: ${await describe(jpeg, width, height)}`);
        lines.push(`unknown window: ${await rejected(() => visible(999999))}`);
        lines.push(`bad format: ${await rejected(() => visible({ format: "jpg" }))}`);
        lines.push(`bad quality: ${await rejected(() => visible({ quality: 101 }))}`);

        const permissions = { origins: ["<all_urls>"] };
        lines.push(`granted: ${await click(() => browser.permissions.request(permissions))}`);
        lines.push(`named tab: ${await describe(await named(tab.id), width, height)}`);

        other = await tabs.create({ url: otherURL, active: false, discarded: true });
        const result = await named(other.id).then(
            () => "captured",
            error => error.message
        );
        lines.push(`before first load: ${result}, still discarded: ${(await tabs.get(other.id)).discarded}`);
        await tabs.remove(other.id);
        other = null;

        // A rectangle stays relative to the document even if the page scrolls while the
        // browser is waiting for the extension frame to paint.
        const [timer] = await tabs.executeScript(tab.id, {
            code: "setInterval(() => scrollTo(0, scrollY === 400 ? 0 : 400), 0)",
        });
        const top = await named(tab.id, { rect, scale: 1 });
        lines.push(`document: ${await describe(top, 93, 89)}`);
        const crop = await visible({ rect: { ...rect, y: 730 }, scale: 0.5 });
        lines.push(`half-size crop: ${await describe(crop, 46, 44)}`);
        const zoom = await named({ rect: { ...rect, x: 55.5 }, scale: 2 });
        lines.push(`enlarged crop: ${await describe(zoom, 188, 178)}`);
        const edge = await named(tab.id, { rect: { ...rect, x: -20 } });
        lines.push(`outside document: ${await describe(edge, 93, 89)}`);
        await tabs.executeScript(tab.id, { code: `clearInterval(${timer})` });

        // Hold the page past its top edge. The red strip has moved down in the viewport,
        // but the first row of the document is still red.
        await tabs.executeScript(tab.id, { code: 'internals.wheel(100, 100, 0, -800, true, "ongoing")' });
        const stretched = await named(tab.id, { rect: { ...rect, y: 0 } });
        lines.push(`stretched document: ${await describe(stretched, 93, 89)}`);
        lines.push(`stretched viewport: ${await describe(await visible(tab.windowId), width, height)}`);
        await tabs.executeScript(tab.id, { code: 'internals.wheel(100, 100, 0, 0, true, "ended")' });

        lines.push(`missing height: ${await rejected(() => named(tab.id, { rect: { x: 0, y: 0, width: 10 } }))}`);
        lines.push(`empty crop: ${await rejected(() => visible({ rect: { ...rect, width: 0 } }))}`);
        lines.push(`oversized crop: ${await rejected(() => visible({ rect: { ...rect, width: 100000 } }))}`);
        lines.push(`invalid scale: ${await rejected(() => visible({ scale: "2" }))}`);
        lines.push(`excessive scale: ${await rejected(() => visible({ scale: 1e9 }))}`);

        // A rectangle near the document origin is off screen after scrolling down.
        const addSkippedSection = y =>
            tabs.executeScript(tab.id, {
                code: `
                    new Promise(resolve => {
                        const section = document.createElement("section");
                        section.style.top = "${y}px";
                        section.appendChild(document.createElement("div"));
                        section.addEventListener("contentvisibilityautostatechange", event => {
                            if (event.skipped) resolve();
                        });
                        document.body.appendChild(section);
                    })
                `,
            });
        await tabs.executeScript(tab.id, { code: "scrollTo(0, 4000)" });
        await addSkippedSection(0);
        const skipped = await named(tab.id, { rect: { ...rect, y: 0 }, scale: 1 });
        lines.push(`skipped at top: ${await describe(skipped, 93, 89)}`);

        // Revealing the 300px child of a skipped 40px section extends the document
        // during capture. The crop is entirely beyond the old bottom edge.
        await addSkippedSection(10000);
        const expanded = await named(tab.id, { rect: { ...rect, y: 10100 }, scale: 1 });
        lines.push(`expanded at bottom: ${await describe(expanded, 93, 89)}`);

        const open = async url => {
            const loaded = new Promise(resolve => {
                const listener = (id, info, tab) => {
                    if (info.status !== "complete" || tab.url !== url) return;
                    tabs.onUpdated.removeListener(listener);
                    resolve();
                };
                tabs.onUpdated.addListener(listener);
            });
            other = await tabs.create({ active: false, url });
            await loaded;
            return await tabs.get(other.id);
        };
        const preview = await open(browser.runtime.getURL("preview.html"));
        lines.push(`own page: ${await describe(await named(preview.id), preview.width, preview.height)}`);
        await tabs.remove(preview.id);
        other = null;
        const { width: otherWidth, height: otherHeight } = await open(otherURL);
        // Capture the background page before its first rendering update. Both
        // auto sections need to show their contents for the red child to paint.
        const otherImage = await named(other.id, {
            format: browser.extensionTypes.ImageFormat.JPEG,
            quality: 75,
            scale: 0.5,
        });
        lines.push(`other tab: ${await describe(otherImage, Math.floor(otherWidth / 2), Math.floor(otherHeight / 2))}`);
        // The sample 12px into this crop is the last red row of the 40px strip.
        await tabs.executeScript(other.id, {
            code: "internals.setManualRenderingOpportunities(false); scrollTo(0, 0.75)",
        });
        const fractional = await named(other.id, { rect: { ...rect, y: 27 }, scale: 1 });
        lines.push(`fractional scroll: ${await describe(fractional, 93, 89)}`);
        // Zooming around (100, 100) moves the 40px red strip above the visual viewport.
        // A document crop should still include it, and shouldn't change the viewport.
        await tabs.executeScript(other.id, { code: "scrollTo(0, 0); internals.pinch(100, 100, 1)" });
        const pinched = await named(other.id, { rect: { ...rect, y: 0 }, scale: 1 });
        lines.push(`pinched document: ${await describe(pinched, 93, 89)}`);
        const below = await named(other.id, { rect: { ...rect, y: 40 }, scale: 1 });
        lines.push(`below red strip: ${await describe(below, 93, 89)}`);
        lines.push(`pinched viewport: ${await describe(await named(other.id), otherWidth, otherHeight)}`);
        lines.push(`removed: ${await browser.permissions.remove(permissions)}`);
        lines.push(`after removal: ${await rejected(() => named(other.id))}`);
    } catch (error) {
        lines.push(`error: ${error.message}`);
    } finally {
        if (other) await tabs.remove(other.id);
        parent.postMessage({ lines }, "*");
    }
});
