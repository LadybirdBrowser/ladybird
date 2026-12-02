/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The element interface for a local name in the HTML, SVG and MathML namespaces: the class of the element that
//! creating an element with that name makes.
//! https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom%3Aelement-interface

use core::ffi::c_void;

use ak::Utf16StringUnits;

use super::node_class::NodeClassId;
use super::qualified_name::QualifiedNameImpl;
use super::shadow_root::is_valid_custom_element_name;
use super::strings::FlyStringField;

/// The units of `name`, if it is stored a byte per code unit. A name stored as UTF-16 has a code unit above U+00FF,
/// so it is none of the names here.
fn byte_units(name: &FlyStringField) -> Option<&[u8]> {
    match name.units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => Some(units),
        Utf16StringUnits::Utf16(_) => None,
    }
}

fn html_element_interface_for_known_name(local_name: &[u8]) -> Option<NodeClassId> {
    Some(match local_name {
        b"a" => NodeClassId::HTMLAnchorElement,
        b"area" => NodeClassId::HTMLAreaElement,
        b"audio" => NodeClassId::HTMLAudioElement,
        b"base" => NodeClassId::HTMLBaseElement,
        b"body" => NodeClassId::HTMLBodyElement,
        b"br" => NodeClassId::HTMLBRElement,
        b"button" => NodeClassId::HTMLButtonElement,
        b"canvas" => NodeClassId::HTMLCanvasElement,
        b"data" => NodeClassId::HTMLDataElement,
        b"datalist" => NodeClassId::HTMLDataListElement,
        b"details" => NodeClassId::HTMLDetailsElement,
        b"dialog" => NodeClassId::HTMLDialogElement,
        b"dir" => NodeClassId::HTMLDirectoryElement,
        b"div" => NodeClassId::HTMLDivElement,
        b"dl" => NodeClassId::HTMLDListElement,
        b"embed" => NodeClassId::HTMLEmbedElement,
        b"fieldset" => NodeClassId::HTMLFieldSetElement,
        b"font" => NodeClassId::HTMLFontElement,
        b"form" => NodeClassId::HTMLFormElement,
        b"frame" => NodeClassId::HTMLFrameElement,
        b"frameset" => NodeClassId::HTMLFrameSetElement,
        b"head" => NodeClassId::HTMLHeadElement,
        b"h1" => NodeClassId::HTMLHeadingElement,
        b"h2" => NodeClassId::HTMLHeadingElement,
        b"h3" => NodeClassId::HTMLHeadingElement,
        b"h4" => NodeClassId::HTMLHeadingElement,
        b"h5" => NodeClassId::HTMLHeadingElement,
        b"h6" => NodeClassId::HTMLHeadingElement,
        b"hr" => NodeClassId::HTMLHRElement,
        b"html" => NodeClassId::HTMLHtmlElement,
        b"iframe" => NodeClassId::HTMLIFrameElement,
        b"img" => NodeClassId::HTMLImageElement,
        b"input" => NodeClassId::HTMLInputElement,
        b"label" => NodeClassId::HTMLLabelElement,
        b"legend" => NodeClassId::HTMLLegendElement,
        b"li" => NodeClassId::HTMLLIElement,
        b"link" => NodeClassId::HTMLLinkElement,
        b"map" => NodeClassId::HTMLMapElement,
        b"marquee" => NodeClassId::HTMLMarqueeElement,
        b"menu" => NodeClassId::HTMLMenuElement,
        b"meta" => NodeClassId::HTMLMetaElement,
        b"meter" => NodeClassId::HTMLMeterElement,
        b"ins" => NodeClassId::HTMLModElement,
        b"del" => NodeClassId::HTMLModElement,
        b"object" => NodeClassId::HTMLObjectElement,
        b"ol" => NodeClassId::HTMLOListElement,
        b"optgroup" => NodeClassId::HTMLOptGroupElement,
        b"option" => NodeClassId::HTMLOptionElement,
        b"output" => NodeClassId::HTMLOutputElement,
        b"p" => NodeClassId::HTMLParagraphElement,
        b"param" => NodeClassId::HTMLParamElement,
        b"picture" => NodeClassId::HTMLPictureElement,
        b"pre" => NodeClassId::HTMLPreElement,
        b"listing" => NodeClassId::HTMLPreElement,
        b"xmp" => NodeClassId::HTMLPreElement,
        b"progress" => NodeClassId::HTMLProgressElement,
        b"blockquote" => NodeClassId::HTMLQuoteElement,
        b"q" => NodeClassId::HTMLQuoteElement,
        b"script" => NodeClassId::HTMLScriptElement,
        b"selectedcontent" => NodeClassId::HTMLSelectedContentElement,
        b"select" => NodeClassId::HTMLSelectElement,
        b"slot" => NodeClassId::HTMLSlotElement,
        b"source" => NodeClassId::HTMLSourceElement,
        b"span" => NodeClassId::HTMLSpanElement,
        b"style" => NodeClassId::HTMLStyleElement,
        b"summary" => NodeClassId::HTMLSummaryElement,
        b"caption" => NodeClassId::HTMLTableCaptionElement,
        b"td" => NodeClassId::HTMLTableCellElement,
        b"th" => NodeClassId::HTMLTableCellElement,
        b"colgroup" => NodeClassId::HTMLTableColElement,
        b"col" => NodeClassId::HTMLTableColElement,
        b"table" => NodeClassId::HTMLTableElement,
        b"tr" => NodeClassId::HTMLTableRowElement,
        b"tbody" => NodeClassId::HTMLTableSectionElement,
        b"thead" => NodeClassId::HTMLTableSectionElement,
        b"tfoot" => NodeClassId::HTMLTableSectionElement,
        b"template" => NodeClassId::HTMLTemplateElement,
        b"textarea" => NodeClassId::HTMLTextAreaElement,
        b"time" => NodeClassId::HTMLTimeElement,
        b"title" => NodeClassId::HTMLTitleElement,
        b"track" => NodeClassId::HTMLTrackElement,
        b"ul" => NodeClassId::HTMLUListElement,
        b"video" => NodeClassId::HTMLVideoElement,
        b"article" => NodeClassId::HTMLElement,
        b"search" => NodeClassId::HTMLElement,
        b"section" => NodeClassId::HTMLElement,
        b"nav" => NodeClassId::HTMLElement,
        b"aside" => NodeClassId::HTMLElement,
        b"hgroup" => NodeClassId::HTMLElement,
        b"header" => NodeClassId::HTMLElement,
        b"footer" => NodeClassId::HTMLElement,
        b"address" => NodeClassId::HTMLElement,
        b"dt" => NodeClassId::HTMLElement,
        b"dd" => NodeClassId::HTMLElement,
        b"figure" => NodeClassId::HTMLElement,
        b"figcaption" => NodeClassId::HTMLElement,
        b"main" => NodeClassId::HTMLElement,
        b"em" => NodeClassId::HTMLElement,
        b"strong" => NodeClassId::HTMLElement,
        b"small" => NodeClassId::HTMLElement,
        b"s" => NodeClassId::HTMLElement,
        b"cite" => NodeClassId::HTMLElement,
        b"dfn" => NodeClassId::HTMLElement,
        b"abbr" => NodeClassId::HTMLElement,
        b"ruby" => NodeClassId::HTMLElement,
        b"rt" => NodeClassId::HTMLElement,
        b"rp" => NodeClassId::HTMLElement,
        b"code" => NodeClassId::HTMLElement,
        b"var" => NodeClassId::HTMLElement,
        b"samp" => NodeClassId::HTMLElement,
        b"kbd" => NodeClassId::HTMLElement,
        b"sub" => NodeClassId::HTMLElement,
        b"sup" => NodeClassId::HTMLElement,
        b"i" => NodeClassId::HTMLElement,
        b"b" => NodeClassId::HTMLElement,
        b"u" => NodeClassId::HTMLElement,
        b"mark" => NodeClassId::HTMLElement,
        b"bdi" => NodeClassId::HTMLElement,
        b"bdo" => NodeClassId::HTMLElement,
        b"wbr" => NodeClassId::HTMLElement,
        b"noscript" => NodeClassId::HTMLElement,
        b"acronym" => NodeClassId::HTMLElement,
        b"basefont" => NodeClassId::HTMLElement,
        b"big" => NodeClassId::HTMLElement,
        b"center" => NodeClassId::HTMLElement,
        b"nobr" => NodeClassId::HTMLElement,
        b"noembed" => NodeClassId::HTMLElement,
        b"noframes" => NodeClassId::HTMLElement,
        b"plaintext" => NodeClassId::HTMLElement,
        b"rb" => NodeClassId::HTMLElement,
        b"rtc" => NodeClassId::HTMLElement,
        b"strike" => NodeClassId::HTMLElement,
        b"tt" => NodeClassId::HTMLElement,
        _ => return None,
    })
}

