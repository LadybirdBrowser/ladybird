async function openBlueCamera() {
    await internals.setPermission("camera", "granted");
    const devices = await navigator.mediaDevices.enumerateDevices();
    const camera = devices.find(device => device.label === "Second synthetic camera");
    // Neither chroma plane starts at a 64-byte boundary in the camera buffer.
    return navigator.mediaDevices.getUserMedia({
        video: { deviceId: { exact: camera.deviceId }, width: 318, height: 178 },
    });
}

async function playBlueCamera(video, stream) {
    video.srcObject = stream;
    await video.play();
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 1;
    const context = canvas.getContext("2d", { willReadFrequently: true });
    const showsBlue = () => {
        if (!video.videoWidth || !video.currentTime) return false;
        context.drawImage(video, 0, 0, 1, 1);
        const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;
        return blue > red + 60 && blue > green + 60;
    };
    if (!(await waitForCondition(showsBlue))) throw new Error("the video never showed blue");
    println(`playing blue at ${video.videoWidth}x${video.videoHeight}`);
}
