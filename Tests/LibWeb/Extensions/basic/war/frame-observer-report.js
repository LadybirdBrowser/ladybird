addEventListener("load", () => {
    lines.push(`frames: ${frames.length}`);
    parent.postMessage(lines, "*");
});
