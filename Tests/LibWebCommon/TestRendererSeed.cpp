/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWebCommon/HTML/RendererSeed.h>

using Web::HTML::CrossProcessId;

TEST_CASE(derivations_depend_on_the_seed_and_the_document)
{
    auto seed = Web::HTML::generate_renderer_seed();
    auto other_seed = Web::HTML::generate_renderer_seed();
    CrossProcessId document_id { .namespace_id = 2, .local_id = 1 };
    CrossProcessId other_document_id { .namespace_id = 2, .local_id = 2 };

    auto nonce = Web::HTML::derive_sandboxed_origin_nonce(seed, document_id);
    EXPECT_EQ(nonce, Web::HTML::derive_sandboxed_origin_nonce(seed, document_id));
    EXPECT_NE(nonce, Web::HTML::derive_sandboxed_origin_nonce(seed, other_document_id));
    EXPECT_NE(nonce, Web::HTML::derive_sandboxed_origin_nonce(other_seed, document_id));

    auto environment_id = Web::HTML::derive_environment_id(seed, document_id);
    EXPECT_EQ(environment_id, Web::HTML::derive_environment_id(seed, document_id));
    EXPECT_NE(environment_id, Web::HTML::derive_environment_id(seed, other_document_id));
    EXPECT_NE(environment_id, Web::HTML::derive_environment_id(other_seed, document_id));
}
