// A content script that uses the History and Navigation APIs at document_start, and tells the window that opened the
// page what it saw.
history.replaceState({ fromContentScript: true }, "", location.href);
opener.postMessage(
    {
        script: "history",
        state: history.state,
        entries: navigation.entries().length,
        current: navigation.currentEntry.url === location.href,
    },
    "*"
);
