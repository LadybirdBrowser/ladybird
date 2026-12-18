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

fn html_element_interface_for_known_name(local_name: &FlyStringField) -> Option<NodeClassId> {
    Some(match local_name.raw_identity() {
        ak::fly_string_raw!("a") => NodeClassId::HTMLAnchorElement,
        ak::fly_string_raw!("area") => NodeClassId::HTMLAreaElement,
        ak::fly_string_raw!("audio") => NodeClassId::HTMLAudioElement,
        ak::fly_string_raw!("base") => NodeClassId::HTMLBaseElement,
        ak::fly_string_raw!("body") => NodeClassId::HTMLBodyElement,
        ak::fly_string_raw!("br") => NodeClassId::HTMLBRElement,
        ak::fly_string_raw!("button") => NodeClassId::HTMLButtonElement,
        ak::fly_string_raw!("canvas") => NodeClassId::HTMLCanvasElement,
        ak::fly_string_raw!("data") => NodeClassId::HTMLDataElement,
        ak::fly_string_raw!("datalist") => NodeClassId::HTMLDataListElement,
        ak::fly_string_raw!("details") => NodeClassId::HTMLDetailsElement,
        ak::fly_string_raw!("dialog") => NodeClassId::HTMLDialogElement,
        ak::fly_string_raw!("dir") => NodeClassId::HTMLDirectoryElement,
        ak::fly_string_raw!("div") => NodeClassId::HTMLDivElement,
        ak::fly_string_raw!("dl") => NodeClassId::HTMLDListElement,
        ak::fly_string_raw!("embed") => NodeClassId::HTMLEmbedElement,
        ak::fly_string_raw!("fieldset") => NodeClassId::HTMLFieldSetElement,
        ak::fly_string_raw!("font") => NodeClassId::HTMLFontElement,
        ak::fly_string_raw!("form") => NodeClassId::HTMLFormElement,
        ak::fly_string_raw!("frame") => NodeClassId::HTMLFrameElement,
        ak::fly_string_raw!("frameset") => NodeClassId::HTMLFrameSetElement,
        ak::fly_string_raw!("head") => NodeClassId::HTMLHeadElement,
        ak::fly_string_raw!("h1") => NodeClassId::HTMLHeadingElement,
        ak::fly_string_raw!("h2") => NodeClassId::HTMLHeadingElement,
        ak::fly_string_raw!("h3") => NodeClassId::HTMLHeadingElement,
        ak::fly_string_raw!("h4") => NodeClassId::HTMLHeadingElement,
        ak::fly_string_raw!("h5") => NodeClassId::HTMLHeadingElement,
        ak::fly_string_raw!("h6") => NodeClassId::HTMLHeadingElement,
        ak::fly_string_raw!("hr") => NodeClassId::HTMLHRElement,
        ak::fly_string_raw!("html") => NodeClassId::HTMLHtmlElement,
        ak::fly_string_raw!("iframe") => NodeClassId::HTMLIFrameElement,
        ak::fly_string_raw!("img") => NodeClassId::HTMLImageElement,
        ak::fly_string_raw!("input") => NodeClassId::HTMLInputElement,
        ak::fly_string_raw!("label") => NodeClassId::HTMLLabelElement,
        ak::fly_string_raw!("legend") => NodeClassId::HTMLLegendElement,
        ak::fly_string_raw!("li") => NodeClassId::HTMLLIElement,
        ak::fly_string_raw!("link") => NodeClassId::HTMLLinkElement,
        ak::fly_string_raw!("map") => NodeClassId::HTMLMapElement,
        ak::fly_string_raw!("marquee") => NodeClassId::HTMLMarqueeElement,
        ak::fly_string_raw!("menu") => NodeClassId::HTMLMenuElement,
        ak::fly_string_raw!("meta") => NodeClassId::HTMLMetaElement,
        ak::fly_string_raw!("meter") => NodeClassId::HTMLMeterElement,
        ak::fly_string_raw!("ins") => NodeClassId::HTMLModElement,
        ak::fly_string_raw!("del") => NodeClassId::HTMLModElement,
        ak::fly_string_raw!("object") => NodeClassId::HTMLObjectElement,
        ak::fly_string_raw!("ol") => NodeClassId::HTMLOListElement,
        ak::fly_string_raw!("optgroup") => NodeClassId::HTMLOptGroupElement,
        ak::fly_string_raw!("option") => NodeClassId::HTMLOptionElement,
        ak::fly_string_raw!("output") => NodeClassId::HTMLOutputElement,
        ak::fly_string_raw!("p") => NodeClassId::HTMLParagraphElement,
        ak::fly_string_raw!("param") => NodeClassId::HTMLParamElement,
        ak::fly_string_raw!("picture") => NodeClassId::HTMLPictureElement,
        ak::fly_string_raw!("pre") => NodeClassId::HTMLPreElement,
        ak::fly_string_raw!("listing") => NodeClassId::HTMLPreElement,
        ak::fly_string_raw!("xmp") => NodeClassId::HTMLPreElement,
        ak::fly_string_raw!("progress") => NodeClassId::HTMLProgressElement,
        ak::fly_string_raw!("blockquote") => NodeClassId::HTMLQuoteElement,
        ak::fly_string_raw!("q") => NodeClassId::HTMLQuoteElement,
        ak::fly_string_raw!("script") => NodeClassId::HTMLScriptElement,
        ak::fly_string_raw!("selectedcontent") => NodeClassId::HTMLSelectedContentElement,
        ak::fly_string_raw!("select") => NodeClassId::HTMLSelectElement,
        ak::fly_string_raw!("slot") => NodeClassId::HTMLSlotElement,
        ak::fly_string_raw!("source") => NodeClassId::HTMLSourceElement,
        ak::fly_string_raw!("span") => NodeClassId::HTMLSpanElement,
        ak::fly_string_raw!("style") => NodeClassId::HTMLStyleElement,
        ak::fly_string_raw!("summary") => NodeClassId::HTMLSummaryElement,
        ak::fly_string_raw!("caption") => NodeClassId::HTMLTableCaptionElement,
        ak::fly_string_raw!("td") => NodeClassId::HTMLTableCellElement,
        ak::fly_string_raw!("th") => NodeClassId::HTMLTableCellElement,
        ak::fly_string_raw!("colgroup") => NodeClassId::HTMLTableColElement,
        ak::fly_string_raw!("col") => NodeClassId::HTMLTableColElement,
        ak::fly_string_raw!("table") => NodeClassId::HTMLTableElement,
        ak::fly_string_raw!("tr") => NodeClassId::HTMLTableRowElement,
        ak::fly_string_raw!("tbody") => NodeClassId::HTMLTableSectionElement,
        ak::fly_string_raw!("thead") => NodeClassId::HTMLTableSectionElement,
        ak::fly_string_raw!("tfoot") => NodeClassId::HTMLTableSectionElement,
        ak::fly_string_raw!("template") => NodeClassId::HTMLTemplateElement,
        ak::fly_string_raw!("textarea") => NodeClassId::HTMLTextAreaElement,
        ak::fly_string_raw!("time") => NodeClassId::HTMLTimeElement,
        ak::fly_string_raw!("title") => NodeClassId::HTMLTitleElement,
        ak::fly_string_raw!("track") => NodeClassId::HTMLTrackElement,
        ak::fly_string_raw!("ul") => NodeClassId::HTMLUListElement,
        ak::fly_string_raw!("video") => NodeClassId::HTMLVideoElement,
        ak::fly_string_raw!("article") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("search") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("section") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("nav") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("aside") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("hgroup") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("header") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("footer") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("address") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("dt") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("dd") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("figure") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("figcaption") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("main") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("em") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("strong") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("small") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("s") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("cite") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("dfn") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("abbr") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("ruby") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("rt") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("rp") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("code") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("var") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("samp") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("kbd") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("sub") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("sup") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("i") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("b") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("u") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("mark") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("bdi") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("bdo") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("wbr") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("noscript") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("acronym") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("basefont") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("big") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("center") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("nobr") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("noembed") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("noframes") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("plaintext") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("rb") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("rtc") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("strike") => NodeClassId::HTMLElement,
        ak::fly_string_raw!("tt") => NodeClassId::HTMLElement,
        _ => return None,
    })
}

