/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/ByteReader.h>
#include <AK/MemoryStream.h>
#include <AK/NumericLimits.h>
#include <AK/Queue.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/Message.h>
#include <LibTest/TestCase.h>

#include "StructuredSerializeEntryPoints.h"

// NOTE: These tests use the persistent main-thread VM, so they must not share a
// process with tests that create their own JS::VM.

// A window for the tests, whose global object has the SharedArrayBuffer constructor as SharedArrayBufferForTesting.
static TestWindow* create_window_with_shared_array_buffer_constructor()
{
    auto* test_window = new TestWindow { create_test_window() };
    Web::Bindings::define_shared_array_buffer_constructor_global_for_testing(test_window->settings(), "SharedArrayBufferForTesting"_utf16_fly_string);
    return test_window;
}

static Web::HTML::EnvironmentSettingsObject& source_settings()
{
    static auto& test_window = *create_window_with_shared_array_buffer_constructor();
    return test_window.settings();
}

static Web::HTML::EnvironmentSettingsObject& target_settings()
{
    static auto& test_window = *create_window_with_shared_array_buffer_constructor();
    return test_window.settings();
}

// A new SharedArrayBuffer of the contents in the realm of the settings object, as script constructs one: its fixed-length
// shared Data Block is a store that agents on other threads can share. A max byte length makes it growable.
static TestValue make_shared_array_buffer(Web::HTML::EnvironmentSettingsObject& settings, StringView contents, Optional<u32> max_byte_length = {})
{
    auto options = max_byte_length.has_value() ? ByteString::formatted(", {{ maxByteLength: {} }}", *max_byte_length) : ByteString {};
    return create_test_value(settings, ByteString::formatted(R"~~~((contents => {{
        let buffer = new SharedArrayBufferForTesting(contents.length{});
        new Uint8Array(buffer).set(Array.from(contents, character => character.charCodeAt(0)));
        return buffer;
    }})("{}"))~~~",
                                           options, contents));
}

static Web::HTML::IPCSerializationRecord serialize_same_agent(TestValue const& value)
{
    return MUST(structured_serialize(value, AllowSharedArrayBuffersForTesting::SameAgentAlways));
}

static TestValue deserialize(Web::HTML::IPCSerializationRecord const& record, Web::HTML::EnvironmentSettingsObject& settings)
{
    return MUST(structured_deserialize(record, settings));
}

// Whether the value is a SharedArrayBuffer of the realm of its settings object.
static bool is_shared_array_buffer(TestValue const& value)
{
    return value.boolean("v => v instanceof SharedArrayBufferForTesting"sv);
}

static Utf16String contents_of(TestValue const& buffer)
{
    return buffer.string("v => String.fromCharCode(...new Uint8Array(v))"sv);
}

// Writes the character at the index of the buffer.
static void write_to(TestValue const& buffer, size_t index, char character)
{
    (void)buffer.apply(ByteString::formatted("v => {{ new Uint8Array(v)[{}] = {}; }}", index, static_cast<u8>(character)));
}

static Web::HTML::IPCSerializationRecord ipc_round_trip(Web::HTML::IPCSerializationRecord const& record)
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    MUST(encoder.encode(record));

    FixedMemoryStream stream { buffer.data().span() };
    Queue<IPC::Attachment> attachments;
    IPC::Decoder decoder { stream, attachments };
    return MUST(decoder.decode<Web::HTML::IPCSerializationRecord>());
}

TEST_CASE(same_agent_clone_aliases_the_backing_store)
{
    auto source = make_shared_array_buffer(source_settings(), "shared array buffer"sv);

    auto record = serialize_same_agent(source);
    EXPECT(record.same_agent_side_table);
    auto clone = deserialize(record, target_settings());
    EXPECT(is_shared_array_buffer(clone));
    EXPECT_EQ(number_property(clone, "byteLength"sv), number_property(source, "byteLength"sv));
    // NB: The clone is another object than the source, which does not have the properties of the source.
    (void)source.apply("v => { v.markerForTesting = true; }"sv);
    EXPECT(clone.boolean("v => v.markerForTesting === undefined"sv));
    write_to(source, 0, 'S');
    EXPECT_EQ(contents_of(clone).code_unit_at(0), static_cast<u16>('S'));
    write_to(clone, 1, 'C');
    EXPECT_EQ(contents_of(source).code_unit_at(1), static_cast<u16>('C'));
}

