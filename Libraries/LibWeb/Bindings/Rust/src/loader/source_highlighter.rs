/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The page that View Page Source shows: the source of a document with its tokens in spans that a style sheet colors,
//! and with links on the attributes that hold a URL.

use core::ops::Range;

use ak::{Utf16StringBuilder, Utf16View};
use liballocator::{Element, Vector};
use libjs_rust::api::{TokenCategory, Utf16View as JsUtf16View, tokenize};
use liburl_rust::{RustUrl, Url};
use libweb_css_syntax::block::Unit;
use libweb_css_syntax::css_tokenizer::{TokenizerInput, filter_code_points};
use libweb_css_syntax::lexer::{Kind, Lexer};
use libweb_html_tokenizer::code_units::CodeUnits;
use libweb_html_tokenizer::token::{Attribute, HtmlName, SourceOffset, TokenPayload, TokenType};
use libweb_html_tokenizer::tokenizer::{HtmlTokenizer, State};
use libweb_rust::domurl;

use crate::bindings::conversions::UsvString;
use crate::bindings::lent_string::LentUtf16String;

const STYLE: &str = r#"
    @media (prefers-color-scheme: dark) {
        :root {
            --comment-color: lightgreen;
            --keyword-color: orangered;
            --name-color: orange;
            --value-color: deepskyblue;
            --internal-color: darkgrey;
            --string-color: goldenrod;
            --error-color: red;
            --line-number-color: darkgrey;
        }
    }

    @media (prefers-color-scheme: light) {
        :root {
            --comment-color: green;
            --keyword-color: red;
            --name-color: darkorange;
            --value-color: blue;
            --internal-color: dimgrey;
            --string-color: darkgoldenrod;
            --error-color: darkred;
            --line-number-color: dimgrey;
        }
    }

    html {
        color-scheme: light dark;
    }

    .html {
        font-size: 10pt;
        font-family: Menlo, Monaco, Consolas, "Liberation Mono", "Courier New", monospace;
    }

    .line {
        counter-increment: line;
        white-space: pre;
    }

    .line::before {
        content: counter(line) " ";

        display: inline-block;
        width: 2.5em;

        padding-right: 0.5em;
        text-align: right;

        color: var(--line-number-color);
    }

    .tag {
        font-weight: 600;
        color: var(--keyword-color);
    }
    .comment {
        color: var(--comment-color);
    }
    .attribute-name {
        color: var(--name-color);
    }
    .attribute-value {
        color: var(--value-color);
    }
    .internal {
        color: var(--internal-color);
    }
    .invalid {
        color: var(--error-color);
        text-decoration: currentColor wavy underline;
    }
    .at-keyword, .function, .keyword, .control-keyword, .url {
        color: var(--keyword-color);
    }
    .number, .hash {
        color: var(--value-color);
    }
    .string {
        color: var(--string-color);
    }
"#;

/// A part of the source, in code units, whose text gets a style.
struct Span {
    range: Range<usize>,
    class: &'static str,
    // NB: Boxed, as few spans have one.
    link: Option<Box<Url>>,
}

#[derive(Default)]
struct Spans(Vec<Span>);

impl Spans {
    fn push(&mut self, range: Range<usize>, class: &'static str) {
        if !range.is_empty() {
            self.0.push(Span {
                range,
                class,
                link: None,
            });
        }
    }
}

/// The highlighted source, as the page that shows it.
pub(crate) fn highlight_source(source: Utf16View<'_>, url: &Url, base_url: &Url) -> UsvString {
    let mut tokenizer = HtmlTokenizer::new(normalize_newlines(source));
    let spans = highlight_markup(&mut tokenizer, base_url);
    write_page(&tokenizer.input, &spans.0, url)
}

/// HTML, CSS and JavaScript differ on what a newline is. To make them get along in a source that mixes them, each
/// newline of any of them is made a line feed before anything is highlighted.
fn normalize_newlines(source: Utf16View<'_>) -> CodeUnits {
    fn normalize<U: Copy + Element + From<u8> + Into<u16>>(units: &[U]) -> Vector<U> {
        let mut normalized = Vector::with_capacity(units.len());
        let mut previous_was_carriage_return = false;
        for &unit in units {
            let code_unit = unit.into();
            if code_unit != 0x0A || !previous_was_carriage_return {
                normalized.push(match code_unit {
                    0x0D | 0x2028 | 0x2029 => U::from(b'\n'),
                    _ => unit,
                });
            }
            previous_was_carriage_return = code_unit == 0x0D;
        }
        normalized
    }
    match source {
        Utf16View::Latin1(units) => CodeUnits::Latin1(normalize(units)),
        Utf16View::Utf16(units) => CodeUnits::Utf16(normalize(units)),
    }
}

