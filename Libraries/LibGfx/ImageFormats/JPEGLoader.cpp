/*
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/CMYKBitmap.h>
#include <LibGfx/ImageFormats/ExifOrientedBitmap.h>
#include <LibGfx/ImageFormats/ExifReader.h>
#include <LibGfx/ImageFormats/JPEGGainMap.h>
#include <LibGfx/ImageFormats/JPEGLoader.h>
#include <LibGfx/ImageFormats/TIFFMetadata.h>
#include <jpeglib.h>
#include <setjmp.h>

namespace Gfx {

struct JPEGLoadingContext {
    AK_ALLOC_WITH_KMALLOC;

    enum class HeaderState {
        NotRead,
        Error,
        Read,
    };

    enum class State {
        NotDecoded,
        Error,
        Decoded,
    };

    HeaderState header_state { HeaderState::NotRead };
    State state { State::NotDecoded };

    // What the header says, before the EXIF orientation turns the image.
    IntSize stored_size;
    bool is_cmyk_or_ycck { false };
    bool can_decode_at_reduced_sizes { false };

    RefPtr<Gfx::Bitmap> rgb_bitmap;
    RefPtr<Gfx::CMYKBitmap> cmyk_bitmap;
    u8 decoded_reduction_denominator { 1 };

    ReadonlyBytes data;
    Vector<u8> icc_data;
    OwnPtr<ExifMetadata> exif_metadata;
    Optional<GainMap> gain_map;
    bool looked_for_gain_map { false };

    JPEGLoadingContext(ReadonlyBytes data)
        : data(data)
    {
    }

    ErrorOr<void> ensure_header();
    ErrorOr<void> read_header();
    ErrorOr<void> decode(u8 reduction_denominator, bool decoding_gain_map = false);
    ErrorOr<void> decode_gain_map();
    void read_exif_metadata(jpeg_decompress_struct const&);
    void read_icc_profile(jpeg_decompress_struct&);
    TIFF::Orientation orientation() const;
    ErrorOr<void> apply_exif_orientation();
};

struct JPEGErrorManager : jpeg_error_mgr {
    jmp_buf setjmp_buffer {};
};

// One read of a JPEG's data with libjpeg.
// NB: libjpeg reports an error by calling error_exit, which jumps back to the setjmp of the function doing the read. So
//     that function sets its jump point before calling start(), and declares nothing with a destructor after it.
struct JPEGRead {
    AK_MAKE_NONCOPYABLE(JPEGRead);
    AK_MAKE_NONMOVABLE(JPEGRead);

public:
    explicit JPEGRead(ReadonlyBytes data)
    {
        cinfo.err = jpeg_std_error(&error_manager);
        error_manager.error_exit = [](j_common_ptr cinfo) {
            char buffer[JMSG_LENGTH_MAX];
            (*cinfo->err->format_message)(cinfo, buffer);
            dbgln("JPEG error: {}", buffer);
            longjmp(static_cast<JPEGErrorManager*>(cinfo->err)->setjmp_buffer, 1);
        };

        source_manager.next_input_byte = data.data();
        source_manager.bytes_in_buffer = data.size();
        source_manager.init_source = [](j_decompress_ptr) { };
        source_manager.fill_input_buffer = [](j_decompress_ptr) -> boolean { return false; };
        source_manager.skip_input_data = [](j_decompress_ptr context, long num_bytes) {
            if (num_bytes > static_cast<long>(context->src->bytes_in_buffer)) {
                context->src->bytes_in_buffer = 0;
                return;
            }
            context->src->next_input_byte += num_bytes;
            context->src->bytes_in_buffer -= num_bytes;
        };
        source_manager.resync_to_restart = jpeg_resync_to_restart;
        source_manager.term_source = [](j_decompress_ptr) { };
    }

    ~JPEGRead() { jpeg_destroy_decompress(&cinfo); }

    void start()
    {
        jpeg_create_decompress(&cinfo);
        cinfo.src = &source_manager;
    }

    jmp_buf& jump_point_for_errors() { return error_manager.setjmp_buffer; }

    jpeg_decompress_struct cinfo {};

private:
    JPEGErrorManager error_manager;
    jpeg_source_mgr source_manager {};
};

// NB: libjpeg can decode at 1/2, 1/4 and 1/8 of the size, but an encoder may fill the blocks past the edge of an image
//     that ends partway through an MCU with whatever it likes, and a reduced decode folds those into the pixels along
//     the edge. So only an image made of whole MCUs is decoded at a reduced size.
static bool can_be_decoded_at_reduced_sizes(jpeg_decompress_struct& cinfo)
{
    int const mcu_width = cinfo.max_h_samp_factor * DCTSIZE;
    int const mcu_height = cinfo.max_v_samp_factor * DCTSIZE;
    if (mcu_width <= 0 || mcu_height <= 0 || cinfo.image_width % mcu_width != 0 || cinfo.image_height % mcu_height != 0)
        return false;
    // NB: Some images, e.g. lossless ones, can only be decoded at their full size.
    cinfo.scale_num = 1;
    cinfo.scale_denom = 8;
    jpeg_calc_output_dimensions(&cinfo);
    bool const is_reduced = cinfo.output_width < cinfo.image_width && cinfo.output_height < cinfo.image_height;
    cinfo.scale_denom = 1;
    return is_reduced;
}

ErrorOr<void> JPEGLoadingContext::ensure_header()
{
    if (header_state == HeaderState::NotRead) {
        auto result = read_header();
        header_state = result.is_error() ? HeaderState::Error : HeaderState::Read;
        if (result.is_error())
            return result.release_error();
    }
    if (header_state == HeaderState::Error)
        return Error::from_string_literal("Failed to read JPEG header");
    return {};
}

ErrorOr<void> JPEGLoadingContext::read_header()
{
    JPEGRead read { data };
    if (setjmp(read.jump_point_for_errors()))
        return Error::from_string_literal("Failed to read JPEG header");
    read.start();

    jpeg_save_markers(&read.cinfo, JPEG_APP0 + 1, 0xFFFF);
    jpeg_save_markers(&read.cinfo, JPEG_APP0 + 2, 0xFFFF);
    if (jpeg_read_header(&read.cinfo, TRUE) != JPEG_HEADER_OK)
        return Error::from_string_literal("Failed to read JPEG header");

    stored_size = { static_cast<int>(read.cinfo.image_width), static_cast<int>(read.cinfo.image_height) };
    is_cmyk_or_ycck = read.cinfo.jpeg_color_space == JCS_CMYK || read.cinfo.jpeg_color_space == JCS_YCCK;
    can_decode_at_reduced_sizes = can_be_decoded_at_reduced_sizes(read.cinfo);
    read_exif_metadata(read.cinfo);
    read_icc_profile(read.cinfo);
    return {};
}

ErrorOr<void> JPEGLoadingContext::decode(u8 reduction_denominator, bool decoding_gain_map)
{
    JPEGRead read { data };
    auto& cinfo = read.cinfo;
    if (setjmp(read.jump_point_for_errors()))
        return Error::from_string_literal("Failed to decode JPEG");
    read.start();

    if (jpeg_read_header(&cinfo, TRUE) != JPEG_HEADER_OK)
        return Error::from_string_literal("Failed to read JPEG header");
    if (decoding_gain_map && cinfo.jpeg_color_space != JCS_GRAYSCALE && cinfo.jpeg_color_space != JCS_RGB && cinfo.jpeg_color_space != JCS_YCbCr)
        return Error::from_string_literal("Invalid JPEG gain map color space");

    // NB: An argument changed after setjmp may not survive a longjmp, so a gain map's fallback goes into cinfo alone.
    bool const gain_map_needs_full_size = reduction_denominator > 1 && decoding_gain_map && !can_be_decoded_at_reduced_sizes(cinfo);
    cinfo.scale_num = 1;
    cinfo.scale_denom = gain_map_needs_full_size ? 1 : reduction_denominator;

    if (cinfo.jpeg_color_space == JCS_CMYK) {
        cinfo.out_color_space = JCS_CMYK;
    } else if (cinfo.jpeg_color_space == JCS_YCCK) {
        cinfo.out_color_space = JCS_YCCK;
    } else {
        cinfo.out_color_space = JCS_EXT_BGRX;
    }

    // NB: A JPEG with several scans gives no rows until all of them have been read, unless it's decoded as a buffered
    //     image, which can output its rows from whatever input has been read. So decode it that way, and a file that
    //     was cut off short still shows the scans that did arrive.
    bool const decode_as_buffered_image = jpeg_has_multiple_scans(&cinfo);
    cinfo.buffered_image = decode_as_buffered_image;

    jpeg_start_decompress(&cinfo);
    if (decode_as_buffered_image) {
        int status;
        do {
            status = jpeg_consume_input(&cinfo);
        } while (status != JPEG_SUSPENDED && status != JPEG_REACHED_EOI);
        auto scan = cinfo.input_scan_number;
        if (status != JPEG_REACHED_EOI) {
            // NB: An output pass for the scan being read waits for the rest of that scan's data, which isn't coming,
            //     so output from the scan before it, which only waits for data already read. Block smoothing would
            //     wait on rows of the scan after the one output, too, so leave it off.
            if (scan > 1)
                --scan;
            cinfo.do_block_smoothing = false;
        }
        jpeg_start_output(&cinfo, scan);
    }
    bool could_read_all_scanlines = true;

    if (cinfo.out_color_space == JCS_EXT_BGRX) {
        rgb_bitmap = TRY(Gfx::Bitmap::create_shareable_with_gpu_access(Gfx::BitmapFormat::BGRx8888, Gfx::AlphaType::Premultiplied, { static_cast<int>(cinfo.output_width), static_cast<int>(cinfo.output_height) }));
        while (cinfo.output_scanline < cinfo.output_height) {
            auto* row_ptr = (u8*)rgb_bitmap->scanline(cinfo.output_scanline);
            auto out_size = jpeg_read_scanlines(&cinfo, &row_ptr, 1);
            if (cinfo.output_scanline < cinfo.output_height && out_size == 0) {
                dbgln("JPEG Warning: Decoding produced no more scanlines in scanline {}/{}.", cinfo.output_scanline, cinfo.output_height);
                could_read_all_scanlines = false;
                break;
            }
        }
    } else {
        cmyk_bitmap = TRY(CMYKBitmap::create_with_size({ static_cast<int>(cinfo.output_width), static_cast<int>(cinfo.output_height) }));
        while (cinfo.output_scanline < cinfo.output_height) {
            auto* row_ptr = (u8*)cmyk_bitmap->scanline(cinfo.output_scanline);
            auto out_size = jpeg_read_scanlines(&cinfo, &row_ptr, 1);
            if (cinfo.output_scanline < cinfo.output_height && out_size == 0) {
                dbgln("JPEG Warning: Decoding produced no more scanlines in scanline {}/{}.", cinfo.output_scanline, cinfo.output_height);
                could_read_all_scanlines = false;
                break;
            }
        }

        // If image is in YCCK color space, we convert it to CMYK
        // and then CMYK code path will handle the rest
        if (cinfo.out_color_space == JCS_YCCK) {
            for (int i = 0; i < cmyk_bitmap->size().height(); ++i) {
                for (int j = 0; j < cmyk_bitmap->size().width(); ++j) {
                    auto const& cmyk = cmyk_bitmap->scanline(i)[j];

                    auto y = cmyk.c;
                    auto cb = cmyk.m;
                    auto cr = cmyk.y;
                    auto k = cmyk.k;

                    int r = y + 1.402f * (cr - 128);
                    int g = y - 0.3441f * (cb - 128) - 0.7141f * (cr - 128);
                    int b = y + 1.772f * (cb - 128);

                    y = clamp(r, 0, 255);
                    cb = clamp(g, 0, 255);
                    cr = clamp(b, 0, 255);
                    k = 255 - k;

                    cmyk_bitmap->scanline(i)[j] = {
                        y,
                        cb,
                        cr,
                        k,
                    };
                }
            }
        }

        // Photoshop writes inverted CMYK data (i.e. Photoshop's 0 should be 255). We convert this
        // to expected values.
        bool should_invert_cmyk = cinfo.jpeg_color_space == JCS_CMYK
            && (!cinfo.saw_Adobe_marker || cinfo.Adobe_transform == 0);

        if (should_invert_cmyk) {
            for (int i = 0; i < cmyk_bitmap->size().height(); ++i) {
                auto* line = cmyk_bitmap->scanline(i);

                for (int j = 0; j < cmyk_bitmap->size().width(); ++j) {
                    auto const& cmyk = line[j];
                    line[j] = {
                        static_cast<u8>(255 - cmyk.c),
                        static_cast<u8>(255 - cmyk.m),
                        static_cast<u8>(255 - cmyk.y),
                        static_cast<u8>(255 - cmyk.k),
                    };
                }
            }
        }
    }

    if (decode_as_buffered_image)
        jpeg_finish_output(&cinfo);

    bool complete = false;
    if (could_read_all_scanlines && (!decode_as_buffered_image || jpeg_input_complete(&cinfo)))
        complete = jpeg_finish_decompress(&cinfo);
    else
        jpeg_abort_decompress(&cinfo);

    if (decoding_gain_map && !complete)
        return Error::from_string_literal("Incomplete JPEG gain map");

    if (cmyk_bitmap && !rgb_bitmap)
        rgb_bitmap = TRY(cmyk_bitmap->to_low_quality_rgb());

    if (!decoding_gain_map) {
        decoded_reduction_denominator = reduction_denominator;
        TRY(apply_exif_orientation());
    }

    return {};
}

void JPEGLoadingContext::read_exif_metadata(jpeg_decompress_struct const& cinfo)
{
    // The EXIF data of a JPEG is the TIFF structure in an APP1 marker that starts with the "Exif\0\0" identifier.
    static constexpr auto exif_identifier = "Exif\0\0"sv;
    for (auto const* marker = cinfo.marker_list; marker; marker = marker->next) {
        if (marker->marker != JPEG_APP0 + 1)
            continue;
        ReadonlyBytes bytes { marker->data, marker->data_length };
        if (!bytes.starts_with(exif_identifier.bytes()))
            continue;
        // NB: EXIF data that can't be read leaves the image as it is, rather than failing it.
        if (auto metadata = TIFF::read_exif_metadata(bytes.slice(exif_identifier.length())); !metadata.is_error())
            exif_metadata = metadata.release_value();
        return;
    }
}

void JPEGLoadingContext::read_icc_profile(jpeg_decompress_struct& cinfo)
{
    JOCTET* icc_data_ptr = nullptr;
    unsigned int icc_data_length = 0;
    if (!jpeg_read_icc_profile(&cinfo, &icc_data_ptr, &icc_data_length))
        return;
    icc_data.resize(icc_data_length);
    memcpy(icc_data.data(), icc_data_ptr, icc_data_length);
    free(icc_data_ptr);
}

TIFF::Orientation JPEGLoadingContext::orientation() const
{
    if (!exif_metadata)
        return TIFF::Orientation::Default;
    return exif_metadata->orientation().value_or(TIFF::Orientation::Default);
}

static ErrorOr<NonnullRefPtr<Bitmap>> orient_bitmap(Bitmap& bitmap, TIFF::Orientation orientation)
{
    if (orientation == TIFF::Orientation::Default)
        return bitmap;

    auto oriented = TRY(ExifOrientedBitmap::create(orientation, bitmap.size(), bitmap.format(), bitmap.alpha_type()));
    for (int y = 0; y < bitmap.height(); ++y) {
        auto const* row = bitmap.scanline(y);
        for (int x = 0; x < bitmap.width(); ++x)
            oriented.set_pixel(x, y, row[x]);
    }
    return oriented.bitmap();
}

ErrorOr<void> JPEGLoadingContext::decode_gain_map()
{
    auto secondary = JPEGGainMap::find(data);
    if (!secondary.has_value())
        return {};

    JPEGLoadingContext secondary_image(secondary->jpeg);
    // NB: A gain map is drawn stretched over its primary image, so it is decoded at the smallest reduction that still
    //     has a pixel for each pixel of the primary image's frame. One that is smaller than that frame already, or
    //     that can't be reduced, is decoded at its full size.
    u8 gain_map_reduction_denominator = 1;
    if (decoded_reduction_denominator > 1 && !secondary_image.ensure_header().is_error() && secondary_image.can_decode_at_reduced_sizes)
        gain_map_reduction_denominator = reduction_denominator_covering(secondary_image.stored_size, reduced_size(stored_size, decoded_reduction_denominator));
    TRY(secondary_image.decode(gain_map_reduction_denominator, true));
    auto image = TRY(orient_bitmap(*secondary_image.rgb_bitmap, orientation()));
    gain_map = GainMap { move(image), secondary->metadata };
    return {};
}

// https://drafts.csswg.org/css-images-3/#propdef-image-orientation
ErrorOr<void> JPEGLoadingContext::apply_exif_orientation()
{
    auto orientation = this->orientation();
    if (orientation == TIFF::Orientation::Default)
        return {};

    rgb_bitmap = TRY(orient_bitmap(*rgb_bitmap, orientation));

    if (cmyk_bitmap) {
        auto size = cmyk_bitmap->size();
        auto oriented_cmyk = TRY(CMYKBitmap::create_with_size(ExifOrientedBitmap::oriented_size(size, orientation)));
        for (int y = 0; y < size.height(); ++y) {
            auto const* row = cmyk_bitmap->scanline(y);
            for (int x = 0; x < size.width(); ++x) {
                auto position = ExifOrientedBitmap::oriented_position({ x, y }, size, orientation);
                oriented_cmyk->scanline(position.y())[position.x()] = row[x];
            }
        }
        cmyk_bitmap = move(oriented_cmyk);
    }
    return {};
}

JPEGImageDecoderPlugin::JPEGImageDecoderPlugin(NonnullOwnPtr<JPEGLoadingContext> context)
    : m_context(move(context))
{
}

JPEGImageDecoderPlugin::~JPEGImageDecoderPlugin() = default;

IntSize JPEGImageDecoderPlugin::size()
{
    if (m_context->ensure_header().is_error())
        return {};
    return ExifOrientedBitmap::oriented_size(m_context->stored_size, m_context->orientation());
}

bool JPEGImageDecoderPlugin::sniff(ReadonlyBytes data)
{
    return data.size() > 3
        && data.data()[0] == 0xFF
        && data.data()[1] == 0xD8
        && data.data()[2] == 0xFF;
}

ErrorOr<NonnullOwnPtr<ImageDecoderPlugin>> JPEGImageDecoderPlugin::create(ReadonlyBytes data)
{
    return adopt_own(*new JPEGImageDecoderPlugin(make<JPEGLoadingContext>(data)));
}

bool JPEGImageDecoderPlugin::header_tells_still_image()
{
    return !m_context->ensure_header().is_error();
}

ErrorOr<ImageFrameDescriptor> JPEGImageDecoderPlugin::frame(size_t index, Optional<IntSize> ideal_size)
{
    if (index > 0)
        return Error::from_string_literal("JPEGImageDecoderPlugin: Invalid frame index");

    if (m_context->state == JPEGLoadingContext::State::Error)
        return Error::from_string_literal("JPEGImageDecoderPlugin: Decoding failed");

    if (auto result = m_context->ensure_header(); result.is_error()) {
        m_context->state = JPEGLoadingContext::State::Error;
        return result.release_error();
    }

    u8 reduction_denominator = 1;
    if (m_context->can_decode_at_reduced_sizes && ideal_size.has_value()) {
        // NB: The ideal size is in the coordinates of the oriented image, and turning a size back is turning it again.
        auto stored_ideal_size = ExifOrientedBitmap::oriented_size(*ideal_size, m_context->orientation());
        reduction_denominator = reduction_denominator_covering(m_context->stored_size, stored_ideal_size);
    }

    if (m_context->state == JPEGLoadingContext::State::Decoded && m_context->decoded_reduction_denominator != reduction_denominator) {
        m_context->rgb_bitmap = nullptr;
        m_context->cmyk_bitmap = nullptr;
        m_context->gain_map = {};
        m_context->looked_for_gain_map = false;
        m_context->state = JPEGLoadingContext::State::NotDecoded;
    }

    if (m_context->state == JPEGLoadingContext::State::NotDecoded) {
        if (auto result = m_context->decode(reduction_denominator); result.is_error()) {
            m_context->state = JPEGLoadingContext::State::Error;
            return result.release_error();
        }

        m_context->state = JPEGLoadingContext::State::Decoded;
    }

    return ImageFrameDescriptor { *m_context->rgb_bitmap, 0 };
}

bool JPEGImageDecoderPlugin::can_decode_at_reduced_sizes()
{
    return !m_context->ensure_header().is_error() && m_context->can_decode_at_reduced_sizes;
}

ErrorOr<Optional<GainMap>> JPEGImageDecoderPlugin::gain_map()
{
    if (m_context->state == JPEGLoadingContext::State::NotDecoded)
        TRY(frame(0));
    if (m_context->state != JPEGLoadingContext::State::Decoded || m_context->cmyk_bitmap)
        return OptionalNone {};

    if (!m_context->looked_for_gain_map) {
        m_context->looked_for_gain_map = true;
        // A missing or unreadable gain map leaves the primary image usable.
        (void)m_context->decode_gain_map();
    }
    return m_context->gain_map;
}

Optional<Metadata const&> JPEGImageDecoderPlugin::metadata()
{
    if (m_context->ensure_header().is_error() || !m_context->exif_metadata)
        return OptionalNone {};
    return *m_context->exif_metadata;
}

ErrorOr<Optional<ReadonlyBytes>> JPEGImageDecoderPlugin::icc_data()
{
    if (m_context->ensure_header().is_error() || m_context->icc_data.is_empty())
        return OptionalNone {};
    return m_context->icc_data;
}

NaturalFrameFormat JPEGImageDecoderPlugin::natural_frame_format() const
{
    if (const_cast<JPEGLoadingContext&>(*m_context).ensure_header().is_error() || !m_context->is_cmyk_or_ycck)
        return NaturalFrameFormat::RGB;
    return NaturalFrameFormat::CMYK;
}

ErrorOr<NonnullRefPtr<CMYKBitmap>> JPEGImageDecoderPlugin::cmyk_frame()
{
    TRY(frame(0));
    if (!m_context->cmyk_bitmap)
        return Error::from_string_literal("JPEGImageDecoderPlugin: No CMYK data available");
    return *m_context->cmyk_bitmap;
}

}
