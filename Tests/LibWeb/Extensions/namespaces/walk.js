// The names that one namespace object has and the other lacks, as "runtime.getBrowserInfo", sorted.
function missingNames(from, other) {
    const names = new Set();
    const walk = (object, prefix, depth) => {
        for (const key of Object.getOwnPropertyNames(object)) {
            let value;
            try {
                value = object[key];
            } catch {
                continue;
            }
            names.add(prefix + key);
            if (value !== null && typeof value === "object" && !Array.isArray(value) && depth < 3)
                walk(value, `${prefix}${key}.`, depth + 1);
        }
    };
    walk(from, "", 0);
    const has = name => {
        let value = other;
        for (const key of name.split(".")) {
            if (value === null || (typeof value !== "object" && typeof value !== "function") || !(key in value))
                return false;
            try {
                value = value[key];
            } catch {
                return true;
            }
        }
        return true;
    };
    return [...names].filter(name => !has(name)).sort();
}
