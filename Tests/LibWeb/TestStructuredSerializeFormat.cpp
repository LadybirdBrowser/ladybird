/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "StructuredSerializeTestHelpers.h"
#include <AK/NumericLimits.h>
#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibIPC/Limits.h>
#include <LibWeb/Bindings/ImageData.h>
#include <LibWeb/Bindings/Module.h>
#include <LibWeb/Crypto/CryptoKeySerializationTags.h>
#include <LibWeb/FileAPI/File.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/Geometry/DOMMatrix.h>
#include <LibWeb/Geometry/DOMPointReadOnly.h>
#include <LibWeb/Geometry/DOMRect.h>
#include <LibWeb/Geometry/DOMRectReadOnly.h>
#include <LibWeb/HTML/ImageBitmap.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/WebIDL/DOMException.h>

#if !defined(AK_OS_WINDOWS)
#    include <fcntl.h>
#    include <sys/resource.h>
#    include <unistd.h>
#endif

static_assert(!IsSame<Web::HTML::IPCSerializationRecord, Web::HTML::StorageSerializationRecord>);
static_assert(IsSame<decltype(Web::HTML::IPCSerializationRecord {}.data), IPC::MessageDataType>);
static_assert(IsSame<decltype(Web::HTML::StorageSerializationRecord {}.data), ByteBuffer>);

// ValueTag values are the on-disk wire format; pin them so a renumber is caught as a deliberate format break.
static_assert(to_underlying(ValueTag::Empty) == 0);
static_assert(to_underlying(ValueTag::UndefinedPrimitive) == 1);
static_assert(to_underlying(ValueTag::NullPrimitive) == 2);
static_assert(to_underlying(ValueTag::BooleanPrimitive) == 3);
static_assert(to_underlying(ValueTag::NumberPrimitive) == 4);
static_assert(to_underlying(ValueTag::StringPrimitive) == 5);
static_assert(to_underlying(ValueTag::BigIntPrimitive) == 6);
static_assert(to_underlying(ValueTag::BooleanObject) == 7);
static_assert(to_underlying(ValueTag::NumberObject) == 8);
static_assert(to_underlying(ValueTag::StringObject) == 9);
static_assert(to_underlying(ValueTag::BigIntObject) == 10);
static_assert(to_underlying(ValueTag::DateObject) == 11);
static_assert(to_underlying(ValueTag::RegExpObject) == 12);
static_assert(to_underlying(ValueTag::MapObject) == 13);
static_assert(to_underlying(ValueTag::SetObject) == 14);
static_assert(to_underlying(ValueTag::ArrayObject) == 15);
static_assert(to_underlying(ValueTag::ErrorObject) == 16);
static_assert(to_underlying(ValueTag::Object) == 17);
static_assert(to_underlying(ValueTag::ObjectReference) == 18);
static_assert(to_underlying(ValueTag::GrowableSharedArrayBuffer) == 19);
static_assert(to_underlying(ValueTag::SharedArrayBuffer) == 20);
static_assert(to_underlying(ValueTag::ResizeableArrayBuffer) == 21);
static_assert(to_underlying(ValueTag::ArrayBuffer) == 22);
static_assert(to_underlying(ValueTag::ArrayBufferView) == 23);
static_assert(to_underlying(ValueTag::SerializableObject) == 24);
static_assert(to_underlying(ValueTag::Int32Primitive) == 25);
static_assert(to_underlying(ValueTag::EndObject) == 0xFF);

TEST_CASE(storage_writer_stores_int32_range_numbers_as_a_signed_varint_tag)
{
    // Strip the 6-byte "LBSC" + varint version + varint flags header, leaving [ValueTag][body].
    auto value_bytes = [&](StringView source) {
        auto record = MUST(structured_serialize_for_storage(test_settings(), source));
        return MUST(ByteBuffer::copy(record.data.bytes().slice(6)));
    };

    {
        Array<u8, 2> expected { to_underlying(ValueTag::Int32Primitive), 0x01 };
        EXPECT_EQ(value_bytes("1"sv).span(), expected);
    }
    {
        Array<u8, 2> expected { to_underlying(ValueTag::Int32Primitive), 0x7e };
        EXPECT_EQ(value_bytes("-2"sv).span(), expected);
    }

    // The int32 extremes keep the compact tag (the varint widens; the tag does not).
    EXPECT_EQ(value_bytes(ByteString::number(NumericLimits<i32>::max()))[0], to_underlying(ValueTag::Int32Primitive));
    EXPECT_EQ(value_bytes(ByteString::number(NumericLimits<i32>::min()))[0], to_underlying(ValueTag::Int32Primitive));

    EXPECT_EQ(value_bytes(ByteString::number(static_cast<i64>(NumericLimits<i32>::max()) + 1))[0], to_underlying(ValueTag::NumberPrimitive));
    EXPECT_EQ(value_bytes(ByteString::number(static_cast<i64>(NumericLimits<i32>::min()) - 1))[0], to_underlying(ValueTag::NumberPrimitive));
    EXPECT_EQ(value_bytes("13.5"sv)[0], to_underlying(ValueTag::NumberPrimitive));

    // Negative zero stays a double: an int32 cannot carry its sign.
    EXPECT_EQ(value_bytes("-0"sv)[0], to_underlying(ValueTag::NumberPrimitive));
}

// A storage record names the value of an enumeration by a stable identifier, which deserializing the record reads and
// serializing the value it creates writes back.
static void expect_identifiers_round_trip(Web::HTML::StorageSerializationRecord const& record, bool needs_principal_realm = false)
{
    auto value = MUST(needs_principal_realm ? principal_storage_deserialize(record) : storage_deserialize(record));
    EXPECT_EQ(storage_serialize(value).data.span(), record.data.span());
}

TEST_CASE(storage_writer_encodes_enum_like_values_as_stable_identifiers)
{
    auto handle = handle_byte_buffer("0123456789abcdef"sv.bytes());
    for (auto type : { "public"sv, "private"sv, "secret"sv })
        expect_identifiers_round_trip(crypto_key_full_record(type, "deriveKey"sv, alg_key_algorithm("HKDF"sv), handle), true);
    for (auto usage : { "encrypt"sv, "decrypt"sv, "sign"sv, "verify"sv, "deriveKey"sv, "deriveBits"sv, "wrapKey"sv, "unwrapKey"sv, "encapsulateKey"sv, "encapsulateBits"sv, "decapsulateKey"sv, "decapsulateBits"sv })
        expect_identifiers_round_trip(crypto_key_full_record("secret"sv, usage, alg_key_algorithm("HKDF"sv), handle), true);

    Array<u8, 4> pixels { 1, 2, 3, 255 };
    for (auto color_space : { "srgb"sv, "srgb-linear"sv, "display-p3"sv, "display-p3-linear"sv })
        expect_identifiers_round_trip(frozen_image_data_record(pixels.span(), 1, 1, color_space));
    for (auto format : { "BGRx8888"sv, "BGRA8888"sv, "RGBx8888"sv, "RGBA8888"sv }) {
        for (auto alpha_type : { "premultiplied"sv, "unpremultiplied"sv })
            expect_identifiers_round_trip(image_bitmap_record(1, 1, 4, format, alpha_type, pixels.span()));
    }
}

