const gl = document.createElement("canvas").getContext("webgl2");
gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());

function printTexture(
    label,
    source,
    { format = gl.RGBA, type = gl.UNSIGNED_BYTE, premultiply = false, flip = false, subImage = false, rows = 3 } = {}
) {
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, premultiply);
    gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, flip);
    if (subImage) {
        gl.texImage2D(gl.TEXTURE_2D, 0, format, source.width, source.height, 0, format, type, null);
        gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, format, type, source);
    } else {
        gl.texImage2D(gl.TEXTURE_2D, 0, format, format, type, source);
    }
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
    const pixels = new Uint8Array(rows * 4);
    gl.readPixels(0, 0, 1, rows, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    const error = gl.getError();
    if (error) throw new Error(label + " GL error " + error);
    if (type === gl.UNSIGNED_SHORT_5_6_5) {
        // Backends differ in how they round when they expand 5 or 6 bits to 8, so print the bits.
        const levels = [31, 63, 31, 255];
        pixels.forEach((value, i) => (pixels[i] = Math.round((value * levels[i % 4]) / 255)));
    }
    println(label + ": " + Array.from({ length: rows }, (_, i) => pixels.subarray(i * 4, i * 4 + 4)).join(" | "));
    gl.deleteTexture(texture);
}

function imageDataWithAlpha() {
    const data = new ImageData(4, 4);
    for (let y = 0; y < 4; ++y) {
        for (let x = 0; x < 4; ++x) data.data.set([200, 100, 50, [0, 128, 255, 0][y]], (y * 4 + x) * 4);
    }
    return data;
}
