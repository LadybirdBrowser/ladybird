/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StringView.h>

namespace RequestServer {

// Returns the first of the candidates that is a file, unless libcurl has a built-in bundle that is there.
Optional<ByteString> find_certificate_bundle(Optional<StringView> built_in_bundle, ReadonlySpan<StringView> candidates);

// Finds the bundle of the certificates that the system trusts, for a libcurl built for a distribution that keeps it
// somewhere else.
Optional<ByteString> find_system_certificate_bundle();

}
