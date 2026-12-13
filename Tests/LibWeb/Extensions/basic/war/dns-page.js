// Reports what dns.resolve() answers for addresses and for names that need no server, and what it refuses.
(async () => {
    const lines = [];
    const resolve = async (...args) =>
        lines.push(`resolve(${JSON.stringify(args).slice(1, -1)}): ${await describe(browser.dns.resolve(...args))}`);

    lines.push(`chrome.dns.resolve: ${typeof chrome.dns.resolve}`);
    await resolve("127.0.0.1");
    await resolve("::1", ["canonical_name"]);
    await resolve("[::1]", []);
    await resolve("127.0.0.1", ["disable_ipv4"]);
    await resolve("name.dns.localhost", ["disable_ipv6"]);
    await resolve("name.dns.localhost", ["disable_ipv4"]);
    await resolve("Name.DNS.localhost", ["canonical_name", "disable_ipv6"]);
    await resolve("name.dns.localhost", ["disable_ipv4", "disable_ipv6"]);
    await resolve("name.dns.localhost", ["offline"]);
    await resolve("name.dns.localhost", ["nothing"]);
    await resolve("name.dns.localhost", "bypass_cache");
    await resolve("user@name.dns.localhost");
    await resolve("name.dns.localhost:8080");
    await resolve("a b");
    await resolve("");
    lines.push(`a name of 254 bytes: ${await describe(browser.dns.resolve("a".repeat(254)))}`);
    await resolve(1);
    await resolve();
    lines.push(
        `with a callback: ${await new Promise(resolve => chrome.dns.resolve("127.0.0.1", record => resolve(JSON.stringify(record))))}`
    );

    parent.postMessage(lines, "*");
})();