TEST_CASE(alias_chains_are_flattened)
{
    auto source = make_shared_array_buffer(source_settings(), "flatten me"sv);

    auto first_record = serialize_same_agent(source);
    auto first_clone = deserialize(first_record, target_settings());

    // Cloning the clone back into the source realm must reference the original
    // storage, not a copy of the intermediate clone.
    auto second_record = serialize_same_agent(first_clone);
    auto second_clone = deserialize(second_record, source_settings());
    write_to(source, 0, 'S');
    EXPECT_EQ(contents_of(second_clone).code_unit_at(0), static_cast<u16>('S'));
    write_to(second_clone, 1, 'C');
    EXPECT_EQ(contents_of(source).code_unit_at(1), static_cast<u16>('C'));
    EXPECT_EQ(contents_of(first_clone).code_unit_at(1), static_cast<u16>('C'));
}

TEST_CASE(shared_array_buffer_reached_through_a_view_is_aliased)
{
    auto source = make_shared_array_buffer(source_settings(), "viewed buffer"sv);
    auto view = source.derived("v => new Uint8Array(v)"sv);

    auto record = serialize_same_agent(view);
    auto value = deserialize(record, target_settings());
    EXPECT(value.boolean("v => v instanceof Uint8Array"sv));
    auto cloned_buffer = property_of(value, "buffer"sv);
    EXPECT(is_shared_array_buffer(cloned_buffer));
    write_to(source, 0, 'S');
    EXPECT_EQ(contents_of(cloned_buffer).code_unit_at(0), static_cast<u16>('S'));
}

TEST_CASE(ipc_round_trip_degrades_to_a_copy)
{
    auto source = make_shared_array_buffer(source_settings(), "copied across processes"sv);

    auto record = ipc_round_trip(serialize_same_agent(source));
    EXPECT(!record.same_agent_side_table);
    auto clone = deserialize(record, target_settings());
    EXPECT(is_shared_array_buffer(clone));
    EXPECT_EQ(number_property(clone, "byteLength"sv), number_property(source, "byteLength"sv));
    EXPECT_EQ(contents_of(clone), contents_of(source));

    write_to(source, 0, 'X');
    EXPECT_NE(contents_of(clone).code_unit_at(0), static_cast<u16>('X'));
}

TEST_CASE(growable_shared_array_buffer_aliases_the_backing_store)
{
    auto source = make_shared_array_buffer(source_settings(), "growable"sv, 128);

    auto record = serialize_same_agent(source);
    EXPECT(record.same_agent_side_table);
    auto clone = deserialize(record, target_settings());
    EXPECT(is_shared_array_buffer(clone));
    EXPECT(clone.boolean("v => v.growable"sv));
    EXPECT_EQ(number_property(clone, "maxByteLength"sv), 128);
    EXPECT_EQ(contents_of(clone), contents_of(source));
    write_to(source, 0, 'S');
    EXPECT_EQ(contents_of(clone).code_unit_at(0), static_cast<u16>('S'));
}

TEST_CASE(zero_length_shared_array_buffer_round_trips)
{
    auto source = make_shared_array_buffer(source_settings(), {});

    auto clone = deserialize(serialize_same_agent(source), target_settings());
    EXPECT(is_shared_array_buffer(clone));
    EXPECT_EQ(number_property(clone, "byteLength"sv), 0);
}

TEST_CASE(cross_origin_isolation_gate_still_applies_by_default)
{
    auto source = make_shared_array_buffer(source_settings(), "gated"sv);

    // The default serialization mode keeps the cross-origin isolated capability check, and
    // the capability is never granted today, so web-visible SharedArrayBuffer clones throw.
    auto result = structured_serialize(source);
    EXPECT(result.is_error());
}

TEST_CASE(storage_serialization_rejects_shared_array_buffers)
{
    auto source = make_shared_array_buffer(source_settings(), "not for storage"sv);

    auto result = structured_serialize_for_storage(source);
    EXPECT(result.is_error());
}

