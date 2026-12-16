// The popup is transparent, and bigger than it ends up, until a while after it has loaded.
addEventListener("load", () => {
    setTimeout(() => {
        document.getElementById("content").style.cssText = "width: 240px; height: 100px; background: lime";
    }, 500);
});
