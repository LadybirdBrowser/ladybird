addEventListener("keydown", event => {
    if (event.key === "d") document.getElementById("date").showPicker();
});
const file = document.getElementById("file");
let cancellations = 0;
document.querySelector("button").addEventListener("click", () => file.click());
file.addEventListener("cancel", () => {
    document.title = `Canceled ${++cancellations}`;
});
file.addEventListener("change", () => {
    if (confirm("Use this file?")) document.title = file.files[0].name;
});

// The popup is transparent, and bigger than it ends up, until a while after it has loaded.
addEventListener("load", () => {
    setTimeout(() => {
        document.getElementById("content").style.cssText = "width: 240px; height: 100px; background: lime";
    }, 500);
});
