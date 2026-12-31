/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The source sets of img and link elements, and selecting an image source from them.
//! https://html.spec.whatwg.org/multipage/images.html#source-set
//!
//! A source set lives for as long as it takes to select an image source from it.

use ak::Utf16StringUnits;
use smallvec::SmallVec;

use crate::css::css_pixels::CssPixels;
use crate::css::media_list::MediaList;
use crate::css::parser::query_parser::{MediaEnvironment, source_size_in_pixels};
use crate::css::style::sheet_input::{media_features, media_queries_match};
use crate::dom::bindings;
use crate::dom::bindings::OnMainThread;
use crate::dom::cssom_view::page_scales;
use crate::dom::document::is_fully_active;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::html_image_element::set_dimension_attribute_source;
use crate::html::image;
use crate::html::microsyntaxes::is_ascii_digit;
use crate::html::microsyntaxes::is_valid_floating_point_number;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
pub(crate) use libweb_css_parser::css::image_type::is_supported_image_type;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

/// The descriptor of an image source.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Descriptor {
    None,
    PixelDensity(f64),
    Width(i32),
}

/// Where the URL of an image source is: the default source, or a part of the srcset attribute it was parsed from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SourceUrl {
    Default,
    Srcset { start: usize, end: usize },
}

/// https://html.spec.whatwg.org/multipage/images.html#image-source
#[derive(Clone, Copy, Debug, PartialEq)]
struct ImageSource {
    url: SourceUrl,
    descriptor: Descriptor,
}

type ImageSources = SmallVec<[ImageSource; 4]>;

/// https://html.spec.whatwg.org/multipage/images.html#source-set
pub struct SourceSet {
    /// The string that the URLs of the image sources other than the default source are parts of.
    srcset: ak::Utf16String,
    default_source: ak::Utf16String,
    sources: ImageSources,
}

/// The string of the code units of `units` from `start` up to `end`.
fn substring(string: &ak::Utf16String, start: usize, end: usize) -> ak::Utf16String {
    let units = string.as_units();
    if start == 0 && end == units.len() {
        return string.clone();
    }
    match units {
        Utf16StringUnits::Ascii(units) => ak::Utf16String::from_ascii(&units[start..end]),
        Utf16StringUnits::Latin1(units) => ak::Utf16String::from_latin1(&units[start..end]),
        Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(&units[start..end]),
    }
}

const COMMA: u16 = b',' as u16;

