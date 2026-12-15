const members = [];
const descriptor = new Proxy(
    { name: "param" },
    {
        get(target, key) {
            members.push(key);
            return target[key];
        },
    }
);

registerProcessor(
    "processor",
    class extends AudioWorkletProcessor {
        static get parameterDescriptors() {
            return [descriptor];
        }
    }
);

port.postMessage(members.join(", "));
