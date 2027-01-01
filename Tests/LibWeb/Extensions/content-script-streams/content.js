(async () => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    const tell = (type, text) => {
        document.documentElement.dataset.text = text;
        document.dispatchEvent(new Event(type));
    };
    const given = {};
    addEventListener("message", event => {
        if (event.origin === "") given[event.lastEventId] = event.data;
    });
    tell("dispatch", "");
    const say = async (name, steps) => {
        tell("case", name);
        try {
            await steps(given[name]);
        } catch (error) {
            tell("line", `the script caught ${error?.name ?? JSON.stringify(error)}`);
        }
    };

    await say("cancel()", stream => stream.cancel({ a: 1 }));
    await say("cancel() of a reader", stream => stream.getReader().cancel({ a: 1 }));
    await say("for await", async stream => {
        for await (const chunk of stream) break;
    });
    await say("cancel() of an iterator that throws", stream => stream.cancel({ a: 1 }));
    await say("cancel() of an iterator with a wrong return", stream => stream.cancel({ a: 1 }));
    await say("read from an iterator with a revoked next()", async stream => {
        const reader = stream.getReader();
        await reader.read().catch(() => {});
        reader.releaseLock();
        const read = new Promise(resolve => document.addEventListener("read", resolve, { once: true }));
        tell("read-error", "");
        await read;
    });
    await say("new ReadableStreamDefaultReader()", stream => new ReadableStreamDefaultReader(stream).read());
    await say("getReader()", stream => stream.getReader().read());
    await say("pipeTo()", stream => stream.pipeTo(new WritableStream()));
    await say("pipeTo() a stream that fails", stream =>
        stream.pipeTo(
            new WritableStream({
                write() {
                    throw { a: 1 };
                },
            })
        )
    );
    for (const type of ["tee()", "tee() of a byte stream"]) {
        await say(type, stream => {
            const [one, two] = stream.tee();
            return Promise.all([one.cancel({ a: 1 }), two.cancel({ b: 2 })]);
        });
    }
    await say("one branch of a tee()", stream => stream.cancel({ a: 1 }));
    await say("cancel() with a promise", stream => stream.cancel(Promise.resolve(1)));
    const bytes = async name => {
        await say(`${name}, read`, async stream => {
            const { value } = await new ReadableStreamDefaultReader(stream).read();
            tell(
                "line",
                `the script read ${value} of ${value.buffer instanceof ArrayBuffer ? "its own" : "another"} realm`
            );
        });
        await say(`${name}, read into a view`, async stream => {
            const { value } = await new ReadableStreamBYOBReader(stream).read(new Uint8Array(4));
            tell(
                "line",
                `the script read ${value} of ${value.buffer instanceof ArrayBuffer ? "its own" : "another"} realm`
            );
        });
    };
    await bytes("byte stream that responds");
    await bytes("byte stream that enqueues");
    await say("branch of a byte stream, read into a view", async stream => {
        const [branch] = stream.tee();
        const { value } = await new ReadableStreamBYOBReader(branch).read(new Uint8Array(4));
        tell(
            "line",
            `the script read ${value} of ${value.buffer instanceof ArrayBuffer ? "its own" : "another"} realm`
        );
    });
    for (const type of ["of-script", "into-view-of-script"]) {
        await say(`byte stream ${type.replaceAll("-", " ")}`, async () => {
            const read = new Promise(resolve => document.addEventListener("read", resolve, { once: true }));
            const detail = new ReadableStream({
                type: "bytes",
                async pull(controller) {
                    await undefined;
                    controller.enqueue(new Uint8Array([1, 2]));
                },
            });
            document.dispatchEvent(new CustomEvent(type, { detail }));
            await read;
        });
    }
    await say("TextEncoderStream", async stream => {
        const reader = stream.pipeThrough(new TextEncoderStream()).getReader();
        for (let i = 0; i < 2; ++i)
            tell("line", `the script read ${new TextDecoder().decode((await reader.read()).value)}`);
    });
    await say("FileSystemWritableFileStream", async stream => {
        const directory = await navigator.storage.getDirectory();
        const file = await directory.getFileHandle("file", { create: true });
        await stream.pipeTo(await file.createWritable());
        tell("line", `the file has ${await (await file.getFile()).text()}`);
    });
    await say("getWriter()", stream => stream.getWriter().write({ a: 1 }));
    await say("abort()", stream => stream.abort({ a: 1 }));
    tell("finish", "");
})();
