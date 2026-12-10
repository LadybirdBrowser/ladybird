const customDnsSettings = document.querySelector("#custom-dns-settings");
const dnsForciblyEnabled = document.querySelector("#dns-forcibly-enabled");
const dnsProxyNote = document.querySelector("#dns-proxy-note");

const dnsUpstream = document.querySelector("#dns-upstream");
const dnsType = document.querySelector("#dns-type");
const dnsServer = document.querySelector("#dns-server");
const dnsServerStatus = document.querySelector("#dns-server-status");
const dnsPortRow = document.querySelector("#dns-port-row");
const dnsPort = document.querySelector("#dns-port");
const dnsPathRow = document.querySelector("#dns-path-row");
const dnsPath = document.querySelector("#dns-path");
const dnssecToggle = document.querySelector("#dnssec-toggle");
const dnsExceptions = document.querySelector("#dns-exceptions");

const DNS_DEFAULT_PORTS = { udp: 53, tls: 853, https: 443 };
const DNS_DEFAULT_PATH = "/dns-query";

// Detection tries up to four transports for a few seconds each.
const DNS_DETECTION_TIMEOUT_MS = 30000;

let DNS_SETTINGS = {};

// Track the previous type so switching transports preserves custom ports.
let dnsTypeOfPort = "udp";

// The type that the fields were last laid out for.
let shownDnsType = "auto";

// The detection whose answer is awaited, as { id, server, port }.
let pendingDnsDetection = null;
let nextDnsDetectionId = 0;

// Whether the fields still show the saved server, and not something entered since.
let dnsFieldsAreSaved = false;

// Parses "HOST", "HOST:PORT", "[IPV6]:PORT" or a bare IPv6 address. A port of 0 means none was given.
function parseDnsAuthority(authority) {
    let server = authority;
    let port = "";

    const bracketed = /^\[([^\]]+)\](?::(\d+))?$/.exec(authority);
    if (bracketed) {
        server = bracketed[1];
        port = bracketed[2] || "";
    } else if (authority.split(":").length === 2) {
        [server, port] = authority.split(":");
    }

    if (!/^[^\s\/\[\]#?@]+$/.test(server) || !/^\d{0,5}$/.test(port) || Number(port) > 65535) {
        return null;
    }

    // A name in another script is looked up by its ASCII form.
    if (!server.includes(":")) {
        server = URL.parse(`https://${server}`)?.hostname;
        if (!server) {
            return null;
        }
    }
    return { server, port: Number(port) };
}

// Returns the path, with its query, as it goes in a request: with whatever cannot go there as it is percent-encoded.
// Returns null for what is no path.
function normalizeDnsPath(path) {
    if (!path.startsWith("/") || path.includes("#")) {
        return null;
    }
    const url = URL.parse(`https://dns.invalid${path}`);
    return url && url.pathname + url.search;
}