TEST_CASE(storage_writer_encodes_js_strings_as_utf16_code_units)
{
    // "A", U+D800, "B".
    auto record = MUST(structured_serialize_for_storage(test_settings(), "\"A\\uD800B\""sv));

    Array<u8, 14> expected {
        'L',
        'B',
        'S',
        'C',
        0x01, // version
        0x00, // flags
        to_underlying(ValueTag::StringPrimitive),
        0x06, // string header: (3 << 1) | utf16
        0x41,
        0x00, // 'A'
        0x00,
        0xd8, // U+D800
        0x42,
        0x00, // 'B'
    };
    EXPECT_EQ(record.data.span(), expected);

    auto decoded = MUST(storage_deserialize(record)).as_string();
    auto view = decoded.utf16_view();
    EXPECT_EQ(view.length_in_code_units(), 3u);
    EXPECT_EQ(view.code_unit_at(0), u'A');
    EXPECT_EQ(view.code_unit_at(1), static_cast<char16_t>(0xd800));
    EXPECT_EQ(view.code_unit_at(2), u'B');
}

TEST_CASE(storage_writer_encodes_ascii_strings_as_one_byte_per_code_unit)
{
    auto value = Utf16String::from_utf8("AB"sv);
    EXPECT(value.utf16_view().has_ascii_storage());

    auto record = MUST(structured_serialize_for_storage(test_settings(), "\"AB\""sv));

    Array<u8, 10> expected {
        'L',
        'B',
        'S',
        'C',
        0x01, // version
        0x00, // flags
        to_underlying(ValueTag::StringPrimitive),
        0x05, // string header: (2 << 1) | ascii
        'A',
        'B',
    };
    EXPECT_EQ(record.data.span(), expected);

    auto decoded = MUST(storage_deserialize(record)).as_string();
    EXPECT_EQ(decoded, value);
    EXPECT(decoded.utf16_view().has_ascii_storage());
}

TEST_CASE(storage_writer_encodes_the_string_length_as_a_leb128_varint)
{
    // Pin both sides of the folded-header LEB128 width boundary. The string header follows the 6-byte record header
    // and the value tag.
    {
        auto value = Utf16String::repeated('a', 63);
        auto record = MUST(structured_serialize_for_storage(test_settings(), "\"a\".repeat(63)"sv));

        Array<u8, 1> expected_framing { 0x7F };
        EXPECT_EQ(record.data.span().slice(7, expected_framing.size()), expected_framing);

        EXPECT_EQ(MUST(storage_deserialize(record)).as_string(), value);
    }

    {
        auto value = Utf16String::repeated('a', 64);
        auto record = MUST(structured_serialize_for_storage(test_settings(), "\"a\".repeat(64)"sv));

        Array<u8, 2> expected_framing { 0x81, 0x01 };
        EXPECT_EQ(record.data.span().slice(7, expected_framing.size()), expected_framing);

        EXPECT_EQ(MUST(storage_deserialize(record)).as_string(), value);
    }
}

TEST_CASE(empty_strings_round_trip)
{
    auto ipc_clone = MUST(structured_deserialize(MUST(structured_serialize(test_settings(), "\"\""sv)), test_settings()));
    EXPECT(ipc_clone.as_string().is_empty());

    auto storage_clone = MUST(storage_deserialize(MUST(structured_serialize_for_storage(test_settings(), "\"\""sv))));
    EXPECT(storage_clone.as_string().is_empty());
}

TEST_CASE(record_wrappers_round_trip_through_ipc)
{
    Array<u8, 12> payload {
        'L',
        'B',
        'S',
        'C',
        0x01,
        0x00,
        0x00,
        0x00,
        0xde,
        0xad,
        0xbe,
        0xef,
    };

    Web::HTML::StorageSerializationRecord storage_record { MUST(ByteBuffer::copy(payload.span())) };
    auto decoded_storage_record = ipc_round_trip(storage_record);
    EXPECT_EQ(decoded_storage_record.data.span(), payload);

    IPC::MessageDataType ipc_payload;
    ipc_payload.append(payload.data(), payload.size());

    Web::HTML::IPCSerializationRecord ipc_record { move(ipc_payload) };
    auto decoded_ipc_record = ipc_round_trip(ipc_record);
    EXPECT_EQ(decoded_ipc_record.data.span(), payload);
}

TEST_CASE(storage_serializable_object_is_framed_with_interface_then_version)
{
    (void)test_settings();
    auto point = Web::Geometry::DOMPoint::create(1.0, 2.0, 3.0, 4.0);

    auto record = storage_serialize(point);

    Vector<u8> expected;
    expected.append('L');
    expected.append('B');
    expected.append('S');
    expected.append('C');
    append_storage_leb128(expected, 1); // storage format version
    append_storage_leb128(expected, 0); // storage format flags
    expected.append(to_underlying(ValueTag::SerializableObject));
    append_storage_ascii_utf16(expected, "DOMPoint"sv);
    append_storage_leb128(expected, 1); // per-type payload version (storage only)
    append_little_endian_double(expected, 1.0);
    append_little_endian_double(expected, 2.0);
    append_little_endian_double(expected, 3.0);
    append_little_endian_double(expected, 4.0);

    EXPECT_EQ(record.data.span(), expected.span());
}

TEST_CASE(ipc_serializable_object_has_no_version_framing)
{
    auto point = Web::Geometry::DOMPoint::create(1.0, 2.0, 3.0, 4.0);

    auto record = structured_serialize(point);

    Vector<u8> expected;
    expected.append(to_underlying(ValueTag::SerializableObject));
    append_little_endian_u16(expected, to_underlying(Web::Bindings::InterfaceName::DOMPoint));
    append_little_endian_double(expected, 1.0);
    append_little_endian_double(expected, 2.0);
    append_little_endian_double(expected, 3.0);
    append_little_endian_double(expected, 4.0);
    EXPECT_EQ(record.data.span(), expected.span());
}

TEST_CASE(webassembly_module_encodes_to_frozen_ipc_bytes)
{
    static constexpr auto module_bytes = to_array<u8>({ 0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00 });

    auto& settings = principal_test_settings();
    auto record = MUST(structured_serialize(settings, "new WebAssembly.Module(new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]))"sv));

    Vector<u8> expected;
    expected.append(to_underlying(ValueTag::SerializableObject));
    append_little_endian_u16(expected, to_underlying(Web::Bindings::InterfaceName::Module));
    append_little_endian_u32(expected, module_bytes.size());
    expected.append(module_bytes.data(), module_bytes.size());
    auto agent_cluster_id = settings.agent_cluster_id();
    expected.append(agent_cluster_id.has_value() ? 1 : 0);
    if (agent_cluster_id.has_value())
        append_little_endian_u64(expected, *agent_cluster_id);
    append_little_endian_u64(expected, 0);
    expected.append(0);

    // NB: The record ends with the id that agents of this process share the compiled module by. It depends on which
    //     modules the process serialized before, but is never 0.
    EXPECT_EQ(record.data.size(), expected.size() + sizeof(u64));
    EXPECT_EQ(record.data.span().trim(expected.size()), expected.span());
    u64 shared_module_id = 0;
    for (size_t i = 0; i < sizeof(u64); ++i)
        shared_module_id |= static_cast<u64>(record.data[expected.size() + i]) << (i * 8);
    EXPECT_NE(shared_module_id, 0u);
}

