const results = [];

function report(name, processorCtor) {
    try {
        registerProcessor(name, processorCtor);
        results.push(`${name}: OK`);
    } catch (error) {
        results.push(`${name}: ${error.name}: ${error.message}`);
    }
}

function processorWithDescriptors(descriptors) {
    return class extends AudioWorkletProcessor {
        static get parameterDescriptors() {
            return descriptors;
        }
    };
}

report("not-a-constructor", () => {});
const prototypeless = function () {};
prototypeless.prototype = 1;
report("prototype-not-object", prototypeless);
report("descriptors-not-iterable", processorWithDescriptors(5));
report("descriptor-not-object", processorWithDescriptors([7]));
report("descriptor-without-name", processorWithDescriptors([{ defaultValue: 1 }]));
report("descriptor-bad-rate", processorWithDescriptors([{ name: "p", automationRate: "x-rate" }]));
report("descriptor-infinite", processorWithDescriptors([{ name: "p", maxValue: -Infinity }]));
report("duplicate-names", processorWithDescriptors([{ name: "p" }, { name: "p" }]));
report(
    "throwing-getter",
    processorWithDescriptors([
        {
            get name() {
                throw new Error("name getter threw");
            },
        },
    ])
);
report(
    "good",
    processorWithDescriptors(
        new Set([
            { name: "a", automationRate: "k-rate", defaultValue: 0.5, minValue: 0, maxValue: 1 },
            {
                name: {
                    toString() {
                        return "b";
                    },
                },
                defaultValue: -2.5,
            },
        ])
    )
);
report("good", processorWithDescriptors([]));
report("empty", processorWithDescriptors([]));

globalThis.port.postMessage(results);