/// The language of the text of an element.
#[derive(Clone, Copy)]
enum EmbeddedLanguage {
    JavaScript,
    Css,
}

fn highlight_markup(tokenizer: &mut HtmlTokenizer, base_url: &Url) -> Spans {
    let mut spans = Spans::default();
    // The text of the script or style element that the tokenizer is in, and where it starts.
    let mut embedded: Option<(EmbeddedLanguage, usize)> = None;

    loop {
        while tokenizer.try_fast_data_run().is_some() || tokenizer.try_fast_element_text_run().is_some() {}

        let Some(token) = tokenizer.next_token(false, false) else {
            break;
        };
        match &token.payload {
            TokenPayload::Tag {
                tag_name, attributes, ..
            } => {
                // NB: The tokenizer places a tag at its name.
                let Some(name_start) = token.start_offset.get() else {
                    continue;
                };
                if token.token_type == TokenType::StartTag {
                    // NB: The end is where the ">" of the tag is.
                    let text_start = token.end_offset.get().map_or(name_start, |end| end + 1);
                    embedded = switch_to_state_for_text_of(tokenizer, tag_name).map(|language| (language, text_start));
                } else if (*tag_name == "script" || *tag_name == "style")
                    && let Some((language, text_start)) = embedded.take()
                {
                    // NB: The text ends at the "</" before the name.
                    let text = text_start..name_start - 2;
                    match language {
                        EmbeddedLanguage::JavaScript => highlight_javascript(&tokenizer.input, text, &mut spans),
                        EmbeddedLanguage::Css => highlight_css(&tokenizer.input, text, &mut spans),
                    }
                }
                spans.push(name_start..name_start + tag_name.to_utf16().len(), "tag");
                let linked_attribute = match token.token_type {
                    TokenType::StartTag => url_attribute_of(tag_name),
                    _ => None,
                };
                for attribute in attributes {
                    let Attribute { local_name, value, .. } = attribute;
                    spans.push(
                        range_between(attribute.name_start_offset, attribute.name_end_offset),
                        "attribute-name",
                    );
                    let value_range = range_between(attribute.value_start_offset, attribute.value_end_offset);
                    if value_range.is_empty() {
                        continue;
                    }
                    // NB: A value that spans several lines is written in several parts, so do not link any of it.
                    let is_linked = linked_attribute.is_some_and(|name| *local_name == name)
                        && !tokenizer
                            .input
                            .slice(value_range.clone())
                            .code_units()
                            .any(is_line_feed);
                    spans.0.push(Span {
                        range: value_range,
                        class: "attribute-value",
                        link: if is_linked { link_to(value, base_url) } else { None },
                    });
                }
            }
            TokenPayload::Comment(_) | TokenPayload::ProcessingInstruction { .. } => {
                spans.push(range_between(token.start_offset, token.end_offset), "comment");
            }
            TokenPayload::None if token.token_type == TokenType::EndOfFile => break,
            // FIXME: Give the doctype a style.
            TokenPayload::Doctype(_) | TokenPayload::None => {}
        }
    }
    spans
}

/// Has the tokenizer take the text of an element with this name as text and not as markup, as the tree builder does if
/// the element has text, and returns the language of that text if it is one that gets a style.
fn switch_to_state_for_text_of(tokenizer: &mut HtmlTokenizer, tag_name: &HtmlName) -> Option<EmbeddedLanguage> {
    if *tag_name == "script" {
        tokenizer.switch_to(State::ScriptData);
        return Some(EmbeddedLanguage::JavaScript);
    }
    if *tag_name == "style" {
        tokenizer.switch_to(State::RAWTEXT);
        return Some(EmbeddedLanguage::Css);
    }
    if *tag_name == "textarea" || *tag_name == "title" {
        tokenizer.switch_to(State::RCDATA);
    } else if *tag_name == "iframe" || *tag_name == "noembed" || *tag_name == "noframes" || *tag_name == "xmp" {
        tokenizer.switch_to(State::RAWTEXT);
    } else if *tag_name == "plaintext" {
        tokenizer.switch_to(State::PLAINTEXT);
    }
    None
}

fn range_between(start: SourceOffset, end: SourceOffset) -> Range<usize> {
    match (start.get(), end.get()) {
        (Some(start), Some(end)) => start..end,
        _ => 0..0,
    }
}

fn is_line_feed(code_unit: u16) -> bool {
    code_unit == u16::from(b'\n')
}