/// https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom%3Aelement-interface
pub(crate) fn html_element_interface(local_name: &FlyStringField) -> NodeClassId {
    if let Some(class_id) = byte_units(local_name).and_then(html_element_interface_for_known_name) {
        return class_id;
    }

    // NB: Every other HTML element that DOM/TagNames.h names is an HTMLUnknownElement, as is any other name that is
    //     not a valid custom element name, and none of them is one.
    if is_valid_custom_element_name(local_name) {
        return NodeClassId::HTMLElement;
    }

    NodeClassId::HTMLUnknownElement
}

pub(crate) fn svg_element_interface(local_name: &FlyStringField) -> NodeClassId {
    let Some(local_name) = byte_units(local_name) else {
        return NodeClassId::SVGElement;
    };
    match local_name {
        b"svg" => NodeClassId::SVGSVGElement,
        b"animate" => NodeClassId::SVGAnimateElement,
        b"animateMotion" => NodeClassId::SVGAnimateMotionElement,
        b"circle" => NodeClassId::SVGCircleElement,
        b"desc" => NodeClassId::SVGDescElement,
        b"ellipse" => NodeClassId::SVGEllipseElement,
        b"feBlend" => NodeClassId::SVGFEBlendElement,
        b"feColorMatrix" => NodeClassId::SVGFEColorMatrixElement,
        b"feComponentTransfer" => NodeClassId::SVGFEComponentTransferElement,
        b"feComposite" => NodeClassId::SVGFECompositeElement,
        b"feConvolveMatrix" => NodeClassId::SVGFEConvolveMatrixElement,
        b"feDiffuseLighting" => NodeClassId::SVGFEDiffuseLightingElement,
        b"feDisplacementMap" => NodeClassId::SVGFEDisplacementMapElement,
        b"feDistantLight" => NodeClassId::SVGFEDistantLightElement,
        b"feDropShadow" => NodeClassId::SVGFEDropShadowElement,
        b"feFlood" => NodeClassId::SVGFEFloodElement,
        b"feFuncA" => NodeClassId::SVGFEFuncAElement,
        b"feFuncB" => NodeClassId::SVGFEFuncBElement,
        b"feFuncG" => NodeClassId::SVGFEFuncGElement,
        b"feFuncR" => NodeClassId::SVGFEFuncRElement,
        b"feGaussianBlur" => NodeClassId::SVGFEGaussianBlurElement,
        b"feImage" => NodeClassId::SVGFEImageElement,
        b"feMerge" => NodeClassId::SVGFEMergeElement,
        b"feMergeNode" => NodeClassId::SVGFEMergeNodeElement,
        b"feMorphology" => NodeClassId::SVGFEMorphologyElement,
        b"feOffset" => NodeClassId::SVGFEOffsetElement,
        b"fePointLight" => NodeClassId::SVGFEPointLightElement,
        b"feSpecularLighting" => NodeClassId::SVGFESpecularLightingElement,
        b"feSpotLight" => NodeClassId::SVGFESpotLightElement,
        b"feTurbulence" => NodeClassId::SVGFETurbulenceElement,
        b"filter" => NodeClassId::SVGFilterElement,
        b"line" => NodeClassId::SVGLineElement,
        b"linearGradient" => NodeClassId::SVGLinearGradientElement,
        b"marker" => NodeClassId::SVGMarkerElement,
        b"mask" => NodeClassId::SVGMaskElement,
        b"metadata" => NodeClassId::SVGMetadataElement,
        b"mpath" => NodeClassId::SVGMPathElement,
        b"path" => NodeClassId::SVGPathElement,
        b"pattern" => NodeClassId::SVGPatternElement,
        b"polygon" => NodeClassId::SVGPolygonElement,
        b"polyline" => NodeClassId::SVGPolylineElement,
        b"radialGradient" => NodeClassId::SVGRadialGradientElement,
        b"rect" => NodeClassId::SVGRectElement,
        b"g" => NodeClassId::SVGGElement,
        b"set" => NodeClassId::SVGSetElement,
        b"stop" => NodeClassId::SVGStopElement,
        b"style" => NodeClassId::SVGStyleElement,
        b"switch" => NodeClassId::SVGSwitchElement,
        b"symbol" => NodeClassId::SVGSymbolElement,
        b"text" => NodeClassId::SVGTextElement,
        b"textPath" => NodeClassId::SVGTextPathElement,
        b"title" => NodeClassId::SVGTitleElement,
        b"tspan" => NodeClassId::SVGTSpanElement,
        b"use" => NodeClassId::SVGUseElement,
        b"script" => NodeClassId::SVGScriptElement,
        b"view" => NodeClassId::SVGViewElement,
        b"a" => NodeClassId::SVGAElement,
        b"image" => NodeClassId::SVGImageElement,
        // FIXME: Support SVG's mixedCase tag names properly.
        _ if local_name.eq_ignore_ascii_case(b"clipPath") => NodeClassId::SVGClipPathElement,
        _ if local_name.eq_ignore_ascii_case(b"defs") => NodeClassId::SVGDefsElement,
        _ if local_name.eq_ignore_ascii_case(b"foreignObject") => NodeClassId::SVGForeignObjectElement,

        // https://svgwg.org/svg2-draft/types.html#ElementsInTheSVGDOM
        // Elements in the SVG namespace whose local name does not match an element defined in any
        // specification supported by the software must nonetheless implement the SVGElement interface.
        _ => NodeClassId::SVGElement,
    }
}