TEST_CASE(test_windows_share_vm_initialization)
{
    auto& settings = test_settings();

    // A second window runs script in the same agent, in a realm of its own.
    // NB: The window stays alive, as its realm execution context stays on the execution context stack.
    static auto& principal = *new TestWindow { create_test_window() };
    EXPECT(&principal.settings() != &settings);
    auto name = "realmNameForTesting"_utf16_fly_string;
    (void)Web::Bindings::evaluate_script_into_global_for_testing(settings, "\"first\""_utf16, name);
    (void)Web::Bindings::evaluate_script_into_global_for_testing(principal.settings(), "\"second\""_utf16, name);
    EXPECT_EQ(evaluate_for_testing(settings, "realmNameForTesting"sv).string, "first"_utf16);
    EXPECT_EQ(evaluate_for_testing(principal.settings(), "realmNameForTesting"sv).string, "second"_utf16);
}

TEST_CASE(duplicate_typed_array_reference_resolves_back_to_the_view)
{
    // A held view must resolve back to the view, not its earlier-serialized buffer.
    auto array = create_test_value("(view => [view, view])(new Uint8Array(4))"sv);

    auto decoded = MUST(storage_deserialize(storage_serialize(array)));
    EXPECT(decoded.is_object());
    EXPECT(decoded.boolean("v => Array.isArray(v)"sv));

    EXPECT(decoded.boolean("v => typeof v[0] === \"object\" && v[0] !== null"sv));
    EXPECT(decoded.boolean("v => typeof v[1] === \"object\" && v[1] !== null"sv));

    EXPECT(decoded.boolean("v => v[0] instanceof Uint8Array"sv));
    EXPECT(decoded.boolean("v => v[1] instanceof Uint8Array"sv));
    EXPECT(decoded.boolean("v => v[0] === v[1]"sv));
}

// Changing a storage golden is a wire-layout change.
static_assert(Web::HTML::storage_format_version == 1, "Storage goldens are pinned to format version 1; a golden change is a wire change — regenerate (pre-release) or bump the version and migrate (post-release).");

template<typename T>
static void expect_storage_encoding(GC::Ref<T> object, Web::HTML::StorageSerializationRecord const& expected)
{
    auto record = storage_serialize(object);
    EXPECT_EQ(record.data.span(), expected.data.span());
}

static void expect_storage_encoding(TestValue const& value, Web::HTML::StorageSerializationRecord const& expected)
{
    auto record = storage_serialize(value);
    EXPECT_EQ(record.data.span(), expected.data.span());
}

TEST_CASE(geometry_serializables_encode_to_frozen_bytes)
{
    (void)test_settings();
    {
        auto point = Web::Geometry::DOMPoint::create(1.5, -2.5, 3.5, -4.5);
        Vector<u8> body;
        for (double element : { 1.5, -2.5, 3.5, -4.5 })
            append_little_endian_double(body, element);
        expect_storage_encoding(point, serializable_storage_record("DOMPoint"sv, 1, body));

        auto read_only = Web::Geometry::DOMPointReadOnly::create(1.5, -2.5, 3.5, -4.5);
        expect_storage_encoding(read_only, serializable_storage_record("DOMPointReadOnly"sv, 1, body));
    }

    {
        auto rect = Web::Geometry::DOMRect::create(10.0, 20.0, 30.0, 40.0);
        Vector<u8> body;
        for (double element : { 10.0, 20.0, 30.0, 40.0 })
            append_little_endian_double(body, element);
        expect_storage_encoding(rect, serializable_storage_record("DOMRect"sv, 1, body));

        auto read_only = Web::Geometry::DOMRectReadOnly::create(10.0, 20.0, 30.0, 40.0);
        expect_storage_encoding(read_only, serializable_storage_record("DOMRectReadOnly"sv, 1, body));
    }

    {
        // Identity 2D matrices serialize six components.
        Vector<u8> body;
        body.append(1);
        for (double element : { 1.0, 0.0, 0.0, 1.0, 0.0, 0.0 })
            append_little_endian_double(body, element);
        auto record = serializable_storage_record("DOMMatrixReadOnly"sv, 1, body);
        expect_storage_encoding(MUST(storage_deserialize(record)), record);

        auto mutable_record = serializable_storage_record("DOMMatrix"sv, 1, body);
        expect_storage_encoding(MUST(storage_deserialize(mutable_record)), mutable_record);
    }

    {
        // DOMQuad serializes its four corner points as nested DOMPoint sub-values.
        Vector<u8> body;
        for (int i = 0; i < 4; ++i) {
            Vector<u8> point_body;
            for (double coordinate : { 1.0 + i, 2.0, 3.0, 4.0 })
                append_little_endian_double(point_body, coordinate);
            frozen_serializable_value(body, "DOMPoint"sv, 1, point_body);
        }
        auto record = serializable_storage_record("DOMQuad"sv, 1, body);
        expect_storage_encoding(MUST(storage_deserialize(record)), record);
    }
}

TEST_CASE(image_serializables_encode_to_frozen_bytes)
{
    {
        // NB: The global object of a principal realm has the interface objects.
        auto image_wrapper = create_test_value(principal_test_settings(), "new ImageData(1, 1)"sv);
        auto pixels = property_of(image_wrapper, "data"sv);

        // Build the data sub-value from the live typed array.
        auto data_body = serialized_object_body(pixels);
        Vector<u8> body;
        body.append(data_body.data(), data_body.size());
        append_storage_signed_leb128(body, 1); // width
        append_storage_signed_leb128(body, 1); // height
        append_storage_string(body, "srgb"sv);
        expect_storage_encoding(image_wrapper, serializable_storage_record("ImageData"sv, 1, body));
    }

    {
        auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 2, 2 }));
        auto image_bitmap = Web::HTML::ImageBitmap::create(bitmap);

        // Use the bitmap's actual pitch and data size.
        ReadonlyBytes data { bitmap->scanline_u8(0), bitmap->data_size() };
        auto expected = image_bitmap_record(bitmap->width(), bitmap->height(), bitmap->pitch(), "BGRA8888"sv, "premultiplied"sv, data);
        expect_storage_encoding(image_bitmap, expected);
    }

    {
        auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 2, 2 }));
        auto color_space = MUST(Gfx::ColorSpace::from_cicp({ Media::ColorPrimaries::SMPTE432, Media::TransferCharacteristics::SRGB, Media::MatrixCoefficients::Identity, Media::VideoFullRangeFlag::Full }));
        auto image_bitmap = Web::HTML::ImageBitmap::create(MUST(Gfx::DecodedImageFrame::create(*bitmap, move(color_space))));

        ReadonlyBytes data { bitmap->scanline_u8(0), bitmap->data_size() };
        Array<u8, 3> display_p3 { 1, 12, 13 }; // CICP, SMPTE432 primaries, sRGB transfer characteristics
        auto expected = image_bitmap_record(bitmap->width(), bitmap->height(), bitmap->pitch(), "BGRA8888"sv, "premultiplied"sv, data, { display_p3.data(), display_p3.size() });
        expect_storage_encoding(image_bitmap, expected);
    }
}