/// https://html.spec.whatwg.org/multipage/images.html#parse-a-srcset-attribute
fn parse_a_srcset_attribute(input: Utf16StringUnits<'_>) -> ImageSources {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        InDescriptor,
        InParens,
        AfterDescriptor,
    }

    // 1. Let input be the value passed to this algorithm.
    let length = input.len();
    let at = |position: usize| (position < length).then(|| input.code_unit_at(position));

    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut position = 0;

    // 3. Let candidates be an initially empty source set.
    let mut candidates = ImageSources::new();

    loop {
        // 4. Splitting loop: Collect a sequence of code points that are ASCII whitespace or U+002C COMMA characters
        //    from input given position. If any U+002C COMMA characters were collected, that is a parse error.
        while at(position).is_some_and(|unit| unit == COMMA || is_ascii_whitespace(unit)) {
            position += 1;
        }

        // 5. If position is past the end of input, return candidates.
        if position >= length {
            return candidates;
        }

        // 6. Collect a sequence of code points that are not ASCII whitespace from input given position, and let url be
        //    that result.
        let url_start = position;
        while at(position).is_some_and(|unit| !is_ascii_whitespace(unit)) {
            position += 1;
        }
        let mut url_end = position;

        // 7. Let descriptors be a new empty list.
        // NB: Each descriptor is the part of input from its start up to its end.
        let mut descriptors: SmallVec<[(usize, usize); 4]> = SmallVec::new();

        // 8. If url ends with U+002C (,), then:
        if input.code_unit_at(url_end - 1) == COMMA {
            // 1. Remove all trailing U+002C COMMA characters from url. If this removed more than one character, that is
            //    a parse error.
            while url_end > url_start && input.code_unit_at(url_end - 1) == COMMA {
                url_end -= 1;
            }
        }
        // Otherwise:
        else {
            // 1. Descriptor tokenizer: Skip ASCII whitespace within input given position.
            while at(position).is_some_and(is_ascii_whitespace) {
                position += 1;
            }

            // 2. Let current descriptor be the empty string.
            // NB: What is appended to the current descriptor is always the character at position, so it is the part of
            //     input from its start up to position.
            let mut current_descriptor: Option<(usize, usize)> = None;
            let append = |current_descriptor: &mut Option<(usize, usize)>, position: usize| {
                let start = current_descriptor.map_or(position, |(start, _)| start);
                *current_descriptor = Some((start, position + 1));
            };

            // 3. Let state be in descriptor.
            let mut state = State::InDescriptor;

            // 4. Let c be the character at position. Do the following depending on the value of state. For the purpose
            //    of this step, "EOF" is a special character representing that position is past the end of input.
            loop {
                let c = at(position);
                match state {
                    // In descriptor
                    State::InDescriptor => match c {
                        // ASCII whitespace
                        Some(unit) if is_ascii_whitespace(unit) => {
                            // If current descriptor is not empty, append current descriptor to descriptors and let
                            // current descriptor be the empty string. Set state to after descriptor.
                            descriptors.extend(current_descriptor.take());
                            state = State::AfterDescriptor;
                        }
                        // U+002C COMMA (,)
                        Some(COMMA) => {
                            // Advance position to the next character in input. If current descriptor is not empty,
                            // append current descriptor to descriptors. Jump to the step labeled descriptor parser.
                            position += 1;
                            descriptors.extend(current_descriptor.take());
                            break;
                        }
                        // U+0028 LEFT PARENTHESIS (()
                        Some(0x28) => {
                            // Append c to current descriptor. Set state to in parens.
                            append(&mut current_descriptor, position);
                            state = State::InParens;
                        }
                        // EOF
                        None => {
                            // If current descriptor is not empty, append current descriptor to descriptors. Jump to the
                            // step labeled descriptor parser.
                            descriptors.extend(current_descriptor.take());
                            break;
                        }
                        // Anything else
                        Some(_) => {
                            // Append c to current descriptor.
                            append(&mut current_descriptor, position);
                        }
                    },
                    // In parens
                    State::InParens => match c {
                        // U+0029 RIGHT PARENTHESIS ())
                        Some(0x29) => {
                            // Append c to current descriptor. Set state to in descriptor.
                            append(&mut current_descriptor, position);
                            state = State::InDescriptor;
                        }
                        // EOF
                        None => {
                            // Append current descriptor to descriptors. Jump to the step labeled descriptor parser.
                            // NB: The current descriptor holds the U+0028 LEFT PARENTHESIS, so it is not empty.
                            descriptors.extend(current_descriptor.take());
                            break;
                        }
                        // Anything else
                        Some(_) => {
                            // Append c to current descriptor.
                            append(&mut current_descriptor, position);
                        }
                    },
                    // After descriptor
                    State::AfterDescriptor => match c {
                        // ASCII whitespace
                        Some(unit) if is_ascii_whitespace(unit) => {
                            // Stay in this state.
                        }
                        // EOF
                        None => {
                            // Jump to the step labeled descriptor parser.
                            break;
                        }
                        // Anything else
                        Some(_) => {
                            // Set state to in descriptor. Set position to the previous character in input.
                            state = State::InDescriptor;
                            position -= 1;
                        }
                    },
                }
                // Advance position to the next character in input. Repeat this step.
                position += 1;
            }
        }

        // 9. Descriptor parser: Let error be no.
        let mut error = false;

        // 10. Let width be absent.
        let mut width: Option<i32> = None;

        // 11. Let density be absent.
        let mut density: Option<f64> = None;

        // 12. Let future-compat-h be absent.
        let mut future_compat_h: Option<i32> = None;

        // 13. For each descriptor in descriptors, run the appropriate set of steps from the following list:
        for &(start, end) in &descriptors {
            let last_character = input.code_unit_at(end - 1);
            let without_last_character: SmallVec<[u16; 32]> =
                (start..end - 1).map(|position| input.code_unit_at(position)).collect();
            let is_valid_non_negative_integer =
                !without_last_character.is_empty() && without_last_character.iter().all(|&unit| is_ascii_digit(unit));
            let is_valid_float = is_valid_floating_point_number(&without_last_character);
            let ascii_text: SmallVec<[u8; 32]> = if is_valid_non_negative_integer || is_valid_float {
                without_last_character.iter().map(|&unit| unit as u8).collect()
            } else {
                SmallVec::new()
            };
            // NB: Both microsyntaxes only allow ASCII.
            let text = core::str::from_utf8(&ascii_text).unwrap_or_default();
            let as_int = is_valid_non_negative_integer
                .then(|| text.parse::<i32>().ok())
                .flatten();

            // If the descriptor consists of a valid non-negative integer followed by a U+0077 LATIN SMALL LETTER W
            // character
            if last_character == u16::from(b'w') && as_int.is_some() {
                // NOOP: 1. If the user agent does not support the sizes attribute, let error be yes.

                // 2. If width and density are not both absent, then let error be yes.
                if width.is_some() || density.is_some() {
                    error = true;
                }

                // 3. Apply the rules for parsing non-negative integers to the descriptor. If the result is zero, let
                //    error be yes. Otherwise, let width be the result.
                if as_int == Some(0) {
                    error = true;
                } else {
                    width = as_int;
                }
            }
            // If the descriptor consists of a valid floating-point number followed by a U+0078 LATIN SMALL LETTER X
            // character
            else if last_character == u16::from(b'x')
                && is_valid_float
                && let Ok(value) = text.parse::<f64>()
            {
                // 1. If width, density and future-compat-h are not all absent, then let error be yes.
                if width.is_some() || density.is_some() || future_compat_h.is_some() {
                    error = true;
                }

                // 2. Apply the rules for parsing floating-point number values to the descriptor. If the result is less
                //    than zero, let error be yes. Otherwise, let density be the result.
                if !value.is_finite() || value < 0.0 {
                    error = true;
                } else {
                    density = Some(value);
                }
            }
            // If the descriptor consists of a valid non-negative integer followed by a U+0068 LATIN SMALL LETTER H
            // character
            else if last_character == u16::from(b'h') && as_int.is_some() {
                // This is a parse error.
                // 1. If future-compat-h and density are not both absent, then let error be yes.
                if future_compat_h.is_some() || density.is_some() {
                    error = true;
                }
                // 2. Apply the rules for parsing non-negative integers to the descriptor. If the result is zero, let
                //    error be yes. Otherwise, let future-compat-h be the result.
                if as_int == Some(0) {
                    error = true;
                } else {
                    future_compat_h = as_int;
                }
            }
            // Anything else
            else {
                // Let error be yes.
                error = true;
            }
        }

        // 14. If future-compat-h is not absent and width is absent, let error be yes.
        if future_compat_h.is_some() && width.is_none() {
            error = true;
        }

        // 15. If error is still no, then append a new image source to candidates whose URL is url, associated with a
        //     width width if not absent and a pixel density density if not absent. Otherwise, there is a parse error.
        if !error {
            let descriptor = match (width, density) {
                (Some(width), _) => Descriptor::Width(width),
                (None, Some(density)) => Descriptor::PixelDensity(density),
                (None, None) => Descriptor::None,
            };
            candidates.push(ImageSource {
                url: SourceUrl::Srcset {
                    start: url_start,
                    end: url_end,
                },
                descriptor,
            });
        }

        // 16. Return to the step labeled splitting loop.
    }
}

