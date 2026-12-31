/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::code_units::CodeUnits;
use crate::known_names::attribute_name;
use crate::known_names::tag_name;
use crate::parser::is_foreign_content_breakout_token;
use crate::token::Attribute;
use crate::token::HtmlName;
use crate::token::KnownName;
use crate::token::Token;
use crate::token::TokenPayload;
use crate::token::TokenType;
use crate::tokenizer::HtmlTokenizer;
use crate::tokenizer::State;
use ak::Utf16View;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreloadScannerAction {
    Base = 0,
    Fetch = 1,
    ModulePreload = 2,
    ModuleScript = 3,
    Preconnect = 4,
    DnsPrefetch = 5,
    ClassicScript = 6,
    Image = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreloadScannerDestination {
    None = 0,
    Font = 1,
    Image = 2,
    Script = 3,
    Style = 4,
    Track = 5,
    AudioWorklet = 6,
    JSON = 7,
    PaintWorklet = 8,
    ServiceWorker = 9,
    SharedWorker = 10,
    Worker = 11,
    Text = 12,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreloadScannerCorsSetting {
    NoCors = 0,
    Anonymous = 1,
    UseCredentials = 2,
}

pub struct PreloadScannerEntry<'a> {
    pub action: PreloadScannerAction,
    pub url: Utf16View<'a>,
    pub destination: PreloadScannerDestination,
    pub cors_setting: PreloadScannerCorsSetting,
    pub nonce: Utf16View<'a>,
    pub integrity: Option<Utf16View<'a>>,
    pub referrer_policy: Utf16View<'a>,
    pub fetch_priority: Utf16View<'a>,
    pub media: Utf16View<'a>,
    /// The type attribute.
    pub mime_type: Option<Utf16View<'a>>,
    /// The srcset and sizes attributes of an img element, or the imagesrcset and imagesizes attributes of a link.
    pub srcset: Utf16View<'a>,
    pub sizes: Utf16View<'a>,
    /// The source elements in front of an img element in its picture element.
    pub picture_sources: &'a [PictureSource],
    /// The charset attribute, which only a classic script has a use for.
    pub charset: Option<Utf16View<'a>>,
}

/// The attributes of a source element with a srcset attribute in a picture element.
pub struct PictureSource {
    srcset: CodeUnits,
    sizes: Option<CodeUnits>,
    media: Option<CodeUnits>,
    mime_type: Option<CodeUnits>,
}

impl PictureSource {
    pub fn srcset(&self) -> Utf16View<'_> {
        self.srcset.as_slice()
    }

    pub fn sizes(&self) -> Option<Utf16View<'_>> {
        self.sizes.as_ref().map(CodeUnits::as_slice)
    }

    pub fn media(&self) -> Option<Utf16View<'_>> {
        self.media.as_ref().map(CodeUnits::as_slice)
    }

    pub fn mime_type(&self) -> Option<Utf16View<'_>> {
        self.mime_type.as_ref().map(CodeUnits::as_slice)
    }
}

/// A picture element that the scanner is in.
#[derive(Default)]
struct OpenPicture {
    sources: Vec<PictureSource>,
    /// Whether there may be an element between the picture element and what comes next. Only the source elements that
    /// are children of the parent of an img element have a say in its image.
    may_have_other_open_element: bool,
}

/// The template elements that the scanner is in.
#[derive(Default)]
struct OpenTemplates {
    /// Whether the contents of each open template element are inert, with the innermost one last. Those of a template
    /// element that declares a shadow root are not, unless that is in the contents of another one that are.
    are_inert: Vec<bool>,
}

impl OpenTemplates {
    fn push(&mut self, declares_shadow_root: bool) {
        self.are_inert.push(!declares_shadow_root || self.contents_are_inert());
    }

    fn pop(&mut self) {
        self.are_inert.pop();
    }

    fn is_empty(&self) -> bool {
        self.are_inert.is_empty()
    }

    fn contents_are_inert(&self) -> bool {
        self.are_inert.last().is_some_and(|&is_inert| is_inert)
    }
}

/// The svg and math elements that the scanner is in.
#[derive(Default)]
struct OpenForeignContent {
    depth: u64,
    /// Whether there may be an open element in the foreign content whose contents are HTML.
    may_have_integration_point: bool,
}

/// A preload scanner that keeps its place in the parser's input from one run to the next, so that a speculative HTML
/// parser started while another script blocks the parser goes on from where the last one stopped, rather than scanning
/// the same input again.
pub struct PreloadScanner {
    tokenizer: HtmlTokenizer,
    templates: OpenTemplates,
    foreign_content: OpenForeignContent,
    /// The picture elements that the scanner is in, with the innermost one last.
    pictures: Vec<OpenPicture>,
    scripting_enabled: bool,
}

impl PreloadScanner {
    /// A preload scanner for a speculative HTML parser of a parser whose scripting is enabled if `scripting_enabled`.
    pub fn new(scripting_enabled: bool) -> Self {
        let mut tokenizer = HtmlTokenizer::new(crate::code_units::CodeUnits::new());
        // More input can arrive, so the scanner waits at the end of what it has for the rest of a token.
        tokenizer.set_input_stream_closed(false);
        PreloadScanner {
            tokenizer,
            templates: OpenTemplates::default(),
            foreign_content: OpenForeignContent::default(),
            pictures: Vec::new(),
            scripting_enabled,
        }
    }

    fn reset(&mut self) {
        *self = Self::new(self.scripting_enabled);
    }

    fn append_input(&mut self, code_units: Utf16View<'_>) {
        self.tokenizer.append_input(code_units);
    }

    /// Hands the scanner the input of the parser whose tokenizer is `tokenizer` that it hasn't seen yet. Returns false if
    /// the scanner had to start over at the parser's current position, because the parser got past where it stopped,
    /// input was inserted before there, or the caller asked for it with `start_over`.
    pub fn append_parser_input(&mut self, tokenizer: &mut HtmlTokenizer, start_over: bool) -> bool {
        if start_over {
            tokenizer.forget_speculative_scan_end();
        }
        let (input, continues) = tokenizer.input_for_speculative_scan();
        if !continues {
            self.reset();
        }
        self.append_input(input);
        continues
    }

    /// Tells the scanner that its input may start inside another picture element, whose source elements it hasn't seen.
    pub fn start_in_unknown_picture(&mut self) {
        self.pictures.push(OpenPicture {
            sources: Vec::new(),
            may_have_other_open_element: true,
        });
    }

