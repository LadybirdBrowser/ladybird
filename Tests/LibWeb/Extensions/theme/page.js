addEventListener("message", async ({ data: { otherTab, step } }) => {
    const lines = [];
    try {
        const { theme, tabs } = browser;
        const one = (await tabs.getCurrent()).windowId;
        const two = (await tabs.get(otherTab)).windowId;
        if (step === "resetGlobal") {
            await theme.reset();
            const local = (await theme.getCurrent(one)).colors?.frame;
            const global = (await theme.getCurrent(two)).colors?.frame ?? "-";
            parent.postMessage({ lines: [`global reset keeps another extension's override: ${local} ${global}`] }, "*");
            return;
        }
        if (step === "tryReset") {
            await theme.reset(one);
            await theme.reset();
            const local = (await theme.getCurrent(one)).colors?.frame;
            const global = (await theme.getCurrent(two)).colors?.frame;
            lines.push(`another extension tried to reset: ${local} ${global}`);
            await theme.update(one, { colors: { frame: "green" }, images: { headerURL: "img.png" } });
            parent.postMessage({ lines }, "*");
            return;
        }
        const events = [];
        theme.onUpdated.addListener(({ theme, windowId }) => {
            const where =
                windowId === one ? "one" : windowId === two ? "two" : windowId === undefined ? "global" : windowId;
            const what = Object.keys(theme).length ? theme.colors?.frame : "reset";
            events.push(`${where} ${what}`);
        });
        const frame = async id => (await theme.getCurrent(id)).colors?.frame ?? "-";
        const state = async what => {
            const colors = [await frame(one), await frame(two), await frame()];
            lines.push(`${what}: ${colors.join(" ")}, event: ${events.splice(0).join(", ") || "-"}`);
        };
        const yellow = {
            colors: { frame: "#fbee10", tab_background_text: [10, 20, 30], toolbar_field: [1, 2, 3, 0.7] },
        };
        const red = {
            colors: { frame: "red", custom: "#ccddee" },
            images: { theme_frame: "img.png" },
            properties: { color_scheme: "dark", example: "custom" },
        };

        await theme.reset();
        await state("no global theme");
        await theme.update(one, yellow);
        yellow.colors.toolbar_field[0] = 100;
        await state("first");
        const { colors, images, properties } = await theme.getCurrent();
        lines.push(
            `colors: ${JSON.stringify([colors.tab_background_text, colors.toolbar_field])}, omitted: ${colors.toolbar}, ${images}, ${properties}`
        );
        await theme.update(two, { colors: { frame: "rgb(12, 14, 16)" } });
        await state("second");
        await theme.reset();
        await state("reset without global");
        await theme.update(red);
        await state("global");
        const current = await theme.getCurrent(two);
        lines.push(`additional properties: ${current.colors.custom}, ${current.properties.example}`);
        lines.push(
            `theme: ${current.images.theme_frame === browser.runtime.getURL("img.png")}, ${current.properties.color_scheme}`
        );
        await theme.update(one, yellow);
        await state("override");
        await theme.reset(browser.windows.WINDOW_ID_CURRENT);
        await state("fallback");
        await theme.update(two, yellow);
        await theme.reset();
        await state("reset");
        const invalid = [
            () => theme.update(999999999, red),
            () => theme.reset(999999999),
            () => theme.reset(0),
            () => theme.update(Number.MAX_SAFE_INTEGER + 1, red),
            () => theme.update({ colors: { frame: [256, 2, 3] } }),
            () => theme.update({ colors: { toolbar: [0, 0] } }),
            () => theme.update({ images: { theme_frame: "https://example.com/image" } }),
            () => theme.update({ properties: { color_scheme: "blue" } }),
            () => theme.update({ colors: { custom: 40 } }),
            () => theme.update("1", red),
            () => theme.update(null),
        ];
        for (const call of invalid) {
            try {
                await call();
                lines.push("invalid call accepted");
            } catch {}
        }
        await state("invalid calls");
        await theme.update({ colors: { frame: "blue" }, toJSON: () => ({}) });
        // Fill all 15 slots. The missing background must keep its place,
        // and the different widths make the order of the other layers visible.
        const canvas = document.createElement("canvas");
        canvas.height = 2;
        const backgrounds = ["missing.png"];
        for (let width = 1; width <= 14; ++width) {
            canvas.width = width;
            backgrounds.push(canvas.toDataURL());
        }
        red.images.additional_backgrounds = backgrounds;
        await theme.update(browser.windows.WINDOW_ID_CURRENT, red);

        // A 16th background must be rejected without replacing the current theme.
        backgrounds.push("img.png");
        try {
            await theme.update(browser.windows.WINDOW_ID_CURRENT, red);
            lines.push("too many backgrounds accepted");
        } catch {}
        await state("current window");
    } catch (error) {
        lines.push(String(error));
    }
    parent.postMessage({ lines }, "*");
});
