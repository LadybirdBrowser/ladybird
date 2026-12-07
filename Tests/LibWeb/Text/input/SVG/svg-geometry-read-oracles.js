// Checks geometry reads that layout may answer without laying out or without updating visual contexts.
//
// Every scene is built twice: once in a plain host, where reads may take those shortcuts, and once in a host with a
// transform, where reads always take the full path through layout and the visual context tree. A read is checked
// against two answers:
// - The same read in the full-path host, after the same change. Reads compare relative to each host's own origin,
//   which is taken before the change, since reading it after the change would itself lay out.
// - The same read in the plain host once internals.updateLayoutForTesting() has run the pending work.
// Each step also notes whether the reads in the plain host laid out, so the expectations show which cases take a
// shortcut at all.

const SVG_NS = "http://www.w3.org/2000/svg";

function svgElement(name, attributes = {}) {
    const element = document.createElementNS(SVG_NS, name);
    for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
    return element;
}

function roundedValue(value) {
    return Math.round(value * 64) / 64;
}

function rectRelativeTo(rect, origin) {
    if (!rect.x && !rect.y && !rect.width && !rect.height) return "empty";
    return [rect.x - origin.x, rect.y - origin.y, rect.width, rect.height].map(roundedValue).join(",");
}

const geometryReads = {
    rect: (element, origin) => rectRelativeTo(element.getBoundingClientRect(), origin),
    textRects: (element, origin) => {
        const range = document.createRange();
        range.selectNodeContents(element.firstChild);
        return Array.from(range.getClientRects(), rect => rectRelativeTo(rect, origin)).join(" ") || "none";
    },
    // NB: The content of an SVG resource, such as a mask, is not placed where its <svg> is, so its rects compare as
    //     they are.
    absoluteRect: element => rectRelativeTo(element.getBoundingClientRect(), { x: 0, y: 0 }),
    absoluteClientRects: element =>
        Array.from(element.getClientRects(), rect => rectRelativeTo(rect, { x: 0, y: 0 })).join(" ") || "none",
    clientRects: (element, origin) =>
        Array.from(element.getClientRects(), rect => rectRelativeTo(rect, origin)).join(" ") || "none",
    bbox: element => {
        if (!element.getBBox) return "n/a";
        const box = element.getBBox();
        return [box.x, box.y, box.width, box.height].map(roundedValue).join(",");
    },
    offsets: element => {
        if (!(element instanceof HTMLElement)) return "n/a";
        return [element.offsetLeft, element.offsetTop, element.offsetWidth, element.offsetHeight].join(",");
    },
    screenCTM: (element, origin) => {
        if (!element.getScreenCTM) return "n/a";
        const matrix = element.getScreenCTM();
        if (!matrix) return "null";
        return [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e - origin.x, matrix.f - origin.y]
            .map(roundedValue)
            .join(",");
    },
};

// NB: The transform of the full host takes part in the float math of what it holds, which may then round one step of
//     1/64 px apart from the plain host.
const FULL_HOST_TOLERANCE = 1 / 64;

// Whether two answers agree, each number to within `tolerance`.
function answersAgree(a, b, tolerance) {
    if (a === b) return true;
    const pattern = /-?\d+(\.\d+)?(e-?\d+)?/g;
    if (a.replace(pattern, "#") !== b.replace(pattern, "#")) return false;
    const numbersOfA = a.match(pattern),
        numbersOfB = b.match(pattern);
    return numbersOfA.every((number, i) => Math.abs(Number(number) - Number(numbersOfB[i])) <= tolerance);
}

class GeometryReadOracles {
    // `build(host)` fills a host with the scene. Both hosts get the same scene.
    constructor(name, build) {
        this.name = name;
        this.build = build;
        this.stepCount = 0;
        this.readCount = 0;
        this.shortcutStepCount = 0;
        this.shortcutSteps = [];
        this.failures = [];
        this.stage = document.createElement("div");
        document.body.append(this.stage);
    }

    // Builds a fresh pair of hosts, applies `change` to both, then reads `targets` (selectors) with `reads` (names in
    // geometryReads). `setup` runs on both hosts before the layout that precedes the change.
    check(label, { build = this.build, setup = () => {}, change, targets, reads = ["rect"] }) {
        ++this.stepCount;
        this.stage.replaceChildren();
        const plain = document.createElement("div");
        const full = document.createElement("div");
        // NB: The hosts sit side by side, so a change in one cannot move the other, and each is the offset parent of
        //     what it holds, so offsetLeft and offsetTop compare between them. Neither sits at the corner of the page,
        //     where an empty rect could not tell a box with no size from no box.
        plain.style.cssText = "position: absolute; left: 20px; top: 20px; width: 650px";
        full.style.cssText = "position: absolute; left: 700px; top: 0; width: 650px; transform: translateX(0)";
        this.stage.append(plain, full);
        for (const host of [plain, full]) {
            build(host);
            setup(host);
        }
        internals.updateLayoutForTesting();
        const origins = new Map();
        for (const host of [plain, full]) {
            const rect = host.getBoundingClientRect();
            origins.set(host, { x: rect.x, y: rect.y });
        }

        for (const host of [plain, full]) change(host);

        const readAll = host => {
            const answers = [];
            for (const target of targets) {
                const element = host.querySelector(target);
                for (const read of reads) {
                    answers.push(
                        element
                            ? `${target} ${read}=${geometryReads[read](element, origins.get(host))}`
                            : `${target} missing`
                    );
                }
            }
            return answers;
        };

        internals.beginLayoutTrace();
        const plainAnswers = readAll(plain);
        const laidOut = internals.takeLayoutTrace().trim() !== "";
        if (!laidOut) {
            ++this.shortcutStepCount;
            this.shortcutSteps.push(label);
        }
        const fullAnswers = readAll(full);
        // NB: The reads of the full host bring the visual contexts up to date, which the plain host may answer from
        //     now. Both ways must give the same answer on the same host.
        const plainAnswersAfterFull = readAll(plain);
        internals.updateLayoutForTesting();
        const settledAnswers = readAll(plain);

        this.readCount += plainAnswers.length;
        for (let i = 0; i < plainAnswers.length; ++i) {
            if (!answersAgree(plainAnswers[i], fullAnswers[i], FULL_HOST_TOLERANCE))
                this.failures.push(`${label}: ${plainAnswers[i]} but the full path gives ${fullAnswers[i]}`);
            else if (plainAnswers[i] !== plainAnswersAfterFull[i])
                this.failures.push(
                    `${label}: ${plainAnswers[i]} but after the full path ran ${plainAnswersAfterFull[i]}`
                );
            else if (plainAnswers[i] !== settledAnswers[i])
                this.failures.push(`${label}: ${plainAnswers[i]} but after layout ${settledAnswers[i]}`);
        }
        return { laidOut };
    }

    print({ listShortcutSteps = false } = {}) {
        if (listShortcutSteps) {
            for (const step of this.shortcutSteps) println(`answered without layout: ${step}`);
        }
        for (const failure of this.failures) println(`FAIL: ${failure}`);
        println(
            `${this.name}: ${this.stepCount} steps, ${this.readCount} reads, ${this.shortcutStepCount} steps answered without layout, ${this.failures.length} failures`
        );
    }
}
