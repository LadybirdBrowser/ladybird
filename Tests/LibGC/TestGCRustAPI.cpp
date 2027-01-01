/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

// NB: Defined in Tests/LibGC/RustAPI, through libgc_api. A failed assertion there panics, which aborts the test.
extern "C" void libgc_api_test_cells_live_while_reachable_and_are_destroyed_once_not();
extern "C" void libgc_api_test_a_cell_that_a_visited_word_refers_to_lives_where_it_is();
extern "C" void libgc_api_test_forwarding_across_blocks_and_allocators();
extern "C" void libgc_api_test_moved_cells_have_their_external_memory_measured_again();
extern "C" void libgc_api_test_walks_leave_out_dead_cells_and_collect_nothing();

TEST_CASE(rust_cells_live_while_reachable_and_are_destroyed_once_not)
{
    libgc_api_test_cells_live_while_reachable_and_are_destroyed_once_not();
}

TEST_CASE(a_cell_that_a_visited_word_refers_to_lives_where_it_is)
{
    libgc_api_test_a_cell_that_a_visited_word_refers_to_lives_where_it_is();
}

TEST_CASE(forwarding_across_blocks_and_allocators)
{
    libgc_api_test_forwarding_across_blocks_and_allocators();
}

TEST_CASE(moved_cells_have_their_external_memory_measured_again)
{
    libgc_api_test_moved_cells_have_their_external_memory_measured_again();
}

TEST_CASE(walks_leave_out_dead_cells_and_collect_nothing)
{
    libgc_api_test_walks_leave_out_dead_cells_and_collect_nothing();
}