/// The name of the attribute that holds a URL on an element with this name.
fn url_attribute_of(tag_name: &HtmlName) -> Option<&'static str> {
    const WITH_HREF: [&str; 4] = ["a", "area", "base", "link"];
    const WITH_SRC: [&str; 10] = [
        "audio", "embed", "frame", "iframe", "img", "input", "script", "source", "track", "video",
    ];
    if WITH_HREF.iter().any(|name| *tag_name == *name) {
        return Some("href");
    }
    WITH_SRC.iter().any(|name| *tag_name == *name).then_some("src")
}

fn link_to(attribute_value: &CodeUnits, base_url: &Url) -> Option<Box<Url>> {
    // NB: Following a javascript:, data: or blob: link could run the page's script inside the view-source document,
    //     so only link to schemes that load an ordinary resource.
    domurl::parse(attribute_value.as_slice(), Some(base_url.as_url_ref()), None)
        .filter(|url| matches!(url.scheme(), "http" | "https" | "file"))
        .map(Box::new)
}

fn highlight_javascript(source: &CodeUnits, text: Range<usize>, spans: &mut Spans) {
    let start = text.start;
    for token in tokenize(js_view(source.slice(text))) {
        let range = |offset: u32, length: u32| {
            let start = start + offset as usize;
            start..start + length as usize
        };
        spans.push(range(token.trivia_offset, token.trivia_length), "comment");
        let class = match token.category {
            TokenCategory::Invalid => "invalid",
            TokenCategory::Trivia => "comment",
            TokenCategory::Number => "number",
            TokenCategory::String => "string",
            TokenCategory::Punctuation => "punctuation",
            TokenCategory::Operator => "operator",
            TokenCategory::Keyword => "keyword",
            TokenCategory::ControlKeyword => "control-keyword",
            TokenCategory::Identifier => "identifier",
        };
        spans.push(range(token.offset, token.length), class);
    }
}

fn highlight_css(source: &CodeUnits, text: Range<usize>, spans: &mut Spans) {
    let start = text.start;
    let text = match source.slice(text) {
        Utf16View::Latin1(units) => TokenizerInput::Latin1(units),
        Utf16View::Utf16(units) => TokenizerInput::Utf16(units),
    };
    // NB: There is no carriage return in the source, so filtering changes code units but does not move any.
    match filter_code_points(text).as_input() {
        TokenizerInput::Latin1(units) => highlight_css_units(units, start, spans),
        TokenizerInput::Utf16(units) => highlight_css_units(units, start, spans),
    }
}

fn highlight_css_units<U: Unit>(units: &[U], text_start: usize, spans: &mut Spans) {
    let mut lexer = Lexer::new(units);
    loop {
        let token = lexer.next_with_whitespace();
        let (start, end) = (text_start + token.start as usize, text_start + token.end as usize);
        let class = match token.kind {
            Kind::EndOfFile => break,
            Kind::Function => {
                spans.push(start..end - 1, "function");
                spans.push(end - 1..end, "delimiter");
                continue;
            }
            Kind::Url => {
                // NB: This is a url() function whose URL has no quotes. The style sheet can end before its ")", and the
                //     URL can end with an escaped one. A backslash in it escapes what follows, also another backslash.
                let is = |unit: &U, delimiter: u8| unit.code() == u32::from(delimiter);
                let name_length = units[token.start as usize..token.part as usize]
                    .iter()
                    .take_while(|unit| !is(unit, b'('))
                    .count();
                let url_start = start + name_length + 1;
                let is_closed =
                    units[token.part as usize..token.end as usize]
                        .split_last()
                        .is_some_and(|(last, url)| {
                            is(last, b')') && url.iter().rev().take_while(|unit| is(unit, b'\\')).count() % 2 == 0
                        });
                let url_end = if is_closed { end - 1 } else { end };
                spans.push(start..url_start - 1, "url");
                spans.push(url_start - 1..url_start, "delimiter");
                spans.push(url_start..url_end, "string");
                spans.push(url_end..end, "delimiter");
                continue;
            }
            Kind::BadString | Kind::BadUrl => "invalid",
            Kind::Ident => "identifier",
            Kind::AtKeyword => "at-keyword",
            // FIXME: A hash is an ID selector or a color. We don't know which without parsing the style sheet.
            Kind::Hash => "hash",
            Kind::String => "string",
            Kind::Number | Kind::Dimension | Kind::Percentage => "number",
            Kind::Whitespace => "whitespace",
            Kind::Comment | Kind::Cdo | Kind::Cdc => "comment",
            Kind::Delim
            | Kind::Colon
            | Kind::Semicolon
            | Kind::Comma
            | Kind::OpenSquare
            | Kind::CloseSquare
            | Kind::OpenParen
            | Kind::CloseParen
            | Kind::OpenCurly
            | Kind::CloseCurly => "delimiter",
        };
        spans.push(start..end, class);
    }
}