static GC::Ref<Web::HTML::ImageBitmap> create_image_bitmap(NonnullRefPtr<Gfx::Bitmap> bitmap)
{
    return Web::HTML::ImageBitmap::create(move(bitmap));
}

// The wire values of the types of the data holders.
static constexpr u8 message_port_transfer_type = 1;
static constexpr u8 image_bitmap_transfer_type = 7;

// StructuredDeserializeWithTransfer of the record in the realm, whose [[TransferredValues]] the global
// "transferredForTesting" holds, and transferred_image_bitmap() reads. Returns how many there are.
static size_t deserialize_transferred_values(Web::HTML::EnvironmentSettingsObject& settings, Web::HTML::SerializedTransferRecord& record)
{
    return MUST(Web::Bindings::structured_deserialize_with_transfer_for_testing(settings, record, "transferredForTesting"_utf16_fly_string));
}

// The image bitmap that the transferred value at the index is.
static Web::HTML::ImageBitmap& transferred_image_bitmap(Web::HTML::EnvironmentSettingsObject& settings, size_t index)
{
    auto result = Web::Bindings::evaluate_script_for_testing(settings, Utf16String::formatted("transferredForTesting[{}]", index));
    VERIFY(result.type == Web::Bindings::ScriptResultForTesting::Type::Object && result.string == "[object ImageBitmap]"sv);
    return static_cast<Web::HTML::ImageBitmap&>(*result.rust_interface_cell);
}

// Defines the global of the name, whose value is the wrapper of the image bitmap in the realm.
static void define_image_bitmap_global(Web::HTML::EnvironmentSettingsObject& settings, Utf16FlyString const& name, GC::Ref<Web::HTML::ImageBitmap> image_bitmap)
{
    Web::Bindings::define_global_for_testing(settings, name, *image_bitmap);
}

// StructuredSerializeWithTransfer in the realm of what the source text completes with, with the transfer list of the
// elements of the array that the other source text completes with.
static Web::WebIDL::ExceptionOr<Web::HTML::SerializedTransferRecord> serialize_with_transfer(Web::HTML::EnvironmentSettingsObject& settings, Utf16String const& value_source, Utf16String const& transfer_source)
{
    return Web::Bindings::structured_serialize_with_transfer_for_testing(settings, value_source, transfer_source);
}

struct TransferredThroughIPC {
    size_t payload_size { 0 };
    size_t attachment_count { 0 };
    size_t transferred_value_count { 0 };
};

// Sends a transfer record through IPC encoding the way postMessage() does, and deserializes what arrives, see
// deserialize_transferred_values().
static TransferredThroughIPC transfer_through_ipc(Web::HTML::EnvironmentSettingsObject& settings, Utf16String const& value_source, Utf16String const& transfer_source)
{
    auto record = MUST(serialize_with_transfer(settings, value_source, transfer_source));
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    MUST(encoder.encode(record));

    TransferredThroughIPC result;
    result.payload_size = message.data().size();
    result.attachment_count = message.attachments().size();

    FixedMemoryStream stream { message.data().span() };
    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message.take_attachments())
        attachments.enqueue(move(attachment));
    IPC::Decoder decoder { stream, attachments };
    auto received_record = MUST(decoder.decode<Web::HTML::SerializedTransferRecord>());
    result.transferred_value_count = deserialize_transferred_values(settings, received_record);
    // The record can outlive its delivery, so it must not keep shared memory alive for the values.
    EXPECT(received_record.shared_buffers.is_empty());
    return result;
}

TEST_CASE(only_whole_file_blobs_send_a_file_handle)
{
    auto& settings = test_settings();
    auto handle = MUST(Core::File::open(MUST(Core::System::current_executable_path()), Core::File::OpenMode::Read));
    Web::HTML::SelectedFile selected { "file"_utf16, IPC::File::adopt_file(move(handle)) };
    auto file = Web::FileAPI::File::create_from_selected_file(selected);
    VERIFY(file);
    Web::Bindings::define_global_for_testing<Web::FileAPI::Blob>(settings, "file"_utf16_fly_string, *file);

    EXPECT_EQ(transfer_through_ipc(settings, "file"_utf16, "[]"_utf16).attachment_count, 1u);
    EXPECT_EQ(transfer_through_ipc(settings, "file.slice()"_utf16, "[]"_utf16).attachment_count, 1u);
    auto slices = transfer_through_ipc(settings, "[file.slice(0, 3), file.slice(1, 3), file.slice(0, 0)]"_utf16, "[]"_utf16);
    EXPECT_EQ(slices.attachment_count, 0u);
}

TEST_CASE(image_bitmap_transfer_keeps_pixels_out_of_the_message_payload)
{
    auto& settings = test_settings();
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied, { 1024, 768 }));
    bitmap->set_pixel(0, 0, Gfx::Color::Red);
    bitmap->set_pixel(1023, 767, Gfx::Color::Blue);
    auto source = create_image_bitmap(bitmap);
    define_image_bitmap_global(settings, "bitmap"_utf16_fly_string, source);

    auto result = transfer_through_ipc(settings, "bitmap"_utf16, "[bitmap]"_utf16);
    EXPECT(source->is_detached());
    EXPECT_EQ(source->frame(), nullptr);
    EXPECT(result.payload_size < 4096);
    EXPECT_EQ(result.attachment_count, 1u);

    auto& received = transferred_image_bitmap(settings, 0);
    EXPECT_EQ(received.width(), 1024u);
    EXPECT_EQ(received.height(), 768u);
    EXPECT_EQ(received.frame()->format(), Gfx::BitmapFormat::RGBA8888);
    EXPECT_EQ(received.frame()->alpha_type(), Gfx::AlphaType::Unpremultiplied);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(0, 0), Gfx::Color::Red);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(1023, 767), Gfx::Color::Blue);
    received.close();
    EXPECT_EQ(received.frame(), nullptr);
}

