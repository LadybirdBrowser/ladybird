/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ConditionVariable.h>
#include <AK/MemoryStream.h>
#include <AK/Mutex.h>
#include <AK/Queue.h>
#include <AK/Random.h>
#include <AK/Time.h>
#include <LibCore/System.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMediaCodecs/Limits.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

static constexpr size_t FRAME_BYTE_COUNT = 4096;

static NonnullRefPtr<Media::VideoFramePool> make_pool(Function<void()> slot_freed_callback = nullptr, size_t byte_budget = Media::VideoFramePool::DEFAULT_BYTE_BUDGET)
{
    auto pool = MUST(Media::VideoFramePool::create(byte_budget));
    pool->set_slot_freed_callback(move(slot_freed_callback));
    return pool;
}

// The size of one allocated slot buffer, as observed through the pool's byte accounting.
static size_t measured_slot_buffer_size(size_t byte_count)
{
    auto pool = make_pool();
    (void)pool->try_acquire(byte_count).release_value();
    return pool->allocated_byte_count();
}

static constexpr Gfx::IntSize RESOLVED_FRAME_SIZE { 64, 64 };
static constexpr u8 RESOLVED_FRAME_BIT_DEPTH = 8;
static Media::Subsampling const RESOLVED_FRAME_SUBSAMPLING { true, true };

static size_t resolved_frame_byte_count()
{
    return MUST(Media::frame_plane_layout(RESOLVED_FRAME_SIZE, RESOLVED_FRAME_BIT_DEPTH, RESOLVED_FRAME_SUBSAMPLING)).total_byte_count;
}

static Media::VideoFrameMetadata make_metadata()
{
    return Media::VideoFrameMetadata {
        .timestamp = AK::Duration::from_milliseconds(40),
        .duration = AK::Duration::from_milliseconds(20),
        .size = RESOLVED_FRAME_SIZE,
        .bit_depth = RESOLVED_FRAME_BIT_DEPTH,
        .subsampling = RESOLVED_FRAME_SUBSAMPLING,
        .color_metadata = {
            .cicp = {
                Media::ColorPrimaries::BT709,
                Media::TransferCharacteristics::BT709,
                Media::MatrixCoefficients::BT709,
                Media::VideoFullRangeFlag::Full,
            },
            .mastering_display_color_volume = {},
            .content_light_level_information = {},
            .maximum_scene_luminance = {},
        },
        .alpha_type = {},
        .attached_alpha_bit_depth = {},
    };
}

// Maps a slot's buffer a second time, as receiving it in another process would.
static Core::AnonymousBuffer received_copy_of(Core::AnonymousBuffer const& buffer)
{
    return MUST(Core::AnonymousBuffer::create_from_handle(MUST(buffer.handle().duplicate()), buffer.size()));
}

static bool buffers_share_memory(Core::AnonymousBuffer const& a, Core::AnonymousBuffer const& b)
{
    return a.is_valid() && b.is_valid() && a.data<u8 const>() == b.data<u8 const>();
}

TEST_CASE(acquire_exhaustion_and_release)
{
    auto pool = make_pool();
    Vector<Media::VideoFramePool::AcquiredSlot> slots;
    for (u32 i = 0; i < Media::VideoFramePool::MAX_SLOT_COUNT; i++)
        slots.append(pool->try_acquire(FRAME_BYTE_COUNT).release_value());

    EXPECT(!pool->try_acquire(FRAME_BYTE_COUNT).has_value());

    slots.take_last();
    EXPECT(pool->try_acquire(FRAME_BYTE_COUNT).has_value());
}

TEST_CASE(a_slot_stays_held_while_any_frame_shares_its_storage)
{
    auto pool = make_pool();
    auto slot = pool->try_acquire(FRAME_BYTE_COUNT);
    RefPtr<Media::VideoFrameStorage> second_reference = slot->storage;
    auto slot_buffer = slot->storage->pixel_buffer();
    slot.clear();

    Vector<Media::VideoFramePool::AcquiredSlot> other_slots;
    for (u32 i = 0; i < Media::VideoFramePool::MAX_SLOT_COUNT - 1; i++)
        other_slots.append(pool->try_acquire(FRAME_BYTE_COUNT).release_value());
    EXPECT(!pool->try_acquire(FRAME_BYTE_COUNT).has_value());

    second_reference = nullptr;
    auto reacquired = pool->try_acquire(FRAME_BYTE_COUNT);
    EXPECT(reacquired.has_value());
    EXPECT(buffers_share_memory(reacquired->storage->pixel_buffer(), slot_buffer));
}