/// https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom%3Aelement-interface
pub(crate) fn html_element_interface(local_name: &FlyStringField) -> NodeClassId {
    if let Some(class_id) = html_element_interface_for_known_name(local_name) {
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
    match local_name.raw_identity() {
        ak::fly_string_raw!("svg") => NodeClassId::SVGSVGElement,
        ak::fly_string_raw!("animate") => NodeClassId::SVGAnimateElement,
        ak::fly_string_raw!("animateMotion") => NodeClassId::SVGAnimateMotionElement,
        ak::fly_string_raw!("animateTransform") => NodeClassId::SVGAnimateTransformElement,
        ak::fly_string_raw!("circle") => NodeClassId::SVGCircleElement,
        ak::fly_string_raw!("desc") => NodeClassId::SVGDescElement,
        ak::fly_string_raw!("ellipse") => NodeClassId::SVGEllipseElement,
        ak::fly_string_raw!("feBlend") => NodeClassId::SVGFEBlendElement,
        ak::fly_string_raw!("feColorMatrix") => NodeClassId::SVGFEColorMatrixElement,
        ak::fly_string_raw!("feComponentTransfer") => NodeClassId::SVGFEComponentTransferElement,
        ak::fly_string_raw!("feComposite") => NodeClassId::SVGFECompositeElement,
        ak::fly_string_raw!("feConvolveMatrix") => NodeClassId::SVGFEConvolveMatrixElement,
        ak::fly_string_raw!("feDiffuseLighting") => NodeClassId::SVGFEDiffuseLightingElement,
        ak::fly_string_raw!("feDisplacementMap") => NodeClassId::SVGFEDisplacementMapElement,
        ak::fly_string_raw!("feDistantLight") => NodeClassId::SVGFEDistantLightElement,
        ak::fly_string_raw!("feDropShadow") => NodeClassId::SVGFEDropShadowElement,
        ak::fly_string_raw!("feFlood") => NodeClassId::SVGFEFloodElement,
        ak::fly_string_raw!("feFuncA") => NodeClassId::SVGFEFuncAElement,
        ak::fly_string_raw!("feFuncB") => NodeClassId::SVGFEFuncBElement,
        ak::fly_string_raw!("feFuncG") => NodeClassId::SVGFEFuncGElement,
        ak::fly_string_raw!("feFuncR") => NodeClassId::SVGFEFuncRElement,
        ak::fly_string_raw!("feGaussianBlur") => NodeClassId::SVGFEGaussianBlurElement,
        ak::fly_string_raw!("feImage") => NodeClassId::SVGFEImageElement,
        ak::fly_string_raw!("feMerge") => NodeClassId::SVGFEMergeElement,
        ak::fly_string_raw!("feMergeNode") => NodeClassId::SVGFEMergeNodeElement,
        ak::fly_string_raw!("feMorphology") => NodeClassId::SVGFEMorphologyElement,
        ak::fly_string_raw!("feOffset") => NodeClassId::SVGFEOffsetElement,
        ak::fly_string_raw!("fePointLight") => NodeClassId::SVGFEPointLightElement,
        ak::fly_string_raw!("feSpecularLighting") => NodeClassId::SVGFESpecularLightingElement,
        ak::fly_string_raw!("feSpotLight") => NodeClassId::SVGFESpotLightElement,
        ak::fly_string_raw!("feTurbulence") => NodeClassId::SVGFETurbulenceElement,
        ak::fly_string_raw!("filter") => NodeClassId::SVGFilterElement,
        ak::fly_string_raw!("line") => NodeClassId::SVGLineElement,
        ak::fly_string_raw!("linearGradient") => NodeClassId::SVGLinearGradientElement,
        ak::fly_string_raw!("marker") => NodeClassId::SVGMarkerElement,
        ak::fly_string_raw!("mask") => NodeClassId::SVGMaskElement,
        ak::fly_string_raw!("metadata") => NodeClassId::SVGMetadataElement,
        ak::fly_string_raw!("mpath") => NodeClassId::SVGMPathElement,
        ak::fly_string_raw!("path") => NodeClassId::SVGPathElement,
        ak::fly_string_raw!("pattern") => NodeClassId::SVGPatternElement,
        ak::fly_string_raw!("polygon") => NodeClassId::SVGPolygonElement,
        ak::fly_string_raw!("polyline") => NodeClassId::SVGPolylineElement,
        ak::fly_string_raw!("radialGradient") => NodeClassId::SVGRadialGradientElement,
        ak::fly_string_raw!("rect") => NodeClassId::SVGRectElement,
        ak::fly_string_raw!("g") => NodeClassId::SVGGElement,
        ak::fly_string_raw!("set") => NodeClassId::SVGSetElement,
        ak::fly_string_raw!("stop") => NodeClassId::SVGStopElement,
        ak::fly_string_raw!("style") => NodeClassId::SVGStyleElement,
        ak::fly_string_raw!("switch") => NodeClassId::SVGSwitchElement,
        ak::fly_string_raw!("symbol") => NodeClassId::SVGSymbolElement,
        ak::fly_string_raw!("text") => NodeClassId::SVGTextElement,
        ak::fly_string_raw!("textPath") => NodeClassId::SVGTextPathElement,
        ak::fly_string_raw!("title") => NodeClassId::SVGTitleElement,
        ak::fly_string_raw!("tspan") => NodeClassId::SVGTSpanElement,
        ak::fly_string_raw!("use") => NodeClassId::SVGUseElement,
        ak::fly_string_raw!("script") => NodeClassId::SVGScriptElement,
        ak::fly_string_raw!("view") => NodeClassId::SVGViewElement,
        ak::fly_string_raw!("a") => NodeClassId::SVGAElement,
        ak::fly_string_raw!("image") => NodeClassId::SVGImageElement,
        _ => match byte_units(local_name) {
            // FIXME: Support SVG's mixedCase tag names properly.
            Some(local_name) if local_name.eq_ignore_ascii_case(b"clipPath") => NodeClassId::SVGClipPathElement,
            Some(local_name) if local_name.eq_ignore_ascii_case(b"defs") => NodeClassId::SVGDefsElement,
            Some(local_name) if local_name.eq_ignore_ascii_case(b"foreignObject") => {
                NodeClassId::SVGForeignObjectElement
            }

            // https://svgwg.org/svg2-draft/types.html#ElementsInTheSVGDOM
            // Elements in the SVG namespace whose local name does not match an element defined in any
            // specification supported by the software must nonetheless implement the SVGElement interface.
            _ => NodeClassId::SVGElement,
        },
    }
}

pub(crate) fn mathml_element_interface(local_name: &FlyStringField) -> NodeClassId {
    match local_name.raw_identity() {
        // https://w3c.github.io/mathml-core/#dom-mathmlanchorelement
        // The <a> element must implement, and expose to scripts, the following MathMLAnchorElement interface.
        ak::fly_string_raw!("a") => NodeClassId::MathMLAnchorElement,
        ak::fly_string_raw!("mi") => NodeClassId::MathMLMiElement,
        ak::fly_string_raw!("mspace") => NodeClassId::MathMLMspaceElement,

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
