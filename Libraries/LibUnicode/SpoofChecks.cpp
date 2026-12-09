/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibUnicode/ICU.h>
#include <LibUnicode/SpoofChecks.h>

#include <unicode/uniset.h>
#include <unicode/uspoof.h>

namespace Unicode {

static USpoofChecker const* identifier_checker()
{
    static USpoofChecker const* checker = [] {
        UErrorCode status = U_ZERO_ERROR;
        auto* checker = uspoof_open(&status);
        auto const* recommended_characters = uspoof_getRecommendedUnicodeSet(&status);
        auto const* inclusion_characters = uspoof_getInclusionUnicodeSet(&status);
        verify_icu_success(status);

        icu::UnicodeSet allowed_characters;
        allowed_characters.addAll(*recommended_characters);
        allowed_characters.addAll(*inclusion_characters);

        uspoof_setRestrictionLevel(checker, USPOOF_HIGHLY_RESTRICTIVE);
        uspoof_setAllowedUnicodeSet(checker, &allowed_characters, &status);
        verify_icu_success(status);
        return checker;
    }();
    return checker;
}

bool passes_identifier_spoof_checks(StringView text)
{
    UErrorCode status = U_ZERO_ERROR;
    auto failed_checks = uspoof_checkUnicodeString(identifier_checker(), icu_string(text), nullptr, &status);
    return icu_success(status) && failed_checks == 0;
}

}