pub(crate) fn mathml_element_interface(local_name: &FlyStringField) -> NodeClassId {
    match byte_units(local_name) {
        // https://w3c.github.io/mathml-core/#dom-mathmlanchorelement
        // The <a> element must implement, and expose to scripts, the following MathMLAnchorElement interface.
        Some(b"a") => NodeClassId::MathMLAnchorElement,
        Some(b"mi") => NodeClassId::MathMLMiElement,
        Some(b"mspace") => NodeClassId::MathMLMspaceElement,

        // https://w3c.github.io/mathml-core/#dom-and-javascript
        // All the nodes representing MathML elements in the DOM must implement, and expose to scripts,
        // the following MathMLElement interface.

        // https://w3c.github.io/mathml-core/#mathml-elements-and-attributes
        // The term MathML element refers to any element in the MathML namespace.
        _ => NodeClassId::MathMLElement,
    }
}

/// The list of local names for elements defined in this specification or in other applicable specifications that use
/// the interface named `interface_name` as their element interface.
pub(crate) fn valid_local_names_for_given_html_element_interface(interface_name: &[u8]) -> &'static [&'static str] {
    match interface_name {
        b"HTMLAnchorElement" => &["a"],
        b"HTMLAreaElement" => &["area"],
        b"HTMLAudioElement" => &["audio"],
        b"HTMLBaseElement" => &["base"],
        b"HTMLBodyElement" => &["body"],
        b"HTMLBRElement" => &["br"],
        b"HTMLButtonElement" => &["button"],
        b"HTMLCanvasElement" => &["canvas"],
        b"HTMLDataElement" => &["data"],
        b"HTMLDataListElement" => &["datalist"],
        b"HTMLDetailsElement" => &["details"],
        b"HTMLDialogElement" => &["dialog"],
        b"HTMLDirectoryElement" => &["dir"],
        b"HTMLDivElement" => &["div"],
        b"HTMLDListElement" => &["dl"],
        b"HTMLEmbedElement" => &["embed"],
        b"HTMLFieldSetElement" => &["fieldset"],
        b"HTMLFontElement" => &["font"],
        b"HTMLFormElement" => &["form"],
        b"HTMLFrameElement" => &["frame"],
        b"HTMLFrameSetElement" => &["frameset"],
        b"HTMLHeadElement" => &["head"],
        b"HTMLHeadingElement" => &["h1", "h2", "h3", "h4", "h5", "h6"],
        b"HTMLHRElement" => &["hr"],
        b"HTMLHtmlElement" => &["html"],
        b"HTMLIFrameElement" => &["iframe"],
        b"HTMLImageElement" => &["img"],
        b"HTMLInputElement" => &["input"],
        b"HTMLLabelElement" => &["label"],
        b"HTMLLegendElement" => &["legend"],
        b"HTMLLIElement" => &["li"],
        b"HTMLLinkElement" => &["link"],
        b"HTMLMapElement" => &["map"],
        b"HTMLMarqueeElement" => &["marquee"],
        b"HTMLMenuElement" => &["menu"],
        b"HTMLMetaElement" => &["meta"],
        b"HTMLMeterElement" => &["meter"],
        b"HTMLModElement" => &["ins", "del"],
        b"HTMLOListElement" => &["ol"],
        b"HTMLObjectElement" => &["object"],
        b"HTMLOptGroupElement" => &["optgroup"],
        b"HTMLOptionElement" => &["option"],
        b"HTMLOutputElement" => &["output"],
        b"HTMLParagraphElement" => &["p"],
        b"HTMLParamElement" => &["param"],
        b"HTMLPictureElement" => &["picture"],
        b"HTMLPreElement" => &["pre", "listing", "xmp"],
        b"HTMLProgressElement" => &["progress"],
        b"HTMLQuoteElement" => &["blockquote", "q"],
        b"HTMLScriptElement" => &["script"],
        b"HTMLSelectedContentElement" => &["selectedcontent"],
        b"HTMLSelectElement" => &["select"],
        b"HTMLSlotElement" => &["slot"],
        b"HTMLSourceElement" => &["source"],
        b"HTMLSpanElement" => &["span"],
        b"HTMLStyleElement" => &["style"],
        b"HTMLTableCaptionElement" => &["caption"],
        b"HTMLTableCellElement" => &["td", "th"],
        b"HTMLTableColElement" => &["colgroup", "col"],
        b"HTMLTableRowElement" => &["tr"],
        b"HTMLTableElement" => &["table"],
        b"HTMLTableSectionElement" => &["tbody", "thead", "tfoot"],
        b"HTMLTemplateElement" => &["template"],
        b"HTMLTextAreaElement" => &["textarea"],
        b"HTMLTimeElement" => &["time"],
        b"HTMLTitleElement" => &["title"],
        b"HTMLTrackElement" => &["track"],
        b"HTMLUListElement" => &["ul"],
        b"HTMLVideoElement" => &["video"],
        b"HTMLElement" => &[
            "article",
            "search",
            "section",
            "nav",
            "aside",
            "hgroup",
            "header",
            "footer",
            "address",
            "dt",
            "dd",
            "figure",
            "figcaption",
            "main",
            "em",
            "strong",
            "small",
            "s",
            "cite",
            "dfn",
            "abbr",
            "ruby",
            "rt",
            "rp",
            "code",
            "var",
            "samp",
            "kbd",
            "sub",
            "sup",
            "i",
            "b",
            "u",
            "mark",
            "bdi",
            "bdo",
            "wbr",
            "summary",
            "noscript",
            "acronym",
            "basefont",
            "big",
            "center",
            "nobr",
            "noembed",
            "noframes",
            "plaintext",
            "rb",
            "rtc",
            "strike",
            "tt",
        ],
        _ => &[],
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_html_element_interface(name: &QualifiedNameImpl) -> NodeClassId {
    html_element_interface(name.local_name())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_svg_element_interface(name: &QualifiedNameImpl) -> NodeClassId {
    svg_element_interface(name.local_name())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_mathml_element_interface(name: &QualifiedNameImpl) -> NodeClassId {
    mathml_element_interface(name.local_name())
}

/// Calls `on_name` with each name in the list of valid local names for the interface named `interface_name`.
///
/// # Safety
/// `on_name` must not keep the name it is lent past the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_valid_local_names_for_given_html_element_interface(
    interface_name: ak::Span<'_, u8>,
    context: *mut c_void,
    on_name: unsafe extern "C" fn(context: *mut c_void, name: ak::Span<'_, u8>),
) {
    for name in valid_local_names_for_given_html_element_interface(interface_name.as_slice()) {
        // SAFETY: Guaranteed by the caller.
        unsafe { on_name(context, ak::Span::new(name.as_bytes())) };
    }
}
