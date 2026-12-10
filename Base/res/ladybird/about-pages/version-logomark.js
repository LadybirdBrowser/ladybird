"use strict";

// Two heads of light reveal the logomark from the center, each along half of its curve, and meet back at the center.
// The logomark itself is a vector image behind a vector mask, so it stays sharp at any zoom. Its glow is drawn in the
// logomark's own colors at each point of the curve.
{
    // The logomark's centerline is close to a 2:3 Lissajous figure, here in fractions of the logomark's width. Each
    // point of the figure is moved onto the middle of the strand it lies on, and takes the color of the strand there.
    const CENTER_X = 0.4996;
    const CENTER_Y = 0.4061;
    const RADIUS_X = 0.468;
    const RADIUS_Y = 0.3773;
    // A strand's edges are looked for this far to either side of the figure, as a fraction of the logomark's width.
    const EDGE_SEARCH_REACH = 0.045;
    const EDGE_SEARCH_STEPS = 8;
    const EDGE_SAMPLING = 2;
    // Closer than this to a part of the figure further than NEIGHBORHOOD points along it, a point's edges may belong to
    // another strand, so it takes after the points on either side instead.
    const CROSSING_CLEARANCE = 0.09;
    const NEIGHBORHOOD = 30;
    // The stretch of a strand that passes below another, in points to either side of the crossing.
    const UNDER_REACH = 5;
    // A glow on a light page can't be darker than the strand it lights, or it reads as a shadow.
    const MINIMUM_GLOW_LUMINANCE = 140;

    const POINT_COUNT = 360;
    const HALF = POINT_COUNT / 2;

    // Everything below is in units of DRAWING_DURATION_MS, as the time since the heads left the center.
    const DRAWING_DURATION_MS = 1000;
    const SETTLE_DURATION = 1.5;
    const PULSE_START = 0.8;
    const END_TIME = PULSE_START + SETTLE_DURATION;
    const ENTRY_DURATION = 0.04;
    const GLOW_TAIL = 0.12;
    const CORE_TAIL = 0.056;
    const CORE_LEAD = 0.02;

    const REST_GLOW = 0.2;
    const PULSE_GLOW = 0.35;
    const PULSE_PEAK = 0.15;
    const PULSE_DECAY = 0.2;

    const REVEAL_WIDTH = 1.06;
    const PATCH_REACH = 4;
    const MAX_CANVAS_SCALE = 8;
    const SVG_NAMESPACE = "http://www.w3.org/2000/svg";

    const mark = document.querySelector("#logomark");
    const revealed = mark.querySelector(".revealed");
    const revealPaths = [...mark.querySelectorAll(".reveal path")];
    const crossings = mark.querySelector(".crossings");
    const glowCanvas = mark.querySelector(".glow");
    const coreCanvas = mark.querySelector(".core");

    const markWidth = mark.clientWidth;
    const padding = (glowCanvas.clientWidth - markWidth) / 2;
    const canvasWidth = glowCanvas.clientWidth;
    const canvasHeight = glowCanvas.clientHeight;

    const glow = glowCanvas.getContext("2d");
    const core = coreCanvas.getContext("2d");

    function sizeCanvases() {
        const scale = Math.min(devicePixelRatio * (visualViewport?.scale ?? 1), MAX_CANVAS_SCALE);
        for (const context of [glow, core]) {
            context.canvas.width = canvasWidth * scale;
            context.canvas.height = canvasHeight * scale;
            context.scale(scale, scale);
        }
    }

    function channelsOf(color) {
        const hex = color.length === 4 ? [...color.slice(1)].map(digit => digit + digit).join("") : color.slice(1);
        return [0, 2, 4].map(index => parseInt(hex.slice(index, index + 2), 16));
    }

    const cssColor = channels => `rgb(${channels.map(Math.round).join(" ")})`;
    const whitened = (channels, amount) => channels.map(channel => channel + (255 - channel) * amount);

    function lightened(channels, minimumLuminance) {
        const luminance = 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
        if (luminance >= minimumLuminance) return channels;
        return whitened(channels, (minimumLuminance - luminance) / (255 - luminance));
    }

    const wrapped = index => ((index % POINT_COUNT) + POINT_COUNT) % POINT_COUNT;
    const indexDistance = (first, second) => Math.abs(wrapped(first - second + HALF) - HALF);
    const distanceBetween = (first, second) => Math.hypot(first.x - second.x, first.y - second.y);
    const moved = (point, distance) => ({
        x: point.x + point.normalX * distance,
        y: point.y + point.normalY * distance,
    });

    // Each shape of the artwork tests points given in the logomark's own coordinates. An artwork that is not rendered
    // has no shapes.
    function loadShapes(name) {
        const artwork = mark.querySelector(name === "bright" ? ".for-dark-scheme" : ".for-light-scheme");
        const fromMark = mark.querySelector(":scope > svg").getScreenCTM();
        const elements = [...artwork.querySelectorAll(":scope > g > path")];
        const toScreen = elements.map(element => element.getScreenCTM());
        if (!fromMark || toScreen.includes(null)) return null;
        return elements.map((element, index) => ({
            element,
            bounds: element.getBBox(),
            toLocal: toScreen[index].inverse().multiply(fromMark),
        }));
    }

    function contains(shape, point) {
        const { x, y } = shape.toLocal.transformPoint(point);
        const { bounds } = shape;
        if (x < bounds.x || y < bounds.y || x > bounds.x + bounds.width || y > bounds.y + bounds.height) return false;
        return shape.element.isPointInFill({ x, y });
    }

    function colorAt(piece, point) {
        const gradient = document.querySelector(piece.element.getAttribute("fill").slice(4, -1));
        const [x1, y1, x2, y2] = ["x1", "y1", "x2", "y2"].map(name => parseFloat(gradient.getAttribute(name)));
        const { x, y } = piece.toLocal.transformPoint(point);
        const along = ((x - x1) * (x2 - x1) + (y - y1) * (y2 - y1)) / ((x2 - x1) ** 2 + (y2 - y1) ** 2);
        const stops = [...gradient.querySelectorAll("stop")].map(stop => ({
            offset: parseFloat(stop.getAttribute("offset")),
            channels: channelsOf(stop.getAttribute("stop-color")),
        }));
        const next = stops.findIndex(stop => stop.offset >= along);
        if (next <= 0) return stops.at(next).channels;
        const [from, to] = [stops[next - 1], stops[next]];
        const amount = (along - from.offset) / (to.offset - from.offset);
        return from.channels.map((channel, index) => channel + (to.channels[index] - channel) * amount);
    }

    function figurePoint(index) {
        const angle = (2 * Math.PI * index) / POINT_COUNT;
        const tangentX = 2 * RADIUS_X * Math.cos(2 * angle);
        const tangentY = 3 * RADIUS_Y * Math.cos(3 * angle);
        const tangentLength = Math.hypot(tangentX, tangentY);
        return {
            x: (CENTER_X + RADIUS_X * Math.sin(2 * angle)) * markWidth,
            y: (CENTER_Y + RADIUS_Y * Math.sin(3 * angle)) * markWidth,
            normalX: -tangentY / tangentLength,
            normalY: tangentX / tangentLength,
        };
    }

    // How far the edge of a strand is from a point inside it, along the figure's normal.
    function edgeDistance(pieces, point, direction) {
        let inside = 0;
        let outside = EDGE_SEARCH_REACH * markWidth * direction;
        for (let step = 0; step < EDGE_SEARCH_STEPS; step++) {
            const middle = (inside + outside) / 2;
            if (pieces.some(piece => contains(piece, moved(point, middle)))) inside = middle;
            else outside = middle;
        }
        return inside;
    }

    // Each missing sample is carried across in a straight line from the nearest known ones on either side.
    function fillGaps(samples) {
        const start = samples.findIndex(Boolean);
        for (let index = start + 1; index < start + POINT_COUNT; index++) {
            if (samples[wrapped(index)]) continue;
            const previous = samples[wrapped(index - 1)];
            let ahead = 1;
            while (!samples[wrapped(index + ahead)]) ahead++;
            const next = samples[wrapped(index + ahead)];
            samples[wrapped(index)] = previous.map((value, part) => value + (next[part] - value) / (ahead + 1));
        }
    }

    function loadTrace(name) {
        const shapes = loadShapes(name);
        if (!shapes) return null;
        const pieces = shapes.filter(shape => shape.element.parentElement === shapes[0].element.parentElement);
        const figure = Array.from({ length: POINT_COUNT }, (_, index) => figurePoint(index));

        const widths = [];
        const samples = figure.map((point, index) => {
            if (index % EDGE_SAMPLING) return null;
            const isNearCrossing = figure.some(
                (other, otherIndex) =>
                    indexDistance(index, otherIndex) > NEIGHBORHOOD &&
                    distanceBetween(point, other) < CROSSING_CLEARANCE * markWidth
            );
            if (isNearCrossing) return null;
            const before = edgeDistance(pieces, point, -1);
            const after = edgeDistance(pieces, point, 1);
            const middle = moved(point, (before + after) / 2);
            const piece = pieces.findLast(piece => contains(piece, middle));
            if (!piece) return null;
            widths.push(after - before);
            return [(before + after) / 2, ...colorAt(piece, middle)];
        });
        if (!samples.some(Boolean)) return null;
        fillGaps(samples);
        const points = figure.map((point, index) => moved(point, samples[index][0]));
        const colors = samples.map(sample => sample.slice(1));

        // The figure crosses itself at its points, where the strand on top is the one the topmost shape runs along.
        const under = [];
        figure.forEach((point, index) => {
            const other = figure.findIndex(
                (other, otherIndex) => otherIndex > index && distanceBetween(point, other) < 1e-6
            );
            if (other === -1) return;
            const top = shapes.findLast(shape => contains(shape, point));
            const runsAlong = pass =>
                points.filter(
                    (near, nearIndex) => indexDistance(nearIndex, pass) <= 2 * UNDER_REACH && contains(top, near)
                ).length;
            const [below, over] = runsAlong(index) < runsAlong(other) ? [index, other] : [other, index];
            under.push({ below, over });
        });

        widths.sort((first, second) => first - second);
        return {
            strandWidth: widths[Math.floor(widths.length / 2)],
            glowStrength: name === "bright" ? 0.95 : 0.7,
            glowComposite: name === "bright" ? "lighter" : "source-over",
            x: points.map(point => point.x),
            y: points.map(point => point.y),
            colors: colors.map(cssColor),
            glowColors: colors.map(color =>
                cssColor(name === "bright" ? color : lightened(color, MINIMUM_GLOW_LUMINANCE))
            ),
            coreColors: colors.map(color => cssColor(whitened(color, name === "bright" ? 0.75 : 0.5))),
            under,
        };
    }

    // The heads leave the center along the under strand, so that they meet on the top strand and finish the crossing.
    const HEADS = [distance => HALF + distance, distance => HALF - distance];

    const distanceTo = index => Math.abs(index - HALF);

    const eased = time => time * time * time * (time * (6 * time - 15) + 10);

    const arrivalTimes = new Float64Array(HALF + 1);
    for (let distance = 0, time = 0; distance <= HALF; distance++) {
        while (time < 1 && eased(time) * HALF < distance) time += 0.0005;
        arrivalTimes[distance] = Math.min(time, 1);
    }

    const darkScheme = matchMedia("(prefers-color-scheme: dark)");
    const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");

    let trace;
    let headLengths;
    let isUnder;
    let patches;
    let animationFrame = 0;
    let wasRevealing = true;

    // The length of the curve up to each distance from the center, for each head.
    function measureHeads() {
        return HEADS.map(head => {
            const lengths = new Float64Array(HALF + 1);
            for (let distance = 1; distance <= HALF; distance++) {
                const [from, to] = [wrapped(head(distance - 1)), wrapped(head(distance))];
                lengths[distance] =
                    lengths[distance - 1] + Math.hypot(trace.x[to] - trace.x[from], trace.y[to] - trace.y[from]);
            }
            return lengths;
        });
    }

    function polyline(indices) {
        return "M" + indices.map(index => `${trace.x[index]} ${trace.y[index]}`).join("L");
    }

    function indicesAlong(head) {
        return Array.from({ length: HALF + 1 }, (_, distance) => wrapped(head(distance)));
    }

    function createPatchGradient(id, first, last) {
        const gradient = document.createElementNS(SVG_NAMESPACE, "linearGradient");
        gradient.id = id;
        gradient.setAttribute("gradientUnits", "userSpaceOnUse");
        gradient.setAttribute("x1", trace.x[first]);
        gradient.setAttribute("y1", trace.y[first]);
        gradient.setAttribute("x2", trace.x[last]);
        gradient.setAttribute("y2", trace.y[last]);
        for (const [offset, index] of [
            [0, first],
            [1, last],
        ]) {
            const stop = document.createElementNS(SVG_NAMESPACE, "stop");
            stop.setAttribute("offset", offset);
            stop.setAttribute("stop-color", trace.colors[index]);
            gradient.append(stop);
        }
        return gradient;
    }

    // Where the under strand is revealed before the strand that passes over it, the mask would show a piece of that
    // strand ahead of its head. A patch with the under strand's gradient covers it until that head arrives.
    function createPatches() {
        crossings.replaceChildren();
        const patches = [];
        for (const { below, over } of trace.under) {
            const overDistance = distanceTo(over);
            if (overDistance <= distanceTo(below)) continue;

            const path = document.createElementNS(SVG_NAMESPACE, "path");
            const indices = Array.from({ length: PATCH_REACH * 2 + 1 }, (_, offset) =>
                wrapped(below - PATCH_REACH + offset)
            );
            path.setAttribute("d", polyline(indices));
            const gradientId = `logomark-patch-${patches.length}`;
            crossings.append(createPatchGradient(gradientId, indices[0], indices.at(-1)));
            path.setAttribute("stroke", `url(#${gradientId})`);
            path.setAttribute("stroke-width", trace.strandWidth * REVEAL_WIDTH);
            crossings.append(path);
            patches.push({ path, overDistance: overDistance - PATCH_REACH });
        }
        return patches;
    }

    function useTrace(name) {
        trace = loadTrace(name);
        // Without a trace, the logomark shows as it is.
        if (!trace) {
            revealed.removeAttribute("mask");
            crossings.style.display = "none";
            return;
        }
        headLengths = measureHeads();
        patches = createPatches();
        isUnder = new Array(POINT_COUNT).fill(false);
        for (const { below } of trace.under) {
            for (let offset = -UNDER_REACH; offset <= UNDER_REACH; offset++) isUnder[wrapped(below + offset)] = true;
        }
        revealPaths.forEach((path, index) => {
            path.setAttribute("d", polyline(indicesAlong(HEADS[index])));
            path.setAttribute("stroke-width", trace.strandWidth * REVEAL_WIDTH);
        });
    }

    function lengthAt(lengths, distance) {
        const whole = Math.min(Math.floor(distance), HALF - 1);
        return lengths[whole] + (lengths[whole + 1] - lengths[whole]) * (distance - whole);
    }

    function updateReveal(distance) {
        const isRevealing = distance < HALF;
        if (isRevealing !== wasRevealing) {
            wasRevealing = isRevealing;
            if (isRevealing) revealed.setAttribute("mask", "url(#logomark-reveal)");
            else revealed.removeAttribute("mask");
            crossings.style.display = isRevealing ? "" : "none";
        }
        if (!isRevealing) return;

        revealPaths.forEach((path, index) => {
            const length = lengthAt(headLengths[index], distance);
            path.setAttribute("stroke-dasharray", `${length} ${headLengths[index][HALF] * 2}`);
            // A dash of no length still shows its round caps.
            path.style.visibility = length > 0 ? "" : "hidden";
        });
        for (const { path, overDistance } of patches) path.style.display = distance < overDistance ? "" : "none";
    }

    function strokeStretch(context, from, to) {
        const [start, end] = [wrapped(from), wrapped(to)];
        context.beginPath();
        context.moveTo(trace.x[start] + padding, trace.y[start] + padding);
        context.lineTo(trace.x[end] + padding, trace.y[end] + padding);
        context.stroke();
    }

    function drawLight(time, distance) {
        const sincePulse = Math.max(0, time - PULSE_START) / SETTLE_DURATION;
        const pulse =
            PULSE_GLOW *
            (sincePulse < PULSE_PEAK ? sincePulse / PULSE_PEAK : Math.exp(-(sincePulse - PULSE_PEAK) / PULSE_DECAY));
        const entry = Math.min(1, time / ENTRY_DURATION);
        // Canvas ignores a negative globalAlpha, and rounding can push the fade's end just below zero.
        const fade =
            sincePulse <= PULSE_PEAK
                ? 1
                : Math.max(0, 1 - eased(Math.min(1, (sincePulse - PULSE_PEAK) / (1 - PULSE_PEAK))));

        glow.clearRect(0, 0, canvasWidth, canvasHeight);
        core.clearRect(0, 0, canvasWidth, canvasHeight);
        glow.globalCompositeOperation = trace.glowComposite;
        glow.lineWidth = trace.strandWidth * 1.5;
        core.lineWidth = trace.strandWidth * 0.62;

        for (let stretch = 0; stretch < Math.floor(distance); stretch++) {
            const age = time - arrivalTimes[stretch];
            const glowLevel = REST_GLOW + pulse + (1 - REST_GLOW) * Math.exp(-age / GLOW_TAIL);
            const coreLevel = Math.exp(-age / CORE_TAIL) * Math.min(1, age / CORE_LEAD + 0.25);

            glow.globalAlpha = Math.min(1, glowLevel) * trace.glowStrength * entry * fade;
            core.globalAlpha = coreLevel * 0.9 * entry;

            for (const head of HEADS) {
                const index = wrapped(head(stretch));
                glow.strokeStyle = trace.glowColors[index];
                strokeStretch(glow, head(stretch), head(stretch + 1));

                if (coreLevel >= 0.02 && !isUnder[index]) {
                    core.strokeStyle = trace.coreColors[index];
                    strokeStretch(core, head(stretch), head(stretch + 1));
                }
            }
        }
    }

    let currentTime = END_TIME;

    function render(time) {
        if (!trace) return;
        currentTime = time;
        const distance = eased(Math.min(time, 1)) * HALF;
        updateReveal(distance);
        drawLight(time, distance);
    }

    function showFinished() {
        cancelAnimationFrame(animationFrame);
        render(END_TIME);
    }

    // The clock starts at the timestamp of the second frame.
    function play() {
        if (reducedMotion.matches) {
            showFinished();
            return;
        }
        cancelAnimationFrame(animationFrame);
        render(0);
        let start;
        const step = now => {
            start ??= now;
            const time = Math.min((now - start) / DRAWING_DURATION_MS, END_TIME);
            render(time);
            if (time < END_TIME) animationFrame = requestAnimationFrame(step);
        };
        animationFrame = requestAnimationFrame(() => {
            animationFrame = requestAnimationFrame(step);
        });
    }

    function playOnceShown() {
        render(0);
        if (document.readyState !== "complete") {
            addEventListener("load", playOnceShown, { once: true });
            return;
        }
        if (document.visibilityState !== "visible") {
            document.addEventListener("visibilitychange", playOnceShown, { once: true });
            return;
        }
        play();
    }

    function handleResize() {
        sizeCanvases();
        render(currentTime);
    }

    addEventListener("resize", handleResize);
    visualViewport?.addEventListener("resize", handleResize);

    darkScheme.addEventListener("change", () => {
        useTrace(darkScheme.matches ? "bright" : "dark");
        showFinished();
    });

    reducedMotion.addEventListener("change", () => {
        if (reducedMotion.matches) showFinished();
    });

    mark.addEventListener("click", play);

    sizeCanvases();
    useTrace(darkScheme.matches ? "bright" : "dark");
    if (reducedMotion.matches) showFinished();
    else playOnceShown();
}
