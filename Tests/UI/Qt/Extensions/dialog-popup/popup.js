const accepted = confirm("Continue?");
addEventListener("load", () => {
    document.title = accepted ? "Accepted" : "Canceled";
});