TEST_CASE(buffers_are_reused_on_exact_capacity_match)
{
    auto pool = make_pool();
    auto first = pool->try_acquire(FRAME_BYTE_COUNT);
    auto first_buffer = first->storage->pixel_buffer();
    auto allocated_after_first = pool->allocated_byte_count();
    first.clear();

    // Reacquiring the same byte count reuses the free buffer without allocating.
    auto reacquired = pool->try_acquire(FRAME_BYTE_COUNT);
    EXPECT(buffers_share_memory(reacquired->storage->pixel_buffer(), first_buffer));
    EXPECT_EQ(pool->allocated_byte_count(), allocated_after_first);
    reacquired.clear();

    // A different byte count needs a buffer of its own.
    auto larger = pool->try_acquire(FRAME_BYTE_COUNT * 2).release_value();
    EXPECT(pool->allocated_byte_count() > allocated_after_first);
}

TEST_CASE(budget_always_allows_the_liveness_floor)
{
    // With a zero budget, every allocation exceeds the budget, so exactly the liveness floor
    // can be held at once.
    auto pool = make_pool(nullptr, 0);
    Vector<Media::VideoFramePool::AcquiredSlot> slots;
    for (u32 i = 0; i < Media::VideoFramePool::MIN_SLOT_COUNT; i++)
        slots.append(pool->try_acquire(FRAME_BYTE_COUNT).release_value());

    EXPECT(!pool->try_acquire(FRAME_BYTE_COUNT).has_value());

    slots.take_last();
    EXPECT(pool->try_acquire(FRAME_BYTE_COUNT).has_value());
}

TEST_CASE(excess_free_buffers_are_dropped_to_fit_the_budget)
{
    auto slot_buffer_size = measured_slot_buffer_size(FRAME_BYTE_COUNT);
    auto byte_budget = slot_buffer_size * (Media::VideoFramePool::MIN_SLOT_COUNT + 1);
    auto pool = make_pool(nullptr, byte_budget);

    // Fill the budget with free buffers.
    {
        Vector<Media::VideoFramePool::AcquiredSlot> slots;
        for (u32 i = 0; i < Media::VideoFramePool::MIN_SLOT_COUNT + 1; i++)
            slots.append(pool->try_acquire(FRAME_BYTE_COUNT).release_value());
    }
    EXPECT_EQ(pool->allocated_byte_count(), byte_budget);

    // A larger allocation replaces one free buffer and sheds another to return to the budget.
    auto larger_byte_count = slot_buffer_size * 2;
    auto larger = pool->try_acquire(larger_byte_count).release_value();
    EXPECT_EQ(pool->allocated_byte_count(), measured_slot_buffer_size(larger_byte_count) + (slot_buffer_size * (Media::VideoFramePool::MIN_SLOT_COUNT - 1)));
}

TEST_CASE(the_liveness_floor_stays_allocated_past_the_budget)
{
    auto slot_buffer_size = measured_slot_buffer_size(FRAME_BYTE_COUNT);
    auto pool = make_pool(nullptr, 0);
    {
        Vector<Media::VideoFramePool::AcquiredSlot> slots;
        for (u32 i = 0; i < Media::VideoFramePool::MIN_SLOT_COUNT; i++)
            slots.append(pool->try_acquire(FRAME_BYTE_COUNT).release_value());
    }

    (void)pool->try_acquire(FRAME_BYTE_COUNT).release_value();
    EXPECT_EQ(pool->allocated_byte_count(), slot_buffer_size * Media::VideoFramePool::MIN_SLOT_COUNT);
}

TEST_CASE(reallocation_replaces_the_largest_free_buffer)
{
    auto slot_buffer_size = measured_slot_buffer_size(FRAME_BYTE_COUNT);
    auto pool = make_pool();
    {
        auto smaller = pool->try_acquire(slot_buffer_size).release_value();
        auto larger = pool->try_acquire(slot_buffer_size * 4).release_value();
    }

    auto middle_byte_count = slot_buffer_size * 2;
    (void)pool->try_acquire(middle_byte_count).release_value();
    EXPECT_EQ(pool->allocated_byte_count(), slot_buffer_size + measured_slot_buffer_size(middle_byte_count));
}

