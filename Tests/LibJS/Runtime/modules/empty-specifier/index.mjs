// The test loader resolves the empty specifier to this directory's index module.
import { value as imported } from "";
export { value as reexported } from "";

export const value = 42;
export const passed = imported === value;