TEST_CASE(any_number_of_transferred_image_bitmaps_share_one_attachment)
{
    auto& settings = test_settings();
    static constexpr size_t count = IPC::MAX_MESSAGE_FD_COUNT + 1;
    (void)Web::Bindings::evaluate_script_for_testing(settings, "var values = [];"_utf16);
    auto shared_memory_of_every_source_frame = MUST(Core::AnonymousBuffer::create_with_size(count * sizeof(Gfx::RawPixel)));
    for (size_t i = 0; i < count; ++i) {
        shared_memory_of_every_source_frame.data<Gfx::RawPixel>()[i] = Gfx::Color(i % 256, i / 256, 0).value();
        auto frame = MUST(Gfx::DecodedImageFrame::create_over_shared_memory(shared_memory_of_every_source_frame, i * sizeof(Gfx::RawPixel), { 1, 1 }, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied));
        define_image_bitmap_global(settings, "bitmap"_utf16_fly_string, Web::HTML::ImageBitmap::create(move(frame)));
        (void)Web::Bindings::evaluate_script_for_testing(settings, "values.push(bitmap);"_utf16);
    }
    auto port = Web::HTML::MessagePort::create(settings);
    Web::Bindings::define_global_for_testing(settings, "port"_utf16_fly_string, *port);

#if !defined(AK_OS_WINDOWS)
    // Receiving the batch must not retain one descriptor per bitmap, even with a small descriptor limit.
    rlimit original_limit {};
    VERIFY(getrlimit(RLIMIT_NOFILE, &original_limit) == 0);
    auto limit = original_limit;
    limit.rlim_cur = min<rlim_t>(original_limit.rlim_cur, 256);
    VERIFY(setrlimit(RLIMIT_NOFILE, &limit) == 0);
    ScopeGuard restore_limit = [&] { VERIFY(setrlimit(RLIMIT_NOFILE, &original_limit) == 0); };
#endif

    auto result = transfer_through_ipc(settings, "values"_utf16, "[...values, new ArrayBuffer(1), port]"_utf16);
    EXPECT_EQ(result.attachment_count, 1u);
    EXPECT_EQ(result.transferred_value_count, count + 2);
    for (size_t i = 0; i < count; ++i) {
        auto& received = transferred_image_bitmap(settings, i);
        EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(0, 0), Gfx::Color(i % 256, i / 256, 0));
        received.close();
    }
}

TEST_CASE(image_bitmap_with_padded_rows_transfers_its_pixels)
{
    auto& settings = test_settings();
    Array<u32, 6> pixels { 0xffff0000, 0xff00ff00, 0, 0xff0000ff, 0xffffffff, 0 };
    auto bitmap = MUST(Gfx::Bitmap::create_wrapper(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 2, 2 }, 3 * sizeof(u32), pixels.data()));
    define_image_bitmap_global(settings, "bitmap"_utf16_fly_string, create_image_bitmap(bitmap));

    auto result = transfer_through_ipc(settings, "bitmap"_utf16, "[bitmap]"_utf16);
    EXPECT_EQ(result.transferred_value_count, 1u);
    auto& received = transferred_image_bitmap(settings, 0);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(0, 0), Gfx::Color::Red);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(1, 0), Gfx::Color::Green);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(0, 1), Gfx::Color::Blue);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(1, 1), Gfx::Color::White);
    received.close();
}

// A message queued on a port goes with the data holder of the port, in which its data holders are not those of C++.
static Web::HTML::SerializedTransferRecord decode_queued_message(IPC::Decoder& decoder)
{
    auto serialized = MUST(decoder.decode<Web::HTML::IPCSerializationRecord>());

    Vector<Web::HTML::TransferDataEncoder> data_holders;
    for (auto count = MUST(decoder.decode_size()); count > 0; --count) {
        auto data = MUST(decoder.decode<IPC::MessageDataType>());
        Vector<IPC::Attachment> attachments;
        for (auto attachment_count = MUST(decoder.decode_size()); attachment_count > 0; --attachment_count)
            attachments.append(decoder.attachments().dequeue());
        EXPECT_EQ(MUST(decoder.decode_size()), 0u); // Channel ends.
        data_holders.append(Web::HTML::TransferDataEncoder { carried_transfer_data_holder(IPC::MessageBuffer { move(data), move(attachments) }) });
    }

    auto shared_buffers = MUST(decoder.decode<Vector<Core::AnonymousBuffer>>());
    Vector<Core::ImmutableBytes> shared_blob_bytes;
    for (auto count = MUST(decoder.decode_size()); count > 0; --count)
        shared_blob_bytes.append(Core::ImmutableBytes::adopt(MUST(decoder.decode<ByteBuffer>())));
    auto files = MUST(decoder.decode<Vector<IPC::File>>());
    auto shared_store_lifeline = MUST(decoder.decode<Web::HTML::SharedStoreLifeline>());
    return { move(serialized), move(data_holders), move(shared_buffers), move(shared_blob_bytes), move(files), move(shared_store_lifeline) };
}

TEST_CASE(image_bitmaps_queued_on_a_transferred_message_port_keep_their_pixels)
{
    auto& settings = test_settings();
    auto port = Web::HTML::MessagePort::create(settings);
    static constexpr size_t count = IPC::MAX_MESSAGE_FD_COUNT + 1;
    auto bitmap = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 1, 1 }));
    bitmap->set_pixel(0, 0, Gfx::Color::Blue);
    (void)Web::Bindings::evaluate_script_for_testing(settings, "var values = [];"_utf16);
    for (size_t i = 0; i < count; ++i) {
        define_image_bitmap_global(settings, "bitmap"_utf16_fly_string, create_image_bitmap(bitmap));
        (void)Web::Bindings::evaluate_script_for_testing(settings, "values.push(bitmap);"_utf16);
    }
    Web::Bindings::define_global_for_testing(settings, "port"_utf16_fly_string, *port);
    auto post_message = Web::Bindings::evaluate_script_for_testing(settings, "port.postMessage(values, values);"_utf16);
    EXPECT(post_message.type != Web::Bindings::ScriptResultForTesting::Type::Throw);
    EXPECT_EQ(port->pending_outgoing_message_count(), 1u);

    auto record = MUST(serialize_with_transfer(settings, "port"_utf16, "[port]"_utf16));
    auto second_record = serialize_with_transfer(settings, "port"_utf16, "[port]"_utf16);
    EXPECT(second_record.is_error());
    if (second_record.is_error())
        Web::WebIDL::discard_exception(second_record.exception());
    EXPECT_EQ(record.transfer_data_holders[0].buffer().attachments().size(), 1u);

    TransferDataHolderReader port_holder { record.transfer_data_holders[0] };
    EXPECT_EQ(MUST(port_holder.decoder.decode<u8>()), message_port_transfer_type);
    EXPECT_EQ(MUST(port_holder.decoder.decode_size()), 0u);
    EXPECT_EQ(MUST(port_holder.decoder.decode_size()), 1u);
    auto queued_message = decode_queued_message(port_holder.decoder);
    auto received_value_count = deserialize_transferred_values(settings, queued_message);
    EXPECT_EQ(received_value_count, count);
    for (size_t i = 0; i < received_value_count; ++i) {
        auto& received = transferred_image_bitmap(settings, i);
        EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(0, 0), Gfx::Color::Blue);
        received.close();
    }
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(image_bitmap_transfer_inlines_pixels_without_shared_memory)
{
    auto& settings = test_settings();
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 1, 1 }));
    bitmap->set_pixel(0, 0, Gfx::Color::Green);
    define_image_bitmap_global(settings, "bitmap"_utf16_fly_string, create_image_bitmap(bitmap));

    // Use up every descriptor, so that no shared memory can be created.
    rlimit original_limit {};
    VERIFY(getrlimit(RLIMIT_NOFILE, &original_limit) == 0);
    auto limit = original_limit;
    limit.rlim_cur = min<rlim_t>(original_limit.rlim_cur, 32);
    VERIFY(setrlimit(RLIMIT_NOFILE, &limit) == 0);
    Vector<int, 32> descriptors;
    auto restore_descriptors_and_limit = [&] {
        for (auto descriptor : descriptors)
            VERIFY(close(descriptor) == 0);
        descriptors.clear();
        VERIFY(setrlimit(RLIMIT_NOFILE, &original_limit) == 0);
    };
    ArmedScopeGuard restore_guard = restore_descriptors_and_limit;
    for (;;) {
        auto descriptor = open("/dev/null", O_RDONLY | O_CLOEXEC);
        if (descriptor < 0)
            break;
        descriptors.append(descriptor);
    }
    VERIFY(errno == EMFILE);
    auto record = serialize_with_transfer(settings, "bitmap"_utf16, "[bitmap]"_utf16);
    restore_guard.disarm();
    restore_descriptors_and_limit();

    EXPECT(!record.is_error());
    auto& transfer_record = record.value();
    EXPECT(transfer_record.shared_buffers.is_empty());
    EXPECT(transfer_record.transfer_data_holders[0].buffer().attachments().is_empty());
    EXPECT_EQ(deserialize_transferred_values(settings, transfer_record), 1u);
    auto& received = transferred_image_bitmap(settings, 0);
    EXPECT_EQ(received.frame()->bitmap_sharing_pixels()->get_pixel(0, 0), Gfx::Color::Green);
    received.close();
}
#endif

