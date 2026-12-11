// Reports what a page of the extension whose policy allows nothing but its own script loads: files of its own, which
// no policy governs, and a remote script, which its policy blocks. The fragment names the remote script.
(async () => {
    const lines = [];
    const violations = [];
    addEventListener("securitypolicyviolation", event =>
        violations.push(`${event.effectiveDirective} ${event.blockedURI.split("/")[0]}`)
    );
    const outcome = async promise => {
        try {
            await promise;
            return "loaded";
        } catch (error) {
            return error.name;
        }
    };
    lines.push(`fetch() of its own file: ${await outcome(fetch("/war/page.html"))}`);
    const script = document.createElement("script");
    script.src = decodeURIComponent(location.hash.slice(1));
    lines.push(
        `remote script: ${await new Promise(resolve => {
            script.onload = () => resolve("loaded");
            script.onerror = () => resolve("error");
            document.head.appendChild(script);
        })}`
    );
    // NB: Violations are reported in a task of their own.
    await new Promise(resolve => setTimeout(resolve, 0));
    for (const violation of violations) lines.push(`violation: ${violation}`);
    parent.postMessage(lines, "*");
})();
