async function checkRules() {
    const api = browser.declarativeNetRequest;
    if (!api) return ["missing namespace"];
    const lines = [];
    const ids = rules => rules.map(rule => rule.id).join(",");
    if (location.hash === "#reload") {
        await new Promise(resolve => browser.runtime.connect({ name: "reload" }).onDisconnect.addListener(resolve));
        return [];
    }
    if (location.hash === "#read") {
        return [
            `dynamic: ${ids(await api.getDynamicRules()) || "none"}, session: ${ids(await api.getSessionRules()) || "none"}`,
        ];
    }
    lines.push(
        `limits: ${api.MAX_NUMBER_OF_DYNAMIC_RULES}, ${chrome.declarativeNetRequest.MAX_NUMBER_OF_SESSION_RULES}`
    );
    lines.push(`built-in IDs: ${api.DYNAMIC_RULESET_ID}, ${chrome.declarativeNetRequest.SESSION_RULESET_ID}`);
    const token = location.hash.slice(1);
    const rule = {
        id: 1,
        action: {
            type: "modifyHeaders",
            requestHeaders: [
                { header: "X-Test", operation: "set", value: "one" },
                { header: "X-Test", operation: "append", value: "two" },
                { header: "Accept-Language", operation: "remove" },
            ],
            responseHeaders: [
                { header: "X-Response", operation: "set", value: "one" },
                { header: "X-Response", operation: "append", value: "two" },
                { header: "X-Remove", operation: "remove" },
            ],
        },
        condition: { urlFilter: `||dnr.localhost^*/dnr-*-${token}|`, resourceTypes: ["xmlhttprequest"] },
    };
    await api.updateDynamicRules({ removeRuleIds: [1], addRules: [rule] });
    for (const addRules of [[rule, rule], [{ ...rule, condition: { tabIds: [1] } }]]) {
        try {
            await api.updateDynamicRules({ removeRuleIds: [1], addRules });
            lines.push("accepted invalid update");
        } catch (error) {
            lines.push(error.message);
        }
    }
    const dynamic = await api.getDynamicRules({ ruleIds: [1, 2] });
    lines.push(`retained: ${ids(dynamic)}, priority: ${dynamic[0].priority}`);
    const { requestHeaders, responseHeaders } = dynamic[0].action;
    lines.push(`removed headers: ${requestHeaders[2].value}, ${responseHeaders[2].value}`);
    const redirect = {
        id: 4,
        action: { type: "redirect", redirect: { extensionPath: "/rules.html" } },
        condition: { urlFilter: `/unused-${token}|` },
    };
    await api.updateSessionRules({ addRules: [redirect] });
    const [saved] = await api.getSessionRules();
    const target = saved.action.redirect;
    lines.push(`redirect: ${target.extensionPath}, ${target.url}, ${target.transform}, ${target.regexSubstitution}`);
    await api.updateSessionRules({ removeRuleIds: [4], addRules: [saved] });
    const transform = { queryTransform: { addOrReplaceParams: [{ key: "name", value: "new" }] } };
    redirect.action.redirect = { transform };
    await api.updateSessionRules({ removeRuleIds: [4], addRules: [redirect] });
    const [transformed] = await api.getSessionRules();
    const { path, query, queryTransform } = transformed.action.redirect.transform;
    lines.push(
        `transform: ${path}, ${query}, ${queryTransform.removeParams}, ${queryTransform.addOrReplaceParams[0].replaceOnly}`
    );
    await api.updateSessionRules({ removeRuleIds: [4] });
    const block = { id: 2, action: { type: "block" }, condition: { urlFilter: `/dnr-block-*-${token}|` } };
    await api.updateSessionRules({
        addRules: [
            block,
            {
                ...block,
                id: 3,
                priority: 2,
                action: { type: "allow" },
                condition: { urlFilter: `/dnr-block-allowed-${token}|` },
            },
        ],
    });
    lines.push(`filtered: ${ids(await api.getSessionRules({ ruleIds: [3] }))}`);
    for (const type of ["Dynamic", "Session"]) {
        const get = api[`get${type}Rules`];
        const update = api[`update${type}Rules`];
        const extra = { ...block, id: 4 };
        const before = ids(await get());
        let rejected = 0;
        for (const call of [
            () => get({ ruleIDs: [1] }),
            () => get({ ruleIds: [1] }, {}),
            () => update({ addRules: [extra], removeRuleIDs: [1] }),
            () => update({ removeRuleIds: [1, 2], rules: undefined }),
            () => update({ removeRuleIds: [3, 4] }, {}),
        ]) {
            try {
                await call();
            } catch {
                ++rejected;
            }
        }
        // A typo anywhere in a replacement rule should leave the old rule in place.
        const badActions = [
            { type: "block", hidden: true },
            { type: "block", redirect: { url: 3 } },
            { type: "redirect", redirect: { extensionPath: "/file", path: "/other" } },
            { type: "modifyHeaders", requestHeaders: [{ header: "X-Test", operation: "remove", ifPresent: true }] },
            { type: "modifyHeaders", requestHeaders: [], responseHeaders: rule.action.responseHeaders },
        ];
        for (const invalid of [{ ...extra, priorty: 2 }, ...badActions.map(action => ({ ...extra, action }))]) {
            try {
                await update({ removeRuleIds: [1, 2, 4], addRules: [invalid] });
            } catch {
                ++rejected;
            }
        }
        await update({}, null);
        const unchanged = ids(await get(null, undefined)) === before;
        lines.push(`${type}: rejected ${rejected}, unchanged: ${unchanged}`);
    }
    return lines;
}
checkRules().then(
    lines => parent.postMessage(lines, "*"),
    error => parent.postMessage([String(error)], "*")
);
