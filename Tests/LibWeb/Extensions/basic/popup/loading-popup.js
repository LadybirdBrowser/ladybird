// A popup that shows no content, and does not finish loading before the image in its fragment does. The page that a
// popup redirects to asks for the image with a query, so that the test can tell when that page has taken over.
function loadImage(query = "") {
    const image = document.createElement("img");
    image.src = decodeURIComponent(location.hash.substring(1)) + query;
    document.body.append(image);
}

// The test closes the popup through the page that it framed.
const closer = new BroadcastChannel(`loading-popup${location.hash}`);
closer.onmessage = () => close();

const redirect = () => (location.href = `loading-popup.html?background${location.hash}`);

switch (location.search) {
    case "?redirect-once-loaded":
        addEventListener("load", redirect);
        break;
    case "?redirect-once-painted":
        // The page paints content in the frame that it starts to go to the next page in, before the navigation starts.
        loadImage();
        requestAnimationFrame(() => {
            document.body.append("content");
            redirect();
        });
        break;
    case "?paint-while-redirecting":
        // The page first paints content once the navigation has started, and then keeps the next page from taking its
        // place for a second.
        addEventListener("beforeunload", () =>
            setTimeout(() => {
                document.body.append("content");
                requestAnimationFrame(() =>
                    setTimeout(() => {
                        const end = performance.now() + 1000;
                        while (performance.now() < end);
                    }, 0)
                );
            }, 0)
        );
        requestAnimationFrame(redirect);
        break;
    case "?background":
        document.documentElement.style.background = "lime";
        loadImage("?redirected");
        break;
    default:
        loadImage();
}
