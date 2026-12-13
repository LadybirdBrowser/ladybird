/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/Utf16String.h>
#include <LibUnicode/Collator.h>
#include <LibUnicode/DateTimeFormat.h>
#include <LibUnicode/Locale.h>
#include <LibUnicode/NumberFormat.h>
#include <LibUnicode/PluralRules.h>
#include <LibUnicode/RelativeTimeFormat.h>
#include <LibUnicode/Segmenter.h>
#include <stdlib.h>

#include <unicode/uclean.h>

static Atomic<i64> s_live_icu_bytes { 0 };

static constexpr size_t allocation_header_size = 16;

static void* allocate_for_icu(void const*, size_t size)
{
    auto* block = static_cast<u8*>(malloc(size + allocation_header_size));
    if (!block)
        return nullptr;
    *reinterpret_cast<size_t*>(block) = size;
    s_live_icu_bytes.fetch_add(static_cast<i64>(size));
    return block + allocation_header_size;
}

static void free_for_icu(void const*, void* memory)
{
    if (!memory)
        return;
    auto* block = static_cast<u8*>(memory) - allocation_header_size;
    s_live_icu_bytes.fetch_sub(static_cast<i64>(*reinterpret_cast<size_t*>(block)));
    free(block);
}

static void* reallocate_for_icu(void const* context, void* memory, size_t size)
{
    if (!memory)
        return allocate_for_icu(context, size);
    auto* old_block = static_cast<u8*>(memory) - allocation_header_size;
    auto old_size = *reinterpret_cast<size_t*>(old_block);
    auto* block = static_cast<u8*>(realloc(old_block, size + allocation_header_size));
    if (!block)
        return nullptr;
    *reinterpret_cast<size_t*>(block) = size;
    s_live_icu_bytes.fetch_add(static_cast<i64>(size) - static_cast<i64>(old_size));
    return block + allocation_header_size;
}

TEST_SETUP
{
    UErrorCode status = U_ZERO_ERROR;
    u_setMemoryFunctions(nullptr, allocate_for_icu, reallocate_for_icu, free_for_icu, &status);
    VERIFY(U_SUCCESS(status));
}

static void expect_close_to_icu_allocations(size_t reported, i64 allocated)
{
    auto difference = static_cast<i64>(reported) - allocated;
    if (allocated <= 0 || difference * 4 > allocated || -difference * 4 > allocated)
        FAIL(ByteString::formatted("{} bytes reported, but ICU allocated {} bytes", reported, allocated));
}

// The first object fills ICU's caches, so only the second one is measured.
template<typename Create>
static void expect_memory_size_of_created_object(Create create)
{
    (void)create();
    auto before = s_live_icu_bytes.load();
    auto object = create();
    expect_close_to_icu_allocations(object->memory_size(), s_live_icu_bytes.load() - before);
}

template<typename Create, typename Grow>
static void expect_memory_size_of_growth(Create create, Grow grow)
{
    grow(*create());
    auto object = create();
    auto reported_before = object->memory_size();
    auto before = s_live_icu_bytes.load();
    grow(*object);
    expect_close_to_icu_allocations(object->memory_size() - reported_before, s_live_icu_bytes.load() - before);
}

static NonnullOwnPtr<Unicode::DateTimeFormat> create_date_time_format()
{
    Unicode::CalendarPattern pattern;
    pattern.year = Unicode::CalendarPatternStyle::Numeric;
    pattern.month = Unicode::CalendarPatternStyle::Numeric;
    pattern.day = Unicode::CalendarPatternStyle::Numeric;

    auto format = Unicode::DateTimeFormat::create_for_pattern_options("en"_utf16, "UTC"_utf16, pattern);
    for (int i = 0; i < 10; ++i)
        (void)format->format(86'400'000.0 * i);
    return format;
}

static NonnullOwnPtr<Unicode::NumberFormat> create_number_format()
{
    Unicode::RoundingOptions rounding_options;
    rounding_options.type = Unicode::RoundingType::FractionDigits;
    rounding_options.min_fraction_digits = 0;
    rounding_options.max_fraction_digits = 3;
    rounding_options.min_integer_digits = 1;

    auto format = Unicode::NumberFormat::create("en"_utf16, {}, rounding_options);
    for (int i = 0; i < 10; ++i)
        (void)format->format(1.5 * i);
    return format;
}

TEST_CASE(collator)
{
    expect_memory_size_of_created_object([] {
        auto collator = Unicode::Collator::create("en"_utf16, Unicode::Usage::Sort, "default"_utf16, {}, Unicode::CaseFirst::False, false, {});
        (void)collator->compare("abc"_utf16, "abd"_utf16);
        return collator;
    });
}

TEST_CASE(date_time_format)
{
    expect_memory_size_of_created_object(create_date_time_format);
}

TEST_CASE(date_time_format_range)
{
    expect_memory_size_of_growth(create_date_time_format, [](auto& format) {
        (void)format.format_range(0, 86'400'000);
    });
}

TEST_CASE(number_format)
{
    expect_memory_size_of_created_object(create_number_format);
}

TEST_CASE(number_format_plural_rules)
{
    expect_memory_size_of_growth(create_number_format, [](auto& format) {
        format.create_plural_rules(Unicode::PluralForm::Cardinal);
    });
}

TEST_CASE(number_format_range)
{
    expect_memory_size_of_growth(create_number_format, [](auto& format) {
        (void)format.format_range(1.0, 2.0);
    });
}

TEST_CASE(relative_time_format)
{
    expect_memory_size_of_created_object([] {
        auto format = Unicode::RelativeTimeFormat::create("en"_utf16, Unicode::Style::Long);
        for (int i = 0; i < 10; ++i)
            (void)format->format(i, Unicode::TimeUnit::Day, Unicode::NumericDisplay::Always);
        return format;
    });
}

TEST_CASE(segmenter)
{
    for (auto granularity : { Unicode::SegmenterGranularity::Grapheme, Unicode::SegmenterGranularity::Line, Unicode::SegmenterGranularity::Sentence, Unicode::SegmenterGranularity::Word }) {
        expect_memory_size_of_created_object([granularity] {
            auto segmenter = Unicode::Segmenter::create("en"_utf16, granularity);
            segmenter->set_segmented_text("Hello there, world. How are you? Fine, thanks."_utf16);
            for (auto index = segmenter->next_boundary(0); index.has_value(); index = segmenter->next_boundary(*index)) { }
            return segmenter;
        });

        auto segmenter = Unicode::Segmenter::create("en"_utf16, granularity);
        expect_memory_size_of_created_object([&] { return segmenter->clone(); });
    }
}

TEST_CASE(segmenter_with_text)
{
    auto text = Utf16String::repeated(0x3A9, 100'000);
    expect_memory_size_of_created_object([&] {
        auto segmenter = Unicode::Segmenter::create("en"_utf16, Unicode::SegmenterGranularity::Word);
        segmenter->set_segmented_text(text);
        return segmenter;
    });
}
