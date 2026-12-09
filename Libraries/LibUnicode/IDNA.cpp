/*
 * Copyright (c) 2023, Simon Wanner <simon@skyrising.xyz>
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibUnicode/ICU.h>
#include <LibUnicode/IDNA.h>
#include <LibUnicode/RustFFI.h>

#include <unicode/idna.h>

namespace Unicode::IDNA {

// https://www.unicode.org/reports/tr46/#ToASCII
ErrorOr<String> to_ascii(Utf8View domain_name, ToAsciiOptions const& options)
{
    return to_ascii(Utf16String::from_utf8(domain_name.as_string()), options);
}

ErrorOr<String> to_ascii(Utf16View domain_name, ToAsciiOptions const& options)
{
    if (domain_name.length_in_code_units() > static_cast<size_t>(NumericLimits<i32>::max()))
        return Error::from_string_literal("Domain name is too long");

    u32 icu_options = 0;

    if (options.check_bidi == CheckBidi::Yes)
        icu_options |= UIDNA_CHECK_BIDI;
    if (options.check_joiners == CheckJoiners::Yes)
        icu_options |= UIDNA_CHECK_CONTEXTJ;
    if (options.use_std3_ascii_rules == UseStd3AsciiRules::Yes)
        icu_options |= UIDNA_USE_STD3_RULES;
    if (options.transitional_processing == TransitionalProcessing::No)
        icu_options |= UIDNA_NONTRANSITIONAL_TO_ASCII | UIDNA_NONTRANSITIONAL_TO_UNICODE;

    UErrorCode status = U_ZERO_ERROR;

    auto idna = adopt_own_if_nonnull(icu::IDNA::createUTS46Instance(icu_options, status));
    if (icu_failure(status))
        return Error::from_string_literal("Unable to create an IDNA instance");

    icu::UnicodeString output;
    icu::IDNAInfo info;
    idna->nameToASCII(icu_string(domain_name), output, info, status);

    auto errors = info.getErrors();

    if (options.check_hyphens == CheckHyphens::No) {
        errors &= ~UIDNA_ERROR_HYPHEN_3_4;
        errors &= ~UIDNA_ERROR_LEADING_HYPHEN;
        errors &= ~UIDNA_ERROR_TRAILING_HYPHEN;
    }

    if (options.verify_dns_length == VerifyDnsLength::No) {
        errors &= ~UIDNA_ERROR_EMPTY_LABEL;
        errors &= ~UIDNA_ERROR_LABEL_TOO_LONG;
        errors &= ~UIDNA_ERROR_DOMAIN_NAME_TOO_LONG;
    }

    if (options.ignore_invalid_punycode == IgnoreInvalidPunycode::Yes) {
        errors &= ~UIDNA_ERROR_PUNYCODE;
    }

    if (icu_failure(status) || errors != 0)
        return Error::from_string_literal("Unable to convert domain to ASCII");

    StringBuilder builder { static_cast<size_t>(output.length()) };
    for (i32 index = 0; index < output.length(); ++index) {
        auto code_unit = output.charAt(index);
        VERIFY(code_unit <= 0x7f);
        builder.append(static_cast<char>(code_unit));
    }
    return builder.to_string();
}

// https://url.spec.whatwg.org/#concept-domain-to-unicode
String domain_to_unicode(StringView domain)
{
    // 1. Let result be the result of running Unicode ToUnicode with domain_name set to domain, CheckHyphens set to
    //    false, CheckBidi set to true, CheckJoiners set to true, UseSTD3ASCIIRules set to false,
    //    Transitional_Processing set to false, and IgnoreInvalidPunycode set to false. [UTS46]
    UErrorCode status = U_ZERO_ERROR;

    u32 icu_options = UIDNA_CHECK_BIDI | UIDNA_CHECK_CONTEXTJ | UIDNA_NONTRANSITIONAL_TO_ASCII | UIDNA_NONTRANSITIONAL_TO_UNICODE;
    auto idna = adopt_own_if_nonnull(icu::IDNA::createUTS46Instance(icu_options, status));

    icu::UnicodeString result;
    icu::IDNAInfo info;
    if (icu_success(status))
        idna->nameToUnicode(icu_string(domain), result, info, status);

    // NB: ICU checks hyphens unconditionally. It also verifies the lengths that only ToASCII is meant to verify.
    auto ignored_errors = UIDNA_ERROR_HYPHEN_3_4 | UIDNA_ERROR_LEADING_HYPHEN | UIDNA_ERROR_TRAILING_HYPHEN
        | UIDNA_ERROR_EMPTY_LABEL | UIDNA_ERROR_LABEL_TOO_LONG | UIDNA_ERROR_DOMAIN_NAME_TOO_LONG;
    auto errors = info.getErrors() & ~ignored_errors;

    // 2. If an error was recorded, then return domain.
    if (icu_failure(status) || errors != 0)
        return MUST(String::from_utf8(domain));

    // 3. Return result.
    return icu_string_to_string(result);
}

}

namespace Unicode::FFI {

extern "C" void unicode_rust_idna_to_ascii(uint16_t const* domain, size_t domain_length, ToAsciiOptions const* options, void* ctx, FfiIdnaResultFn on_success)
{
    Unicode::IDNA::ToAsciiOptions const cpp_options {
        options->check_hyphens ? Unicode::IDNA::CheckHyphens::Yes : Unicode::IDNA::CheckHyphens::No,
        options->check_bidi ? Unicode::IDNA::CheckBidi::Yes : Unicode::IDNA::CheckBidi::No,
        options->check_joiners ? Unicode::IDNA::CheckJoiners::Yes : Unicode::IDNA::CheckJoiners::No,
        options->use_std3_ascii_rules ? Unicode::IDNA::UseStd3AsciiRules::Yes : Unicode::IDNA::UseStd3AsciiRules::No,
        options->transitional_processing ? Unicode::IDNA::TransitionalProcessing::Yes : Unicode::IDNA::TransitionalProcessing::No,
        options->verify_dns_length ? Unicode::IDNA::VerifyDnsLength::Yes : Unicode::IDNA::VerifyDnsLength::No,
        options->ignore_invalid_punycode ? Unicode::IDNA::IgnoreInvalidPunycode::Yes : Unicode::IDNA::IgnoreInvalidPunycode::No,
    };

    auto result = Unicode::IDNA::to_ascii(Utf16View { reinterpret_cast<char16_t const*>(domain), domain_length }, cpp_options);
    if (result.is_error())
        return;

    auto const ascii_bytes = result.value().bytes_as_string_view();
    on_success(ctx, reinterpret_cast<uint8_t const*>(ascii_bytes.characters_without_null_termination()), ascii_bytes.length());
}

}
