// A content script of the page's world that runs at document_end, and tells the window that framed the page what the
// scripts of the page and of both worlds saw.
document.documentElement.dataset.order += "main-end";
parent.postMessage(
    {
        mainWorld: {
            order: document.documentElement.dataset.order,
            mainWorldSaw: window.mainWorldSaw,
            pageSaw: window.pageSaw,
        },
    },
    "*"
);
