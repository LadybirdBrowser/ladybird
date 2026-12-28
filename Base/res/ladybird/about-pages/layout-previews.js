/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

const previews = document.querySelector(".tab-options");

document.addEventListener("WebUIMessage", event => {
    const { name, data } = event.detail;
    if (name === "websitesPreferDark") {
        previews.classList.toggle("dark-sample", data);
        return;
    }
    if (name !== "loadSettings") return;

    if (data.tabs) previews.classList.toggle("sidebar-right", data.tabs.verticalTabsPosition === "right");
    if (data.appearance) {
        const color = data.appearance.colorTheme;
        const swatch = [...document.querySelectorAll(".color-swatch input")].find(input => input.value === color);
        if (swatch && color !== "neutral")
            previews.style.setProperty("--preview-tint", swatch.parentElement.style.getPropertyValue("--swatch"));
        else previews.style.removeProperty("--preview-tint");
    }
});
