// Runs the permissions calls that the test that framed this page sends: at once, or from the next click on the page,
// which gives the page user activation.
const post = message => parent.postMessage(message, "*");
const run = async command => {
    let promise;
    try {
        promise = browser.permissions[command.call](command.permissions);
    } catch (error) {
        return { threw: error.name, message: error.message };
    }
    try {
        return { result: await promise };
    } catch (error) {
        return { error: error.message };
    }
};
let commandOnClick = null;
document.addEventListener("click", async () => {
    const command = commandOnClick;
    commandOnClick = null;
    post({ answer: await run(command) });
});
addEventListener("message", async event => {
    if (event.data.onClick) {
        commandOnClick = event.data.command;
        post({ armed: true });
        return;
    }
    post({ answer: await run(event.data.command) });
});
browser.permissions.onAdded.addListener(permissions => post({ event: "onAdded", permissions }));
browser.permissions.onRemoved.addListener(permissions => post({ event: "onRemoved", permissions }));
post({ ready: true });
