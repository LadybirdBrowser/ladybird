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
    const [r, g, b] = context.getImageData(12, 12, 1, 1).data;
    const color = r > 240 && g < 15 && b < 15 ? "red" : b > 240 && r < 15 && g < 15 ? "blue" : "other";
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
        lines.push(`named tab with activeTab: ${await rejected(() => named(tab.id))}`);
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
        const otherImage = await named(other.id, { format: "jpeg", quality: 25 });
        lines.push(`other tab: ${await describe(otherImage, otherWidth, otherHeight)}`);
        lines.push(`removed: ${await browser.permissions.remove(permissions)}`);
        lines.push(`after removal: ${await rejected(() => named(other.id))}`);
    } catch (error) {
        lines.push(`error: ${error.message}`);
    } finally {
        if (other) await tabs.remove(other.id);
        parent.postMessage({ lines }, "*");
    }
});
