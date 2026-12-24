// A GIF that loops forever, with 20ms for each frame, which only changes one pixel.
function animatedImageURL(frameCount, width = 1, height = 1) {
    const word = value => [value & 0xff, value >> 8];
    const bytesOf = text => [...text].map(character => character.charCodeAt(0));
    const bytes = [...bytesOf("GIF89a"), ...word(width), ...word(height), 0x80, 0, 0, 255, 0, 0, 0, 128, 0];
    bytes.push(0x21, 0xff, 11, ...bytesOf("NETSCAPE2.0"), 3, 1, 0, 0, 0);
    for (let i = 0; i < frameCount; ++i) {
        bytes.push(0x21, 0xf9, 4, 0, 2, 0, 0, 0);
        bytes.push(0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0);
        bytes.push(2, 2, i % 2 ? 0x4c : 0x44, 1, 0);
    }
    bytes.push(0x3b);
    return `data:image/gif;base64,${btoa(String.fromCharCode(...bytes))}`;
}
