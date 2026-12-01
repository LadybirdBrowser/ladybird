/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The implementation-defined limits on the structure of a module.

// https://webassembly.github.io/spec/js-api/#limits

// The maximum size of a module is 1,073,741,824 bytes (1 GiB).
pub const MAX_MODULE_SIZE: usize = 1_073_741_824;

// The maximum number of types defined in the types section is 1,000,000.
pub const MAX_TYPES: u32 = 1_000_000;

// The maximum number of recursion groups defined in the types sections is 1,000,000.
pub const MAX_RECURSION_GROUPS: u32 = 1_000_000;

// The maximum number of types defined in a recursion group is 1,000,000.
pub const MAX_TYPES_PER_RECURSION_GROUP: u32 = 1_000_000;

// The maximum depth of a defined subtype hierarchy is 63 (where a type defined with no supertype has depth 0).
pub const MAX_SUBTYPING_DEPTH: u32 = 63;

// The maximum number of functions defined in a module is 1,000,000.
pub const MAX_FUNCTIONS: u32 = 1_000_000;

// The maximum number of imports declared in a module is 1,000,000.
pub const MAX_IMPORTS: u32 = 1_000_000;

// The maximum number of exports declared in a module is 1,000,000.
pub const MAX_EXPORTS: u32 = 1_000_000;

// The maximum number of globals defined in a module is 1,000,000.
pub const MAX_GLOBALS: u32 = 1_000_000;

// The maximum number of tags defined in a module is 1,000,000.
pub const MAX_TAGS: u32 = 1_000_000;

// The maximum number of data segments defined in a module is 100,000.
pub const MAX_DATA_SEGMENTS: u32 = 100_000;

// The maximum number of tables, including declared or imported tables, is 100,000.
pub const MAX_TABLES: u32 = 100_000;

// The maximum number of table entries in any table initialization is 10,000,000.
pub const MAX_TABLE_INITIALIZATION_ENTRIES: u32 = 10_000_000;

// The maximum number of memories, including defined and imported memories, is 100.
pub const MAX_MEMORIES: u32 = 100;

// The maximum number of parameters to any function or block is 1,000.
pub const MAX_FUNCTION_PARAMS: usize = 1_000;

// The maximum number of return values for any function or block is 1,000.
pub const MAX_FUNCTION_RESULTS: usize = 1_000;

// The maximum size of a function body, including locals declarations, is 7,654,321 bytes.
pub const MAX_FUNCTION_SIZE: u32 = 7_654_321;

// The maximum number of locals declared in a function, including implicitly declared as parameters, is 50,000.
pub const MAX_FUNCTION_LOCALS: usize = 50_000;

// The maximum number of fields in a struct is 10,000.
pub const MAX_STRUCT_FIELDS: usize = 10_000;

// The maximum number of operands to array.new_fixed is 10,000.
pub const MAX_ARRAY_NEW_FIXED_OPERANDS: u32 = 10_000;

// AD-HOC: The specification does not limit the number of element segments. Compiled code reaches a segment at a
//         constant offset from the first one, which this keeps small.
pub const MAX_ELEMENT_SEGMENTS: u32 = 10_000_000;

// AD-HOC: A function's operand stack lives in its frame, 8 bytes per slot. Its height is capped so the frame size
//         stays far from wrapping a u32 and validation memory stays bounded. A function that needs more than 8 MiB of
//         operand stack could not be entered on a thread stack anyway.
pub const MAX_FUNCTION_STACK_SLOTS: u32 = 1 << 20;
