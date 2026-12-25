// Registers and unregisters user scripts as the test asks, and answers with what each call gave.
const registered = new Map();
addEventListener("message", async event => {
    const { command, name, options } = event.data;
    let answer;
    try {
        if (command === "register") {
            registered.set(name, await browser.userScripts.register(options));
            answer = "registered";
        } else if (command === "unregister") {
            answer = `unregistered: ${await registered.get(name).unregister()}`;
        }
    } catch (error) {
        answer = `error: ${error.message}`;
    }
    parent.postMessage({ answer }, "*");
});
parent.postMessage({ ready: true, apiScript: browser.runtime.getManifest().user_scripts.api_script }, "*");
