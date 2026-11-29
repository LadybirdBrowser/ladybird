/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Fetch ids in the recorded commands are numbered from 1 in the order the case started them. Request ids are the
// stand-in RequestServer client's, which start at 0 in each case.

#include "FetchTestFixtures.h"

using namespace FetchTest;

static HTTP::Header location(StringView value)
{
    return { "Location"sv, value };
}

static Vector<ByteString> describe_responses(AlgorithmCalls const& record)
{
    Vector<ByteString> responses;
    for (auto const& response : record.responses) {
        if (response->is_aborted_network_error())
            responses.append("aborted network error");
        else if (response->is_network_error())
            responses.append(ByteString::formatted("network error: {}", response->network_error_message().value_or({})));
        else
            responses.append(ByteString::number(response->status()));
    }
    return responses;
}

TEST_CASE(an_abort_before_the_engine_runs_a_followed_hop_hands_nothing_more_over)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_navigation_request_for("http://127.0.0.1:8000/abort-redirect"sv);
    auto controller = GC::make_root(harness.fetch_as_a_navigation(request, recording_responses(harness.realm->heap(), record)));
    auto redirect_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(redirect_id, 302, { location("/abort-final"sv) });
    harness.run_until_responses(record, 1);

    harness.with_execution_context([&] {
        controller->process_next_manual_redirect();
        controller->abort(*harness.realm, {});
    });
    harness.run_until_step(commands, "abort 1"sv);
    request_server.wait_for_message("stop 0"sv);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "follow redirect of 1", "abort 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /abort-redirect", "release lease 0", "stop 0" }));
    EXPECT_EQ(describe_responses(*record), (Vector<ByteString> { "302" }));
    EXPECT(!is_rooted(controller->token()));
}

TEST_CASE(a_stop_before_the_engine_runs_a_followed_hop_starts_no_request)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    FetchHarness harness;
    auto commands = harness.record_commands();
    StandInRequestServer request_server { harness };

    auto record = make_ref_counted<AlgorithmCalls>();
    auto request = harness.create_navigation_request_for("http://127.0.0.1:8000/stop-redirect"sv);
    auto controller = GC::make_root(harness.fetch_as_a_navigation(request, recording_responses(harness.realm->heap(), record)));
    auto redirect_id = request_server.wait_for_request("GET"sv);
    request_server.send_headers(redirect_id, 302, { location("/stop-final"sv) });
    harness.run_until_responses(record, 1);

    harness.with_execution_context([&] {
        controller->process_next_manual_redirect();
        controller->stop_fetch();
    });
    harness.run_until_step(commands, "stop 1"sv);
    request_server.wait_for_message("stop 0"sv);
    harness.run_until_step(commands, "end of fetch 1"sv);
    harness.settle();

    EXPECT_EQ(commands->steps, (Vector<ByteString> { "start fetch 1", "follow redirect of 1", "stop 1", "end of fetch 1" }));
    EXPECT_EQ(request_server.messages(), (Vector<ByteString> { "start 0 GET /stop-redirect", "release lease 0", "stop 0" }));
    EXPECT_EQ(describe_responses(*record), (Vector<ByteString> { "302" }));
    EXPECT(!request->done());
    EXPECT(!is_rooted(controller->token()));
}