// Parses a server given as one string. A scheme names the transport to use; without one, the type is null and the
// transport is for detection to find.
function parseDnsServer(text) {
    const explicit = /^(udp|tls|https):\/\/([^\/]*)(\/[^#\s]*)?$/i.exec(text);
    if (!explicit) {
        const authority = parseDnsAuthority(text);
        return authority && { type: null, ...authority };
    }

    const type = explicit[1].toLowerCase();
    const authority = parseDnsAuthority(explicit[2]);
    if (!authority || (type !== "https" && (explicit[3] || "/") !== "/")) {
        return null;
    }

    const parsed = { type, server: authority.server, port: authority.port || DNS_DEFAULT_PORTS[type] };
    if (type === "https") {
        parsed.path = normalizeDnsPath(explicit[3] || DNS_DEFAULT_PATH);
        if (!parsed.path) {
            return null;
        }
    }
    return parsed;
}

function showDnsServerStatus(text) {
    dnsServerStatus.textContent = text || "";
    dnsServerStatus.classList.toggle("hidden", !text);
}

function formatDnsServer({ type, server, port, path }) {
    const host = server.includes(":") ? `[${server}]` : server;
    const portSuffix = port === DNS_DEFAULT_PORTS[type] ? "" : `:${port}`;
    return `${type}://${host}${portSuffix}${type === "https" ? path || DNS_DEFAULT_PATH : ""}`;
}

// Shows a server in the fields of its type, or as a URL in the one field of "Auto".
function showDnsServer(server, isAuto) {
    dnsType.value = isAuto ? "auto" : server.type;
    dnsServer.value = isAuto && server.server ? formatDnsServer(server) : server.server;
    dnsPort.value = server.port;
    dnsPath.value = server.path || DNS_DEFAULT_PATH;
    dnsTypeOfPort = server.type;
    shownDnsType = dnsType.value;
    dnsFieldsAreSaved = true;
    showDnsFieldsOfType();
}

function showDnsFieldsOfType() {
    const isAuto = dnsType.value === "auto";
    dnsServer.placeholder = isAuto ? "dns.example or tls://dns.example" : "";
    dnsPort.placeholder = DNS_DEFAULT_PORTS[dnsType.value] || "";
    dnsPortRow.classList.toggle("hidden", isAuto);
    dnsPathRow.classList.toggle("hidden", dnsType.value !== "https");
}

function loadSettings(settings) {
    if (!Object.hasOwn(settings, "dnsSettings")) {
        return;
    }

    DNS_SETTINGS = settings.dnsSettings || {};
    loadDnsSettings();
}

function loadDnsSettings() {
    // Keep what is being detected in the field until detection settles.
    if (!pendingDnsDetection) {
        dnsUpstream.value = DNS_SETTINGS.mode || "system";
        if (dnsUpstream.value === "custom") {
            showDnsServer(DNS_SETTINGS, DNS_SETTINGS.auto);
            dnssecToggle.checked = DNS_SETTINGS.dnssec;
        } else {
            showDnsServer({ type: "udp", server: "", port: "" }, true);
            dnssecToggle.checked = false;
        }
        showDnsServerStatus();
    }
    customDnsSettings.classList.toggle("hidden", dnsUpstream.value !== "custom");
    dnsExceptions.value = (DNS_SETTINGS.exceptions || []).join(", ");

    dnsForciblyEnabled.classList.toggle("hidden", !DNS_SETTINGS.forciblyEnabled);
    for (const control of [dnsUpstream, dnsType, dnsServer, dnsPort, dnsPath, dnssecToggle]) {
        control.disabled = !!DNS_SETTINGS.forciblyEnabled;
    }

    const proxy = DNS_SETTINGS.proxy;

    if (proxy) {
        dnsProxyNote.textContent = proxy.resolvesAllHostnames
            ? `The proxy at ${proxy.server} resolves hostnames itself, so these settings do not apply to web requests and DNSSEC cannot be validated.`
            : `The proxy at ${proxy.server} resolves hostnames itself, so these settings do not apply to requests sent through it and DNSSEC cannot be validated for them.`;
        dnsProxyNote.classList.remove("hidden");

        if (proxy.resolvesAllHostnames) {
            dnssecToggle.checked = false;
            dnssecToggle.disabled = true;
        }
    } else {
        dnsProxyNote.classList.add("hidden");
    }
}

function saveDnsServer(server, isAuto) {
    // Settings that end up unchanged are not loaded again.
    showDnsServer(server, isAuto);
    sendDnsServer(server, isAuto);
}

function sendDnsServer(server, isAuto) {
    const settings = {
        mode: "custom",
        ...server,
        auto: isAuto,
        // Keep the saved DNSSEC setting while the proxy makes it inapplicable.
        dnssec: DNS_SETTINGS.proxy?.resolvesAllHostnames ? !!DNS_SETTINGS.dnssec : dnssecToggle.checked,
    };
    ladybird.sendMessage("setDNSSettings", settings);

    // These are the saved settings from here on, and not only once the answer to that says so, so that what changes
    // before then starts from them.
    DNS_SETTINGS = { ...DNS_SETTINGS, ...settings };
}

function savedDnsServer() {
    const server = { type: DNS_SETTINGS.type, server: DNS_SETTINGS.server, port: DNS_SETTINGS.port };
    if (server.type === "https") {
        server.path = DNS_SETTINGS.path;
    }
    return server;
}

function detectDnsServer(server, port) {
    const detection = { id: nextDnsDetectionId++, server, port };
    pendingDnsDetection = detection;
    showDnsServerStatus("Looking for the best way to reach this server…");
    ladybird.sendMessage("detectDNSServer", detection);

    setTimeout(() => {
        if (pendingDnsDetection === detection) {
            loadDetectedDnsServer({ asked: detection });
        }
    }, DNS_DETECTION_TIMEOUT_MS);
}

function loadDetectedDnsServer({ asked, detected }) {
    if (asked.id !== pendingDnsDetection?.id) {
        return;
    }
    pendingDnsDetection = null;

    if (!detected) {
        showDnsServerStatus(`Could not reach a DNS server at ${dnsServer.value.trim()} over TLS, HTTPS or UDP.`);
        return;
    }

    showDnsServerStatus();
    saveDnsServer(detected, true);
}

function forgetPendingDnsDetection() {
    pendingDnsDetection = null;
    dnsFieldsAreSaved = false;
    showDnsServerStatus();
}

function updateDnsSettings() {
    forgetPendingDnsDetection();
    showDnsFieldsOfType();

    const text = dnsServer.value.trim();
    if (dnsUpstream.value !== "custom" || text.length === 0) {
        return;
    }

    // A server given as a URL says all there is to say about it, whichever type is selected.
    const parsed = parseDnsServer(text);
    if (parsed?.type) {
        saveDnsServer(parsed, dnsType.value === "auto");
        return;
    }

    if (dnsType.value === "auto") {
        if (parsed) {
            detectDnsServer(parsed.server, parsed.port);
        } else {
            showDnsServerStatus("Enter a hostname or address, or a tls://, https:// or udp:// URL.");
        }
        return;
    }

    // The port of another type is only kept if it was not that type's default.
    const defaultPort = DNS_DEFAULT_PORTS[dnsType.value];
    if (
        (dnsPort.value | 0) === 0 ||
        (dnsType.value !== dnsTypeOfPort && (dnsPort.value | 0) === DNS_DEFAULT_PORTS[dnsTypeOfPort])
    ) {
        dnsPort.value = defaultPort;
    }
    dnsTypeOfPort = dnsType.value;

    // A port given along with the host is the one to use.
    if (parsed?.port) {
        dnsPort.value = parsed.port;
    }

    dnsPath.value = normalizeDnsPath(dnsPath.value) || DNS_DEFAULT_PATH;

    const server = { type: dnsType.value, server: parsed ? parsed.server : text, port: dnsPort.value | 0 };
    if (dnsType.value === "https") {
        server.path = dnsPath.value;
    }
    saveDnsServer(server, false);
}

dnsUpstream.addEventListener("change", () => {
    customDnsSettings.classList.toggle("hidden", dnsUpstream.value !== "custom");

    if (dnsUpstream.value === "custom") {
        updateDnsSettings();
    } else {
        pendingDnsDetection = null;
        ladybird.sendMessage("setDNSSettings", { mode: "system" });
    }
});

dnsType.addEventListener("change", () => {
    const isSaved = DNS_SETTINGS.mode === "custom" && !pendingDnsDetection && dnsFieldsAreSaved;

    // "Auto" is another way to enter the same server, so switching to or from it leaves the server as it is.
    if (dnsType.value === "auto" && isSaved) {
        saveDnsServer(savedDnsServer(), true);
        return;
    }
    if (shownDnsType === "auto" && isSaved) {
        const saved = savedDnsServer();
        dnsServer.value = saved.server;
        dnsPort.value = saved.port;
        dnsPath.value = saved.path || DNS_DEFAULT_PATH;
        dnsTypeOfPort = saved.type;
    }
    shownDnsType = dnsType.value;
    updateDnsSettings();
});

// An answer for what the field held before must not replace what is being entered.
dnsServer.addEventListener("input", forgetPendingDnsDetection);
dnsPort.addEventListener("input", forgetPendingDnsDetection);
dnsPath.addEventListener("input", forgetPendingDnsDetection);

dnsServer.addEventListener("change", updateDnsSettings);
dnsPort.addEventListener("change", updateDnsSettings);
dnsPath.addEventListener("change", updateDnsSettings);

dnsExceptions.addEventListener("change", () => {
    ladybird.sendMessage("setDNSExceptions", dnsExceptions.value.split(/[\s,]+/));
});

dnssecToggle.addEventListener("change", () => {
    if (DNS_SETTINGS.mode !== "custom") {
        return;
    }
    // The fields hold what is being detected, and the saved server keeps them until detection settles.
    if (pendingDnsDetection) {
        sendDnsServer(savedDnsServer(), !!DNS_SETTINGS.auto);
    } else {
        saveDnsServer(savedDnsServer(), !!DNS_SETTINGS.auto);
    }
});

document.addEventListener("WebUIMessage", event => {
    if (event.detail.name === "loadSettings") {
        loadSettings(event.detail.data);
    } else if (event.detail.name === "loadDetectedDNSServer") {
        loadDetectedDnsServer(event.detail.data);
    }
});