/// https://html.spec.whatwg.org/multipage/images.html#parsing-a-sizes-attribute
pub(super) fn sizes_attribute_auto_width(main_thread: &mut MayRunScript<'_>, img: Option<NodeRef>) -> Option<f64> {
    // If size is auto, and img is not null, and img allows auto-sizes:
    let img = img.filter(|img| image::allows_auto_sizes(main_thread, *img))?;

    // 1. If img is being rendered, then set size to the concrete object size width of img, in CSS pixels, and set img's
    //    last auto-sizes width to size.
    // NB: A bare auto must come first for img to allow auto-sizes, so the parser always reaches it.
    let last_auto_sizes_width = &image::image_core(&img).last_auto_sizes_width;
    if let Some(concrete_object_size_width) = image::concrete_object_size_width_if_rendered(main_thread, img) {
        last_auto_sizes_width.set(Some(concrete_object_size_width));
        return Some(concrete_object_size_width.to_double());
    }

    // 2. Otherwise, if img's last auto-sizes width is not null, then set size to img's last auto-sizes width.
    last_auto_sizes_width.get().map(CssPixels::to_double)
}

/// The source size that parsing `sizes` with `img` gives, for the node document of `node`, in CSS pixels, if any of
/// `sources` has a width descriptor, which only those read.
/// https://html.spec.whatwg.org/multipage/images.html#parse-a-sizes-attribute
fn parse_a_sizes_attribute(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    sizes: &ak::Utf16String,
    img: Option<NodeRef>,
    sources: &ImageSources,
) -> Option<f64> {
    let auto_width = sizes_attribute_auto_width(main_thread, img);
    // OPTIMIZATION: Most images have no source with a width descriptor, so nothing reads their source size.
    if !sources
        .iter()
        .any(|source| matches!(source.descriptor, Descriptor::Width(_)))
    {
        return None;
    }
    let features = media_features(node.document());
    Some(source_size_in_pixels(
        sizes.as_units().into(),
        MediaEnvironment::new(features.as_ref()),
        auto_width,
    ))
}