TEST_CASE(planes_lay_out_at_aligned_offsets)
{
    // The same layouts as libmedia_rust's test of this name expects.
    auto expect_layout = [](Gfx::IntSize size, u8 bit_depth, Media::Subsampling subsampling, bool has_alpha, Media::FramePlaneLayout const& expected) {
        auto layout = MUST(Media::frame_plane_layout(size, bit_depth, subsampling, has_alpha));
        EXPECT_EQ(layout.y_size, expected.y_size);
        EXPECT_EQ(layout.u_offset, expected.u_offset);
        EXPECT_EQ(layout.u_size, expected.u_size);
        EXPECT_EQ(layout.v_offset, expected.v_offset);
        EXPECT_EQ(layout.v_size, expected.v_size);
        EXPECT_EQ(layout.alpha_offset, expected.alpha_offset);
        EXPECT_EQ(layout.alpha_size, expected.alpha_size);
        EXPECT_EQ(layout.total_byte_count, expected.total_byte_count);
    };
    expect_layout({ 2, 2 }, 8, { true, true }, false, { 4, 64, 1, 128, 1, 0, 0, 129 });
    expect_layout({ 100, 50 }, 10, { true, false }, true, { 10'000, 10'048, 5'000, 15'104, 5'000, 20'160, 10'000, 30'160 });
    expect_layout({ 5, 3 }, 8, { true, true }, true, { 15, 64, 6, 128, 6, 192, 15, 207 });
}

TEST_CASE(frame_layouts_beyond_the_size_limits_are_refused)
{
    Media::Subsampling subsampling { true, true };
    EXPECT(!Media::frame_plane_layout({ 32767, 16 }, 8, subsampling).is_error());
    EXPECT(Media::frame_plane_layout({ 32768, 16 }, 8, subsampling).is_error());
    EXPECT(Media::frame_plane_layout({ 16, 32768 }, 8, subsampling).is_error());
    EXPECT(!Media::frame_plane_layout({ 16384, 32767 }, 8, subsampling).is_error());
    EXPECT(Media::frame_plane_layout({ 23171, 23171 }, 8, subsampling).is_error());
}

TEST_CASE(shed_storage_frees_all_but_held_slots)
{
    auto pool = make_pool();
    auto held = pool->try_acquire(resolved_frame_byte_count());
    held->bytes.fill(0x42);
    auto received = received_copy_of(held->storage->pixel_buffer());

    (void)pool->try_acquire(FRAME_BYTE_COUNT).release_value();

    pool->shed_storage();

    // Only the held slot's buffer remains.
    EXPECT_EQ(pool->allocated_byte_count(), measured_slot_buffer_size(resolved_frame_byte_count()));
    EXPECT_EQ(received.bytes()[0], 0x42);

    // The held buffer is freed once its last hold releases, but the second mapping remains readable.
    held.clear();
    EXPECT_EQ(pool->allocated_byte_count(), 0u);
    EXPECT_EQ(received.bytes()[0], 0x42);
}

TEST_CASE(acquisition_ends_shedding_of_held_buffers)
{
    auto pool = make_pool();
    auto held = pool->try_acquire(FRAME_BYTE_COUNT);

    pool->shed_storage();

    // An acquisition returns the pool to service, so the buffer held through the shed is
    // recycled rather than freed when its hold releases.
    auto reacquired = pool->try_acquire(FRAME_BYTE_COUNT);
    held.clear();
    EXPECT_EQ(pool->allocated_byte_count(), measured_slot_buffer_size(FRAME_BYTE_COUNT) * 2);

    reacquired.clear();
    EXPECT_EQ(pool->allocated_byte_count(), measured_slot_buffer_size(FRAME_BYTE_COUNT) * 2);
}

TEST_CASE(smaller_acquisitions_replace_oversized_buffers)
{
    auto pool = make_pool();
    {
        Vector<Media::VideoFramePool::AcquiredSlot> slots;
        for (u32 i = 0; i < Media::VideoFramePool::MAX_SLOT_COUNT; i++)
            slots.append(pool->try_acquire(FRAME_BYTE_COUNT * 2).release_value());
    }

    // With every slot holding an oversized free buffer, an exact-size acquisition replaces one
    // rather than reusing the excess capacity.
    auto exact = pool->try_acquire(FRAME_BYTE_COUNT).release_value();
    EXPECT_EQ(pool->allocated_byte_count(),
        (measured_slot_buffer_size(FRAME_BYTE_COUNT * 2) * (Media::VideoFramePool::MAX_SLOT_COUNT - 1))
            + measured_slot_buffer_size(FRAME_BYTE_COUNT));
}

