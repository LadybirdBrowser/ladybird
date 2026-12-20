async function checkPlaybackWithPausedPreview(otherTrack) {
    internals.setAutoplayPolicy("allow-audio-and-video");

    const canvas = document.createElement("canvas");
    canvas.width = 64;
    canvas.height = 36;
    const context = canvas.getContext("2d");
    let color = "red";
    const draw = () => {
        context.fillStyle = color;
        context.fillRect(0, 0, canvas.width, canvas.height);
    };

    const probe = document.createElement("canvas");
    probe.width = probe.height = 1;
    const pixels = probe.getContext("2d", { willReadFrequently: true });
    const shown = video => {
        if (!video.videoWidth) return;
        pixels.drawImage(video, 0, 0, 1, 1);
        const [red, green, blue] = pixels.getImageData(0, 0, 1, 1).data;
        if (red > 180 && green < 80 && blue < 80) return "red";
        if (blue > 180 && green < 80 && red < 80) return "blue";
        if (green > 180 && red < 80 && blue < 80) return "lime";
    };
    const waitFor = async (condition, description) => {
        const deadline = performance.now() + 15000;
        while (!condition()) {
            if (performance.now() > deadline) throw new Error(description);
            await new Promise(resolve => setTimeout(resolve, 10));
        }
    };
    const play = async track => {
        const video = document.createElement("video");
        video.muted = true;
        document.body.append(video);
        video.srcObject = new MediaStream([track]);
        await video.play();
        await waitFor(() => shown(video) === "red", "the video never showed red");
        return video;
    };

    draw();
    const [track] = canvas.captureStream().getVideoTracks();
    let changing = false;
    const drawing = setInterval(() => {
        if (changing) color = color === "red" ? "blue" : "red";
        draw();
    }, 25);
    try {
        const [preview, video] = await Promise.all([play(track), otherTrack(track).then(play)]);
        preview.pause();

        // Count changes that reached the display. They must outnumber the slots in the picture pool.
        let previous = "red";
        let changes = 0;
        changing = true;
        await waitFor(() => {
            const current = shown(video);
            if (current && current !== previous) {
                ++changes;
                previous = current;
            }
            return changes > 32;
        }, "the video stopped following the canvas");

        changing = false;
        color = "lime";
        await waitFor(() => shown(video) === "lime", "the video never showed green");
        println(`the preview stayed paused: ${preview.paused}`);
        println("the other video kept following the canvas");
    } finally {
        clearInterval(drawing);
        track.stop();
    }
}