/// The value of a width descriptor as CSS pixels, which saturate.
fn width_in_css_pixels(width: i32) -> f64 {
    const FRACTIONAL_BITS: i32 = 6;
    const MAX_INTEGER_VALUE: i32 = i32::MAX >> FRACTIONAL_BITS;
    if width > MAX_INTEGER_VALUE {
        return f64::from(i32::MAX) / f64::from(1 << FRACTIONAL_BITS);
    }
    f64::from(width)
}

/// https://html.spec.whatwg.org/multipage/images.html#normalise-the-source-densities
fn normalize_the_source_densities(sources: &mut ImageSources, source_size: Option<f64>) {
    // 1. Let source size be source set's source size.
    // INTEROP: Chromium and WebKit use the default density for a negative zero dimension.
    let source_size = source_size.filter(|source_size| !source_size.is_sign_negative());

    // 2. For each image source in source set:
    for image_source in sources.iter_mut() {
        image_source.descriptor = match (image_source.descriptor, source_size) {
            // 1. If the image source has a pixel density descriptor, continue to the next image source.
            (Descriptor::PixelDensity(density), _) => Descriptor::PixelDensity(density),
            // 2. Otherwise, if the image source has a width descriptor, replace the width descriptor with a pixel
            //    density descriptor with a value of the width descriptor value divided by source size and a unit of x.
            (Descriptor::Width(width), Some(source_size)) => {
                // NOTE: If the source size is 0, then the density would be infinity, which results in the
                //       natural dimensions being 0 by 0.
                Descriptor::PixelDensity(width_in_css_pixels(width) / source_size)
            }
            // 3. Otherwise, give the image source a pixel density descriptor of 1x.
            _ => Descriptor::PixelDensity(1.0),
        };
    }
}

