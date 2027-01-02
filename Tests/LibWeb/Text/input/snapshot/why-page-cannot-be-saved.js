// Everything that keeps the page from being saved, without how often and where.
async function whyPageCannotBeSaved(limitInMilliseconds) {
    internals.tryToSavePage(limitInMilliseconds);
    while (internals.whyPageCouldNotBeSaved() === null) await timeout(10);
    const reasons = internals.whyPageCouldNotBeSaved();
    return reasons ? reasons.split("\n").map(reason => reason.replace(/( \u00d7\d+)?( \(at .*\))?$/, "")) : [];
}
