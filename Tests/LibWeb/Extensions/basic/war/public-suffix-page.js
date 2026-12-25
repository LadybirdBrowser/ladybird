// Reports what the publicSuffix API tells of hostnames, and that the APIs that the extension has permissions for but
// the browser does not have are missing, so that the extension can tell.
const lines = [];
const report = line => lines.push(line);
const describe = callback => {
    try {
        return JSON.stringify(callback());
    } catch (error) {
        return `error: ${error.message}`;
    }
};
const { isKnownSuffix, getKnownSuffix, getDomain } = browser.publicSuffix;

report(`chrome.publicSuffix: ${typeof chrome.publicSuffix.getDomain}`);
report(`browser.declarativeNetRequest: ${typeof browser.declarativeNetRequest}`);
for (const hostname of ["com", "COM", "co.uk", "foo.co.uk", "github.io", "foo.github.io", "localhost", "192.168.2.1"])
    report(`isKnownSuffix(${hostname}): ${describe(() => isKnownSuffix(hostname))}`);
for (const hostname of ["foo.com", "www.example.co.uk", "foo.github.io", "localhost", "[::1]"])
    report(`getKnownSuffix(${hostname}): ${describe(() => getKnownSuffix(hostname))}`);
for (const hostname of ["sub.domain.com", "www.mail.example.co.uk", "co.uk", "github.io", "localhost", "192.168.2.1"])
    report(`getDomain(${hostname}): ${describe(() => getDomain(hostname))}`);
for (const [hostname, options] of [
    ["foo.sub.localhost", { allowUnknownSuffix: true }],
    ["localhost", { allowUnknownSuffix: true }],
    ["localhost", { allowUnknownSuffix: true, allowPlainSuffix: true }],
    ["co.uk", { allowPlainSuffix: true }],
    ["192.168.2.1", { allowIPAddress: true }],
    ["[::1]", { allowIPAddress: true }],
    ["www.example.com", { encoding: "display" }],
    ["www.bücher.de", { encoding: "punycode" }],
    ["www.xn--bcher-kva.de", { encoding: "display" }],
    ["www.xn--80ak6aa92e.com", { encoding: "display" }],
    ["bücher.localhost", { allowUnknownSuffix: true, encoding: "display" }],
    ["www.example.com", { encoding: "ascii" }],
])
    report(`getDomain(${hostname}, ${JSON.stringify(options)}): ${describe(() => getDomain(hostname, options))}`);
for (const hostname of ["", "*.com", "%2A.com", "a b.com", "::1"])
    report(`getDomain(${JSON.stringify(hostname)}): ${describe(() => getDomain(hostname))}`);
// NB: A domain is at most 253 bytes long, less the dot of the root that it may end with.
for (const [length, rootDot] of [
    [253, ""],
    [254, ""],
    [253, "."],
]) {
    const hostname = `${"a.".repeat(125)}com`.padStart(length, "b") + rootDot;
    let result;
    try {
        result = getDomain(hostname);
    } catch {
        result = "invalid";
    }
    report(`getDomain() of ${hostname.length} bytes: ${result}`);
}
parent.postMessage(lines, "*");
