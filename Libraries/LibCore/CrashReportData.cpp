/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibCore/CrashReportData.h>

namespace Core::CrashReportData {

static bool is_path_separator(char ch)
{
    return ch == '/' || ch == '\\';
}

static bool path_starts_with(StringView path, StringView prefix)
{
    if (path.length() < prefix.length())
        return false;
    for (size_t i = 0; i < prefix.length(); ++i) {
        if (path[i] != prefix[i] && !(is_path_separator(path[i]) && is_path_separator(prefix[i])))
            return false;
    }
    return true;
}

static Optional<size_t> find_in_path(StringView path, StringView part)
{
    for (size_t i = 0; i + part.length() <= path.length(); ++i) {
        if (path_starts_with(path.substring_view(i), part))
            return i;
    }
    return {};
}

static StringView sanitize_source_location(StringView location)
{
    constexpr StringView implementation_path { __FILE__, sizeof(__FILE__) - 1 };
    constexpr auto implementation_suffix = "Libraries/LibCore/CrashReportData.cpp"sv;
    StringView source_root;
    if (implementation_path.length() >= implementation_suffix.length()) {
        auto source_root_length = implementation_path.length() - implementation_suffix.length();
        if (path_starts_with(implementation_path.substring_view(source_root_length), implementation_suffix))
            source_root = implementation_path.substring_view(0, source_root_length);
    }
    bool repository_location = false;
    if (!source_root.is_empty() && path_starts_with(location, source_root)) {
        location = location.substring_view(source_root.length());
        repository_location = true;
    }
    if (!repository_location) {
        for (auto prefix : { "AK/"sv, "Libraries/"sv, "Services/"sv, "Tests/"sv, "UI/"sv }) {
            if (auto prefix_offset = find_in_path(location, prefix); prefix_offset.has_value()) {
                location = location.substring_view(*prefix_offset);
                repository_location = true;
                break;
            }
        }
    }
    if (!repository_location || location.contains("../"sv) || location.contains("..\\"sv)) {
        if (auto separator = location.find_last('/'); separator.has_value())
            location = location.substring_view(*separator + 1);
        if (auto separator = location.find_last('\\'); separator.has_value())
            location = location.substring_view(*separator + 1);
    }

    return location;
}

Assertion sanitize_assertion(AK::AssertionFailureKind kind, char const* message)
{
    Assertion assertion;
    switch (kind) {
    case AK::AssertionFailureKind::Verification:
        assertion.kind = FailureKind::Verification;
        break;
    case AK::AssertionFailureKind::Assertion:
        assertion.kind = FailureKind::Assertion;
        break;
    case AK::AssertionFailureKind::RustPanic:
        assertion.kind = FailureKind::RustPanic;
        break;
    case AK::AssertionFailureKind::MainReturnedError:
        assertion.kind = FailureKind::MainReturnedError;
        break;
    case AK::AssertionFailureKind::UnexpectedError:
        assertion.kind = FailureKind::UnexpectedError;
        break;
    }
    auto append = [&](StringView text, bool is_location = false) {
        for (auto ch : text) {
            if (assertion.length == assertion.message.size()) {
                assertion.truncated = 1;
                break;
            }
            if (is_location && ch == '\\')
                ch = '/';
            assertion.message[assertion.length++] = is_ascii_printable(ch) ? ch : '?';
        }
    };
    constexpr size_t maximum_message_length = 8192;
    size_t text_length = 0;
    while (text_length < maximum_message_length && message[text_length] != '\0')
        ++text_length;
    StringView text { message, text_length };
    // An error names no source location, so any " at " in it is part of the message.
    auto location_separator = kind == AK::AssertionFailureKind::MainReturnedError ? Optional<size_t> {} : text.find_last(" at "sv);
    if (!location_separator.has_value()) {
        append(text);
    } else {
        append(text.substring_view(0, *location_separator));
        append(" at "sv);
        if (text.length() == maximum_message_length) {
            append("[location unavailable]"sv);
        } else {
            auto location = text.substring_view(*location_separator + 4);
            location = sanitize_source_location(location);
            append(location, true);
        }
    }
    if (text.length() == maximum_message_length)
        assertion.truncated = 1;

    return assertion;
}

Assertion sanitize_sandbox_violation(char const* description)
{
    Assertion assertion;
    assertion.kind = FailureKind::SandboxViolation;
    size_t length = 0;
    while (description[length] != '\0') {
        if (assertion.length == assertion.message.size()) {
            assertion.truncated = 1;
            break;
        }
        auto ch = description[length++];
        assertion.message[assertion.length++] = is_ascii_printable(ch) ? ch : '?';
    }
    return assertion;
}

StringView sanitize_backtrace_symbol(StringView symbol)
{
    // Demangled symbols may embed source paths; omit those names entirely.
    if (symbol.length() > 2048 || symbol.contains('/') || symbol.contains('\\'))
        return {};
    for (auto ch : symbol) {
        if (!is_ascii_printable(ch))
            return {};
    }
    return symbol;
}

void describe_backtrace_frame(ReportFrame& frame, AK::AssertionBacktraceFrame const& resolved)
{
    auto append = [&](StringView text, bool is_location = false) {
        for (auto ch : text) {
            if (frame.description_length == frame.description.size())
                break;
            if (is_location && ch == '\\')
                ch = '/';
            frame.description[frame.description_length++] = is_ascii_printable(ch) ? ch : '?';
        }
    };
    auto append_number = [&](u32 value) {
        Array<char, 10> digits;
        size_t start = digits.size();
        do {
            digits[--start] = '0' + value % 10;
            value /= 10;
        } while (value);
        append({ digits.data() + start, digits.size() - start });
    };
    if (resolved.is_inline)
        append("(inlined) "sv);
    append(sanitize_backtrace_symbol(resolved.symbol));
    if (!resolved.filename.is_empty() && resolved.filename.length() <= 8192) {
        append(" at "sv);
        append(sanitize_source_location(resolved.filename), true);
        if (resolved.line) {
            append(":"sv);
            append_number(resolved.line);
            if (resolved.column) {
                append(":"sv);
                append_number(resolved.column);
            }
        }
    }
}

}