    /// Scans the input the scanner has for resources the speculative HTML parser can fetch, stopping at the end of it or
    /// once `callback` returns false.
    pub fn scan(&mut self, callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool) {
        let mut token = Token::default();
        loop {
            // OPTIMIZATION: The scanner ignores character tokens. Skip the same runs of text that the tree builder
            //               would insert in one go, leaving the tokenizer to handle state changes and partial input.
            if self.tokenizer.try_fast_data_run().is_some() || self.tokenizer.try_fast_element_text_run().is_some() {
                continue;
            }
            if !self.tokenizer.next_token_into(&mut token, false, false) {
                break;
            }
            let should_continue = match token.token_type {
                TokenType::StartTag => {
                    let should_continue = process_start_tag(
                        &token,
                        &mut self.templates,
                        &mut self.foreign_content,
                        &mut self.pictures,
                        self.scripting_enabled,
                        callback,
                    );

                    // The tree builder switches the tokenizer out of the data state for these elements, so their
                    // contents are text rather than markup. It never does so for foreign content.
                    if self.foreign_content.depth == 0
                        && let Some(state) = tokenizer_state_after_start_tag(token.tag_name(), self.scripting_enabled)
                    {
                        self.tokenizer.switch_to(state);
                    }
                    should_continue
                }
                TokenType::EndTag => {
                    process_end_tag(
                        &token,
                        &mut self.templates,
                        &mut self.foreign_content,
                        &mut self.pictures,
                    );
                    true
                }
                TokenType::EndOfFile => false,
                _ => true,
            };
            if !should_continue {
                break;
            }
        }

        // Drop the input scanned so far, unless a token that isn't finished yet still needs it.
        self.tokenizer.parser_did_run();
    }
}

