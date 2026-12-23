const canvas = new OffscreenCanvas(1, 1);
const context = canvas.getContext("2d", { colorSpace: "display-p3" });
context.fillStyle = "color(display-p3 0.8 0.3 0.2)";
context.fillRect(0, 0, 1, 1);

async function copy(source) {
    const frame = new VideoFrame(source, { timestamp: 0 });
    const bytes = new Uint8Array(4);
    await frame.copyTo(bytes, { format: "RGBA" });
    frame.close();
    return [source.constructor.name, bytes];
}

(async () => {
    postMessage([await copy(canvas), await copy(canvas.transferToImageBitmap())]);
})().catch(error => postMessage([["error", String(error)]]));
