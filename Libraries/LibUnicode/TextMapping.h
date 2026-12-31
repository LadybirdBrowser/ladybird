/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Unicode {

enum class CaseMapping : u8 {
    Lowercase,
    Uppercase,
    Titlecase,
};

}

// The caller owns the destination and edit storage. All offsets are UTF-16 code units.
struct UnicodeTextMappingOutput {
    void* context;
    u16* (*allocate_text)(void*, size_t);
    void (*append_edit)(void*, size_t source_start, size_t source_length, size_t destination_start, size_t destination_length);
};

// The time around a point in time in which a time zone keeps one UTC offset. Times are in milliseconds since the epoch.
struct UnicodeTimeZoneOffsetPeriod {
    // The transition that starts the period, or the lowest i64 if there is none.
    i64 start_milliseconds;
    // The transition that ends the period and is not part of it, or the highest i64 if there is none.
    i64 end_milliseconds;
    i64 offset_nanoseconds;
    // The UTC offset before the transition that starts the period, or that of the period if there is none.
    i64 previous_offset_nanoseconds;
};

extern "C" {
// NB: For case mapping without an append_edit callback, allocate_text may be called more than once.
//     When shrinking the buffer it must preserve the requested prefix.
void unicode_apply_case_mapping(u16 const* text, size_t length, u8 mapping, u16 const* locale, size_t locale_length, bool preserve_existing, UnicodeTextMappingOutput);
bool unicode_try_apply_case_mapping(u16 const* text, size_t length, u8 mapping, u16 const* locale, size_t locale_length, bool preserve_existing, size_t max_length, UnicodeTextMappingOutput);
void unicode_apply_fullwidth_mapping(u16 const* text, size_t length, UnicodeTextMappingOutput);
// If the input is already normalized, this can return true without calling set_result.
bool unicode_normalize(u16 const* text, size_t length, u8 form, size_t starter_prefix, size_t max_length, void* context, void (*set_result)(void*, u16 const*, size_t));
bool unicode_text_may_require_bidi_processing(u16 const* text, size_t length);

void unicode_current_time_zone(UnicodeTextMappingOutput);
bool unicode_set_current_time_zone(u16 const* time_zone, size_t length);
void unicode_available_time_zones(void* context, void (*append)(void*, u16 const*, size_t));
bool unicode_resolve_primary_time_zone(u16 const* time_zone, size_t length, UnicodeTextMappingOutput);
bool unicode_time_zone_offset(u16 const* time_zone, size_t length, i64 seconds, u32 nanoseconds, bool is_local, i64* offset_nanoseconds, bool* in_dst);
size_t unicode_disambiguated_time_zone_offsets(u16 const* time_zone, size_t length, i64 seconds, u32 nanoseconds, i64* offset_nanoseconds, bool* in_dst, size_t capacity);
bool unicode_time_zone_transition(u16 const* time_zone, size_t length, i64 seconds, u32 nanoseconds, u8 direction, bool include_given_time, u8 transition_rule, i64* transition_milliseconds);
bool unicode_time_zone_offset_period(u16 const* time_zone, size_t length, i64 seconds, u32 nanoseconds, UnicodeTimeZoneOffsetPeriod*);
bool unicode_time_zone_display_name(u8 const* locale, size_t locale_length, u8 const* time_zone, size_t time_zone_length, bool in_dst, double time, UnicodeTextMappingOutput);
// The returned ASCII bytes remain valid even if the default locale changes.
size_t unicode_default_locale(u8 const** locale);
size_t unicode_quotation_mark(u16 const* language, size_t length, bool open, bool alternate, u16 const** result);
}
