addEventListener("load", () => {
    parent.postMessage(
        {
            backgroundImage: getComputedStyle(document.body).backgroundImage,
            content: getComputedStyle(document.body, "::before").content,
            script: "__MSG_price__",
        },
        "*"
    );
});
