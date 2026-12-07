/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

#include <AK/AddOnlyAtomicSet.h>
#include <AK/Vector.h>

static Vector<int> values_of(AddOnlyAtomicSet<int, 4> const& set)
{
    Vector<int> values;
    set.for_each([&](int value) {
        values.append(value);
        return IterationDecision::Continue;
    });
    return values;
}

TEST_CASE(values_are_in_the_order_they_were_added)
{
    AddOnlyAtomicSet<int, 4> set;
    set.add(3);
    set.add(1);
    set.add(2);

    EXPECT_EQ(values_of(set), (Vector<int> { 3, 1, 2 }));
}

TEST_CASE(adding_a_value_again_takes_no_room)
{
    AddOnlyAtomicSet<int, 4> set;
    for (int i = 0; i < 10; ++i)
        set.add(7);
    set.add(8);
    set.add(9);
    set.add(10);

    EXPECT_EQ(values_of(set), (Vector<int> { 7, 8, 9, 10 }));
}

TEST_CASE(contains_only_the_values_added)
{
    AddOnlyAtomicSet<int, 4> set;
    EXPECT(!set.contains(1));
    set.add(1);
    set.add(2);

    EXPECT(set.contains(1));
    EXPECT(set.contains(2));
    EXPECT(!set.contains(3));
}

TEST_CASE(for_each_stops_where_the_callback_says)
{
    AddOnlyAtomicSet<int, 4> set;
    set.add(1);
    set.add(2);
    set.add(3);

    Vector<int> values;
    set.for_each([&](int value) {
        values.append(value);
        return value == 2 ? IterationDecision::Break : IterationDecision::Continue;
    });
    EXPECT_EQ(values, (Vector<int> { 1, 2 }));
}