/// https://html.spec.whatwg.org/multipage/images.html#create-a-source-set
fn create_a_source_set(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    default_source: ak::Utf16String,
    srcset: ak::Utf16String,
    sizes: &ak::Utf16String,
    img: Option<NodeRef>,
) -> SourceSet {
    // When asked to create a source set given a string default source, a string srcset, a string sizes, and an element
    // or null img:

    // 1. Let source set be an empty source set.
    // 2. If srcset is not an empty string, then set source set to the result of parsing srcset.
    let mut sources = parse_a_srcset_attribute(srcset.as_units());

    // 3. Set source set's source size to the result of parsing sizes with img.
    let source_size = parse_a_sizes_attribute(main_thread, node, sizes, img, &sources);

    // 4. If default source is not the empty string and source set does not contain an image source with a pixel
    //    density descriptor value of 1, and no image source with a width descriptor, append default source to source
    //    set.
    if !default_source.is_empty()
        && !sources.iter().any(|source| {
            source.descriptor == Descriptor::PixelDensity(1.0) || matches!(source.descriptor, Descriptor::Width(_))
        })
    {
        sources.push(ImageSource {
            url: SourceUrl::Default,
            descriptor: Descriptor::None,
        });
    }

    // 5. Normalize the source densities of source set.
    normalize_the_source_densities(&mut sources, source_size);

    // 6. Return source set.
    SourceSet {
        srcset,
        default_source,
        sources,
    }
}

impl SourceSet {
    fn empty() -> Self {
        Self {
            srcset: empty_string(),
            default_source: empty_string(),
            sources: ImageSources::new(),
        }
    }

    fn url(&self, source: &ImageSource) -> ak::Utf16String {
        match source.url {
            SourceUrl::Default => self.default_source.clone(),
            SourceUrl::Srcset { start, end } => substring(&self.srcset, start, end),
        }
    }

    /// The URL and pixel density of the image source that selecting an image source from the source set gives, for a
    /// device pixel ratio of `device_pixel_ratio`.
    /// https://html.spec.whatwg.org/multipage/images.html#select-an-image-source-from-a-source-set
    pub fn select_an_image_source(&self, device_pixel_ratio: f64) -> Option<(ak::Utf16String, f64)> {
        let pixel_density = |source: &ImageSource| match source.descriptor {
            Descriptor::PixelDensity(density) => density,
            _ => unreachable!("the source densities of a source set are normalized"),
        };

        // 1. If sourceSet is empty, then return null.
        if self.sources.is_empty() {
            return None;
        }

        // 2. Let candidates be a new list.
        let mut candidates = ImageSources::new();

        // 3. For each image source entry of sourceSet:
        for entry in &self.sources {
            // 1. If candidates does not contain an image source whose associated pixel density is equal to entry's
            //    associated pixel density, then append entry to candidates.
            let density = pixel_density(entry).to_bits();
            if !candidates
                .iter()
                .any(|candidate| pixel_density(candidate).to_bits() == density)
            {
                candidates.push(*entry);
            }
        }

        // 4. Set candidates to the result of sorting candidates in ascending order, with a being less than b if a's
        //    associated pixel density is less than b's associated pixel density.
        candidates.sort_by(|a, b| pixel_density(a).total_cmp(&pixel_density(b)));

        // 5. Let devicePixelRatio be 1.0.
        // 6. If document is fully active, then set devicePixelRatio to the result of determining the device pixel ratio
        //    for document.
        // NB: The caller passes devicePixelRatio.

        // 7. Let selectedSource be the first image source in candidates whose associated pixel density is greater than or
        //    equal to devicePixelRatio, if there is one; otherwise the last image source in candidates.
        let selected_source = candidates
            .iter()
            .find(|candidate| pixel_density(candidate) >= device_pixel_ratio)
            .or(candidates.last())
            .expect("candidates is not empty");

        // 8. If candidates contains an image source whose associated pixel density is greater than selectedSource's
        //    associated pixel density and whose image data is already available without a network request (for
        //    example, in document's list of available images, in an in-memory cache, or via a data: URL), then the user
        //    agent may set selectedSource to one such image source.

        // 9. Return (selectedSource's URL, selectedSource's associated pixel density).
        Some((self.url(selected_source), pixel_density(selected_source)))
    }
}