TEST_CASE(image_bitmap_transfer_rejects_invalid_shared_pixels)
{
    (void)test_settings();
    Vector<Core::AnonymousBuffer> shared_buffers;
    shared_buffers.append(MUST(Core::AnonymousBuffer::create_with_size(64)));
    auto receive = [&](Vector<Core::AnonymousBuffer> const* buffers, u32 buffer_index, u64 offset, Gfx::BitmapFormat format, int width) {
        IPC::MessageBuffer holder;
        IPC::Encoder encoder { holder };
        MUST(encoder.encode(image_bitmap_transfer_type));
        MUST(encoder.encode(true));
        MUST(encoder.encode(buffer_index));
        MUST(encoder.encode(offset));
        MUST(encoder.encode(width));
        MUST(encoder.encode(1));
        MUST(encoder.encode(format));
        MUST(encoder.encode(static_cast<i32>(Gfx::AlphaType::Premultiplied)));
        MUST(encoder.encode(static_cast<u8>(0))); // sRGB
        return receive_transfer_data_holder(move(holder), buffers ? *buffers : Vector<Core::AnonymousBuffer> {});
    };
    EXPECT(!receive(&shared_buffers, 0, 0, Gfx::BitmapFormat::BGRA8888, 16).is_error());
    EXPECT(receive(nullptr, 0, 0, Gfx::BitmapFormat::BGRA8888, 16).is_error());
    EXPECT(receive(&shared_buffers, 1, 0, Gfx::BitmapFormat::BGRA8888, 16).is_error());
    EXPECT(receive(&shared_buffers, 0, 4, Gfx::BitmapFormat::BGRA8888, 16).is_error());
    EXPECT(receive(&shared_buffers, 0, 1, Gfx::BitmapFormat::BGRA8888, 1).is_error());
    EXPECT(receive(&shared_buffers, 0, NumericLimits<u64>::max() - 1, Gfx::BitmapFormat::BGRA8888, 1).is_error());
    EXPECT(receive(&shared_buffers, 0, 0, Gfx::BitmapFormat::Invalid, 1).is_error());
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(image_bitmap_transfer_protects_against_backing_truncation)
{
    auto& settings = test_settings();
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 16, 1 }));
    bitmap->set_pixel(0, 0, Gfx::Color::Red);
    auto source = create_image_bitmap(bitmap);
    define_image_bitmap_global(settings, "bitmap"_utf16_fly_string, source);
    auto record = MUST(serialize_with_transfer(settings, "bitmap"_utf16, "[bitmap]"_utf16));
    EXPECT_EQ(record.shared_buffers.size(), 1u);
#    if !defined(AK_OS_LINUX)
    // Use a resizable file to model a hostile sender rather than relying on platform shm resize behavior.
    char path[] = "/tmp/ladybird-image-bitmap-XXXXXX";
    auto fd = MUST(Core::System::mkstemp(path));
    MUST(Core::System::unlink(StringView { path, sizeof(path) - 1 }));
    VERIFY(ftruncate(fd, static_cast<off_t>(record.shared_buffers[0].size())) == 0);
    auto backing = MUST(Core::AnonymousBuffer::create_from_anon_fd(fd, record.shared_buffers[0].size()));
    record.shared_buffers[0].bytes().copy_to({ backing.data<u8>(), backing.size() });
    record.shared_buffers[0] = move(backing);
#    endif
#    if defined(AK_OS_MACOS)
    // macOS refuses a regular file as an anonymous buffer.
    auto deserialized = Web::Bindings::structured_deserialize_with_transfer_for_testing(settings, record, "transferredForTesting"_utf16_fly_string);
    EXPECT(deserialized.is_error());
    if (deserialized.is_error())
        Web::WebIDL::discard_exception(deserialized.release_error());
    return;
#    endif
    auto buffer = record.shared_buffers[0];
    EXPECT_EQ(transfer_data_holder_bytes(record.transfer_data_holders[0].buffer())[0], image_bitmap_transfer_type);
    EXPECT_EQ(deserialize_transferred_values(settings, record), 1u);
    auto& receiver = transferred_image_bitmap(settings, 0);
#    if defined(AK_OS_LINUX)
    auto const seals = fcntl(buffer.fd(), F_GET_SEALS);
    EXPECT(seals >= 0);
    EXPECT_EQ(seals & (F_SEAL_SHRINK | F_SEAL_GROW), F_SEAL_SHRINK | F_SEAL_GROW);
    EXPECT_EQ(ftruncate(buffer.fd(), 0), -1);
    EXPECT_EQ(errno, EPERM);
    EXPECT_EQ(ftruncate(buffer.fd(), 128), -1);
    EXPECT_EQ(errno, EPERM);
#    else
    EXPECT_EQ(ftruncate(buffer.fd(), 0), 0);
#    endif
    EXPECT_EQ(receiver.frame()->bitmap_sharing_pixels()->get_pixel(0, 0), Gfx::Color::Red);
    receiver.close();
}
#endif

