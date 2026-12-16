export let counter = 0;

export function setCounter(value) {
    counter = value;
}

const value = "numeric name";
export { value as "0" };