fn write_page(source: &CodeUnits, spans: &[Span], url: &Url) -> UsvString {
    let mut page = Utf16StringBuilder::with_capacity(STYLE.len() + 2 * source.len());
    page.append_ascii(
        r#"
<!DOCTYPE html>
<html>
<head>
    <meta charset="utf-8">
    <meta name="color-scheme" content="dark light"><title>View Source - "#,
    );
    append_url(&mut page, &url.serialize_for_display());
    page.append_ascii(r#"</title><style type="text/css">"#);
    page.append_ascii(STYLE);
    page.append_ascii(
        r#"</style>
</head>
<body>
<pre class="html">"#,
    );

    let mut spans = spans.iter().peekable();
    let mut line_start = 0;
    loop {
        let rest = source.slice_from(line_start);
        let line_end = line_start + rest.code_units().position(is_line_feed).unwrap_or(rest.len());
        page.append_ascii(r#"<div class="line">"#);

        let mut offset = line_start;
        while let Some(span) = spans.peek()
            && span.range.start < line_end
        {
            let start = span.range.start.max(offset);
            let end = span.range.end.min(line_end);
            if start < end {
                append_text(&mut page, source.slice(offset..start));
                if let Some(link) = &span.link {
                    page.append_ascii(r#"<a href=""#);
                    append_url(&mut page, link.as_str());
                    page.append_ascii(r#"">"#);
                }
                page.append_ascii(r#"<span class=""#);
                page.append_ascii(span.class);
                page.append_ascii(r#"">"#);
                append_text(&mut page, source.slice(start..end));
                page.append_ascii("</span>");
                if span.link.is_some() {
                    page.append_ascii("</a>");
                }
                offset = end;
            }
            if span.range.end > line_end {
                // The span goes on in the next line.
                break;
            }
            spans.next();
        }
        append_text(&mut page, source.slice(offset..line_end));
        page.append_ascii("</div>");

        if line_end == source.len() {
            break;
        }
        line_start = line_end + 1;
    }

    page.append_ascii(
        "
</pre>
</body>
</html>
",
    );
    UsvString::from_utf16_string(&page.into_utf16_string())
}

fn append_text(page: &mut Utf16StringBuilder, text: Utf16View<'_>) {
    append_escaped(page, js_view(text), |code_unit| match code_unit {
        0x26 => Some("&amp;"),
        0x3C => Some("&lt;"),
        0x3E => Some("&gt;"),
        0xA0 => Some("&nbsp;"),
        _ => None,
    });
}

/// Appends a serialized URL, which is ASCII, as text or as the value of an attribute in quotes.
fn append_url(page: &mut Utf16StringBuilder, url: &str) {
    append_escaped(page, JsUtf16View::Ascii(url.as_bytes()), |code_unit| match code_unit {
        0x22 => Some("&quot;"),
        0x26 => Some("&amp;"),
        0x3C => Some("&lt;"),
        0x3E => Some("&gt;"),
        _ => None,
    });
}

fn append_escaped(page: &mut Utf16StringBuilder, text: JsUtf16View<'_>, escape: impl Fn(u16) -> Option<&'static str>) {
    let mut start = 0;
    for (offset, code_unit) in text.code_units().enumerate() {
        if let Some(escaped) = escape(code_unit) {
            page.append(text.substring_view(start, offset - start));
            page.append_ascii(escaped);
            start = offset + 1;
        }
    }
    page.append(text.substring_view(start, text.length_in_code_units() - start));
}

fn js_view(view: Utf16View<'_>) -> JsUtf16View<'_> {
    match view {
        Utf16View::Latin1(units) => JsUtf16View::Latin1(units),
        Utf16View::Utf16(units) => JsUtf16View::Utf16(units),
    }
}

/// The highlighted source, as the page that shows it, in a string that the caller owns.
///
/// # Safety
///
/// The URLs must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_loader_highlight_source(
    source: LentUtf16String,
    url: &RustUrl,
    base_url: &RustUrl,
) -> usize {
    let source = source.to_utf16_string();
    // SAFETY: Guaranteed by the caller.
    let (url, base_url) = unsafe { (url.to_url(), base_url.to_url()) };
    highlight_source(source.as_units().into(), &url, &base_url)
        .into_utf16_string()
        .into_raw()
}
