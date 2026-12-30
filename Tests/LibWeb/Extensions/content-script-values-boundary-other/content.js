if (location.search.includes(new URL(browser.runtime.getURL("/")).host)) {
    addEventListener(
        "probe",
        event => {
            const value = event.detail;
            document.documentElement.dataset.other = `${typeof value} ${JSON.stringify(value)}`;
            if (typeof value !== "object" || value === null) return;
            document.documentElement.dataset.other += ` ${value instanceof Object}`;
            value.fromOther = 1;
        },
        true
    );
}
