const customDnsSettings = document.querySelector("#custom-dns-settings");
const dnsForciblyEnabled = document.querySelector("#dns-forcibly-enabled");
const dnsProxyNote = document.querySelector("#dns-proxy-note");

const dnsUpstream = document.querySelector("#dns-upstream");
const dnsType = document.querySelector("#dns-type");
const dnsServer = document.querySelector("#dns-server");
const dnsPort = document.querySelector("#dns-port");
const dnsPathRow = document.querySelector("#dns-path-row");
const dnsPath = document.querySelector("#dns-path");
const dnssecToggle = document.querySelector("#dnssec-toggle");

const DNS_DEFAULT_PORTS = { udp: "53", tls: "853", https: "443" };
const DNS_DEFAULT_PATH = "/dns-query";

let DNS_SETTINGS = {};

// Track the previous type so switching transports preserves custom ports.
let dnsTypeOfPort = "udp";

function loadSettings(settings) {
    if (!Object.hasOwn(settings, "dnsSettings")) {
        return;
    }

    DNS_SETTINGS = settings.dnsSettings || {};
    loadDnsSettings();
}

function loadDnsSettings() {
    dnsUpstream.value = DNS_SETTINGS.mode || "system";

    if (dnsUpstream.value === "custom") {
        dnsType.value = DNS_SETTINGS.type;
        dnsServer.value = DNS_SETTINGS.server;
        dnsPort.value = DNS_SETTINGS.port;
        dnsPath.value = DNS_SETTINGS.path || DNS_DEFAULT_PATH;
        dnssecToggle.checked = DNS_SETTINGS.dnssec;

        customDnsSettings.classList.remove("hidden");
    } else {
        dnsType.value = "udp";
        dnsServer.value = "";
        dnsPort.value = "53";
        dnsPath.value = DNS_DEFAULT_PATH;
        dnssecToggle.checked = false;

        customDnsSettings.classList.add("hidden");
    }

    dnsTypeOfPort = dnsType.value;
    dnsPort.placeholder = DNS_DEFAULT_PORTS[dnsType.value];
    dnsPathRow.classList.toggle("hidden", dnsType.value !== "https");

    if (DNS_SETTINGS.forciblyEnabled) {
        dnsForciblyEnabled.classList.remove("hidden");

        dnsUpstream.disabled = true;
        dnsType.disabled = true;
        dnsServer.disabled = true;
        dnsPort.disabled = true;
        dnsPath.disabled = true;
        dnssecToggle.disabled = true;
    } else {
        dnsForciblyEnabled.classList.add("hidden");

        dnsUpstream.disabled = false;
        dnsType.disabled = false;
        dnsServer.disabled = false;
        dnsPort.disabled = false;
        dnsPath.disabled = false;
        dnssecToggle.disabled = false;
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

dnsUpstream.addEventListener("change", () => {
    if (dnsUpstream.value === "custom") {
        customDnsSettings.classList.remove("hidden");

        if (dnsServer.value.length !== 0 && dnsPort.value.length !== 0) {
            updateDnsSettings();
        }
    } else {
        customDnsSettings.classList.add("hidden");
        ladybird.sendMessage("setDNSSettings", { mode: "system" });
    }
});

function updateDnsSettings() {
    if (dnsUpstream.value !== "custom") {
        return;
    }

    if (/^https:\/\//i.test(dnsServer.value.trim())) {
        const url = URL.parse(dnsServer.value.trim());
        if (url) {
            dnsType.value = "https";
            dnsServer.value = url.hostname;
            dnsPort.value = url.port || DNS_DEFAULT_PORTS.https;
            dnsPath.value = url.pathname;
            dnsTypeOfPort = "https";
        }
    }

    dnsPort.placeholder = DNS_DEFAULT_PORTS[dnsType.value];
    dnsPathRow.classList.toggle("hidden", dnsType.value !== "https");

    if (
        (dnsPort.value || 0) === 0 ||
        (dnsType.value !== dnsTypeOfPort && dnsPort.value === DNS_DEFAULT_PORTS[dnsTypeOfPort])
    ) {
        dnsPort.value = dnsPort.placeholder;
    }
    dnsTypeOfPort = dnsType.value;

    if (!dnsPath.value.startsWith("/")) {
        dnsPath.value = DNS_DEFAULT_PATH;
    }

    const settings = {
        mode: "custom",
        type: dnsType.value,
        server: dnsServer.value,
        port: dnsPort.value | 0,
        // Keep the saved DNSSEC setting while the proxy makes it inapplicable.
        dnssec: DNS_SETTINGS.proxy?.resolvesAllHostnames ? !!DNS_SETTINGS.dnssec : dnssecToggle.checked,
    };
    if (dnsType.value === "https") {
        settings.path = dnsPath.value;
    }
    ladybird.sendMessage("setDNSSettings", settings);
}

dnsServer.addEventListener("change", updateDnsSettings);
dnsPort.addEventListener("change", updateDnsSettings);
dnsPath.addEventListener("change", updateDnsSettings);
dnsType.addEventListener("change", updateDnsSettings);
dnssecToggle.addEventListener("change", updateDnsSettings);

document.addEventListener("WebUIMessage", event => {
    if (event.detail.name === "loadSettings") {
        loadSettings(event.detail.data);
    }
});