#[cfg(test)]
pub(crate) fn scan(input: &[u8], scripting_enabled: bool, callback: impl FnMut(&PreloadScannerEntry<'_>) -> bool) {
    // SAFETY: The tests pass valid UTF-8.
    let code_units: Vec<u16> = unsafe { std::str::from_utf8_unchecked(input) }.encode_utf16().collect();
    scan_utf16(&code_units, scripting_enabled, callback);
}

#[cfg(test)]
pub(crate) fn scan_utf16(
    input: &[u16],
    scripting_enabled: bool,
    mut callback: impl FnMut(&PreloadScannerEntry<'_>) -> bool,
) {
    let mut scanner = PreloadScanner::new(scripting_enabled);
    scanner.append_input(Utf16View::Utf16(input));
    scanner.tokenizer.set_input_stream_closed(true);
    scanner.scan(&mut callback);
}

fn process_start_tag(
    token: &Token,
    templates: &mut OpenTemplates,
    foreign_content: &mut OpenForeignContent,
    pictures: &mut Vec<OpenPicture>,
    scripting_enabled: bool,
    callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool,
) -> bool {
    let tag_name = token.tag_name();

    if *tag_name == tag_name!("template") {
        templates.push(foreign_content.depth == 0 && declares_shadow_root(token));
        // NB: A picture element is no shadow host, so nothing in the template element is a child of it.
        if let Some(picture) = pictures.last_mut().filter(|_| !templates.contents_are_inert()) {
            picture.may_have_other_open_element = true;
        }
        return true;
    }

    // A start tag that has no place in foreign content ends it, unless it's in an element whose contents are HTML.
    if foreign_content.depth > 0
        && !foreign_content.may_have_integration_point
        && is_foreign_content_breakout_token(token)
    {
        foreign_content.depth = 0;
    }

    if *tag_name == tag_name!("svg") || *tag_name == tag_name!("math") {
        // A self-closing svg or math element leaves no element open.
        if !token.is_self_closing() {
            foreign_content.depth = foreign_content.depth.saturating_add(1);
        }
        return true;
    }

    if foreign_content.depth > 0 {
        foreign_content.may_have_integration_point |= may_be_integration_point(tag_name);
        return true;
    }

    if templates.contents_are_inert() {
        return true;
    }

    let TokenPayload::Tag { attributes, .. } = &token.payload else {
        return true;
    };

    if *tag_name == tag_name!("picture") {
        pictures.push(OpenPicture::default());
        return true;
    }

    if let Some(picture) = pictures.last_mut() {
        if *tag_name == tag_name!("source") {
            picture.sources.extend(picture_source_from_attributes(attributes));
        } else if !is_element_without_contents(tag_name)
            && *tag_name != tag_name!("script")
            && (*tag_name != tag_name!("noscript") || !scripting_enabled)
        {
            picture.may_have_other_open_element = true;
        }
    }

    if *tag_name == tag_name!("base") {
        // NB: A base element in a shadow tree has no effect.
        !templates.is_empty() || process_base(attributes, callback)
    } else if *tag_name == tag_name!("script") {
        process_script(attributes, callback)
    } else if *tag_name == tag_name!("link") {
        process_link(attributes, callback)
    } else if *tag_name == tag_name!("img") || *tag_name == tag_name!("image") {
        // NB: The parser takes an image start tag for one of an img element.
        process_img(attributes, pictures.last(), scripting_enabled, callback)
    } else if *tag_name == tag_name!("video") {
        process_video(attributes, scripting_enabled, callback)
    } else {
        true
    }
}

/// Whether the template element whose start tag is `token` declares a shadow root, if its parent can host one.
fn declares_shadow_root(token: &Token) -> bool {
    let TokenPayload::Tag { attributes, .. } = &token.payload else {
        return false;
    };
    attribute_value(attributes, attribute_name!("shadowrootmode"))
        .is_some_and(|mode| mode.eq_ignore_ascii_case("open") || mode.eq_ignore_ascii_case("closed"))
}

/// Whether an element in foreign content whose tag name is `tag_name` may be an HTML integration point or a MathML text
/// integration point.
fn may_be_integration_point(tag_name: &HtmlName) -> bool {
    tag_name.equals("foreignobject")
        || *tag_name == tag_name!("desc")
        || *tag_name == tag_name!("title")
        || *tag_name == tag_name!("annotation-xml")
        || *tag_name == tag_name!("mi")
        || *tag_name == tag_name!("mo")
        || *tag_name == tag_name!("mn")
        || *tag_name == tag_name!("ms")
        || *tag_name == tag_name!("mtext")
}

/// Whether the parser closes an HTML element whose tag name is `tag_name` as soon as it has inserted it.
fn is_element_without_contents(tag_name: &HtmlName) -> bool {
    *tag_name == tag_name!("img")
        || *tag_name == tag_name!("image")
        || *tag_name == tag_name!("br")
        || *tag_name == tag_name!("wbr")
        || *tag_name == tag_name!("input")
        || *tag_name == tag_name!("link")
        || *tag_name == tag_name!("meta")
}

fn process_end_tag(
    token: &Token,
    templates: &mut OpenTemplates,
    foreign_content: &mut OpenForeignContent,
    pictures: &mut Vec<OpenPicture>,
) {
    let tag_name = token.tag_name();
    if !templates.contents_are_inert()
        && foreign_content.depth == 0
        && let Some(open_picture) = pictures.last_mut()
    {
        if *tag_name == tag_name!("picture") {
            // NB: An element that is still open in this picture element keeps it open as well, and so is in the outer
            //     one.
            let may_have_other_open_element = open_picture.may_have_other_open_element;
            pictures.pop();
            if let Some(outer_picture) = pictures.last_mut() {
                outer_picture.may_have_other_open_element |= may_have_other_open_element;
            }
        } else if *tag_name != tag_name!("script") && *tag_name != tag_name!("noscript") {
            // NB: This may be the end of an element that the picture element is in, which ends that too.
            open_picture.may_have_other_open_element = true;
        }
    }

    if *tag_name == tag_name!("template") {
        templates.pop();
    } else if (*tag_name == tag_name!("svg") || *tag_name == tag_name!("math")) && foreign_content.depth > 0 {
        foreign_content.depth -= 1;
        if foreign_content.depth == 0 {
            foreign_content.may_have_integration_point = false;
        }
    }
}

pub(crate) fn tokenizer_state_after_start_tag(tag_name: &HtmlName, scripting_enabled: bool) -> Option<State> {
    if *tag_name == tag_name!("script") {
        Some(State::ScriptData)
    } else if *tag_name == tag_name!("title") || *tag_name == tag_name!("textarea") {
        Some(State::RCDATA)
    } else if *tag_name == tag_name!("style")
        || *tag_name == tag_name!("xmp")
        || *tag_name == tag_name!("iframe")
        || *tag_name == tag_name!("noembed")
        || *tag_name == tag_name!("noframes")
        || (*tag_name == tag_name!("noscript") && scripting_enabled)
    {
        Some(State::RAWTEXT)
    } else if *tag_name == tag_name!("plaintext") {
        Some(State::PLAINTEXT)
    } else {
        None
    }
}

fn process_base(attributes: &[Attribute], callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool) -> bool {
    let Some(href) = attribute_value(attributes, attribute_name!("href")) else {
        return true;
    };
    if href.is_empty() {
        return true;
    }

    emit_entry(
        callback,
        PreloadScannerAction::Base,
        href,
        PreloadScannerDestination::None,
        PreloadScannerCorsSetting::NoCors,
        None,
    )
}

fn process_script(attributes: &[Attribute], callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool) -> bool {
    let Some(src) = attribute_value(attributes, attribute_name!("src")) else {
        return true;
    };
    if src.is_empty() {
        return true;
    }
    let action = match script_type_from_attributes(attributes) {
        // 'If el has a nomodule content attribute and its type is "classic", then return.' — so the script never runs,
        // and preparing it doesn't fetch src.
        Some(ScriptType::Classic) if attribute_value(attributes, attribute_name!("nomodule")).is_some() => return true,
        Some(ScriptType::Classic) => PreloadScannerAction::ClassicScript,
        Some(ScriptType::Module) => PreloadScannerAction::ModuleScript,
        // An import map or speculation-rules script with a src attribute only fires an error event, and a script whose
        // type is null never runs — none of them fetch src.
        Some(ScriptType::ImportMap) | Some(ScriptType::SpeculationRules) | None => return true,
    };
    emit_entry(
        callback,
        action,
        src,
        PreloadScannerDestination::Script,
        cors_setting_from_attribute(attributes),
        Some(attributes),
    )
}

/// The type "prepare the script element" gives a script element from its type and language attributes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScriptType {
    Classic,
    Module,
    ImportMap,
    SpeculationRules,
}

// https://mimesniff.spec.whatwg.org/#javascript-mime-type
// A JavaScript MIME type is any MIME type whose essence is one of the following:
const JAVASCRIPT_MIME_TYPE_ESSENCES: [&[u8]; 16] = [
    b"application/ecmascript",
    b"application/javascript",
    b"application/x-ecmascript",
    b"application/x-javascript",
    b"text/ecmascript",
    b"text/javascript",
    b"text/javascript1.0",
    b"text/javascript1.1",
    b"text/javascript1.2",
    b"text/javascript1.3",
    b"text/javascript1.4",
    b"text/javascript1.5",
    b"text/jscript",
    b"text/livescript",
    b"text/x-ecmascript",
    b"text/x-javascript",
];

// https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element
// Steps 8 to 13 of "prepare the script element": the type the element gets from its type and language attributes, or
// None when "no script is executed, and el's type is left as null".
fn script_type_from_attributes(attributes: &[Attribute]) -> Option<ScriptType> {
    let type_attribute = attribute_value(attributes, attribute_name!("type"));
    let language_attribute = attribute_value(attributes, attribute_name!("language"));

    // 8. If any of the following are true:
    //    - el has a type attribute whose value is the empty string;
    //    - el has no type attribute but it has a language attribute and that attribute's value is the empty string; or
    //    - el has neither a type attribute nor a language attribute,
    //    then let the script block's type string for this script element be "text/javascript".
    //    Otherwise, if el has a type attribute, then let the script block's type string be the value of that attribute.
    //    Otherwise, el has a non-empty language attribute; let the script block's type string be the concatenation of
    //    "text/" and the value of el's language attribute.
    // FIXME: Preserve whitespace in the type string; only the classic JavaScript MIME comparison strips it.
    let type_attribute = type_attribute.map(keyword_bytes);
    let language_attribute = language_attribute.map(keyword_bytes);
    let type_string: Cow<'_, [u8]> = match (&type_attribute, &language_attribute) {
        (Some(type_attribute), _) if type_attribute.is_empty() => Cow::Borrowed(b"text/javascript"),
        (None, Some(language)) if language.is_empty() => Cow::Borrowed(b"text/javascript"),
        (None, None) => Cow::Borrowed(b"text/javascript"),
        (Some(type_attribute), _) => Cow::Borrowed(type_attribute.trim_ascii()),
        (None, Some(language)) => Cow::Owned([b"text/".as_slice(), language].concat()),
    };

    // 9. If the script block's type string is a JavaScript MIME type essence match, or el has a type attribute whose
    //    value with leading and trailing ASCII whitespace stripped is a JavaScript MIME type essence match, then set
    //    el's type to "classic".
    if JAVASCRIPT_MIME_TYPE_ESSENCES
        .iter()
        .any(|essence| type_string.eq_ignore_ascii_case(essence))
    {
        return Some(ScriptType::Classic);
    }

    // 10. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string "module", then
    //     set el's type to "module".
    if type_string.eq_ignore_ascii_case(b"module") {
        return Some(ScriptType::Module);
    }

    // 11. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string "importmap",
    //     then set el's type to "importmap".
    if type_string.eq_ignore_ascii_case(b"importmap") {
        return Some(ScriptType::ImportMap);
    }

    // 12. Otherwise, if the script block's type string is an ASCII case-insensitive match for the string
    //     "speculationrules", then set el's type to "speculationrules".
    if type_string.eq_ignore_ascii_case(b"speculationrules") {
        return Some(ScriptType::SpeculationRules);
    }

    // 13. Otherwise, return. (No script is executed, and el's type is left as null.)
    None
}