TEST_CASE(clone_has_the_lengths_of_the_buffer_that_it_shares)
{
    auto fixed_buffer = [](StringView contents) { return make_shared_array_buffer(source_settings(), contents); };
    auto growable_buffer = [](StringView contents, u32 max_byte_length) { return make_shared_array_buffer(source_settings(), contents, max_byte_length); };
    auto expect_lengths_of_shared_buffer = [](TestValue const& serialized, TestValue const& shared) {
        auto record = serialize_same_agent(serialized);
        record.same_agent_side_table = serialize_same_agent(shared).same_agent_side_table;
        auto clone = deserialize(record, target_settings());
        for (auto property : { "byteLength"sv, "maxByteLength"sv })
            EXPECT_EQ(number_property(clone, property), number_property(shared, property));
        EXPECT_EQ(clone.boolean("v => v.growable"sv), shared.boolean("v => v.growable"sv));
        if (number_property(shared, "byteLength"sv) == 0)
            return;
        write_to(shared, 0, 'S');
        EXPECT_EQ(contents_of(clone).code_unit_at(0), static_cast<u16>('S'));
    };

    expect_lengths_of_shared_buffer(fixed_buffer("a longer buffer"sv), fixed_buffer("short"sv));
    expect_lengths_of_shared_buffer(fixed_buffer("short"sv), fixed_buffer("a longer buffer"sv));
    expect_lengths_of_shared_buffer(fixed_buffer("short"sv), growable_buffer("longer"sv, 64));
    expect_lengths_of_shared_buffer(growable_buffer("longer"sv, 64), fixed_buffer("short"sv));
    expect_lengths_of_shared_buffer(growable_buffer("short"sv, 64), growable_buffer("longer"sv, 128));
    expect_lengths_of_shared_buffer(growable_buffer("longer"sv, 128), growable_buffer("short"sv, 64));
    for (auto const& empty : { fixed_buffer(""sv), growable_buffer(""sv, 0) }) {
        expect_lengths_of_shared_buffer(fixed_buffer("short"sv), empty);
        expect_lengths_of_shared_buffer(growable_buffer("short"sv, 64), empty);
        expect_lengths_of_shared_buffer(empty, fixed_buffer("short"sv));
        expect_lengths_of_shared_buffer(empty, growable_buffer("short"sv, 64));
    }
}

TEST_CASE(record_of_a_buffer_missing_from_its_side_table_is_rejected)
{
    auto shared = make_shared_array_buffer(source_settings(), "shared"sv);
    for (auto options : { ""sv, ", { maxByteLength: 8 }"sv }) {
        auto buffers = create_test_value(source_settings(), ByteString::formatted("[1, 2].map(() => new SharedArrayBufferForTesting(4{}))", options));
        auto record = serialize_same_agent(buffers);
        EXPECT(!structured_deserialize(record, target_settings()).is_error());

        record.same_agent_side_table = serialize_same_agent(shared).same_agent_side_table;
        EXPECT(structured_deserialize(record, target_settings()).is_error());

        record.same_agent_side_table = nullptr;
        EXPECT(!structured_deserialize(record, target_settings()).is_error());
    }
}

TEST_CASE(growable_shared_array_buffer_that_grew_after_serialization_is_shared)
{
    auto source = make_shared_array_buffer(source_settings(), "growable"sv, 128);
    auto record = serialize_same_agent(source);
    (void)source.apply("v => { v.grow(64); }"sv);

    auto clone = deserialize(record, target_settings());
    EXPECT_EQ(number_property(clone, "byteLength"sv), 64);
    write_to(source, 60, 'S');
    EXPECT_EQ(contents_of(clone).code_unit_at(60), static_cast<u16>('S'));
}

TEST_CASE(clone_of_an_empty_growable_copy_grows_with_it)
{
    auto record = serialize_same_agent(make_shared_array_buffer(source_settings(), ""sv, 64));
    record.same_agent_side_table = nullptr;
    auto copy = deserialize(record, source_settings());

    auto clone = deserialize(serialize_same_agent(copy), target_settings());
    (void)copy.apply("v => { v.grow(32); }"sv);
    EXPECT_EQ(number_property(clone, "byteLength"sv), 32);
    write_to(copy, 20, 'S');
    EXPECT_EQ(contents_of(clone).code_unit_at(20), static_cast<u16>('S'));
}

TEST_CASE(copy_with_a_max_byte_length_over_the_limit_is_rejected)
{
    auto record = serialize_same_agent(make_shared_array_buffer(source_settings(), ""sv, 64));
    record.same_agent_side_table = nullptr;
    EXPECT(!structured_deserialize(record, target_settings()).is_error());

    // NB: The max byte length is what the record ends with.
    auto max_byte_length = record.data.span().slice_from_end(sizeof(u64));
    EXPECT_EQ(max_byte_length[0], 64);
    for (u64 too_long : { 4 * GiB + 1, NumericLimits<u64>::max() }) {
        ByteReader::store(max_byte_length.data(), too_long);
        EXPECT(structured_deserialize(record, target_settings()).is_error());
    }
}

TEST_CASE(internal_empty_value_is_not_serialized)
{
    EXPECT(Web::Bindings::structured_serialize_rejects_empty_value_for_testing(source_settings()));
}