/// The value of the attribute of `element` whose qualified name is `name`.
fn attribute_value(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> Option<ak::Utf16String> {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    attribute(element, name).map(|value| value.to_utf16_string())
}

fn has_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> bool {
    let element = element.read(main_thread).as_element().expect("the node is an element");
    attribute(element, name).is_some()
}

fn empty_string() -> ak::Utf16String {
    ak::Utf16String::default()
}

/// The attributes that a source element has a say in the image of an img element with.
pub(crate) struct SourceElementAttributes {
    pub(crate) srcset: Option<ak::Utf16String>,
    pub(crate) sizes: Option<ak::Utf16String>,
    pub(crate) media: Option<ak::Utf16String>,
    pub(crate) type_: Option<ak::Utf16String>,
}

/// The source set that a source element with `attributes` gives `img`, or None where the next child has a say. Without
/// an img element, this is for one that does not allow auto-sizes, in the node document of `node`.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-source-set
fn source_set_of_source_element(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    attributes: SourceElementAttributes,
    img: Option<NodeRef>,
) -> Option<SourceSet> {
    // 3. If child does not have a srcset attribute, continue to the next child.
    // 4. Parse child's srcset attribute and let source set be the returned source set.
    let srcset = attributes.srcset?;
    let mut sources = parse_a_srcset_attribute(srcset.as_units());

    // 5. If source set has zero image sources, continue to the next child.
    if sources.is_empty() {
        return None;
    }

    // 6. If child has a media attribute, and its value does not match the environment, continue to the next child.
    if let Some(media) = attributes.media
        && !media_matches_the_environment(node.document(), &media)
    {
        return None;
    }

    // 7. Parse child's sizes attribute with img, and let source set's source size be the returned value.
    let mut sizes = attributes.sizes;
    // AD-HOC: Parsing a sizes attribute treats an absent attribute as the empty string, but the source element's
    //         sizes attribute definition says:
    //         https://html.spec.whatwg.org/multipage/embedded-content.html#attr-source-sizes
    //         "If the img element allows auto-sizes, then the sizes attribute can be omitted on previous sibling
    //         source elements. In such cases, it is equivalent to specifying auto."
    if sizes.is_none() && img.is_some_and(|img| image::allows_auto_sizes(main_thread, img)) {
        sizes = Some(ak::Utf16String::from_ascii(b"auto"));
    }
    let source_size = parse_a_sizes_attribute(main_thread, node, &sizes.unwrap_or_else(empty_string), img, &sources);

    // 8. If child has a type attribute, and its value is an unknown or unsupported MIME type, continue to the next
    //    child.
    if let Some(mime_type) = attributes.type_
        && !is_supported_image_type(mime_type.as_units())
    {
        return None;
    }

    // NB: The caller runs step 9.

    // 10. Normalize the source densities of source set.
    normalize_the_source_densities(&mut sources, source_size);

    // 11. Set el's source set to source set.
    // 12. Return.
    Some(SourceSet {
        srcset,
        default_source: empty_string(),
        sources,
    })
}

/// The URL that selecting an image source gives for an img element that is not in `document` yet, whose src, srcset
/// and sizes attributes are `src`, `srcset` and `sizes`, and which comes after `source_elements` in a picture element.
/// The element must not allow auto-sizes. This is also for a link element, with its href, imagesrcset and imagesizes
/// attributes.
/// https://html.spec.whatwg.org/multipage/images.html#select-an-image-source
pub(crate) fn select_an_image_source_ahead_of_its_element(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    source_elements: impl IntoIterator<Item = SourceElementAttributes>,
    src: ak::Utf16String,
    srcset: ak::Utf16String,
    sizes: &ak::Utf16String,
) -> Option<ak::Utf16String> {
    let source_set = source_elements
        .into_iter()
        .find_map(|attributes| source_set_of_source_element(main_thread, document, attributes, None))
        .unwrap_or_else(|| create_a_source_set(main_thread, document, src, srcset, sizes, None));
    let device_pixel_ratio = device_pixel_ratio(document);
    source_set
        .select_an_image_source(device_pixel_ratio)
        .map(|(url, _)| url)
}

/// The device pixel ratio with which an image source is selected in `document`.
/// https://html.spec.whatwg.org/multipage/images.html#select-an-image-source-from-a-source-set
pub(crate) fn device_pixel_ratio(document: NodeRef) -> f64 {
    // 5. Let devicePixelRatio be 1.0.
    // 6. If document is fully active, then set devicePixelRatio to the result of determining the device pixel ratio
    //    for document.
    if is_fully_active(document) {
        page_scales(document).device_pixels_per_css_pixel
    } else {
        1.0
    }
}

/// https://html.spec.whatwg.org/multipage/images.html#update-the-source-set
pub(crate) fn update_the_source_set(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> SourceSet {
    // When asked to update the source set for a given img or link element el, user agents must do the following:
    let is_img = element.class_id() == NodeClassId::HTMLImageElement;
    assert!(is_img || element.class_id() == NodeClassId::HTMLLinkElement);

    // 1. Set el's source set to an empty source set.
    // NB: The source set is what this returns.

    // 2. Let elements be « el ».
    // 3. Let img be el if el is an img element, otherwise null.
    let img = is_img.then_some(element);

    // 4. If img is not null:
    //    1. Set img's dimension attribute source to img.
    //    NB: This happens where the loop below returns, so that the dimension attribute source changes at most once.
    //    2. If img's parent node is a picture element, then replace the contents of elements with img's parent node's
    //       child elements, retaining relative order.
    let picture = element
        .parent()
        .filter(|parent| is_img && parent.class_id() == NodeClassId::HTMLPictureElement);

    // 5. For each child in elements:
    let mut child = picture.map_or(Some(element), |picture| picture.first_child());
    while let Some(current) = child {
        child = current.next_sibling();

        // 1. If child is el:
        if current == element {
            // 1. Let default source be the empty string.
            // 2. Let srcset be the empty string.
            // 3. Let sizes be the empty string.
            // 4. If el is an img element that has a srcset attribute, then set srcset to that attribute's value.
            // 5. Otherwise, if el is a link element that has an imagesrcset attribute, then set srcset to that
            //    attribute's value.
            let srcset = attribute_value(
                main_thread,
                element,
                if is_img {
                    ak::fly_string_raw!("srcset")
                } else {
                    ak::fly_string_raw!("imagesrcset")
                },
            );

            // 6. If el is an img element that has a sizes attribute, then set sizes to that attribute's value.
            // 7. Otherwise, if el is a link element that has an imagesizes attribute, then set sizes to that
            //    attribute's value.
            let sizes = attribute_value(
                main_thread,
                element,
                if is_img {
                    ak::fly_string_raw!("sizes")
                } else {
                    ak::fly_string_raw!("imagesizes")
                },
            );

            // 8. If el is an img element that has a src attribute, then set default source to that attribute's value.
            // 9. Otherwise, if el is a link element that has an href attribute, then set default source to that
            //    attribute's value.
            let default_source = attribute_value(
                main_thread,
                element,
                if is_img {
                    ak::fly_string_raw!("src")
                } else {
                    ak::fly_string_raw!("href")
                },
            );

            if let Some(img) = img {
                set_dimension_attribute_source(main_thread, img, None);
            }

            // 10. Set el's source set to the result of creating a source set given default source, srcset, sizes, and
            //     img.
            // 11. Return.
            return create_a_source_set(
                main_thread,
                element,
                default_source.unwrap_or_else(empty_string),
                srcset.unwrap_or_else(empty_string),
                &sizes.unwrap_or_else(empty_string),
                img,
            );
        }

        // 2. If child is not a source element, then continue.
        if current.class_id() != NodeClassId::HTMLSourceElement {
            continue;
        }

        // 3-8, 10-12.
        // NB: source_set_of_source_element() runs these steps.
        let attributes = SourceElementAttributes {
            srcset: attribute_value(main_thread, current, ak::fly_string_raw!("srcset")),
            sizes: attribute_value(main_thread, current, ak::fly_string_raw!("sizes")),
            media: attribute_value(main_thread, current, ak::fly_string_raw!("media")),
            type_: attribute_value(main_thread, current, ak::fly_string_raw!("type")),
        };
        let Some(source_set) = source_set_of_source_element(main_thread, element, attributes, img) else {
            continue;
        };

        // 9. If child has width or height attributes, set el's dimension attribute source to child.
        let dimension_attribute_source = (has_attribute(main_thread, current, ak::fly_string_raw!("width"))
            || has_attribute(main_thread, current, ak::fly_string_raw!("height")))
        .then_some(current);
        set_dimension_attribute_source(main_thread, element, dimension_attribute_source);

        return source_set;
    }
    SourceSet::empty()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#matches-the-environment
pub(crate) fn media_matches_the_environment(document: NodeRef, media: &ak::Utf16String) -> bool {
    media_queries_match(document, &MediaList::parse(media.as_units()).queries(), None)
}

/// Whether the user agent supports the image MIME type whose `length` code units are Latin-1 at `latin1`, where it is
/// not null, or UTF-16 at `utf16`, which counts as supported when it is empty.
///
/// # Safety
///
/// `latin1` or `utf16` must point at `length` code units of a string that stays alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_supported_image_type(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    is_supported_image_type(unsafe { crate::dom::strings::units_of_view(latin1, utf16, length) })
}

/// The source element that the dimension attribute source of `img`, an img element, is to be, or null where it is to
/// be the img element itself.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-source-set
pub(super) fn select_dimension_attribute_source(main_thread: &mut MainThread<'_>, img: NodeRef) -> Option<NodeRef> {
    // INTEROP: Chrome, Firefox and Safari expose dimension hints to synchronous style queries before the deferred
    //          image update. Select only the source element here; resolving sizes could depend on layout, and
    //          currentSrc must remain deferred.
    let picture = img
        .parent()
        .filter(|parent| parent.class_id() == NodeClassId::HTMLPictureElement)?;
    let mut child = picture.first_child();
    while let Some(current) = child {
        if current == img {
            break;
        }
        child = current.next_sibling();
        if current.class_id() != NodeClassId::HTMLSourceElement {
            continue;
        }
        let Some(srcset) = attribute_value(main_thread, current, ak::fly_string_raw!("srcset")) else {
            continue;
        };
        if parse_a_srcset_attribute(srcset.as_units()).is_empty() {
            continue;
        }
        if let Some(media) = attribute_value(main_thread, current, ak::fly_string_raw!("media"))
            && !media_matches_the_environment(img.document(), &media)
        {
            continue;
        }
        if let Some(mime_type) = attribute_value(main_thread, current, ak::fly_string_raw!("type"))
            && !is_supported_image_type(mime_type.as_units())
        {
            continue;
        }

        // 5.9. If child has width or height attributes, set el's dimension attribute source to child.
        return (has_attribute(main_thread, current, ak::fly_string_raw!("width"))
            || has_attribute(main_thread, current, ak::fly_string_raw!("height")))
        .then_some(current);
    }
    None
}

/// Updates the source set for `element`, an img or link element, and selects an image source from it for a display
/// whose device pixel ratio is `device_pixel_ratio`.
/// https://html.spec.whatwg.org/multipage/images.html#select-an-image-source
pub(crate) fn select_an_image_source(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    device_pixel_ratio: f64,
) -> Option<(ak::Utf16String, f64)> {
    // 1. Update the source set for el.
    let source_set = update_the_source_set(main_thread, element);

    // 2. Return the result of selecting an image source from a source set given el's source set and el's node document.
    source_set.select_an_image_source(device_pixel_ratio)
}

/// https://html.spec.whatwg.org/multipage/images.html#update-the-source-set
pub fn source_set_of_link_element(cx: impl OnMainThread, link: &NodeCell) -> SourceSet {
    let (mut main_thread, link) = bindings::may_run_script_and_node(cx, link);
    update_the_source_set(&mut main_thread, link)
}

/// https://html.spec.whatwg.org/multipage/images.html#create-a-source-set
pub fn create_a_source_set_for_document(
    cx: impl OnMainThread,
    document: &NodeCell,
    default_source: ak::Utf16String,
    srcset: ak::Utf16String,
    sizes: &ak::Utf16String,
) -> SourceSet {
    let (mut main_thread, document) = bindings::may_run_script_and_node(cx, document);
    create_a_source_set(&mut main_thread, document, default_source, srcset, sizes, None)
}