TEST_CASE(slot_freed_callback_fires_when_a_slot_becomes_free)
{
    size_t freed_count = 0;
    auto pool = make_pool([&freed_count] { freed_count++; });

    auto slot = pool->try_acquire(FRAME_BYTE_COUNT);
    RefPtr<Media::VideoFrameStorage> second_reference = slot->storage;

    // Dropping a reference that leaves the slot held does not fire.
    slot.clear();
    EXPECT_EQ(freed_count, 0u);

    second_reference = nullptr;
    EXPECT_EQ(freed_count, 1u);
    EXPECT(pool->try_acquire(FRAME_BYTE_COUNT).has_value());
}

TEST_CASE(slot_freed_callback_wakes_a_waiting_acquirer)
{
    // The waiter mirrors how a producer integrates the callback: it sleeps on its own
    // condition variable and retries try_acquire() on each callback-driven wake.
    struct WaiterState {
        Mutex mutex;
        ConditionVariable condition { mutex };
    };
    IGNORE_USE_IN_ESCAPING_LAMBDA WaiterState waiter;
    IGNORE_USE_IN_ESCAPING_LAMBDA auto pool = make_pool([&waiter] {
        MutexLocker locker { waiter.mutex };
        waiter.condition.broadcast();
    });

    Vector<Media::VideoFramePool::AcquiredSlot> slots;
    for (u32 i = 0; i < Media::VideoFramePool::MAX_SLOT_COUNT; i++)
        slots.append(pool->try_acquire(FRAME_BYTE_COUNT).release_value());

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> started { false };
    IGNORE_USE_IN_ESCAPING_LAMBDA Mutex acquired_mutex;
    IGNORE_USE_IN_ESCAPING_LAMBDA Optional<Media::VideoFramePool::AcquiredSlot> acquired;
    auto acquirer_thread = Threading::Thread::construct("PoolAcquirer"sv, [&pool, &waiter, &started, &acquired_mutex, &acquired]() {
        MutexLocker locker { waiter.mutex };
        started.store(true);
        while (true) {
            if (auto slot = pool->try_acquire(FRAME_BYTE_COUNT); slot.has_value()) {
                MutexLocker acquired_locker { acquired_mutex };
                acquired = slot.release_value();
                return 0;
            }
            waiter.condition.wait();
        }
    });
    acquirer_thread->start();

    while (!started.load())
        ;
    auto released_buffer = slots.last().storage->pixel_buffer();
    slots.take_last();

    // If the release fails to wake the waiter, this join hangs the test.
    (void)acquirer_thread->join();
    MutexLocker acquired_locker { acquired_mutex };
    EXPECT(buffers_share_memory(acquired->storage->pixel_buffer(), released_buffer));
}

TEST_CASE(frame_storage_releases_a_received_buffer_once)
{
    auto pool = make_pool();
    auto slot = pool->try_acquire(resolved_frame_byte_count()).release_value();
    auto release_count = 0u;
    {
        auto storage = make_ref_counted<Media::VideoFrameStorage>(received_copy_of(slot.storage->pixel_buffer()), 7, [&] { release_count++; });
        auto buffer = storage->pixel_buffer();
        EXPECT_NE(buffer.data<u8>(), slot.bytes.data());
        slot.bytes.fill(0x33);
        EXPECT_EQ(buffer.bytes()[0], 0x33);
        EXPECT_EQ(storage->sender_id(), 7u);
        EXPECT(!storage->surface());
        EXPECT_EQ(release_count, 0u);
    }
    EXPECT_EQ(release_count, 1u);
}

