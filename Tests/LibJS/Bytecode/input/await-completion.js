async function awaitValue(value) {
    return await value;
}

async function disposeResource(value) {
    await using resource = value;
}

awaitValue(1);
disposeResource(null);

async function discardAndReturn(value) {
    await value;
    return (await value);
}

discardAndReturn(1);

const arrow = async value => (await value);
arrow(1);