fn process_link(attributes: &[Attribute], callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool) -> bool {
    // NB: A link that preloads an image needs no href attribute if it has an imagesrcset attribute.
    let href = attribute_value(attributes, attribute_name!("href")).unwrap_or(EMPTY_VALUE);

    let Some(rel) = attribute_value(attributes, attribute_name!("rel")) else {
        return true;
    };
    let rel = keyword_bytes(rel);

    // NB: A preconnect also resolves the origin's name, so a link with both keywords needs only the preconnect.
    let connection_action = if rel_contains_keyword(&rel, b"preconnect") {
        Some(PreloadScannerAction::Preconnect)
    } else if rel_contains_keyword(&rel, b"dns-prefetch") {
        Some(PreloadScannerAction::DnsPrefetch)
    } else {
        None
    };
    if let Some(action) = connection_action
        && !href.is_empty()
        && !emit_entry(
            callback,
            action,
            href,
            PreloadScannerDestination::None,
            cors_setting_from_attribute(attributes),
            Some(attributes),
        )
    {
        return false;
    }

    let mut srcset = EMPTY_VALUE;
    let mut sizes = EMPTY_VALUE;
    let (action, destination) = if rel_contains_keyword(&rel, b"stylesheet") {
        // NB: A disabled style sheet is not fetched, nor is one with a type attribute that is empty, unlike a preload.
        if attribute_value(attributes, attribute_name!("disabled")).is_some()
            || attribute_value(attributes, attribute_name!("type")).is_some_and(|mime_type| mime_type.is_empty())
        {
            return true;
        }
        (PreloadScannerAction::Fetch, PreloadScannerDestination::Style)
    } else if rel_contains_keyword(&rel, b"modulepreload") {
        let Some(destination) = translate_modulepreload_destination(attribute_value(attributes, attribute_name!("as")))
        else {
            return true;
        };
        (PreloadScannerAction::ModulePreload, destination)
    } else if rel_contains_keyword(&rel, b"preload") {
        let Some(destination) = translate_preload_destination(attribute_value(attributes, attribute_name!("as")))
        else {
            return true;
        };
        if destination == PreloadScannerDestination::Image {
            srcset = attribute_value(attributes, attribute_name!("imagesrcset")).unwrap_or(EMPTY_VALUE);
            sizes = attribute_value(attributes, attribute_name!("imagesizes")).unwrap_or(EMPTY_VALUE);
        }
        (PreloadScannerAction::Fetch, destination)
    } else {
        return true;
    };
    if href.is_empty() && srcset.is_empty() {
        return true;
    }

    callback(&PreloadScannerEntry {
        srcset,
        sizes,
        ..entry_from_attributes(
            action,
            href,
            destination,
            cors_setting_from_attribute(attributes),
            Some(attributes),
        )
    })
}

fn picture_source_from_attributes(attributes: &[Attribute]) -> Option<PictureSource> {
    let value = |name| attribute_value(attributes, name).map(CodeUnits::from);
    Some(PictureSource {
        srcset: value(attribute_name!("srcset"))?,
        sizes: value(attribute_name!("sizes")),
        media: value(attribute_name!("media")),
        mime_type: value(attribute_name!("type")),
    })
}

fn process_img(
    attributes: &[Attribute],
    picture: Option<&OpenPicture>,
    scripting_enabled: bool,
    callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool,
) -> bool {
    if loads_lazily(attributes, scripting_enabled) {
        return true;
    }

    let picture_sources = match picture {
        // NB: The img element may be no child of the picture element, so which image it chooses is not known.
        Some(picture) if picture.may_have_other_open_element => return true,
        Some(picture) => picture.sources.as_slice(),
        None => &[],
    };
    let src = attribute_value(attributes, attribute_name!("src")).unwrap_or(EMPTY_VALUE);
    let srcset = attribute_value(attributes, attribute_name!("srcset")).unwrap_or(EMPTY_VALUE);
    if src.is_empty() && srcset.is_empty() && picture_sources.is_empty() {
        return true;
    }

    callback(&PreloadScannerEntry {
        srcset,
        sizes: attribute_value(attributes, attribute_name!("sizes")).unwrap_or(EMPTY_VALUE),
        picture_sources,
        ..entry_from_attributes(
            PreloadScannerAction::Image,
            src,
            PreloadScannerDestination::Image,
            cors_setting_from_attribute(attributes),
            Some(attributes),
        )
    })
}

const EMPTY_VALUE: Utf16View<'static> = Utf16View::Latin1(&[]);

/// The fetch of the poster frame of a video element.
fn process_video(
    attributes: &[Attribute],
    scripting_enabled: bool,
    callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool,
) -> bool {
    let Some(poster) = attribute_value(attributes, attribute_name!("poster")).filter(|poster| !poster.is_empty())
    else {
        return true;
    };
    if loads_lazily(attributes, scripting_enabled) {
        return true;
    }

    // NB: The other attributes of a video element have no say in the fetch of its poster frame.
    emit_entry(
        callback,
        PreloadScannerAction::Image,
        poster,
        PreloadScannerDestination::Image,
        PreloadScannerCorsSetting::NoCors,
        None,
    )
}

/// Whether the loading attribute has an element fetch its resource once it is close to the viewport, if ever.
fn loads_lazily(attributes: &[Attribute], scripting_enabled: bool) -> bool {
    // NB: Without scripting, no element loads lazily.
    scripting_enabled
        && attribute_value(attributes, attribute_name!("loading"))
            .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"))
}

fn emit_entry(
    callback: &mut impl FnMut(&PreloadScannerEntry<'_>) -> bool,
    action: PreloadScannerAction,
    url: Utf16View<'_>,
    destination: PreloadScannerDestination,
    cors_setting: PreloadScannerCorsSetting,
    attributes: Option<&[Attribute]>,
) -> bool {
    callback(&entry_from_attributes(
        action,
        url,
        destination,
        cors_setting,
        attributes,
    ))
}

fn entry_from_attributes<'a>(
    action: PreloadScannerAction,
    url: Utf16View<'a>,
    destination: PreloadScannerDestination,
    cors_setting: PreloadScannerCorsSetting,
    attributes: Option<&'a [Attribute]>,
) -> PreloadScannerEntry<'a> {
    let attribute = |name| attribute_value(attributes.unwrap_or_default(), name);
    let attribute_or_empty = |name| attribute(name).unwrap_or(EMPTY_VALUE);
    PreloadScannerEntry {
        action,
        url,
        destination,
        cors_setting,
        nonce: attribute_or_empty(attribute_name!("nonce")),
        integrity: attribute(attribute_name!("integrity")),
        referrer_policy: attribute_or_empty(attribute_name!("referrerpolicy")),
        fetch_priority: attribute_or_empty(attribute_name!("fetchpriority")),
        media: attribute_or_empty(attribute_name!("media")),
        mime_type: attribute(attribute_name!("type")),
        srcset: EMPTY_VALUE,
        sizes: EMPTY_VALUE,
        picture_sources: &[],
        charset: attribute(attribute_name!("charset")),
    }
}

fn attribute_value(attributes: &[Attribute], name: KnownName) -> Option<Utf16View<'_>> {
    attributes
        .iter()
        .find(|attribute| attribute.local_name == name)
        .map(|attribute| attribute.value.as_slice())
}

