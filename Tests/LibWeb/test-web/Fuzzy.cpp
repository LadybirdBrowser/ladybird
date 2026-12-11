/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Fuzzy.h"

#include <AK/Enumerate.h>
#include <AK/Format.h>
#include <AK/NumericLimits.h>
#include <LibGfx/Bitmap.h>

namespace TestWeb {

u8 FuzzyDifference::largest() const
{
    for (size_t error = counts.size() - 1; error > 0; --error) {
        if (counts[error] > 0)
            return static_cast<u8>(error);
    }
    return 0;
}

u64 FuzzyDifference::pixels_above(u8 threshold) const
{
    u64 pixels = 0;
    for (size_t error = threshold + 1; error < counts.size(); ++error)
        pixels += counts[error];
    return pixels;
}

Optional<FuzzyDifference> fuzzy_difference(Gfx::Bitmap const& bitmap_a, Gfx::Bitmap const& bitmap_b)
{
    if (bitmap_a.size() != bitmap_b.size())
        return {};

    FuzzyDifference difference;
    for (int y = 0; y < bitmap_a.height(); ++y) {
        for (int x = 0; x < bitmap_a.width(); ++x) {
            auto pixel_a = bitmap_a.get_pixel(x, y);
            auto pixel_b = bitmap_b.get_pixel(x, y);
            if (pixel_a == pixel_b) {
                ++difference.counts[0];
                continue;
            }

            auto red_error = abs(static_cast<int>(pixel_a.red()) - pixel_b.red());
            auto green_error = abs(static_cast<int>(pixel_a.green()) - pixel_b.green());
            auto blue_error = abs(static_cast<int>(pixel_a.blue()) - pixel_b.blue());
            auto alpha_error = abs(static_cast<int>(pixel_a.alpha()) - pixel_b.alpha());
            auto maximum_error = max(max(red_error, green_error), max(blue_error, alpha_error));
            ++difference.counts[maximum_error];
        }
    }
    return difference;
}

bool fuzzy_budget_fits(FuzzyMatch const& budget, FuzzyDifference const& difference)
{
    auto maximum_error = difference.largest();
    auto pixel_error_count = difference.pixels_above(0);
    if (!budget.second_tier.has_value())
        return budget.color_value_error.contains(maximum_error) && budget.pixel_error_count.contains(pixel_error_count);

    return maximum_error <= budget.second_tier->max_difference
        && pixel_error_count <= budget.pixel_error_count.maximum_value
        && difference.pixels_above(min(budget.color_value_error.maximum_value, NumericLimits<u8>::max())) <= budget.second_tier->max_pixels;
}

static void report_fuzzy_mismatch(URL::URL const& test_url, FuzzyMatch const& match, FuzzyDifference const& difference, StringView suffix)
{
    auto maximum_error = difference.largest();
    auto pixel_error_count = difference.pixels_above(0);
    if (auto const& second_tier = match.second_tier; second_tier.has_value()) {
        auto first_tier_maximum = match.color_value_error.maximum_value;
        auto first_tier_pixels = match.pixel_error_count.maximum_value;
        auto pixels_above_first_tier = difference.pixels_above(min(first_tier_maximum, NumericLimits<u8>::max()));
        if (maximum_error > second_tier->max_difference)
            warnln("{}: Fuzzy mismatch: maximum error {} is above {}{}", test_url, maximum_error, second_tier->max_difference, suffix);
        if (pixel_error_count > first_tier_pixels)
            warnln("{}: Fuzzy mismatch: pixel error count {} is above {}{}", test_url, pixel_error_count, first_tier_pixels, suffix);
        if (pixels_above_first_tier > second_tier->max_pixels)
            warnln("{}: Fuzzy mismatch: {} pixels have an error above {}, the limit is {}{}", test_url, pixels_above_first_tier, first_tier_maximum, second_tier->max_pixels, suffix);
    } else {
        if (!match.color_value_error.contains(maximum_error))
            warnln("{}: Fuzzy mismatch: maximum error {} is outside {}{}", test_url, maximum_error, match.color_value_error, suffix);
        if (!match.pixel_error_count.contains(pixel_error_count))
            warnln("{}: Fuzzy mismatch: pixel error count {} is outside {}{}", test_url, pixel_error_count, match.pixel_error_count, suffix);
    }
}

// https://web-platform-tests.org/writing-tests/reftests.html#fuzzy-matching
bool fuzzy_screenshot_match(
    URL::URL const& test_url,
    URL::URL const& reference,
    Gfx::Bitmap const& bitmap_a,
    Gfx::Bitmap const& bitmap_b,
    ReadonlySpan<FuzzyMatch> fuzzy_matches,
    bool should_match,
    Optional<FuzzyBudget const&> painter_budget,
    FuzzyDifference* difference)
{
    auto diff = fuzzy_difference(bitmap_a, bitmap_b);
    if (!diff.has_value()) {
        if (should_match)
            warnln("{}: Screenshot mismatch: the sizes differ, {}x{} and {}x{}", test_url, bitmap_a.width(), bitmap_a.height(), bitmap_b.width(), bitmap_b.height());
        return false;
    }

    if (difference)
        *difference = *diff;

    // If the bitmaps are identical, we don't perform fuzzy matching.
    auto maximum_error = diff->largest();
    if (maximum_error == 0)
        return true;

    // Find a single fuzzy config to apply.
    auto fuzzy_match = fuzzy_matches.first_matching([&reference](FuzzyMatch const& fuzzy_match) {
        if (fuzzy_match.reference.has_value())
            return fuzzy_match.reference.value().equals(reference);
        return true;
    });

    auto matches = fuzzy_match.has_value() && fuzzy_budget_fits(*fuzzy_match, *diff);
    if (matches || !should_match)
        return matches;
    if (painter_budget.has_value() && fuzzy_budget_fits(painter_budget->match, *diff))
        return true;

    if (fuzzy_match.has_value())
        report_fuzzy_mismatch(test_url, *fuzzy_match, *diff, {});
    else if (!painter_budget.has_value())
        warnln("{}: Screenshot mismatch: pixel error count {}, with maximum error {}. (No fuzzy config defined)", test_url, diff->pixels_above(0), maximum_error);
    if (painter_budget.has_value())
        report_fuzzy_mismatch(test_url, painter_budget->match, *diff, ByteString::formatted(" ({})", painter_budget->source));

    return false;
}

// https://web-platform-tests.org/writing-tests/reftests.html#fuzzy-matching
ErrorOr<FuzzyRange> parse_fuzzy_range(String const& fuzzy_range)
{
    auto range_parts = MUST(fuzzy_range.split('-'));
    if (range_parts.is_empty() || range_parts.size() > 2)
        return Error::from_string_view("Invalid fuzzy range format"sv);

    auto parse_value = [](String const& value) -> ErrorOr<u64> {
        auto maybe_value = value.to_number<u64>();
        if (!maybe_value.has_value())
            return Error::from_string_view("Fuzzy range value is not a valid integer"sv);
        return maybe_value.release_value();
    };
    auto minimum_value = TRY(parse_value(range_parts[0]));
    auto maximum_value = minimum_value;
    if (range_parts.size() == 2)
        maximum_value = TRY(parse_value(range_parts[1]));

    if (minimum_value > maximum_value)
        return Error::from_string_view("Fuzzy range minimum is higher than its maximum"sv);

    return FuzzyRange { .minimum_value = minimum_value, .maximum_value = maximum_value };
}

static ErrorOr<FuzzyRange> parse_fuzzy_limit(String const& fuzzy_limit)
{
    auto range_parts = TRY(fuzzy_limit.split('-', SplitBehavior::KeepEmpty));
    if (range_parts.is_empty() || range_parts.size() > 2)
        return Error::from_string_view("Invalid fuzzy limit format"sv);
    if (range_parts.size() == 2 && range_parts[0].to_number<u64>() != 0u)
        return Error::from_string_view("Fuzzy limit range must start at zero"sv);

    auto limit = range_parts.last().bytes_as_string_view().trim_whitespace();
    if (limit == "*"sv)
        return FuzzyRange { 0, NumericLimits<u64>::max() };

    auto maximum_value = limit.to_number<u64>();
    if (!maximum_value.has_value())
        return Error::from_string_view("Fuzzy limit value is not a valid integer"sv);
    return FuzzyRange { 0, maximum_value.release_value() };
}

struct FuzzyPair {
    FuzzyRange color_value_error;
    FuzzyRange pixel_error_count;
};

static ErrorOr<FuzzyPair> parse_fuzzy_pair(ReadonlySpan<String> config_parts, ErrorOr<FuzzyRange> (*parse_range)(String const&))
{
    Optional<FuzzyRange> color_value_error;
    Optional<FuzzyRange> pixel_error_count;
    for (auto [i, config_part] : enumerate(config_parts)) {
        auto named_parts = MUST(MUST(config_part.trim_ascii_whitespace()).split_limit('=', 2));
        if (named_parts.is_empty())
            return Error::from_string_view("Fuzzy configuration value cannot be empty"sv);

        if (named_parts.size() == 2) {
            if (named_parts[0] == "maxDifference"sv && !color_value_error.has_value())
                color_value_error = TRY(parse_range(named_parts[1]));
            else if (named_parts[0] == "totalPixels"sv && !pixel_error_count.has_value())
                pixel_error_count = TRY(parse_range(named_parts[1]));
            else
                return Error::from_string_view("Invalid fuzzy configuration parameter"sv);
        } else {
            if (i == 0 && !color_value_error.has_value())
                color_value_error = TRY(parse_range(config_part));
            else if (i == 1 && !pixel_error_count.has_value())
                pixel_error_count = TRY(parse_range(config_part));
            else
                return Error::from_string_view("Invalid fuzzy configuration parameter"sv);
        }
    }

    return FuzzyPair { color_value_error.release_value(), pixel_error_count.release_value() };
}

// https://web-platform-tests.org/writing-tests/reftests.html#fuzzy-matching
ErrorOr<FuzzyMatch> parse_fuzzy_match(Optional<URL::URL const&> reference, String const& content)
{
    auto config_parts = TRY(content.split(';', SplitBehavior::KeepEmpty));
    bool const has_second_tier = config_parts.size() == 4;
    if (config_parts.size() != 2 && !has_second_tier)
        return Error::from_string_view("Fuzzy configuration must have exactly two parameters"sv);

    auto first = TRY(parse_fuzzy_pair(config_parts.span().slice(0, 2), has_second_tier ? parse_fuzzy_limit : parse_fuzzy_range));
    Optional<FuzzyTier> second_tier;
    if (has_second_tier) {
        auto second = TRY(parse_fuzzy_pair(config_parts.span().slice(2, 2), parse_fuzzy_limit));
        if (first.color_value_error.maximum_value >= second.color_value_error.maximum_value)
            return Error::from_string_view("The first fuzzy tier maximum error must be below the second tier maximum error"sv);
        second_tier = FuzzyTier { second.color_value_error.maximum_value, second.pixel_error_count.maximum_value };
    }

    return FuzzyMatch {
        .reference = reference.map([](URL::URL const& reference) { return reference; }),
        .color_value_error = first.color_value_error,
        .pixel_error_count = first.pixel_error_count,
        .second_tier = second_tier,
    };
}

}