TEST_CASE(frame_planes_must_fit_the_slot)
{
    auto pool = make_pool();
    auto metadata = make_metadata();
    auto slot = pool->try_acquire(resolved_frame_byte_count()).release_value();
    auto view = [&](Bytes bytes, u8 bit_depth, Optional<Gfx::AlphaType> alpha_type = {}) {
        return Media::yuv_data_in_slot(bytes, metadata.size, bit_depth, metadata.subsampling, metadata.color_metadata.cicp, alpha_type);
    };

    auto planes = MUST(view(slot.bytes, metadata.bit_depth));
    EXPECT_EQ(planes.y_data().data(), slot.bytes.data());
    EXPECT(!planes.alpha_plane().has_value());
    EXPECT(view({}, metadata.bit_depth).is_error());
    EXPECT(view(slot.bytes.trim(slot.bytes.size() - 1), metadata.bit_depth).is_error());
    EXPECT(view(slot.bytes, 10).is_error());
    EXPECT(view(slot.bytes, metadata.bit_depth, Gfx::AlphaType::Unpremultiplied).is_error());

    auto layout = MUST(Media::frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling, true));
    auto with_alpha = pool->try_acquire(layout.total_byte_count).release_value();
    auto alpha_planes = MUST(view(with_alpha.bytes, metadata.bit_depth, Gfx::AlphaType::Unpremultiplied));
    VERIFY(alpha_planes.alpha_plane().has_value());
    EXPECT_EQ(alpha_planes.alpha_plane()->data.data(), with_alpha.bytes.data() + layout.alpha_offset);
    EXPECT_EQ(alpha_planes.alpha_plane()->data.size(), layout.y_size);
    EXPECT_EQ(alpha_planes.alpha_plane()->type, Gfx::AlphaType::Unpremultiplied);
    EXPECT(view(with_alpha.bytes.trim(layout.total_byte_count - 1), metadata.bit_depth, Gfx::AlphaType::Unpremultiplied).is_error());
}

static ErrorOr<Media::VideoFrameMetadata> round_trip_metadata(Media::VideoFrameMetadata const& metadata)
{
    IPC::MessageBuffer message;
    IPC::Encoder encoder { message };
    MUST(encoder.encode(metadata));
    Queue<IPC::Attachment> attachments;
    FixedMemoryStream stream { message.data().span() };
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<Media::VideoFrameMetadata>();
}

TEST_CASE(metadata_with_reserved_color_code_points_goes_over_ipc)
{
    auto metadata = make_metadata();
    metadata.color_metadata.cicp = { Media::ColorPrimaries::Reserved, Media::TransferCharacteristics::Reserved, Media::MatrixCoefficients::Reserved, Media::VideoFullRangeFlag::Unknown };
    auto decoded = MUST(round_trip_metadata(metadata));
    EXPECT(decoded.color_metadata.cicp == metadata.color_metadata.cicp);
}

TEST_CASE(attached_alpha_metadata_goes_over_ipc_only_with_a_valid_depth_and_alpha_type)
{
    auto metadata = make_metadata();
    metadata.attached_alpha_bit_depth = 10;
    EXPECT(round_trip_metadata(metadata).is_error());

    metadata.alpha_type = Gfx::AlphaType::Unpremultiplied;
    auto decoded = MUST(round_trip_metadata(metadata));
    EXPECT(decoded.alpha_type == metadata.alpha_type);
    EXPECT(decoded.attached_alpha_bit_depth == metadata.attached_alpha_bit_depth);
    EXPECT_EQ(decoded.bit_depth, metadata.bit_depth);

    metadata.attached_alpha_bit_depth = 13;
    EXPECT(round_trip_metadata(metadata).is_error());
}

TEST_CASE(metadata_that_could_not_have_been_decoded_is_refused_over_ipc)
{
    auto decoded = MUST(round_trip_metadata(make_metadata()));
    EXPECT_EQ(decoded.timestamp, AK::Duration::from_milliseconds(40));
    EXPECT_EQ(decoded.duration, AK::Duration::from_milliseconds(20));

    auto thirteen_bit = make_metadata();
    thirteen_bit.bit_depth = 13;
    EXPECT(round_trip_metadata(thirteen_bit).is_error());

    auto negative_duration = make_metadata();
    negative_duration.duration = AK::Duration::from_milliseconds(-20);
    EXPECT(round_trip_metadata(negative_duration).is_error());

    auto too_wide = make_metadata();
    too_wide.size = { static_cast<int>(Media::MAX_VIDEO_FRAME_DIMENSION) + 1, 1 };
    EXPECT(round_trip_metadata(too_wide).is_error());

    auto rgb = make_metadata();
    rgb.color_metadata.cicp.set_matrix_coefficients(Media::MatrixCoefficients::Identity);
    EXPECT(round_trip_metadata(rgb).is_error());
    rgb.subsampling = Media::Subsampling::yuv422();
    EXPECT(round_trip_metadata(rgb).is_error());
    rgb.subsampling = Media::Subsampling::yuv444();
    EXPECT(!round_trip_metadata(rgb).is_error());
}

#if defined(AK_OS_MACOS) || defined(AK_OS_LINUX)