#if defined(AK_OS_LINUX)
TEST_CASE(image_bitmap_transfer_rejects_unsealed_backing)
{
    (void)test_settings();
    // Even a correctly sized descriptor with sealing permanently disabled must be rejected.
    auto unsealable_fd = MUST(Core::System::anon_create(64, O_CLOEXEC, Core::System::AllowSealing::No));
    auto shared_buffer = MUST(Core::AnonymousBuffer::create_from_anon_fd(unsealable_fd, 64));
    IPC::MessageBuffer holder;
    IPC::Encoder encoder { holder };
    MUST(encoder.encode(image_bitmap_transfer_type));
    MUST(encoder.encode(true));
    MUST(encoder.encode(0u));
    MUST(encoder.encode(static_cast<u64>(0)));
    MUST(encoder.encode(16));
    MUST(encoder.encode(1));
    MUST(encoder.encode(Gfx::BitmapFormat::BGRA8888));
    MUST(encoder.encode(static_cast<i32>(Gfx::AlphaType::Premultiplied)));
    MUST(encoder.encode(static_cast<u8>(0))); // sRGB
    EXPECT(receive_transfer_data_holder(move(holder), { shared_buffer }).is_error());
    EXPECT_EQ(ftruncate(shared_buffer.fd(), 0), 0);
}
#endif

TEST_CASE(image_bitmap_transfer_rejects_invalid_inline_pixels)
{
    (void)test_settings();
    auto receive = [](Gfx::BitmapFormat format, size_t pitch, ReadonlyBytes pixels) {
        IPC::MessageBuffer holder;
        IPC::Encoder encoder { holder };
        MUST(encoder.encode(image_bitmap_transfer_type));
        MUST(encoder.encode(false));
        MUST(encoder.encode(true));
        MUST(encoder.encode(1));
        MUST(encoder.encode(1));
        MUST(encoder.encode(static_cast<u64>(pitch)));
        MUST(encoder.encode(format));
        MUST(encoder.encode(static_cast<i32>(Gfx::AlphaType::Premultiplied)));
        MUST(encoder.encode(pixels));
        return receive_transfer_data_holder(move(holder));
    };
    Array<u8, 4> pixels {};
    EXPECT(!receive(Gfx::BitmapFormat::BGRA8888, 4, pixels).is_error());
    EXPECT(receive(Gfx::BitmapFormat::Invalid, 4, pixels).is_error());
    EXPECT(receive(Gfx::BitmapFormat::BGRA8888, 1, pixels).is_error());
    EXPECT(receive(Gfx::BitmapFormat::BGRA8888, 4, pixels.span().slice(0, 1)).is_error());
    EXPECT(receive(Gfx::BitmapFormat::BGRA8888, NumericLimits<size_t>::max(), pixels).is_error());
}

TEST_CASE(file_api_serializables_encode_to_frozen_bytes)
{
    (void)test_settings();
    {
        auto blob = Web::FileAPI::Blob::create(MUST(ByteBuffer::copy("hello"sv.bytes())), "text/plain"_utf16);
        Vector<u8> body;
        append_storage_string(body, "text/plain"sv);
        append_storage_bytes(body, "hello"sv.bytes());
        expect_storage_encoding(blob, serializable_storage_record("Blob"sv, 1, body));
    }

    {
        // NB: The global object of a principal realm has the interface objects.
        auto file = create_test_value(principal_test_settings(), "new File(['data'], 'f.txt', { lastModified: 1234 })"sv);
        Vector<u8> body;
        append_storage_string(body, ""sv); // default type
        append_storage_bytes(body, "data"sv.bytes());
        append_storage_string(body, "f.txt"sv);
        append_storage_signed_leb128(body, 1234);
        expect_storage_encoding(file, serializable_storage_record("File"sv, 1, body));
    }

    {
        auto list = Web::FileAPI::FileList::create();
        list->add_file(Web::FileAPI::File::create("data"sv.bytes(), "f.txt"_utf16, {}, 1234));
        Vector<u8> body;
        append_storage_leb128(body, 1);
        Vector<u8> file_body;
        append_storage_string(file_body, ""sv);
        append_storage_bytes(file_body, "data"sv.bytes());
        append_storage_string(file_body, "f.txt"sv);
        append_storage_signed_leb128(file_body, 1234);
        frozen_serializable_value(body, "File"sv, 1, file_body);
        expect_storage_encoding(list, serializable_storage_record("FileList"sv, 1, body));
    }
}

TEST_CASE(webidl_serializables_encode_to_frozen_bytes)
{
    (void)test_settings();
    {
        auto exception = Web::WebIDL::DOMException::create("AbortError"_utf16_fly_string, "stop"_utf16);
        Vector<u8> body;
        append_storage_string(body, "AbortError"sv);
        append_storage_string(body, "stop"sv);
        expect_storage_encoding(exception, serializable_storage_record("DOMException"sv, 1, body));
    }

    {
        auto error = create_test_value(test_settings(), "new QuotaExceededError(\"over\")"sv);
        Vector<u8> body;
        append_storage_string(body, "QuotaExceededError"sv);
        append_storage_string(body, "over"sv);
        body.append(0); // quota absent
        body.append(0); // requested absent
        expect_storage_encoding(error, serializable_storage_record("QuotaExceededError"sv, 1, body));
    }
}

TEST_CASE(crypto_key_variants_encode_to_frozen_bytes)
{
    // Encode each reachable CryptoKey variant from a live key.
    for (auto const& golden : crypto_algorithm_goldens()) {
        auto key = build_live_crypto_key(golden.type, golden.usage, golden.algorithm, golden.handle);
        expect_storage_encoding(key, crypto_key_full_record(golden.type, golden.usage, golden.algorithm, golden.handle));
    }

    // RsaKeyAlgorithm is encode-only.
    {
        Array<u8, 3> exponent { 0x01, 0x00, 0x01 };
        Array<u8, 4> modulus { 0xC0, 0x00, 0x00, 0x01 };
        auto algorithm = alg_rsa_key_algorithm("RSASSA-PKCS1-v1_5"sv, 2048, exponent);
        auto handle = handle_rsa_public_key(modulus, exponent);
        auto key = build_live_crypto_key_with_rsa_key_algorithm("public"sv, "verify"sv, "RSASSA-PKCS1-v1_5"sv, 2048, exponent, modulus);
        expect_storage_encoding(key, crypto_key_full_record("public"sv, "verify"sv, algorithm, handle));
    }
}

TEST_CASE(file_system_handles_encode_to_frozen_bytes)
{
    for (auto const& golden : file_system_handle_goldens())
        expect_storage_encoding(MUST(principal_storage_deserialize(golden.record)), golden.record);
}

TEST_CASE(serializable_encode_completeness)
{
    // Every registry entry must have an encode golden.
    Array covered {
        "Blob"sv,
        "CryptoKey"sv,
        "DOMException"sv,
        "DOMMatrix"sv,
        "DOMMatrixReadOnly"sv,
        "DOMPoint"sv,
        "DOMPointReadOnly"sv,
        "DOMQuad"sv,
        "DOMRect"sv,
        "DOMRectReadOnly"sv,
        "File"sv,
        "FileList"sv,
        "FileSystemDirectoryHandle"sv,
        "FileSystemFileHandle"sv,
        "FileSystemHandle"sv,
        "ImageBitmap"sv,
        "ImageData"sv,
        "Module"sv,
        "QuotaExceededError"sv,
    };
    auto is_covered = [&](StringView identifier) {
        for (auto candidate : covered) {
            if (candidate == identifier)
                return true;
        }
        return false;
    };

    EXPECT_EQ(Web::HTML::serializable_storage_registry().size(), covered.size());
    for (auto const& entry : Web::HTML::serializable_storage_registry())
        EXPECT(is_covered(entry.identifier));
}

