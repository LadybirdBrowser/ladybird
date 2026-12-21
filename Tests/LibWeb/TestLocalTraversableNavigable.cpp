/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "FetchTestDocument.h"
#include <LibTest/TestCase.h>

TEST_CASE(sandboxed_popup_takes_the_origin_its_owner_determined)
{
    install_font_plugin();
    auto opener = create_test_document();

    auto initial_history_entry = Web::HTML::create_initial_session_history_entry_descriptor({ 2, 1 }, { 2, 2 }, {}, {});
    auto origin = URL::Origin::create_opaque();
    initial_history_entry.document_state.origin = origin;

    auto& page = Web::Bindings::create_a_window_for_testing().relevant_settings_object().page();
    auto popup = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, opener->browsing_context(), move(initial_history_entry), {}, {}, Web::HTML::SandboxingFlagSet::SandboxedOrigin);
    page.set_top_level_traversable(popup);

    EXPECT_EQ(popup->active_document()->origin(), origin);
}
