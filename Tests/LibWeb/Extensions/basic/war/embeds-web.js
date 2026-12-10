// Embeds the web page that the fragment names, and reports which processes host the frames of this page.
const iframe = document.createElement("iframe");
iframe.addEventListener("load", () => {
    parent.postMessage(internals.dumpSiteIsolationProcessTree().trimEnd(), "*");
});
iframe.src = decodeURIComponent(location.hash.substring(1));
document.documentElement.appendChild(iframe);
