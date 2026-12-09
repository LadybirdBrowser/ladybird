import { thisValue as importedThisValue } from "./call-imported-function.mjs";

export function thisValue() {
    return this;
}

function callImported() {
    return importedThisValue();
}

function callDeclared() {
    return thisValue();
}

export const passed = importedThisValue() === undefined && callImported() === undefined && callDeclared() === undefined;