/// The code units of an attribute value as bytes, to look for ASCII keywords in. A code unit that doesn't fit in a
/// byte becomes one that is in no keyword and isn't whitespace.
fn keyword_bytes(value: Utf16View<'_>) -> Cow<'_, [u8]> {
    match value {
        Utf16View::Latin1(code_units) => Cow::Borrowed(code_units),
        Utf16View::Utf16(code_units) => Cow::Owned(
            code_units
                .iter()
                .map(|&code_unit| u8::try_from(code_unit).unwrap_or(0xFF))
                .collect(),
        ),
    }
}

fn rel_contains_keyword(rel: &[u8], keyword: &[u8]) -> bool {
    rel.split(|byte| byte.is_ascii_whitespace())
        .any(|token| token.eq_ignore_ascii_case(keyword))
}

fn translate_preload_destination(destination: Option<Utf16View<'_>>) -> Option<PreloadScannerDestination> {
    Some(match &*keyword_bytes(destination?) {
        b"fetch" => PreloadScannerDestination::None,
        b"font" => PreloadScannerDestination::Font,
        b"image" => PreloadScannerDestination::Image,
        b"script" => PreloadScannerDestination::Script,
        b"style" => PreloadScannerDestination::Style,
        b"track" => PreloadScannerDestination::Track,
        _ => return None,
    })
}

fn translate_modulepreload_destination(destination: Option<Utf16View<'_>>) -> Option<PreloadScannerDestination> {
    let Some(destination) = destination else {
        return Some(PreloadScannerDestination::Script);
    };

    let destination = &*keyword_bytes(destination);

    // A module preload destination is "json", "style", "text", or a script-like destination.
    if destination.eq_ignore_ascii_case(b"audioworklet") {
        return Some(PreloadScannerDestination::AudioWorklet);
    }
    if destination.eq_ignore_ascii_case(b"json") {
        return Some(PreloadScannerDestination::JSON);
    }
    if destination.eq_ignore_ascii_case(b"paintworklet") {
        return Some(PreloadScannerDestination::PaintWorklet);
    }
    if destination.eq_ignore_ascii_case(b"script") {
        return Some(PreloadScannerDestination::Script);
    }
    if destination.eq_ignore_ascii_case(b"serviceworker") {
        return Some(PreloadScannerDestination::ServiceWorker);
    }
    if destination.eq_ignore_ascii_case(b"sharedworker") {
        return Some(PreloadScannerDestination::SharedWorker);
    }
    if destination.eq_ignore_ascii_case(b"style") {
        return Some(PreloadScannerDestination::Style);
    }
    if destination.eq_ignore_ascii_case(b"text") {
        return Some(PreloadScannerDestination::Text);
    }
    if destination.eq_ignore_ascii_case(b"worker") {
        return Some(PreloadScannerDestination::Worker);
    }

    const NON_MODULE_DESTINATIONS: [&[u8]; 15] = [
        b"audio",
        b"document",
        b"embed",
        b"fetch",
        b"font",
        b"frame",
        b"iframe",
        b"image",
        b"manifest",
        b"object",
        b"report",
        b"track",
        b"video",
        b"webidentity",
        b"xslt",
    ];
    if NON_MODULE_DESTINATIONS
        .iter()
        .any(|candidate| destination.eq_ignore_ascii_case(candidate))
    {
        return None;
    }

    // NB: Invalid and empty values put the enumerated as attribute in no state, so step 2 uses "script".
    Some(PreloadScannerDestination::Script)
}

fn cors_setting_from_attribute(attributes: &[Attribute]) -> PreloadScannerCorsSetting {
    let Some(crossorigin) = attribute_value(attributes, attribute_name!("crossorigin")) else {
        return PreloadScannerCorsSetting::NoCors;
    };

    if crossorigin.eq_ignore_ascii_case("use-credentials") {
        PreloadScannerCorsSetting::UseCredentials
    } else {
        PreloadScannerCorsSetting::Anonymous
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Eq, PartialEq)]
    struct ScannedEntry {
        action: PreloadScannerAction,
        url: String,
        destination: PreloadScannerDestination,
        cors_setting: PreloadScannerCorsSetting,
    }

    fn text(view: Utf16View<'_>) -> String {
        String::from_utf16(&view.to_utf16()).unwrap()
    }

    fn collect(input: &str) -> Vec<ScannedEntry> {
        collect_with_scripting(input, true)
    }

    fn collect_with_scripting(input: &str, scripting_enabled: bool) -> Vec<ScannedEntry> {
        let mut entries = Vec::new();
        scan(input.as_bytes(), scripting_enabled, |entry| {
            entries.push(ScannedEntry {
                action: entry.action,
                url: text(entry.url),
                destination: entry.destination,
                cors_setting: entry.cors_setting,
            });
            true
        });
        entries
    }

    fn collect_utf16(input: &str) -> Vec<ScannedEntry> {
        let input = input.encode_utf16().collect::<Vec<_>>();
        let mut entries = Vec::new();
        scan_utf16(&input, true, |entry| {
            entries.push(ScannedEntry {
                action: entry.action,
                url: text(entry.url),
                destination: entry.destination,
                cors_setting: entry.cors_setting,
            });
            true
        });
        entries
    }

    #[test]
    fn scans_utf16_input() {
        let entries = collect_utf16(r#"<base href="/base/😀"><img src="./photo.png">"#);

        assert_eq!(
            entries,
            vec![
                ScannedEntry {
                    action: PreloadScannerAction::Base,
                    url: "/base/😀".to_string(),
                    destination: PreloadScannerDestination::None,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::Image,
                    url: "./photo.png".to_string(),
                    destination: PreloadScannerDestination::Image,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
            ]
        );
    }

    #[test]
    fn finds_resources_and_skips_template_and_foreign_content() {
        let entries = collect(
            r#"
                <base href="./base/">
                <link rel="stylesheet" href="./style.css">
                <link rel="preload" as="image" href="./image.png">
                <img src="./photo.png">
                <script src="./script.js"></script>
                <template><script src="./template.js"></script></template>
                <svg><script src="./svg.js"></script></svg>
            "#,
        );

        assert_eq!(
            entries,
            vec![
                ScannedEntry {
                    action: PreloadScannerAction::Base,
                    url: "./base/".to_string(),
                    destination: PreloadScannerDestination::None,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::Fetch,
                    url: "./style.css".to_string(),
                    destination: PreloadScannerDestination::Style,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::Fetch,
                    url: "./image.png".to_string(),
                    destination: PreloadScannerDestination::Image,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::Image,
                    url: "./photo.png".to_string(),
                    destination: PreloadScannerDestination::Image,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::ClassicScript,
                    url: "./script.js".to_string(),
                    destination: PreloadScannerDestination::Script,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
            ]
        );
    }

    #[test]
    fn handles_link_rel_and_preload_destination_rules() {
        let entries = collect(
            r#"
                <link rel="modulepreload PRELOAD" as="fetch" href="./fetch">
                <link rel="modulepreload" href="./module">
                <link rel="modulepreload" as="JSON" crossorigin="use-credentials" href="./data">
                <link rel="modulepreload" as="invalid" href="./invalid-default">
                <link rel="preload stylesheet" as="image" href="./style">
                <link rel="preload" as="font" href="./font">
                <link rel="preload" as="IMAGE" href="./invalid-case">
                <link rel="preload" href="./missing-as">
            "#,
        );

        assert_eq!(
            entries,
            vec![
                ScannedEntry {
                    action: PreloadScannerAction::ModulePreload,
                    url: "./module".to_string(),
                    destination: PreloadScannerDestination::Script,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::ModulePreload,
                    url: "./data".to_string(),
                    destination: PreloadScannerDestination::JSON,
                    cors_setting: PreloadScannerCorsSetting::UseCredentials,
                },
                ScannedEntry {
                    action: PreloadScannerAction::ModulePreload,
                    url: "./invalid-default".to_string(),
                    destination: PreloadScannerDestination::Script,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::Fetch,
                    url: "./style".to_string(),
                    destination: PreloadScannerDestination::Style,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
                ScannedEntry {
                    action: PreloadScannerAction::Fetch,
                    url: "./font".to_string(),
                    destination: PreloadScannerDestination::Font,
                    cors_setting: PreloadScannerCorsSetting::NoCors,
                },
            ]
        );
    }

    #[test]
    fn finds_connections_to_warm_up() {
        let entries = collect(
            r#"
                <link rel="preconnect" href="https://a.example">
                <link rel="DNS-Prefetch" href="//b.example">
                <link rel="dns-prefetch preconnect" crossorigin href="https://c.example">
                <link rel="preconnect stylesheet" href="https://d.example/style.css">
                <link rel="preconnect" href="">
            "#,
        );
        let entry = |action, url: &str, destination, cors_setting| ScannedEntry {
            action,
            url: url.to_string(),
            destination,
            cors_setting,
        };

        assert_eq!(
            entries,
            vec![
                entry(
                    PreloadScannerAction::Preconnect,
                    "https://a.example",
                    PreloadScannerDestination::None,
                    PreloadScannerCorsSetting::NoCors,
                ),
                entry(
                    PreloadScannerAction::DnsPrefetch,
                    "//b.example",
                    PreloadScannerDestination::None,
                    PreloadScannerCorsSetting::NoCors,
                ),
                entry(
                    PreloadScannerAction::Preconnect,
                    "https://c.example",
                    PreloadScannerDestination::None,
                    PreloadScannerCorsSetting::Anonymous,
                ),
                entry(
                    PreloadScannerAction::Preconnect,
                    "https://d.example/style.css",
                    PreloadScannerDestination::None,
                    PreloadScannerCorsSetting::NoCors,
                ),
                entry(
                    PreloadScannerAction::Fetch,
                    "https://d.example/style.css",
                    PreloadScannerDestination::Style,
                    PreloadScannerCorsSetting::NoCors,
                ),
            ]
        );
    }

    #[test]
    fn maps_crossorigin_attribute_values() {
        let entries = collect(
            r#"
                <script src="./missing.js"></script>
                <script crossorigin src="./empty.js"></script>
                <script crossorigin="anonymous" src="./anonymous.js"></script>
                <script crossorigin="use-credentials" src="./credentials.js"></script>
                <script crossorigin="USE-CREDENTIALS" src="./credentials-case.js"></script>
            "#,
        );

        assert_eq!(
            entries.iter().map(|entry| entry.cors_setting).collect::<Vec<_>>(),
            vec![
                PreloadScannerCorsSetting::NoCors,
                PreloadScannerCorsSetting::Anonymous,
                PreloadScannerCorsSetting::Anonymous,
                PreloadScannerCorsSetting::UseCredentials,
                PreloadScannerCorsSetting::UseCredentials,
            ]
        );
    }

    fn collect_urls(input: &str, scripting_enabled: bool) -> Vec<String> {
        collect_with_scripting(input, scripting_enabled)
            .into_iter()
            .map(|entry| entry.url)
            .collect()
    }

    #[test]
    fn does_not_scan_markup_inside_script_text() {
        let urls = collect_urls(
            r#"
                <script>
                    var g = ["", "app.js"];
                    document.write('<script src="https://example.com/' +
                        g[1] +
                        '"><\/script>');
                </script>
                <img src="./after.png">
            "#,
            true,
        );

        assert_eq!(urls, vec!["./after.png".to_string()]);
    }

    #[test]
    fn does_not_scan_markup_inside_raw_text_and_rcdata_elements() {
        let urls = collect_urls(
            r#"
                <style>/* <img src="./style.png"> */</style>
                <title><img src="./title.png"></title>
                <textarea><img src="./textarea.png"></textarea>
                <xmp><script src="./xmp.js"></script></xmp>
                <iframe><img src="./iframe.png"></iframe>
                <noembed><img src="./noembed.png"></noembed>
                <noframes><img src="./noframes.png"></noframes>
                <img src="./after.png">
            "#,
            true,
        );

        assert_eq!(urls, vec!["./after.png".to_string()]);
    }

    #[test]
    fn noscript_content_is_raw_text_only_when_scripting_is_enabled() {
        let input = r#"<noscript><img src="./fallback.png"></noscript>"#;

        assert_eq!(collect_urls(input, true), Vec::<String>::new());
        assert_eq!(collect_urls(input, false), vec!["./fallback.png".to_string()]);
    }

    #[test]
    fn script_text_cannot_close_a_template() {
        let urls = collect_urls(
            r#"<template><script>"</template><img src="./trap.png">"</script></template><img src="./after.png">"#,
            true,
        );

        assert_eq!(urls, vec!["./after.png".to_string()]);
    }

    #[test]
    fn foreign_content_elements_do_not_switch_tokenizer_state() {
        let urls = collect_urls(r#"<svg><title>SVG</svg><img src="./after.png">"#, true);

        assert_eq!(urls, vec!["./after.png".to_string()]);
    }

    #[test]
    fn plaintext_ends_markup() {
        let urls = collect_urls(r#"<plaintext><img src="./trap.png">"#, true);

        assert_eq!(urls, Vec::<String>::new());
    }

    #[test]
    fn a_start_tag_that_has_no_place_in_foreign_content_ends_it() {
        let urls = collect_urls(
            r#"
                <math><font><img-like></font><font face><script src="./a.js"></script></font></math>
                <svg><script src="./trap.js"></script><p><img src="./b.png"></p></svg>
                <svg><foreignObject><p></p></foreignObject><script src="./trap.js"></script></svg>
                <svg><script src="./trap.js"></script></svg>
            "#,
            true,
        );

        assert_eq!(urls, vec!["./a.js".to_string(), "./b.png".to_string()]);
    }

    #[test]
    fn scans_the_contents_of_declarative_shadow_roots() {
        let urls = collect_urls(
            r#"
                <div><template shadowrootmode="OPEN">
                    <base href="./trap/">
                    <img src="./a.png">
                    <template><img src="./trap.png"></template>
                    <img src="./b.png">
                </template></div>
                <template><div><template shadowrootmode="open"><img src="./trap.png"></template></div></template>
                <div><template shadowrootmode="bogus"><img src="./trap.png"></template></div>
                <img src="./c.png">
            "#,
            true,
        );

        assert_eq!(
            urls,
            vec!["./a.png".to_string(), "./b.png".to_string(), "./c.png".to_string()]
        );
    }

    #[test]
    fn finds_image_start_tags_and_poster_frames() {
        let images = collect_images(
            r#"
                <image src="a.png">
                <video poster="b.png" src="trap.webm" crossorigin></video>
                <video poster="trap.png" loading="lazy"></video>
                <video poster></video>
                <picture><source srcset="c.webp"><br><img src="c.png"></picture>
            "#,
            true,
        );

        assert_eq!(images, vec!["a.png||", "b.png||", "c.png|| <c.webp|-|-|->"]);
    }

    #[test]
    fn self_closing_foreign_root_leaves_nothing_open() {
        let urls = collect_urls(r#"<svg/><math/><img src="./after.png">"#, true);

        assert_eq!(urls, vec!["./after.png".to_string()]);
    }

    #[test]
    fn preserves_modulepreload_fetch_options() {
        let mut options = None;
        scan(
            br#"<link rel="modulepreload" href="./module" nonce="abc" integrity="sha256-xyz" referrerpolicy="origin" fetchpriority="high" media="screen">"#,
            true,
            |entry| {
                options = Some((
                    text(entry.nonce),
                    entry.integrity.map(text),
                    text(entry.referrer_policy),
                    text(entry.fetch_priority),
                    text(entry.media),
                ));
                true
            },
        );

        assert_eq!(
            options,
            Some((
                "abc".to_string(),
                Some("sha256-xyz".to_string()),
                "origin".to_string(),
                "high".to_string(),
                "screen".to_string(),
            ))
        );
    }

    /// What the scanner tells about each image: the src, srcset and sizes attributes, and the srcset, sizes, media and
    /// type attributes of each source element.
    fn collect_images(input: &str, scripting_enabled: bool) -> Vec<String> {
        let mut images = Vec::new();
        scan(input.as_bytes(), scripting_enabled, |entry| {
            let mut image = format!("{}|{}|{}", text(entry.url), text(entry.srcset), text(entry.sizes));
            for source in entry.picture_sources {
                let value = |value: Option<Utf16View<'_>>| value.map_or("-".to_string(), text);
                image += &format!(
                    " <{}|{}|{}|{}>",
                    text(source.srcset()),
                    value(source.sizes()),
                    value(source.media()),
                    value(source.mime_type()),
                );
            }
            images.push(image);
            true
        });
        images
    }

    #[test]
    fn preserves_what_selects_the_image_of_an_img_element() {
        let images = collect_images(
            r#"
                <img src="a.png">
                <img srcset="b.png 2x" sizes="50vw">
                <img src="" srcset="">
                <picture>
                    <source srcset="c.avif" type="image/avif" media="(width > 1px)">
                    <source src="ignored.png">
                    <script>"<source srcset=trap.png>"</script>
                    <source srcset="c.webp 100w" sizes="100px">
                    <img src="c.png">
                </picture>
                <img src="d.png">
                <link rel="preload" as="image" imagesrcset="e.png 2x" imagesizes="10px">
                <link rel="preload" as="font" imagesrcset="f.woff2">
                <link rel="preload" as="image">
            "#,
            true,
        );

        assert_eq!(
            images,
            vec![
                "a.png||",
                "|b.png 2x|50vw",
                "c.png|| <c.avif|-|(width > 1px)|image/avif> <c.webp 100w|100px|-|->",
                "d.png||",
                "|e.png 2x|10px",
            ]
        );
    }

    #[test]
    fn skips_an_image_that_may_be_no_child_of_its_picture_element() {
        let images = collect_images(
            r#"
                <picture><source srcset="trap.png"><a href="/"><img src="trap.png"></a></picture>
                <picture><source srcset="trap.png"></div><img src="trap.png"></picture>
                <picture><template><source srcset="trap.png"></template><img src="a.png"></picture>
                <picture><source srcset="b.webp"></picture>
                <img src="b.png">
            "#,
            true,
        );

        assert_eq!(images, vec!["a.png||", "b.png||"]);
    }

    #[test]
    fn keeps_the_source_elements_ahead_of_a_nested_picture_element() {
        let images = collect_images(
            r#"
                <picture>
                    <source srcset="a.webp">
                    <picture><source srcset="b.webp"><img src="b.png"></picture>
                    <img src="a.png">
                </picture>
                <picture><source srcset="trap.png"><picture><div></picture><img src="trap.png"></picture>
                <img src="c.png">
            "#,
            true,
        );

        assert_eq!(
            images,
            vec!["b.png|| <b.webp|-|-|->", "a.png|| <a.webp|-|-|->", "c.png||"]
        );
    }

    #[test]
    fn skips_the_image_of_a_picture_element_that_the_input_starts_in() {
        let mut scanner = PreloadScanner::new(true);
        scanner.append_input(Utf16View::Latin1(br#"<img src="trap.png"></picture><img src="a.png">"#));
        scanner.start_in_unknown_picture();

        let mut urls = Vec::new();
        scanner.scan(&mut |entry| {
            urls.push(text(entry.url));
            true
        });

        assert_eq!(urls, vec!["a.png".to_string()]);
    }

    #[test]
    fn skips_images_that_load_lazily_unless_scripting_is_disabled() {
        let input = r#"<img src="a.png" loading="LAZY"><img src="b.png" loading="eager">"#;

        assert_eq!(collect_images(input, true), vec!["b.png||"]);
        assert_eq!(collect_images(input, false), vec!["a.png||", "b.png||"]);
    }

    #[test]
    fn skips_style_sheets_that_are_not_fetched() {
        let urls = collect_urls(
            r#"
                <link rel="stylesheet" href="disabled.css" disabled>
                <link rel="stylesheet" href="empty-type.css" type="">
                <link rel="stylesheet" href="a.css" type="text/css">
                <link rel="preload" as="style" href="b.css" type="">
            "#,
            true,
        );

        assert_eq!(urls, vec!["a.css".to_string(), "b.css".to_string()]);
    }

    #[test]
    fn preserves_charset_of_classic_scripts() {
        let mut charsets = Vec::new();
        scan(
            br#"<script src="./a.js" charset="windows-1251"></script><script src="./b.js"></script>"#,
            true,
            |entry| {
                charsets.push(entry.charset.map(text));
                true
            },
        );

        assert_eq!(charsets, vec![Some("windows-1251".to_string()), None]);
    }

    #[test]
    fn classifies_script_elements_by_type() {
        let entries = collect(
            r#"
                <script src="./classic.js"></script>
                <script type="" src="./empty-type.js"></script>
                <script type=" Text/JavaScript " src="./javascript-mime-type.js"></script>
                <script language="javascript1.5" src="./language.js"></script>
                <script type="module" src="./module.js"></script>
                <script type=" MODULE " src="./module-uppercase.js"></script>
                <script type="module" crossorigin src="./module-anonymous.js"></script>
                <script type="module" crossorigin="use-credentials" src="./module-credentialed.js"></script>
                <script type="module" nomodule src="./module-nomodule.js"></script>
                <script nomodule src="./classic-nomodule.js"></script>
                <script type="importmap" src="./import-map.json"></script>
                <script type="speculationrules" src="./speculation-rules.json"></script>
                <script type="text/template" src="./template.html"></script>
                <script language="" type="text/template" src="./template-language.html"></script>
            "#,
        );
        let script = |action, url: &str, cors_setting| ScannedEntry {
            action,
            url: url.to_string(),
            destination: PreloadScannerDestination::Script,
            cors_setting,
        };
        assert_eq!(
            entries,
            vec![
                script(
                    PreloadScannerAction::ClassicScript,
                    "./classic.js",
                    PreloadScannerCorsSetting::NoCors
                ),
                script(
                    PreloadScannerAction::ClassicScript,
                    "./empty-type.js",
                    PreloadScannerCorsSetting::NoCors
                ),
                script(
                    PreloadScannerAction::ClassicScript,
                    "./javascript-mime-type.js",
                    PreloadScannerCorsSetting::NoCors
                ),
                script(
                    PreloadScannerAction::ClassicScript,
                    "./language.js",
                    PreloadScannerCorsSetting::NoCors
                ),
                script(
                    PreloadScannerAction::ModuleScript,
                    "./module.js",
                    PreloadScannerCorsSetting::NoCors
                ),
                script(
                    PreloadScannerAction::ModuleScript,
                    "./module-uppercase.js",
                    PreloadScannerCorsSetting::NoCors
                ),
                script(
                    PreloadScannerAction::ModuleScript,
                    "./module-anonymous.js",
                    PreloadScannerCorsSetting::Anonymous
                ),
                script(
                    PreloadScannerAction::ModuleScript,
                    "./module-credentialed.js",
                    PreloadScannerCorsSetting::UseCredentials
                ),
                script(
                    PreloadScannerAction::ModuleScript,
                    "./module-nomodule.js",
                    PreloadScannerCorsSetting::NoCors
                ),
            ]
        );
    }

    fn code_units(input: &str) -> Vec<u16> {
        input.encode_utf16().collect()
    }

    fn scan_urls(scanner: &mut PreloadScanner) -> Vec<String> {
        let mut urls = Vec::new();
        scanner.scan(&mut |entry| {
            urls.push(text(entry.url));
            true
        });
        urls
    }

    #[test]
    fn goes_on_from_where_it_stopped() {
        let mut scanner = PreloadScanner::new(true);

        // The input runs out inside a tag, and then inside the text of a script.
        scanner.append_input(Utf16View::Utf16(&code_units(r#"<img src="./a.png"><img sr"#)));
        assert_eq!(scan_urls(&mut scanner), vec!["./a.png"]);

        scanner.append_input(Utf16View::Utf16(&code_units(
            r#"c="./b.png"><script>var trap = '<img src="./tr"#,
        )));
        assert_eq!(scan_urls(&mut scanner), vec!["./b.png"]);

        scanner.append_input(Utf16View::Utf16(&code_units(
            r#"ap.png">';</script><img src="./c.png">"#,
        )));
        assert_eq!(scan_urls(&mut scanner), vec!["./c.png"]);
    }

    #[test]
    fn text_runs_leave_the_same_resources_at_every_input_split() {
        let input = code_units(
            "ordinary text &amp; more text\r\n<img src=a>\
             <title>水 &lt; <img src=b></title>\
             <style>longer text with <img src=c></style>\
             <script>let s = '😀 <img src=d>';</script><img src=e>",
        );
        for split in 0..=input.len() {
            let mut scanner = PreloadScanner::new(true);
            scanner.append_input(Utf16View::Utf16(&input[..split]));
            let mut urls = scan_urls(&mut scanner);
            scanner.append_input(Utf16View::Utf16(&input[split..]));
            urls.extend(scan_urls(&mut scanner));
            assert_eq!(urls, ["a", "e"], "split at {split}");
        }
    }

    #[test]
    fn hands_on_only_input_not_scanned_yet() {
        let mut parser_tokenizer = HtmlTokenizer::new(Utf16View::Utf16(&code_units("<img src=a>")));
        parser_tokenizer.set_input_stream_closed(false);

        let (input, continues) = parser_tokenizer.input_for_speculative_scan();
        assert_eq!(input.to_utf16(), code_units("<img src=a>"));
        assert!(!continues);

        parser_tokenizer.append_input(Utf16View::Utf16(&code_units("<img src=b>")));
        let (input, continues) = parser_tokenizer.input_for_speculative_scan();
        assert_eq!(input.to_utf16(), code_units("<img src=b>"));
        assert!(continues);

        // Once the parser gets past the scanned input, the scan starts over where the parser is.
        while parser_tokenizer.next_token(false, false).is_some() {}
        parser_tokenizer.append_input(Utf16View::Utf16(&code_units("<img src=c>")));
        let (input, continues) = parser_tokenizer.input_for_speculative_scan();
        assert_eq!(input.to_utf16(), code_units("<img src=c>"));
        assert!(continues);
        parser_tokenizer.append_input(Utf16View::Utf16(&code_units("<img src=d><img src=e>")));
        while parser_tokenizer.next_token(false, false).is_some() {}
        parser_tokenizer.parser_did_run();
        parser_tokenizer.append_input(Utf16View::Utf16(&code_units("<img src=f>")));
        let (input, continues) = parser_tokenizer.input_for_speculative_scan();
        assert_eq!(input.to_utf16(), code_units("<img src=f>"));
        assert!(!continues);
    }

    #[test]
    fn starts_over_after_input_is_inserted_before_the_scanned_input() {
        let mut parser_tokenizer = HtmlTokenizer::new(Utf16View::Utf16(&code_units("<script></script><img src=a>")));
        parser_tokenizer.set_input_stream_closed(false);
        parser_tokenizer.next_token(false, false);
        parser_tokenizer.next_token(false, false);
        parser_tokenizer.update_insertion_point();

        let (input, _) = parser_tokenizer.input_for_speculative_scan();
        assert_eq!(input.to_utf16(), code_units("<img src=a>"));

        // Input that document.write() inserts at the insertion point comes before the scanned input, so the scan has
        // to take it in too.
        parser_tokenizer.insert_input_at_insertion_point(Utf16View::Utf16(&code_units("<img src=w>")));
        let (input, continues) = parser_tokenizer.input_for_speculative_scan();
        assert_eq!(input.to_utf16(), code_units("<img src=w><img src=a>"));
        assert!(!continues);
    }
}