// Stands in for what a decoder gives with a surface to keep its pixels in place, counting how many are alive.
class TestSurfaceContents final : public Media::VideoSurfaceContents {
public:
    explicit TestSurfaceContents(Atomic<u32>& live_count)
        : m_live_count(live_count)
    {
        m_live_count++;
    }
    virtual ~TestSurfaceContents() override { m_live_count--; }

private:
    Atomic<u32>& m_live_count;
};

static NonnullRefPtr<Media::VideoSurface> make_surface()
{
#    ifdef AK_OS_MACOS
    return MUST(Media::VideoSurface::create(Core::IOSurfaceHandle::create(16, 16)));
#    else
    Gfx::LinuxDmaBufHandle dma_buf;
    dma_buf.size = { 16, 16 };
    return MUST(Media::VideoSurface::create_from_dma_buf(get_random<u64>(), move(dma_buf)));
#    endif
}

static NonnullRefPtr<Media::VideoSurfaceContents> make_contents(Atomic<u32>& live_count)
{
    return make_ref_counted<TestSurfaceContents>(live_count);
}

static NonnullRefPtr<Media::VideoSurfaceContents> make_contents()
{
    static Atomic<u32> s_unwatched_live_count { 0 };
    return make_contents(s_unwatched_live_count);
}

TEST_CASE(distinct_surfaces_have_distinct_ids)
{
    auto first_surface = make_surface();
    auto second_surface = make_surface();
    EXPECT_NE(first_surface->id(), second_surface->id());
}

// The decoder recycles surfaces it is no longer kept from using, and may free them after a while, so the budget lets
// go of a surface and its contents along with the last frame holding them.
TEST_CASE(surface_budget_lets_go_of_a_surface_with_its_last_hold)
{
    Atomic<u32> live_contents { 0 };
    auto budget = make_ref_counted<Media::VideoSurfaceBudget>();
    auto surface = make_surface();

    auto storage = budget->try_hold(surface, make_contents(live_contents));
    EXPECT_NE(storage, nullptr);
    EXPECT_EQ(storage->surface()->id(), surface->id());
    EXPECT(!storage->pixel_buffer().is_valid());
    EXPECT_EQ(live_contents.load(), 1u);

    auto second_reference = storage;
    storage = nullptr;
    EXPECT_EQ(live_contents.load(), 1u);

    second_reference = nullptr;
    EXPECT_EQ(live_contents.load(), 0u);
    EXPECT_EQ(surface->ref_count(), 1u);
}

TEST_CASE(surface_budget_refuses_to_exceed_its_held_surface_count)
{
    auto budget = make_ref_counted<Media::VideoSurfaceBudget>();

    // The platform allocator hands out surfaces without limit, so the budget is what stops a decoder from running
    // arbitrarily far ahead of whoever is displaying its frames.
    Vector<NonnullRefPtr<Media::VideoFrameStorage>> held;
    for (u32 index = 0; index < Media::VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT; index++)
        held.append(budget->try_hold(make_surface(), make_contents()).release_nonnull());

    auto surface_too_many = make_surface();
    EXPECT_EQ(budget->try_hold(surface_too_many, make_contents()), nullptr);
    // A held surface handed back again counts as another frame in flight.
    EXPECT_EQ(budget->try_hold(held.first()->surface().release_nonnull(), make_contents()), nullptr);

    held.remove(0);
    EXPECT_NE(budget->try_hold(surface_too_many, make_contents()), nullptr);
}

#    ifdef AK_OS_MACOS
TEST_CASE(surfaces_survive_a_mach_port_round_trip)
{
    auto surface = make_surface();

    auto reimported = MUST(Core::IOSurfaceHandle::from_mach_port(surface->create_mach_port()));
    EXPECT_EQ(static_cast<u64>(reimported.id()), surface->id());
    EXPECT_EQ(reimported.width(), 16u);
    EXPECT_EQ(reimported.height(), 16u);
}
#    endif

TEST_CASE(surface_budget_reports_each_released_surface)
{
    auto freed_count = 0u;
    auto budget = make_ref_counted<Media::VideoSurfaceBudget>();
    budget->set_storage_freed_callback([&] { freed_count++; });
    auto storage = budget->try_hold(make_surface(), make_contents());

    auto second_reference = storage;
    storage = nullptr;
    EXPECT_EQ(freed_count, 0u);

    second_reference = nullptr;
    EXPECT_EQ(freed_count, 1u);
}

#endif
