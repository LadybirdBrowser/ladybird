// NB: The script goes into the local files of every test that runs meanwhile, so it only acts in the frames of its own.
if (window.name === "content-script-local-file-frames") {
    document.documentElement.dataset.contentScript = "ran";
}
