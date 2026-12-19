/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>

namespace AK {

String ffi_string(u8 const* ptr, size_t len);

StringView ffi_string_view(u8 const* ptr, size_t len);

}

extern "C" {

// The Rust caller selects the domain and handles changes of alignment.
// Realloc keeps the allocation in its original domain. Any thread can free it.
void* ladybird_heap_alloc(u8 domain, size_t size, size_t alignment);
void* ladybird_heap_realloc(u8 domain, void*, size_t new_size);
void ladybird_heap_free(void*);

// Ordinary allocations can be handed to ak_kfree. Over-aligned allocations must retain their alignment
// and use ladybird_dealloc, which recovers the original AK allocation.
void* ladybird_alloc(size_t size, size_t alignment);
void* ladybird_alloc_zeroed(size_t size, size_t alignment);
void* ladybird_realloc(void*, size_t old_size, size_t new_size, size_t alignment);
void ladybird_dealloc(void*, size_t alignment);

// Gives the memory the calling thread freed back to the system (see ak_kmalloc_collect()).
void ladybird_release_unused_allocator_memory();

// Adds a function that ak_release_idle_thread_memory() calls. The function gives back the memory that the calling
// thread keeps for its next jobs, and does nothing on a thread that keeps none. Adding a function a second time does
// nothing.
void ladybird_add_idle_thread_memory_release(void (*)());

// Calls ak_release_idle_thread_memory().
void ladybird_release_idle_thread_memory();

// For a thread that frees all of its memory when it ends: while one runs, what the allocator purges goes back to the
// system right away.
void ladybird_did_start_short_lived_thread();
void ladybird_did_end_short_lived_thread();

// As AK::report_main_returned_error(), for a message that is not null-terminated.
void ladybird_report_main_returned_error(u8 const* message, size_t length);

FlatPtr ladybird_utf16_string_create_uninitialized(size_t, bool has_latin1_storage);
FlatPtr ladybird_utf16_fly_string_from_utf8(u8 const*, size_t);
FlatPtr ladybird_utf16_fly_string_from_utf16(u16 const*, size_t);
FlatPtr ladybird_utf16_fly_string_from_utf16_string(FlatPtr);
void ladybird_utf16_string_unref(FlatPtr);
bool ladybird_utf16_validate(u16 const*, size_t);
bool ladybird_utf16_validate_prefix(u16 const*, size_t, size_t* valid_code_units);
size_t ladybird_utf8_length_from_valid_utf16(u16 const*, size_t);
size_t ladybird_convert_valid_utf16_to_utf8(u16 const*, size_t, u8* output);
FlatPtr ladybird_utf16_string_from_utf8(u8 const*, size_t);
FlatPtr ladybird_utf16_string_to_well_formed(u16 const*, size_t);

size_t ladybird_size_required_to_decode_base64(void const*, size_t, bool has_latin1_storage);
u8 ladybird_decode_base64_into(void const*, size_t, bool has_latin1_storage, bool url, u8 last_chunk_handling, u8* output, size_t* output_length, size_t* read);
FlatPtr ladybird_encode_base64_to_utf16(u8 const*, size_t, bool url, bool omit_padding);

void ladybird_convert_to_decimal_exponential_form(double, bool* sign, u64* fraction, i32* exponent);
void ladybird_convert_to_decimal_exponential_form_with_trailing_zeroes(double, bool* sign, u64* fraction, i32* exponent);
}

#ifdef USING_AK_GLOBALLY
using AK::ffi_string;
using AK::ffi_string_view;
#endif
