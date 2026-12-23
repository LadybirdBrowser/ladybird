onmessage = ({ data: frame }) => {
    const context = new OffscreenCanvas(2, 2).getContext("2d");
    context.drawImage(frame, 0, 0);
    const format = frame.format;
    frame.close();
    postMessage(`${format} ${context.getImageData(0, 0, 1, 1).data}`);
};
