/*
 * Copyright (c) 2022, Daniel Ehrenberg <dan@littledan.dev>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGC/RootVector.h>
#include <LibIPC/File.h>
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/ImageBitmap.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/WebIDL/DOMException.h>

// What the Rust implementation of structured serialization asks of LibWeb's C++ code, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/html/structured_serialize/cpp.rs. C++ keeps the records that the serializations
// hand their bytes over to and the deserializations read the bytes of, C++ platform objects, and the side tables
// that SharedArrayBuffers are shared through.

using namespace Web;
using namespace Web::HTML;

using ReceiveTransferPayload = void (*)(void*, ReadonlyBytes, TransferAttachment const*, size_t);

extern "C" {

void web_rust_structured_serialize_side_table_destroy(void*);

void web_structured_serialize_set_ipc_record(IPCSerializationRecord*, ReadonlyBytes data, void* side_table);
void web_structured_serialize_set_storage_record(StorageSerializationRecord*, ReadonlyBytes data);

void web_structured_serialize_ipc_record_data(IPCSerializationRecord const*, ReadonlyBytes* data);
void const* web_structured_serialize_ipc_record_side_table(IPCSerializationRecord const*);
bool web_structured_serialize_current_settings_object_agent_cluster(u64* agent_cluster);
bool web_structured_serialize_current_settings_object_cross_origin_isolated_capability();

bool web_structured_serialize_cpp_interface_name(Bindings::Wrappable*, u16* interface_name);
bool web_structured_serialize_is_exposed(u16 interface_name, EnvironmentSettingsObject*);

ImageBitmapSharedPixels* web_structured_serialize_gather_image_bitmap_pixels(Gfx::DecodedImageFrame const* const* frames, size_t count, u32 buffer_index, Core::Handle::NativeType* shared_memory, size_t* size);
void web_structured_serialize_image_bitmap_pixels_destroy(ImageBitmapSharedPixels*);

TransferDataEncoder* web_structured_serialize_transfer_data_holder_create(ReadonlyBytes, TransferAttachment const*, size_t);
void web_structured_serialize_transfer_data_holder_take(TransferDataEncoder*, void*, ReceiveTransferPayload);
bool web_structured_serialize_validate_shared_memory(Core::Handle::NativeType, size_t);
SerializedTransferRecord* web_structured_serialize_transfer_record_create(ReadonlyBytes, void* side_table, Core::Handle::NativeType const*, size_t const*, size_t, Core::Handle::NativeType, TransferDataEncoder* const*, size_t);
void web_structured_serialize_transfer_record_append_shared_blob_bytes(SerializedTransferRecord*, void* owner);
void web_structured_serialize_transfer_record_append_unreadable_blob_bytes(SerializedTransferRecord*, u64 length);
void web_structured_serialize_transfer_record_destroy(SerializedTransferRecord*);
void web_structured_serialize_transfer_record_take(SerializedTransferRecord*, void*, void (*)(void*, ReadonlyBytes, void const* side_table, Core::Handle::NativeType const*, size_t const*, size_t, Core::Handle::NativeType), void (*)(void*, TransferDataEncoder*), void (*)(void*, void* owner), void (*)(void*, u64 length));
ReceivedImageBitmapSharedPixels* web_structured_serialize_shared_pixels_create(Core::Handle::NativeType const*, size_t const*, size_t);
void web_structured_serialize_shared_pixels_destroy(ReceivedImageBitmapSharedPixels*);
}

// The same-agent SharedArrayBuffer aliases of an IPCSerializationRecord, which the Rust side table that this owns keeps
// alive. Only this file creates side tables, so a record's side table is one of these.
class SharedArrayBufferSideTable final : public SameAgentSerializationSideTable {
public:
    explicit SharedArrayBufferSideTable(void* rust_side_table)
        : m_rust_side_table(rust_side_table)
    {
    }

    virtual ~SharedArrayBufferSideTable() override
    {
        web_rust_structured_serialize_side_table_destroy(m_rust_side_table);
    }

    void const* rust_side_table() const { return m_rust_side_table; }

private:
    void* m_rust_side_table { nullptr };
};

// Takes over the Rust side table, if there is one.
static IPCSerializationRecord create_ipc_serialization_record(ReadonlyBytes data, void* side_table)
{
    IPCSerializationRecord record;
    record.data.append(data.data(), data.size());
    if (side_table)
        record.same_agent_side_table = adopt_ref(*new SharedArrayBufferSideTable(side_table));
    return record;
}

static void const* rust_side_table_of(IPCSerializationRecord const& record)
{
    if (!record.same_agent_side_table)
        return nullptr;
    return static_cast<SharedArrayBufferSideTable const&>(*record.same_agent_side_table).rust_side_table();
}

void web_structured_serialize_set_ipc_record(IPCSerializationRecord* record, ReadonlyBytes data, void* side_table)
{
    *record = create_ipc_serialization_record(data, side_table);
}

void web_structured_serialize_set_storage_record(StorageSerializationRecord* record, ReadonlyBytes data)
{
    record->data = MUST(ByteBuffer::copy(data));
}

void web_structured_serialize_ipc_record_data(IPCSerializationRecord const* record, ReadonlyBytes* data)
{
    *data = record->data.span();
}

void const* web_structured_serialize_ipc_record_side_table(IPCSerializationRecord const* record)
{
    return rust_side_table_of(*record);
}

bool web_structured_serialize_current_settings_object_agent_cluster(u64* agent_cluster)
{
    auto id = current_settings_object().agent_cluster_id();
    if (!id.has_value())
        return false;
    *agent_cluster = *id;
    return true;
}

bool web_structured_serialize_current_settings_object_cross_origin_isolated_capability()
{
    return current_settings_object().cross_origin_isolated_capability() == CanUseCrossOriginIsolatedAPIs::Yes;
}

bool web_structured_serialize_cpp_interface_name(Bindings::Wrappable* wrappable, u16* interface_name)
{
    // NB: The interface of an object owned by a Rust interface object is the Rust object's, which has already been asked.
    if (wrappable->is_owned_by_rust_interface_object())
        return false;
    *interface_name = to_underlying(wrappable->interface_name());
    return true;
}

bool web_structured_serialize_is_exposed(u16 interface_name, EnvironmentSettingsObject* settings_object)
{
    return Bindings::is_exposed(static_cast<Bindings::InterfaceName>(interface_name), *settings_object);
}

// AD-HOC: Gather the pixels of the transferred ImageBitmaps in one buffer of shared memory. Without it, as when there
//         is not enough memory for it, the pixels travel inline. The implementation objects of the transfer list are null
//         for its objects that wrap none.
ImageBitmapSharedPixels* web_structured_serialize_gather_image_bitmap_pixels(Gfx::DecodedImageFrame const* const* frames, size_t count, u32 buffer_index, Core::Handle::NativeType* shared_memory, size_t* size)
{
    Checked<size_t> image_bitmap_pixels_size = 0;
    for (size_t i = 0; i < count; ++i)
        image_bitmap_pixels_size += ImageBitmap::shared_pixels_size(*frames[i]);
    if (image_bitmap_pixels_size.has_overflow() || image_bitmap_pixels_size.value() == 0)
        return nullptr;
    auto buffer = Core::AnonymousBuffer::create_with_size(image_bitmap_pixels_size.value());
    if (buffer.is_error())
        return nullptr;
    auto* image_bitmap_pixels = new ImageBitmapSharedPixels { .buffer = buffer.release_value(), .buffer_index = buffer_index };
    *shared_memory = image_bitmap_pixels->buffer.handle().native();
    *size = image_bitmap_pixels->buffer.size();
    return image_bitmap_pixels;
}

void web_structured_serialize_image_bitmap_pixels_destroy(ImageBitmapSharedPixels* image_bitmap_pixels)
{
    delete image_bitmap_pixels;
}

TransferDataEncoder* web_structured_serialize_transfer_data_holder_create(ReadonlyBytes bytes, TransferAttachment const* attachments, size_t count)
{
    IPC::MessageDataType data;
    MUST(data.try_append(bytes.data(), bytes.size()));
    return new TransferDataEncoder(IPC::MessageBuffer { move(data), IPC::adopt_raw_attachments({ attachments, count }) });
}

void web_structured_serialize_transfer_data_holder_take(TransferDataEncoder* holder, void* context, ReceiveTransferPayload receive)
{
    auto owner = adopt_own(*holder);
    auto buffer = owner->take_buffer();
    auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
    receive(context, buffer.data().span(), attachments.data(), attachments.size());
}

static ErrorOr<Core::Handle> duplicate_lent_handle(Core::Handle::NativeType native)
{
    auto lent = Core::Handle::adopt(native);
    auto duplicate = lent.duplicate();
    (void)lent.release();
    return duplicate;
}

bool web_structured_serialize_validate_shared_memory(Core::Handle::NativeType descriptor, size_t size)
{
    auto handle = duplicate_lent_handle(descriptor);
    if (handle.is_error())
        return false;
    auto buffer = Core::AnonymousBuffer::create_from_handle(handle.release_value(), size);
    if (buffer.is_error())
        return false;
    return !buffer.value().validate_backing_size().is_error();
}

// Takes over the descriptors and the data holders.
SerializedTransferRecord* web_structured_serialize_transfer_record_create(ReadonlyBytes data, void* side_table, Core::Handle::NativeType const* shared_memory, size_t const* sizes, size_t shared_memory_count, Core::Handle::NativeType shared_store_lifeline, TransferDataEncoder* const* holders, size_t holder_count)
{
    auto* record = new SerializedTransferRecord;
    record->serialized = create_ipc_serialization_record(data, side_table);
    for (size_t i = 0; i < shared_memory_count; ++i)
        record->shared_buffers.append(MUST(Core::AnonymousBuffer::create_from_handle(Core::Handle::adopt(shared_memory[i]), sizes[i])));
    record->shared_store_lifeline = SharedStoreLifeline { Core::Handle::adopt(shared_store_lifeline) };
    for (size_t i = 0; i < holder_count; ++i) {
        record->transfer_data_holders.append(move(*holders[i]));
        delete holders[i];
    }
    return record;
}

// Takes over the owner of the bytes.
void web_structured_serialize_transfer_record_append_shared_blob_bytes(SerializedTransferRecord* record, void* owner)
{
    record->shared_blob_bytes.append(FileAPI::take_shared_blob_bytes(owner));
}

void web_structured_serialize_transfer_record_append_unreadable_blob_bytes(SerializedTransferRecord* record, u64 length)
{
    record->shared_blob_bytes.append(UnreadableBlobBytes { length });
}

void web_structured_serialize_transfer_record_destroy(SerializedTransferRecord* record)
{
    delete record;
}

// Rust copies the SharedArrayBuffers out of the side table before this returns.
void web_structured_serialize_transfer_record_take(SerializedTransferRecord* record, void* context, void (*receive)(void*, ReadonlyBytes, void const*, Core::Handle::NativeType const*, size_t const*, size_t, Core::Handle::NativeType), void (*append_holder)(void*, TransferDataEncoder*), void (*append_shared_blob_bytes)(void*, void*), void (*append_unreadable_blob_bytes)(void*, u64))
{
    Vector<Core::Handle::NativeType> descriptors;
    Vector<size_t> sizes;
    for (auto const& buffer : record->shared_buffers) {
        descriptors.append(buffer.is_valid() ? buffer.handle().native() : Core::Handle {}.native());
        sizes.append(buffer.size());
    }
    receive(context, record->serialized.data.span(), rust_side_table_of(record->serialized), descriptors.data(), sizes.data(), descriptors.size(), record->shared_store_lifeline.handle.native());
    for (auto& holder : record->transfer_data_holders)
        append_holder(context, new TransferDataEncoder(move(holder)));
    for (auto& bytes : record->shared_blob_bytes) {
        bytes.visit(
            [&](Core::ImmutableBytes& bytes) { append_shared_blob_bytes(context, FileAPI::hand_over_shared_blob_bytes(move(bytes))); },
            [&](UnreadableBlobBytes const& bytes) { append_unreadable_blob_bytes(context, bytes.length); });
    }
    record->shared_buffers.clear();
    record->shared_blob_bytes.clear();
}

ReceivedImageBitmapSharedPixels* web_structured_serialize_shared_pixels_create(Core::Handle::NativeType const* descriptors, size_t const* sizes, size_t count)
{
    Vector<Core::AnonymousBuffer> buffers;
    for (size_t i = 0; i < count; ++i) {
        auto handle = duplicate_lent_handle(descriptors[i]);
        if (handle.is_error())
            return nullptr;
        auto buffer = Core::AnonymousBuffer::create_from_handle(handle.release_value(), sizes[i]);
        if (buffer.is_error())
            return nullptr;
        buffers.append(buffer.release_value());
    }
    auto* received_shared_pixels = new ReceivedImageBitmapSharedPixels { .buffers = move(buffers), .snapshots_of_buffers_without_resize_seals = {} };
    received_shared_pixels->snapshots_of_buffers_without_resize_seals.resize(count);
    return received_shared_pixels;
}

void web_structured_serialize_shared_pixels_destroy(ReceivedImageBitmapSharedPixels* received_shared_pixels)
{
    delete received_shared_pixels;
}
