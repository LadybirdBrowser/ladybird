onmessage = async ({ data: { frame, canvas } }) => {
    try {
        if (!(frame instanceof VideoFrame)) throw new Error("Expected a VideoFrame");
        const copy = frame.clone();
        frame.close();
        const options = {
            format: "RGBA",
            rect: { x: 32, y: 18, width: 1, height: 1 },
            layout: [{ offset: 4, stride: 8 }],
        };
        const bytes = new Uint8Array(copy.allocationSize(options));
        await copy.copyTo(bytes, options);
        if (bytes[4] < 220 || bytes[5] > 35 || bytes[6] > 35 || bytes[7] !== 255)
            throw new Error(`Unexpected frame bytes: ${bytes}`);
        const gl = canvas.getContext("webgl2");
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, copy);
        const { displayWidth: width, displayHeight: height, timestamp } = copy;
        copy.close();
        gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
        if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE)
            throw new Error("Incomplete framebuffer");
        const pixel = new Uint8Array(4);
        gl.readPixels(32, 18, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
        if (gl.getError() !== gl.NO_ERROR) throw new Error("WebGL upload or readback failed");
        postMessage({ width, height, timestamp, pixel });
    } catch (error) {
        postMessage({ error: String(error) });
    }
};
