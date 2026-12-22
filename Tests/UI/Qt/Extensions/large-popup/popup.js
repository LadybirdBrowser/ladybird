const panel = document.querySelector("main");
const button = document.querySelector("button");
panel.addEventListener("scroll", () => {
    if (button.getBoundingClientRect().bottom <= innerHeight) document.title = "Reached end";
});