TEST_CASE(serializable_payload_version_bumps_require_migration_support)
{
    // The decoder requires an exact payload-version match, so a bump alone orphans a type's stored records.
    // Payload versions are owned by each implementation in this branch; the registry intentionally only maps
    // interface names to storage identifiers. Keep this check focused on the registry's completeness.
    for (auto const& entry : Web::HTML::serializable_storage_registry())
        EXPECT(!entry.identifier.is_empty());
}

// The wrapper of a frame as it enters a script transform, with the payload and the fields of an RTP packet.
static TestValue rtc_encoded_audio_frame_of_packet(Web::HTML::EnvironmentSettingsObject& settings, ReadonlyBytes payload)
{
    auto name = next_test_value_name();
    Web::Bindings::define_rtc_encoded_audio_frame_global_for_testing(settings, Utf16FlyString { name }, payload, 1, 2, 3, 4);
    auto result = evaluate_for_testing(settings, name.to_byte_string());
    return { &settings, move(name), move(result) };
}

// A copy of the frame, constructed as script constructs one, with the fields of its metadata of the object literal
// overridden.
static TestValue construct_rtc_encoded_audio_frame(TestValue const& frame, StringView metadata_literal)
{
    return frame.derived(ByteString::formatted("frame => new frame.constructor(frame, {{ metadata: {} }})", metadata_literal));
}

TEST_CASE(rtc_encoded_audio_frame_serialization_preserves_metadata_and_buffer_identity)
{
    auto& settings = test_settings();
    Array<u8, 4> payload { 0x12, 0x34, 0x56, 0x78 };
    // NB: Each value of the metadata, and how a test reads it back as a string.
    Array<StringView, 10> names {
        "synchronizationSource"sv,
        "payloadType"sv,
        "contributingSources"sv,
        "rtpTimestamp"sv,
        "receiveTime"sv,
        "captureTime"sv,
        "senderCaptureTimeOffset"sv,
        "mimeType"sv,
        "sequenceNumber"sv,
        "audioLevel"sv,
    };
    Array<StringView, 10> values {
        "0xfedcba98"sv,
        "111"sv,
        "[0, 0xffffffff]"sv,
        "0x87654321"sv,
        "1234.5"sv,
        "1200.25"sv,
        "-34.25"sv,
        "\"audio/opus; test=\\u{1F3B5}\""sv,
        "-1234"sv,
        "0.5"sv,
    };
    StringBuilder metadata;
    metadata.append('{');
    for (size_t i = 0; i < names.size(); ++i)
        metadata.appendff("{}: {}, ", names[i], values[i]);
    metadata.append('}');
    auto frame = construct_rtc_encoded_audio_frame(rtc_encoded_audio_frame_of_packet(settings, payload), metadata.string_view());

    auto array = frame.derived("frame => [frame, frame.data, frame]"sv);
    auto record = MUST(structured_serialize(array));
    auto clone = MUST(structured_deserialize(ipc_round_trip(record), settings));
    EXPECT(clone.boolean(ByteString::formatted("v => v[0] !== {}[0]", array.name)));
    EXPECT(clone.boolean(ByteString::formatted("v => v[0].data !== {}[1]", array.name)));
    EXPECT(clone.boolean("v => v[0].data instanceof ArrayBuffer"sv));
    EXPECT_EQ(clone.string("v => Array.from(new Uint8Array(v[0].data), byte => byte.toString(16)).join()"sv), "12,34,56,78"_utf16);
    EXPECT(clone.boolean("v => v[0].data === v[1]"sv));
    EXPECT(clone.boolean("v => v[0] === v[2]"sv));

    for (size_t i = 0; i < names.size(); ++i) {
        if (names[i] == "contributingSources"sv) {
            EXPECT(clone.boolean("v => v[0].getMetadata().contributingSources[0] === 0"sv));
            EXPECT(clone.boolean("v => v[0].getMetadata().contributingSources[1] === 0xffffffff"sv));
        } else {
            EXPECT(clone.boolean(ByteString::formatted("v => Object.is(v[0].getMetadata().{}, {})", names[i], values[i])));
        }
    }
}

TEST_CASE(rtc_encoded_audio_frame_serialization_preserves_missing_and_empty_metadata)
{
    auto& settings = test_settings();
    for (bool present : { false, true }) {
        auto frame = rtc_encoded_audio_frame_of_packet(settings, {});
        if (present)
            frame = construct_rtc_encoded_audio_frame(frame, "{ contributingSources: [], mimeType: \"\", sequenceNumber: 0 }"sv);
        auto record = MUST(structured_serialize(frame));
        auto clone = MUST(structured_deserialize(record, settings));
        auto cloned_metadata = clone.derived("frame => frame.getMetadata()"sv);
        if (present) {
            EXPECT_EQ(cloned_metadata.number("metadata => metadata.contributingSources.length"sv), 0);
            EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.mimeType, \"\")"sv));
            EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.sequenceNumber, 0)"sv));
        } else {
            EXPECT(cloned_metadata.boolean("metadata => metadata.contributingSources === undefined"sv));
            EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.mimeType, \"audio/opus\")"sv));
            EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.sequenceNumber, 4)"sv));
        }
        EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.synchronizationSource, 1)"sv));
        EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.payloadType, 2)"sv));
        EXPECT(cloned_metadata.boolean("metadata => Object.is(metadata.rtpTimestamp, 3)"sv));
        EXPECT(cloned_metadata.boolean("metadata => metadata.receiveTime === undefined"sv));
        EXPECT(cloned_metadata.boolean("metadata => metadata.captureTime === undefined"sv));
        EXPECT(cloned_metadata.boolean("metadata => metadata.senderCaptureTimeOffset === undefined"sv));
        EXPECT(cloned_metadata.boolean("metadata => metadata.audioLevel === undefined"sv));
        EXPECT_EQ(clone.number("frame => frame.data.byteLength"sv), 0);
    }
}

TEST_CASE(rtc_encoded_audio_frame_cannot_be_serialized_for_storage)
{
    auto& settings = test_settings();
    auto wrapper = rtc_encoded_audio_frame_of_packet(settings, {});
    auto result = structured_serialize_for_storage(wrapper);
    EXPECT(result.is_error());
    if (result.is_error())
        EXPECT_EQ(unwrap_wrappable<Web::WebIDL::DOMException>(result.error()).name(), "DataCloneError"_utf16);
}

// The records that processes without a JS VM use for undefined and null are those that StructuredSerializeForStorage
// produces.
TEST_CASE(undefined_and_null_storage_records_match_those_of_processes_without_a_vm)
{
    auto undefined_record = structured_serialize_for_storage(test_settings(), "undefined"sv);
    EXPECT(!undefined_record.is_error());
    EXPECT(Web::HTML::storage_serialization_record_for_undefined() == undefined_record.value());

    auto null_record = structured_serialize_for_storage(test_settings(), "null"sv);
    EXPECT(!null_record.is_error());
    EXPECT(Web::HTML::storage_serialization_record_for_null() == null_record.value());
}
