/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/MemoryStream.h>
#include <LibGfx/ImageFormats/JPEGGainMap.h>
#include <LibXML/Parser/Parser.h>

namespace Gfx {

static constexpr auto mpf_identifier = "MPF\0"sv;
static constexpr auto iso_identifier = "urn:iso:std:iso:ts:21496:-1\0"sv;
static constexpr auto xmp_identifier = "http://ns.adobe.com/xap/1.0/\0"sv;
static constexpr auto gain_map_namespace = "http://ns.adobe.com/hdr-gain-map/1.0/"sv;
static constexpr auto rdf_namespace = "http://www.w3.org/1999/02/22-rdf-syntax-ns#"sv;

static ReadonlyBytes find_marker(ReadonlyBytes jpeg, u8 marker, StringView identifier)
{
    if (!jpeg.starts_with("\xff\xd8"sv.bytes()))
        return {};

    size_t cursor = 2;
    while (cursor < jpeg.size() && jpeg[cursor++] == 0xff) {
        while (cursor < jpeg.size() && jpeg[cursor] == 0xff)
            ++cursor;
        if (jpeg.size() - cursor < 3)
            break;

        auto type = jpeg[cursor++];
        if (type == 0xda || type == 0xd9)
            break;
        size_t length = (jpeg[cursor] << 8) | jpeg[cursor + 1];
        if (length < 2 || length > jpeg.size() - cursor)
            break;

        auto payload = jpeg.slice(cursor + 2, length - 2);
        if (type == marker && payload.starts_with(identifier.bytes()))
            return payload.slice(identifier.length());

        cursor += length;
    }
    return {};
}

template<template<typename> typename Endian>
static ErrorOr<ReadonlyBytes> read_mpf(ReadonlyBytes jpeg, ReadonlyBytes tiff)
{
    auto invalid_mpf = Error::from_string_literal("Invalid JPEG MP index");
    FixedMemoryStream stream(tiff);
    TRY(stream.seek(2));
    if (TRY(stream.read_value<Endian<u16>>()) != 42)
        return Error::copy(invalid_mpf);

    auto ifd_offset = TRY(stream.read_value<Endian<u32>>());
    if (ifd_offset < 8)
        return Error::copy(invalid_mpf);
    TRY(stream.seek(ifd_offset));

    auto tag_count = TRY(stream.read_value<Endian<u16>>());
    for (u16 i = 0; i < tag_count; ++i) {
        auto tag = TRY(stream.read_value<Endian<u16>>());
        auto type = TRY(stream.read_value<Endian<u16>>());
        auto count = TRY(stream.read_value<Endian<u32>>());
        auto offset = TRY(stream.read_value<Endian<u32>>());
        if (tag != 0xb002)
            continue;

        constexpr size_t mp_entry_size = 16;
        if (type != 7 || count < 2 * mp_entry_size || count % mp_entry_size != 0
            || offset > tiff.size() || count > tiff.size() - offset)
            return Error::copy(invalid_mpf);

        TRY(stream.seek(offset + mp_entry_size + sizeof(u32)));
        auto image_size = TRY(stream.read_value<Endian<u32>>());
        auto image_offset = TRY(stream.read_value<Endian<u32>>());
        auto tiff_offset = static_cast<size_t>(tiff.data() - jpeg.data());
        if (image_offset < tiff.size() || image_offset > jpeg.size() - tiff_offset)
            return Error::copy(invalid_mpf);

        auto start = tiff_offset + image_offset;
        if (image_size > jpeg.size() - start)
            return Error::copy(invalid_mpf);
        return jpeg.slice(start, image_size);
    }
    return Error::copy(invalid_mpf);
}

static ErrorOr<GainMapMetadata> read_iso_metadata(ReadonlyBytes payload)
{
    auto invalid_metadata = Error::from_string_literal("Invalid ISO 21496-1 gain map metadata");
    FixedMemoryStream stream(payload);
    if (TRY(stream.read_value<BigEndian<u16>>()) != 0)
        return Error::copy(invalid_metadata);
    TRY(stream.read_value<BigEndian<u16>>()); // Writer version

    auto flags = TRY(stream.read_value<u8>());
    auto channel_count = (flags & 1) != 0 ? 3u : 1u;
    Optional<u32> common_denominator;
    if ((flags & 8) != 0)
        common_denominator = TRY(stream.read_value<BigEndian<u32>>());

    auto read_fraction = [&]<typename Numerator>() -> ErrorOr<float> {
        auto numerator = static_cast<Numerator>(TRY(stream.read_value<BigEndian<Numerator>>()));
        auto denominator = common_denominator.has_value() ? *common_denominator : static_cast<u32>(TRY(stream.read_value<BigEndian<u32>>()));
        if (denominator == 0)
            return Error::copy(invalid_metadata);
        return static_cast<float>(static_cast<double>(numerator) / denominator);
    };

    GainMapMetadata metadata {};
    metadata.use_base_color_space = (flags & 2) != 0;
    metadata.base_hdr_headroom = TRY(read_fraction.template operator()<u32>());
    metadata.alternate_hdr_headroom = TRY(read_fraction.template operator()<u32>());
    for (size_t channel = 0; channel < channel_count; ++channel) {
        metadata.gain_map_min[channel] = TRY(read_fraction.template operator()<i32>());
        metadata.gain_map_max[channel] = TRY(read_fraction.template operator()<i32>());
        metadata.gamma[channel] = TRY(read_fraction.template operator()<u32>());
        metadata.base_offset[channel] = TRY(read_fraction.template operator()<i32>());
        metadata.alternate_offset[channel] = TRY(read_fraction.template operator()<i32>());
    }
    if (channel_count == 1) {
        for (auto* values : { &metadata.gain_map_min, &metadata.gain_map_max, &metadata.gamma, &metadata.base_offset, &metadata.alternate_offset })
            values->fill((*values)[0]);
    }
    return metadata;
}

static bool has_name(XML::Node const& node, StringView qualified_name, StringView namespace_uri, StringView local_name)
{
    auto colon = qualified_name.find(':');
    if (qualified_name.substring_view(colon.has_value() ? *colon + 1 : 0) != local_name)
        return false;

    auto declaration = colon.has_value() ? ByteString::formatted("xmlns:{}", qualified_name.substring_view(0, *colon)) : ByteString("xmlns"sv);
    for (auto const* ancestor = &node; ancestor; ancestor = ancestor->parent) {
        if (auto namespace_value = ancestor->as_element().attributes.get(declaration); namespace_value.has_value())
            return namespace_value->view() == namespace_uri;
    }
    return false;
}

static bool is_element(XML::Node const& node, StringView namespace_uri, StringView local_name)
{
    return node.is_element() && has_name(node, node.as_element().name, namespace_uri, local_name);
}

static Optional<XML::Node const&> child_element(XML::Node const& node, StringView namespace_uri, StringView local_name)
{
    for (auto const& child : node.as_element().children) {
        if (is_element(*child, namespace_uri, local_name))
            return *child;
    }
    return {};
}

static StringView text_value(XML::Node const& node)
{
    auto const& children = node.as_element().children;
    if (children.size() == 1 && children[0]->is_text())
        return children[0]->as_text().builder.string_view().trim_whitespace();
    return {};
}

static Optional<Array<StringView, 3>> xmp_property(XML::Node const& description, StringView name)
{
    for (auto const& attribute : description.as_element().attributes) {
        if (attribute.key.view().contains(':') && has_name(description, attribute.key, gain_map_namespace, name)) {
            auto value = attribute.value.view().trim_whitespace();
            return Array { value, value, value };
        }
    }

    auto property = child_element(description, gain_map_namespace, name);
    if (!property.has_value())
        return {};

    auto sequence = child_element(*property, rdf_namespace, "Seq"sv);
    if (!sequence.has_value()) {
        auto value = text_value(*property);
        return Array { value, value, value };
    }

    Array<StringView, 3> values;
    size_t count = 0;
    for (auto const& item : sequence->as_element().children) {
        if (!is_element(*item, rdf_namespace, "li"sv))
            continue;
        if (count == values.size())
            return Array<StringView, 3> {};
        values[count++] = text_value(*item);
    }
    if (count == 1)
        values.fill(values[0]);
    else if (count != values.size())
        return Array<StringView, 3> {};
    return values;
}

static Optional<XML::Node const&> gain_map_description(XML::Document const& document)
{
    auto const& root = document.root();
    if (!root.is_element() || document.doctype().has_value())
        return {};

    Optional<XML::Node const&> rdf;
    if (is_element(root, rdf_namespace, "RDF"sv))
        rdf = root;
    else
        rdf = child_element(root, rdf_namespace, "RDF"sv);
    if (!rdf.has_value())
        return {};

    for (auto const& description : rdf->as_element().children) {
        if (!is_element(*description, rdf_namespace, "Description"sv))
            continue;
        auto version = xmp_property(*description, "Version"sv);
        if (version.has_value() && (*version)[0] == "1.0"sv)
            return *description;
    }
    return {};
}

static ErrorOr<GainMapMetadata> read_xmp_metadata(XML::Node const& description)
{
    auto invalid_metadata = Error::from_string_literal("Invalid XMP gain map metadata");
    auto read_property = [&](StringView name, Optional<float> default_value = {}) -> ErrorOr<Array<float, 3>> {
        Array<float, 3> result;
        auto values = xmp_property(description, name);
        if (!values.has_value() && default_value.has_value()) {
            result.fill(*default_value);
            return result;
        }
        if (!values.has_value())
            return Error::copy(invalid_metadata);
        for (size_t channel = 0; channel < 3; ++channel) {
            auto value = (*values)[channel].to_number<float>();
            if (!value.has_value())
                return Error::copy(invalid_metadata);
            result[channel] = *value;
        }
        return result;
    };

    auto is_hdr = xmp_property(description, "BaseRenditionIsHDR"sv);
    bool hdr_base = false;
    if (is_hdr.has_value()) {
        auto value = (*is_hdr)[0];
        if (!value.is_one_of_ignoring_ascii_case("True"sv, "False"sv))
            return Error::copy(invalid_metadata);
        hdr_base = value.equals_ignoring_ascii_case("True"sv);
    }

    auto minimum_headroom = TRY(read_property("HDRCapacityMin"sv, 0.f))[0];
    auto maximum_headroom = TRY(read_property("HDRCapacityMax"sv))[0];
    if (minimum_headroom < 0 || maximum_headroom <= minimum_headroom)
        return Error::copy(invalid_metadata);

    auto sdr_offset = TRY(read_property("OffsetSDR"sv, 1.f / 64));
    auto hdr_offset = TRY(read_property("OffsetHDR"sv, 1.f / 64));
    for (size_t channel = 0; channel < 3; ++channel) {
        if (sdr_offset[channel] < 0 || hdr_offset[channel] < 0)
            return Error::copy(invalid_metadata);
    }

    return GainMapMetadata {
        TRY(read_property("GainMapMin"sv, 0.f)),
        TRY(read_property("GainMapMax"sv)),
        TRY(read_property("Gamma"sv, 1.f)),
        hdr_base ? hdr_offset : sdr_offset,
        hdr_base ? sdr_offset : hdr_offset,
        hdr_base ? maximum_headroom : minimum_headroom,
        hdr_base ? minimum_headroom : maximum_headroom,
        true,
    };
}

Optional<JPEGGainMap> JPEGGainMap::find(ReadonlyBytes jpeg)
{
    auto tiff = find_marker(jpeg, 0xe2, mpf_identifier);
    if (!tiff.starts_with("II"sv.bytes()) && !tiff.starts_with("MM"sv.bytes()))
        return {};

    auto secondary = tiff[0] == 'I' ? read_mpf<LittleEndian>(jpeg, tiff) : read_mpf<BigEndian>(jpeg, tiff);
    if (secondary.is_error() || secondary.value().is_empty())
        return {};

    auto read_metadata = [&]() -> ErrorOr<GainMapMetadata> {
        auto iso = find_marker(secondary.value(), 0xe2, iso_identifier);
        if (iso.data())
            return read_iso_metadata(iso);

        auto primary_xmp = XML::Parser(StringView(find_marker(jpeg, 0xe1, xmp_identifier))).parse();
        if (!primary_xmp.is_error() && gain_map_description(primary_xmp.value()).has_value()) {
            auto secondary_xmp = XML::Parser(StringView(find_marker(secondary.value(), 0xe1, xmp_identifier))).parse();
            if (!secondary_xmp.is_error()) {
                if (auto description = gain_map_description(secondary_xmp.value()); description.has_value())
                    return read_xmp_metadata(*description);
            }
        }
        return Error::from_string_literal("JPEG has no gain map metadata");
    };

    auto metadata = read_metadata();
    if (metadata.is_error() || !metadata.value().is_valid())
        return {};
    return JPEGGainMap { secondary.release_value(), metadata.release_value() };
}

}
