function paintCanvas(canvas, color) {
    const context = canvas.getContext("2d");
    context.fillStyle = color;
    context.fillRect(0, 0, canvas.width, canvas.height);
}

async function playCanvas(stream) {
    const video = document.createElement("video");
    video.muted = true;
    document.body.append(video);
    video.srcObject = stream;
    await video.play();
    return video;
}

async function checkCanvasPicture(video, color, width = 64, height = 36) {
    const probe = document.createElement("canvas");
    probe.width = probe.height = 1;
    const context = probe.getContext("2d", { willReadFrequently: true });
    const showsPicture = () => {
        if (video.videoWidth !== width || video.videoHeight !== height || !video.currentTime) return false;
        context.drawImage(video, 0, 0, 1, 1);
        const [red, green, blue, alpha] = context.getImageData(0, 0, 1, 1).data;
        if (!alpha) return false;
        if (color === "red") return red > 230 && green < 25 && blue < 25;
        if (color === "blue") return red < 25 && green < 25 && blue > 230;
        return red < 25 && green < 25 && blue < 25;
    };
    if (!(await waitForCondition(showsPicture)))
        throw new Error(`The video never showed ${color} at ${width}x${height}`);
    println(`playing ${color} at ${width}x${height}`);
}
