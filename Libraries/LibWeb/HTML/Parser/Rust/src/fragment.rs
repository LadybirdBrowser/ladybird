/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The scanner of the fragment fast path.
//!
//! Markup given to innerHTML is very often a small subset of what goes in a body: a few kinds of elements, properly
//! nested, with simple attributes. The scanner writes down what the tree builder would have made of it as a flat
//! list of operations. The host builds nodes directly from those operations, decoding character references only in
//! the strings that contain an ampersand. Anything else goes to the general parser before the host makes any nodes.

use crate::known_names::known_attribute_name;
use crate::known_names::tag_id;
use crate::scan;
use crate::scan::CodeUnit;
use crate::token::TagId;
use crate::tokenizer::CharacterReferenceContext;
use ak::Utf16View;
use std::cell::Cell;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FragmentStringKind {
    Ascii,
    NonAscii,
    NewlineThenSpaces,
    WithCharacterReferences(CharacterReferenceContext),
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RustFfiHtmlFragmentOperationKind {
    /// Append the element at this tag slot with the attributes at `start..start + length`
    /// of the attribute list. A void element cannot become a parent.
    AppendElement { tag_slot: u8, is_void: bool },
    /// Append the text at `start..start + length` of the input.
    AppendText(FragmentStringKind),
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RustFfiHtmlFragmentOperation {
    pub kind: RustFfiHtmlFragmentOperationKind,
    /// The number of elements that end immediately after appending this node.
    pub close_count: u8,
    pub start: u32,
    pub length: u32,
}

/// An attribute of an element to make. The name and the value are ranges of code units of the input.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RustFfiHtmlFragmentAttribute {
    /// The identity of the `Utf16FlyString` with the name if it is one the engine knows, and otherwise 0.
    pub known_name: usize,
    pub name_start: u32,
    pub name_length: u32,
    pub value_start: u32,
    pub value_length: u32,
    pub value_kind: FragmentStringKind,
}

#[derive(Default)]
struct RustHtmlFragmentTape {
    operations: Vec<RustFfiHtmlFragmentOperation>,
    attributes: Vec<RustFfiHtmlFragmentAttribute>,
    open_elements: Vec<UnclosedElement>,
    /// The tags of the elements to make, once each, and the identity of the fly string of each, by tag slot.
    tags: Vec<ScannedTag>,
    tag_names: Vec<usize>,
    /// One more than the tag slot of each tag in `tags`, by tag id, and 0 for every other tag.
    tag_slots: Vec<u8>,
}

struct ScannedTag {
    tag: TagId,
    /// Remember the first list so that an intervening tag with different
    /// attributes doesn't evict a repeating one.
    first_attributes: Option<AttributeRun>,
}

/// The input from the first attribute through the closing '>', and the
/// attributes it produced on the tape.
struct AttributeRun {
    markup: std::ops::Range<usize>,
    start: u32,
    length: u32,
}

/// An element whose start tag the scanner has read, and whose end tag it has not read yet.
#[derive(Clone, Copy)]
struct UnclosedElement {
    tag: TagId,
    /// The range of code units of the input with the tag name of the start tag.
    name_start: u32,
    name_length: u32,
}

thread_local! {
    // NB: One tape is kept between fragments, so that scanning a fragment does not allocate.
    static SPARE_TAPE: Cell<Option<Box<RustHtmlFragmentTape>>> = const { Cell::new(None) };
}

// NB: A tape that an unusually large fragment grew past these sizes is freed, so that the spare one stays small.
const MAX_SPARE_TAPE_OPERATIONS: usize = 4096;
const MAX_SPARE_TAPE_ATTRIBUTES: usize = 4096;

fn keep_as_spare_tape(tape: Box<RustHtmlFragmentTape>) {
    if tape.operations.capacity() <= MAX_SPARE_TAPE_OPERATIONS
        && tape.attributes.capacity() <= MAX_SPARE_TAPE_ATTRIBUTES
    {
        SPARE_TAPE.set(Some(tape));
    }
}

/// A fragment that the scanner took for the fast path: the operations that build its nodes, which refer to ranges of
/// the input it was scanned from.
pub struct ScannedFragment {
    tape: Option<Box<RustHtmlFragmentTape>>,
}

impl ScannedFragment {
    /// Scans `input`, which gives nothing if it has anything in it that needs the general parser.
    pub fn scan(input: Utf16View<'_>) -> Option<Self> {
        let mut tape = SPARE_TAPE.take().unwrap_or_default();
        let accepted = match input {
            Utf16View::Latin1(code_units) => scan(code_units, &mut tape),
            Utf16View::Utf16(code_units) => scan(code_units, &mut tape),
        };
        if !accepted {
            keep_as_spare_tape(tape);
            return None;
        }
        Some(Self { tape: Some(tape) })
    }

    fn tape(&self) -> &RustHtmlFragmentTape {
        self.tape
            .as_deref()
            .expect("a scanned fragment has its tape until it is dropped")
    }

    /// The operations that build the nodes, in order.
    pub fn operations(&self) -> &[RustFfiHtmlFragmentOperation] {
        &self.tape().operations
    }

    /// The attributes of the elements, which the operations refer to by range.
    pub fn attributes(&self) -> &[RustFfiHtmlFragmentAttribute] {
        &self.tape().attributes
    }

    /// The identity of the `Utf16FlyString` with each local name of an element to make, once each, by tag slot.
    pub fn tag_names(&self) -> &[usize] {
        &self.tape().tag_names
    }
}

impl Drop for ScannedFragment {
    fn drop(&mut self) {
        if let Some(tape) = self.tape.take() {
            keep_as_spare_tape(tape);
        }
    }
}

/// Defines the tags the fast path takes, and the fly string of each.
///
/// Keep this subset deliberately small. Adding a tag requires checking its in-body tree-builder rules, its insertion
/// steps, and interactions with every other supported tag. A supported tag must not have children changed steps,
/// since the host links children below a new element without running them.
macro_rules! supported_tags {
    ($($name:tt),+ $(,)?) => {
        // NB: Only ASCII letters match a lowercase ASCII letter when we ignore bit 5. This lets both tag name
        //     comparisons fold case without testing each code unit for membership in the ASCII alphabet.
        const _: () = {
            let letters = concat!($($name),+).as_bytes();
            let mut i = 0;
            while i < letters.len() {
                assert!(letters[i].is_ascii_lowercase());
                i += 1;
            }
        };

        /// Recognize a supported name and its delimiter in one pass. Each tag name
        /// in this list has to be followed by whitespace, '/' or '>'.
        fn supported_tag<T: CodeUnit>(input: &[T]) -> Option<(TagId, usize, T)> {
            let first = (*input.first()?).into() | 0x20;
            $(
                if first == u16::from($name.as_bytes()[0])
                    && let Some(&next) = input.get($name.len())
                    && (matches!(next.into(), 0x2F | 0x3E) || is_tag_whitespace(next.into()))
                    && equals_tag_name(&input[..$name.len()], $name.as_bytes())
                {
                    return Some((tag_id!($name), $name.len(), next));
                }
            )+
            None
        }

        /// The identity of the `Utf16FlyString` of every supported tag, by tag id.
        #[cfg(not(test))]
        fn tag_names() -> &'static [usize; TAG_ID_COUNT] {
            static TAG_NAMES: std::sync::OnceLock<[usize; TAG_ID_COUNT]> = std::sync::OnceLock::new();
            TAG_NAMES.get_or_init(|| {
                let mut tag_names = [0; TAG_ID_COUNT];
                $(tag_names[tag_id!($name).index()] = crate::known_names::tag_name!($name).raw_identity();)+
                tag_names
            })
        }
    };
}

const TAG_ID_COUNT: usize = crate::known_names::TAG_SET_WORD_COUNT * 64;

supported_tags![
    "a", "article", "aside", "b", "big", "br", "button", "code", "div", "em", "footer", "header", "i", "input",
    "label", "li", "main", "nav", "ol", "s", "section", "small", "span", "strike", "strong", "tt", "u", "ul",
];

const MAX_OPEN_ELEMENTS: usize = 128;
const _: () = assert!(MAX_OPEN_ELEMENTS <= u8::MAX as usize);
const _: () = assert!(size_of::<RustFfiHtmlFragmentOperation>() == 12);
const MAX_ATTRIBUTES: usize = 64;

/// The whitespace between the parts of a tag.
fn is_tag_whitespace(code_unit: u16) -> bool {
    matches!(code_unit, 0x09 | 0x0A | 0x0C | 0x20)
}

/// Compares a candidate with a supported tag name of the same length.
#[inline(always)]
fn equals_tag_name<T: CodeUnit>(code_units: &[T], name: &[u8]) -> bool {
    debug_assert_eq!(code_units.len(), name.len());
    code_units
        .iter()
        .zip(name)
        .all(|(&unit, &byte)| (unit.into() | 0x20) == u16::from(byte))
}

fn equals_ascii<T: CodeUnit>(code_units: &[T], ascii: &[u8]) -> bool {
    code_units.len() == ascii.len()
        && code_units
            .iter()
            .zip(ascii)
            .all(|(&code_unit, &byte)| code_unit.into() == u16::from(byte))
}

enum NameKind {
    Tag,
    Attribute,
}

/// Compares a name we've already scanned with a candidate of the same length. Tag names can differ in ASCII case.
/// Attribute names must match exactly since the scanner only takes lowercase ones.
#[inline(always)]
fn names_are_equal<T: CodeUnit>(input: &[T], first: usize, second: usize, length: usize, kind: NameKind) -> bool {
    // OPTIMIZATION: Tag names are short, so for input of one byte per code unit two names that fit in a word are
    //               compared as one word each, instead of with a call to compare memory.
    if let Utf16View::Latin1(bytes) = T::view(input)
        && length <= 8
        && first.max(second) + 8 <= bytes.len()
    {
        let word_at = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        // NB: The low `length` bytes of a little-endian word are the first `length` bytes of the input there.
        let mask = u64::MAX.checked_shr(64 - 8 * length as u32).unwrap_or(0);
        let mask = match kind {
            NameKind::Tag => mask & !u64::from_le_bytes([0x20; 8]),
            NameKind::Attribute => mask,
        };
        return (word_at(first) ^ word_at(second)) & mask == 0;
    }
    let first = &input[first..first + length];
    let second = &input[second..second + length];
    match kind {
        NameKind::Tag => first
            .iter()
            .zip(second)
            .all(|(&a, &b)| (a.into() ^ b.into()) & !0x20 == 0),
        NameKind::Attribute => first == second,
    }
}

fn scan<T: CodeUnit>(input: &[T], tape: &mut RustHtmlFragmentTape) -> bool {
    tape.operations.clear();
    tape.attributes.clear();
    tape.open_elements.clear();
    for ScannedTag { tag, .. } in tape.tags.drain(..) {
        tape.tag_slots[tag.index()] = 0;
    }
    tape.tag_names.clear();
    if tape.tag_slots.is_empty() {
        tape.tag_slots.resize(TAG_ID_COUNT, 0);
    }
    // NB: The tape has offsets into the input as 32-bit numbers.
    if u32::try_from(input.len()).is_err() {
        return false;
    }
    Scanner {
        input,
        offset: 0,
        #[cfg(not(test))]
        tag_names: tag_names(),
        tape,
    }
    .scan()
}

struct Scanner<'a, T> {
    input: &'a [T],
    offset: usize,
    #[cfg(not(test))]
    tag_names: &'static [usize; TAG_ID_COUNT],
    tape: &'a mut RustHtmlFragmentTape,
}

/// Scans one text node or attribute value. A character reference cannot change where the string ends, since the
/// tokenizer emits its result without interpreting it as markup.
#[inline(always)]
fn scan_string<T: CodeUnit>(
    input: &[T],
    context: CharacterReferenceContext,
    scan_run: impl Fn(&[T]) -> scan::Run,
) -> (usize, FragmentStringKind) {
    let run = scan_run(input);
    let mut length = run.length;
    let mut kind = if run.is_ascii {
        FragmentStringKind::Ascii
    } else {
        FragmentStringKind::NonAscii
    };
    while input.get(length) == Some(&T::from(b'&')) {
        kind = FragmentStringKind::WithCharacterReferences(context);
        length += 1;
        length += scan_run(&input[length..]).length;
    }
    (length, kind)
}

impl<'a, T: CodeUnit> Scanner<'a, T> {
    fn scan(&mut self) -> bool {
        while self.offset < self.input.len() {
            let scanned = if self.peek() != u16::from(b'<') {
                self.scan_text()
            } else {
                self.offset += 1;
                if self.consume(b'/') {
                    self.scan_end_tag()
                } else {
                    self.scan_start_tag()
                }
            };
            if !scanned {
                return false;
            }
        }
        self.tape.open_elements.is_empty()
    }

    fn scan_text(&mut self) -> bool {
        let input = self.input;
        let start = self.offset;

        // OPTIMIZATION: Markup is often indented with a newline and spaces between tags, and the host shares one string
        //               for each length of such a run. The run is found and marked here, so that the host does not
        //               compare the text with one again.
        let mut spaces_end = start;
        if input[start].into() == u16::from(b'\n') {
            spaces_end += 1 + scan::space_run(&input[start + 1..]);
            if spaces_end == input.len() || input[spaces_end].into() == u16::from(b'<') {
                self.push_text(start, spaces_end, FragmentStringKind::NewlineThenSpaces);
                return true;
            }
        }

        // NB: Leave input preprocessing and unpaired surrogates to the general parser.
        //     The run must end at a tag or at the end of the input. The newline and spaces before spaces_end
        //     are none of those, so the run goes on from there.
        let (length, kind) = scan_string(&input[spaces_end..], CharacterReferenceContext::Data, scan::data_run);
        let end = spaces_end + length;
        if end < input.len() && input[end].into() != u16::from(b'<') {
            return false;
        }
        self.push_text(start, end, kind);
        true
    }

    /// Appends the text at `start..end` of the input, and moves the offset past it.
    fn push_text(&mut self, start: usize, end: usize, kind: FragmentStringKind) {
        self.tape.operations.push(RustFfiHtmlFragmentOperation {
            kind: RustFfiHtmlFragmentOperationKind::AppendText(kind),
            close_count: 0,
            start: start as u32,
            length: (end - start) as u32,
        });
        self.offset = end;
    }

    fn scan_end_tag(&mut self) -> bool {
        // OPTIMIZATION: The end tag has to close the innermost open element, so its name is compared with the name in
        //               the start tag of that element, instead of being read and looked up.
        let Some(open_element) = self.tape.open_elements.pop() else {
            return false;
        };
        let input = self.input;
        let name_start = open_element.name_start as usize;
        let name_length = open_element.name_length as usize;
        let name_end = self.offset + name_length;
        if name_end >= input.len() || !names_are_equal(input, name_start, self.offset, name_length, NameKind::Tag) {
            return false;
        }
        // NB: An end tag with a longer name is turned down below, as it has a name character where '>' has to be.
        if input[name_end].into() == u16::from(b'>') {
            self.offset = name_end + 1;
        } else {
            self.offset = name_end;
            self.skip_whitespace();
            if !self.consume(b'>') {
                return false;
            }
        }
        // There is always at least the operation that appended the element we just closed.
        self.tape
            .operations
            .last_mut()
            .expect("an open element is on the tape")
            .close_count += 1;
        true
    }

    fn scan_start_tag(&mut self) -> bool {
        let name_start = self.offset;
        let Some((tag, name_length, delimiter)) = supported_tag(&self.input[self.offset..]) else {
            return false;
        };
        self.offset += name_length;
        let open_elements = &self.tape.open_elements;

        // Leave implicit closing of anchors, buttons, and list items to the general parser.
        if (tag == tag_id!("a") || tag == tag_id!("button"))
            && open_elements.iter().any(|open_element| open_element.tag == tag)
        {
            return false;
        }
        if tag == tag_id!("li") {
            for ancestor in open_elements.iter().rev().map(|open_element| open_element.tag) {
                if ancestor == tag_id!("li") {
                    return false;
                }
                // A nested list stops the in-body rule from closing an outer list item.
                if ancestor == tag_id!("ul") || ancestor == tag_id!("ol") {
                    break;
                }
            }
        }
        if open_elements.len() >= MAX_OPEN_ELEMENTS {
            return false;
        }

        let is_void = tag == tag_id!("br") || tag == tag_id!("input");
        let tag_slot = self.tag_slot(tag);
        let Some((start, length)) = self.scan_attributes(tag_slot, is_void, delimiter) else {
            return false;
        };
        self.tape.operations.push(RustFfiHtmlFragmentOperation {
            kind: RustFfiHtmlFragmentOperationKind::AppendElement { tag_slot, is_void },
            close_count: 0,
            start,
            length,
        });
        if !is_void {
            self.tape.open_elements.push(UnclosedElement {
                tag,
                name_start: name_start as u32,
                name_length: name_length as u32,
            });
        }
        true
    }

    fn scan_attributes(&mut self, tag_slot: u8, is_void: bool, delimiter: T) -> Option<(u32, u32)> {
        // OPTIMIZATION: The tag name lookup already read the delimiter.
        if delimiter == T::from(b'>') {
            self.offset += 1;
            return Some((0, 0));
        }
        self.skip_whitespace();
        // OPTIMIZATION: The same start tag often appears in every item of a list.
        //               For the same tag name and identical input through the closing
        //               '>', we can refer to the attributes already on the tape. We
        //               checked the nesting of this element before getting here.
        let slot = usize::from(tag_slot);
        if let Some(run) = &self.tape.tags[slot].first_attributes
            && let Some(candidate) = self.input[self.offset..].get(..run.markup.len())
            && candidate.last().is_some_and(|&last| last.into() == u16::from(b'>'))
            && candidate == &self.input[run.markup.clone()]
        {
            self.offset += run.markup.len();
            return Some((run.start, run.length));
        }
        let tag = self.tape.tags[slot].tag;
        let markup_start = self.offset;
        let first_attribute = self.tape.attributes.len();
        // Even when the values change, the names at the start of the list often stay the same.
        // Each name we recognize this way is distinct from all the ones before it.
        if let Some(run) = &self.tape.tags[slot].first_attributes {
            for index in run.start..run.start + run.length {
                let previous = self.tape.attributes[index as usize];
                let start = self.offset;
                let length = previous.name_length as usize;
                let Some(&next) = self.input[start..].get(length) else {
                    break;
                };
                if next.into() != u16::from(b'=')
                    || !names_are_equal(
                        self.input,
                        previous.name_start as usize,
                        start,
                        length,
                        NameKind::Attribute,
                    )
                {
                    break;
                }
                // Keep the first occurrence of this name on the tape. A later comparison of
                // the ranges can then see that the names match without reading them again.
                let name = previous.name_start as usize;
                self.offset += length + 1;
                if !self.scan_attribute_value(tag, name..name + length, previous.known_name, true) {
                    return None;
                }
                self.skip_whitespace();
            }
        }
        while self.peek() != u16::from(b'>') && self.peek() != u16::from(b'/') {
            if !self.scan_attribute(tag, first_attribute) {
                return None;
            }
            self.skip_whitespace();
        }
        if self.consume(b'/') && !is_void {
            return None;
        }
        if !self.consume(b'>') {
            return None;
        }
        let length = (self.tape.attributes.len() - first_attribute) as u32;
        let start = first_attribute as u32;
        if length != 0 && self.tape.tags[slot].first_attributes.is_none() {
            self.tape.tags[slot].first_attributes = Some(AttributeRun {
                markup: markup_start..self.offset,
                start,
                length,
            });
        }
        Some((start, length))
    }

    /// Scans one attribute of a start tag of `tag`, whose attributes so far start at `first_attribute`.
    fn scan_attribute(&mut self, tag: TagId, first_attribute: usize) -> bool {
        let input = self.input;
        let name_start = self.offset;
        let name = self.scan_attribute_name();
        // NB: Customized built-in elements, and elements that keep a null custom element registry, are made by the
        //     general parser.
        if name.is_empty()
            || equals_ascii(name, b"is")
            || equals_ascii(name, b"customelementregistry")
            || self.tape.attributes.len() - first_attribute >= MAX_ATTRIBUTES
        {
            return false;
        }
        // NB: The tokenizer drops an attribute whose name the tag already has, which the general parser sees to.
        let is_duplicate = self.tape.attributes[first_attribute..].iter().any(|attribute| {
            let start = attribute.name_start as usize;
            input[start..start + attribute.name_length as usize] == *name
        });
        if is_duplicate {
            return false;
        }

        let range = name_start..self.offset;
        self.skip_whitespace();
        let has_value = self.consume(b'=');
        self.scan_attribute_value(tag, range, known_attribute_name_identity(name), has_value)
    }

    #[inline(always)]
    fn scan_attribute_value(
        &mut self,
        tag: TagId,
        name_range: std::ops::Range<usize>,
        known_name: usize,
        has_value: bool,
    ) -> bool {
        let input = self.input;
        let name_start = name_range.start;
        let name = &input[name_range];
        let (mut value_length, mut value_kind) = (0, FragmentStringKind::Ascii);
        let mut value_start = self.offset;
        if has_value {
            self.skip_whitespace();
            let quote = self.peek();
            if quote == u16::from(b'\'') || quote == u16::from(b'"') {
                self.offset += 1;
                value_start = self.offset;
                (value_length, value_kind) =
                    scan_string(&input[value_start..], CharacterReferenceContext::Attribute, |units| {
                        scan::quoted_attribute_value_run(units, quote as u8)
                    });
                self.offset += value_length;
                if !self.consume(quote as u8) {
                    return false;
                }
            } else {
                value_start = self.offset;
                (value_length, value_kind) = scan_string(
                    &input[value_start..],
                    CharacterReferenceContext::Attribute,
                    scan::unquoted_attribute_value_run,
                );
                self.offset += value_length;
                if value_length == 0 || !(is_tag_whitespace(self.peek()) || self.peek() == u16::from(b'>')) {
                    return false;
                }
            }
        }

        // NB: Other input types have insertion steps or children the fast path doesn't cover.
        let value_code_units = &input[value_start..value_start + value_length];
        if tag == tag_id!("input")
            && equals_ascii(name, b"type")
            && !equals_ascii(value_code_units, b"text")
            && !equals_ascii(value_code_units, b"checkbox")
        {
            return false;
        }

        self.tape.attributes.push(RustFfiHtmlFragmentAttribute {
            known_name,
            name_start: name_start as u32,
            name_length: name.len() as u32,
            value_start: value_start as u32,
            value_length: value_length as u32,
            value_kind,
        });
        true
    }

    /// Scans an attribute name of lowercase ASCII letters, digits and hyphens. Leave other names to the general parser.
    fn scan_attribute_name(&mut self) -> &'a [T] {
        let input = self.input;
        let start = self.offset;
        while matches!(self.peek(), 0x61..=0x7A | 0x30..=0x39 | 0x2D) {
            self.offset += 1;
        }
        &input[start..self.offset]
    }

    fn tag_name(&self, tag: TagId) -> usize {
        #[cfg(not(test))]
        {
            self.tag_names[tag.index()]
        }
        // NB: There are no fly strings in the standalone tests, which get the tag id in place of one.
        #[cfg(test)]
        {
            tag.index()
        }
    }

    /// The tag slot of `tag`, which is the next one if the fragment has had no element with this tag yet.
    // OPTIMIZATION: The host finds what it needs to make an element once for each tag slot, and then for each element
    //               takes it by its slot, without looking for it.
    fn tag_slot(&mut self, tag: TagId) -> u8 {
        let index = tag.index();
        if self.tape.tag_slots[index] == 0 {
            let tag_name = self.tag_name(tag);
            self.tape.tags.push(ScannedTag {
                tag,
                first_attributes: None,
            });
            self.tape.tag_names.push(tag_name);
            // NB: There are fewer supported tags than a byte holds.
            self.tape.tag_slots[index] = self.tape.tags.len() as u8;
        }
        self.tape.tag_slots[index] - 1
    }

    /// The code unit at the offset, or U+0000 NULL at the end of the input. Nothing the scanner takes has a NULL in it.
    fn peek(&self) -> u16 {
        self.input.get(self.offset).map_or(0, |&code_unit| code_unit.into())
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self
            .input
            .get(self.offset)
            .is_none_or(|&unit| unit.into() != u16::from(byte))
        {
            return false;
        }
        self.offset += 1;
        true
    }

    fn skip_whitespace(&mut self) {
        while is_tag_whitespace(self.peek()) {
            self.offset += 1;
        }
    }
}

fn known_attribute_name_identity<T: CodeUnit>(name: &[T]) -> usize {
    #[cfg(not(test))]
    {
        scan::ascii_name_bytes(name, &mut [0; 32])
            .and_then(known_attribute_name)
            .map_or(0, |name| name.raw_identity())
    }
    // NB: There are no fly strings in the standalone tests, which only tell known names from other names.
    #[cfg(test)]
    {
        usize::from(
            scan::ascii_name_bytes(name, &mut [0; 32])
                .and_then(known_attribute_name)
                .is_some(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::RustFfiHtmlFragmentOperationKind::*;
    use super::*;

    /// What the scanner makes of `input`, in tree order with the matching end tags, or `None` if it turns the input down.
    fn scan_to_text<T: CodeUnit>(input: &[T]) -> Option<String> {
        let mut tape = RustHtmlFragmentTape::default();
        if !scan(input, &mut tape) {
            return None;
        }
        let text_of = |start: u32, length: u32, kind: FragmentStringKind| {
            let view = T::view(&input[start as usize..(start + length) as usize]);
            let code_units = match kind {
                FragmentStringKind::WithCharacterReferences(context) => {
                    crate::tokenizer::decode_character_references_in_view(view, context).unwrap()
                }
                _ => view.to_utf16(),
            };
            String::from_utf16(&code_units).unwrap()
        };
        let mut text = String::new();
        for operation in &tape.operations {
            match operation.kind {
                AppendElement { tag_slot, is_void } => {
                    text.push_str(if is_void { "void" } else { "open" });
                    text.push_str(&format!(" #{}", tape.tag_names[tag_slot as usize]));
                    let attributes = &tape.attributes[operation.start as usize..][..operation.length as usize];
                    for attribute in attributes {
                        text.push_str(&format!(
                            " {}{}={:?}{}",
                            text_of(attribute.name_start, attribute.name_length, FragmentStringKind::Ascii),
                            if attribute.known_name != 0 { "!" } else { "" },
                            text_of(attribute.value_start, attribute.value_length, attribute.value_kind),
                            if attribute.value_kind == FragmentStringKind::NonAscii {
                                "~"
                            } else {
                                ""
                            },
                        ));
                    }
                }
                AppendText(kind) => text.push_str(&format!(
                    "text {:?}{}",
                    text_of(operation.start, operation.length, kind),
                    if kind == FragmentStringKind::NonAscii { "~" } else { "" }
                )),
            }
            text.push('\n');
            for _ in 0..operation.close_count {
                text.push_str("close\n");
            }
        }
        Some(text)
    }

    fn scan_str(input: &str) -> Option<String> {
        let utf16: Vec<u16> = input.encode_utf16().collect();
        let from_utf16 = scan_to_text(&utf16);
        if let Some(latin1) = utf16
            .iter()
            .map(|&code_unit| u8::try_from(code_unit).ok())
            .collect::<Option<Vec<u8>>>()
        {
            assert_eq!(scan_to_text(&latin1), from_utf16, "Latin-1 and UTF-16 input scan alike");
        }
        from_utf16
    }

    fn accepts(input: &str) -> bool {
        scan_str(input).is_some()
    }

    #[test]
    fn elements_attributes_and_text_become_operations() {
        let div = tag_id!("div").index();
        let input = tag_id!("input").index();
        assert_eq!(
            scan_str("a<div class=\"x y\" data-id='7' hidden>caf\u{E9}<input type = \"checkbox\" /></div >").unwrap(),
            format!(
                "text \"a\"\nopen #{div} class!=\"x y\" data-id=\"7\" hidden!=\"\"\ntext \"caf\u{E9}\"~\n\
                 void #{input} type!=\"checkbox\"\nclose\n"
            )
        );
        assert_eq!(scan_str("").unwrap(), "");
        assert_eq!(scan_str("x > y").unwrap(), "text \"x > y\"\n");
    }

    #[test]
    fn nested_end_tags_need_no_operations() {
        let mut tape = RustHtmlFragmentTape::default();
        let markup = b"<div><span>one</span><i></i><br></div>two";
        assert!(scan(markup.as_slice(), &mut tape));
        assert_eq!(tape.operations.len(), 6);
        assert_eq!(
            tape.operations.iter().map(|op| op.close_count).collect::<Vec<_>>(),
            [0, 0, 1, 1, 1, 0]
        );
        let deepest = "<div>".repeat(MAX_OPEN_ELEMENTS) + "x" + &"</div>".repeat(MAX_OPEN_ELEMENTS);
        assert!(scan(deepest.as_bytes(), &mut tape));
        assert_eq!(tape.operations.len(), MAX_OPEN_ELEMENTS + 1);
        assert_eq!(tape.operations.last().unwrap().close_count as usize, MAX_OPEN_ELEMENTS);
    }

    #[test]
    fn each_tag_gets_one_slot_per_fragment() {
        let mut tape = RustHtmlFragmentTape::default();
        let slots = |tape: &RustHtmlFragmentTape| {
            tape.operations
                .iter()
                .filter_map(|operation| match operation.kind {
                    AppendElement { tag_slot, .. } => Some(tag_slot),
                    AppendText(_) => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(scan(b"<div><b></b><br></div><div><b></b></div>".as_slice(), &mut tape));
        assert_eq!(slots(&tape), [0, 1, 2, 0, 1]);
        assert_eq!(
            tape.tag_names,
            [tag_id!("div").index(), tag_id!("b").index(), tag_id!("br").index()]
        );
        assert!(!scan(b"<span><i>".as_slice(), &mut tape));
        assert!(scan(b"<i></i><div></div>".as_slice(), &mut tape));
        assert_eq!(slots(&tape), [0, 1]);
        assert_eq!(tape.tag_names, [tag_id!("i").index(), tag_id!("div").index()]);
    }

    #[test]
    fn identical_start_tags_share_attributes_within_one_scan() {
        let mut tape = RustHtmlFragmentTape::default();
        let markup = b"<div class='row'><input checked></div><div class='row'><input type='text'><input checked></div>";
        assert!(scan(markup.as_slice(), &mut tape));
        let attributes = |i: usize| {
            let operation = tape.operations[i];
            (operation.kind, operation.start, operation.length)
        };
        assert_eq!(attributes(0), attributes(2));
        assert_ne!(attributes(1), attributes(3));
        assert_eq!(attributes(1), attributes(4));
        assert_eq!(tape.attributes.len(), 3);
        assert!(scan(b"<div class='row'></div>".as_slice(), &mut tape));
        assert_eq!(tape.attributes.len(), 1);
        let row = scan_str("<div class='café'></div>").unwrap();
        assert_eq!(
            scan_str("<div class='café'></div><div  class='café'></div>").unwrap(),
            row.repeat(2)
        );
        assert!(!accepts("<div type='radio'></div><input type='radio'>"));
        assert!(!accepts("<a href='x'><a href='x'></a></a>"));
        assert!(!accepts("<input checked><input checked checked>"));
        assert!(!accepts("<input checked><input checked"));
    }

    #[test]
    fn repeated_attribute_names_with_different_values() {
        let first = "<input type='text' class='a' data-id='1'>";
        for second in [
            "<input type='checkbox' class='b' data-id='2'>",
            "<input type='checkbox' class='水' disabled>",
            "<input type='text'>",
            "<input type='text' classes='b' class='c'>",
            "<input type='text' class = 'd' hidden>",
            "<input type='text' class='a&amp;b'>",
        ] {
            assert_eq!(
                scan_str(&format!("{first}{second}")).unwrap(),
                scan_str(first).unwrap() + &scan_str(second).unwrap()
            );
        }
        for invalid in [
            "<input type='file'>",
            "<input type='checkbox' class='a' type='text'>",
            "<input type='text' class='a' id='b' id='c'>",
            "<input type='t&#101;xt' class='a'>",
            "<input type='text' class='a' is='custom-input'>",
            "<input type='text' class='a' data-id=",
        ] {
            assert!(!accepts(&format!("{first}{invalid}")), "{invalid}");
        }
    }

    #[test]
    fn text_of_a_newline_then_spaces_is_marked() {
        let marks = |input: &str| {
            let mut tape = RustHtmlFragmentTape::default();
            assert!(scan(input.as_bytes(), &mut tape), "{input:?}");
            tape.operations
                .iter()
                .filter_map(|operation| match operation.kind {
                    AppendText(kind) => Some((operation.length, kind == FragmentStringKind::NewlineThenSpaces)),
                    AppendElement { .. } => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(marks("\n  <br>\n"), [(3, true), (1, true)]);
        assert_eq!(marks("\n  x<br> \n<br>\n\n"), [(4, false), (2, false), (2, false)]);
        assert_eq!(scan_str("\n  caf\u{E9}").unwrap(), "text \"\\n  caf\u{E9}\"~\n");
        for spaces in [14, 15, 16, 17, 31, 32, 33, 40] {
            let indent = format!("\n{}", " ".repeat(spaces));
            let length = indent.len() as u32;
            assert_eq!(
                marks(&format!("{indent}<br>{indent}")),
                [(length, true), (length, true)]
            );
            assert_eq!(marks(&format!("{indent}x<br>")), [(length + 1, false)]);
            assert_eq!(
                scan_str(&format!("<b>{indent}</b>")).unwrap(),
                format!("open #{}\ntext {indent:?}\nclose\n", tag_id!("b").index())
            );
        }
    }

    #[test]
    fn markup_the_tree_builder_takes_as_written_is_accepted() {
        for input in [
            "<br>",
            "<br/>",
            "<input>",
            "<li><ul><li></li></ul></li>",
            "<a><b></b></a><a></a>",
            "<div title='a<b>\"'></div>",
            "<div\n\tclass=''\x0C></div\n>",
        ] {
            assert!(accepts(input), "{input:?}");
        }
    }

    #[test]
    fn markup_for_the_general_parser_is_turned_down() {
        for input in [
            "a &amp;\rb",
            "a\rb",
            "a\0b",
            "<p>x</p>",
            "<my-element></my-element>",
            "<DiV></DiB>",
            "<div>",
            "</div>",
            "<div></span>",
            "<div></di>",
            "<div></divx>",
            "<div></div",
            "<div/>",
            "</br>",
            "<div",
            "<div class='a",
            "<div class=></div>",
            "<div Class='a'></div>",
            "<div class='a' class='b'></div>",
            "<div class='a&amp;\0b'></div>",
            "<div class='a\rb'></div>",
            "<div is='x'></div>",
            "<a><b><a></a></b></a>",
            "<button><button></button></button>",
            "<li><li></li></li>",
            "<ul><li><b><li></li></b></li></ul>",
            "<input type='radio'>",
            "<input type>",
            "<!-- comment -->",
        ] {
            assert!(!accepts(input), "{input:?}");
        }
        let too_deep = "<div>".repeat(MAX_OPEN_ELEMENTS + 1) + &"</div>".repeat(MAX_OPEN_ELEMENTS + 1);
        assert!(!accepts(&too_deep));
        assert!(accepts(&too_deep["<div>".len()..too_deep.len() - "</div>".len()]));
    }

    #[test]
    fn character_references_keep_their_context_and_text_node() {
        let div = tag_id!("div").index();
        assert_eq!(
            scan_str("<div title='&notit;' data-id=&#65;>a &notit; &lt;b&gt;&#x1f600;&amp;z</div>").unwrap(),
            format!("open #{div} title!=\"&notit;\" data-id=\"A\"\ntext \"a ¬it; <b>😀&z\"\nclose\n")
        );
        assert_eq!(scan_str("a &amp; b&#65;").unwrap(), "text \"a & bA\"\n");
        assert_eq!(scan_str("水 &bogus; &").unwrap(), "text \"水 &bogus; &\"\n");
        assert_eq!(scan_str("\n   &lt;").unwrap(), "text \"\\n   <\"\n");
    }

    #[test]
    fn unquoted_attribute_values_end_at_whitespace_or_a_greater_than_sign() {
        for space in [" ", "\n", "\t", "\u{c}"] {
            let markup = format!("<a href=/path/?q=1{space}title=水>link</a>");
            assert_eq!(
                scan_str(&markup).unwrap(),
                scan_str("<a href='/path/?q=1' title='水'>link</a>").unwrap()
            );
        }
        for (markup, quoted) in [
            ("<input value=x/>", "<input value='x/'>"),
            ("<input type=checkbox checked>", "<input type='checkbox' checked>"),
            (
                "<div class=a></div><div class=b></div>",
                "<div class='a'></div><div class='b'></div>",
            ),
        ] {
            assert_eq!(scan_str(markup).unwrap(), scan_str(quoted).unwrap());
        }
        for markup in [
            "<input type=text/>",
            "<input type=file>",
            "<div class=x\ry></div>",
            "<div class=x\0y></div>",
            "<input value=x",
        ] {
            assert!(!accepts(markup), "{markup:?}");
        }
    }

    #[test]
    fn tag_names_match_in_any_ascii_case() {
        for (mixed, lowercase) in [
            ("<DIV></div>", "<div></div>"),
            ("<sPaN>x</SPAN>", "<span>x</span>"),
            (
                "<UL><lI><InPuT type='text'><BR></LI></Ul>",
                "<ul><li><input type='text'><br></li></ul>",
            ),
            ("<SeCtIoN>水</sEcTiOn>", "<section>水</section>"),
        ] {
            assert_eq!(scan_str(mixed).unwrap(), scan_str(lowercase).unwrap());
        }
        assert!(!accepts("<A><a></a></A>"));
        assert!(!accepts("<div class='x'></div><DIV CLASS='x'></DIV>"));
        assert!(!accepts("<D\u{149}V></div>"));
        assert!(!accepts("<div></D\u{149}V>"));
    }

    #[test]
    fn supported_tag_names_end_at_a_delimiter() {
        for name in ["s", "span", "strong", "strike", "i", "a", "article", "aside"] {
            for space in ["", " ", "\t", "\n", "\u{c}"] {
                assert!(accepts(&format!("<{name}{space}></{name}>")));
            }
            for suffix in ["0", "x", "-a", "É", "字"] {
                assert!(!accepts(&format!("<{name}{suffix}></{name}{suffix}>")));
            }
            assert!(!accepts(&format!("<{name}")));
        }
        assert!(accepts("<br/>"));
        assert!(!accepts("<bravo/>"));
    }

    #[test]
    fn end_tags_match_their_start_tags_wherever_they_are() {
        // NB: The names are compared a word at a time when there is a word of input after both, and otherwise one
        //     code unit at a time, so each name is tried both with and without more input after it.
        for name in ["b", "li", "nav", "span", "small", "strike", "section"] {
            for padding in ["", "x", "xxxxxxxx"] {
                let uppercase = name.to_ascii_uppercase();
                assert!(accepts(&format!("<{name}></{uppercase}>{padding}")));
                assert!(accepts(&format!("<{uppercase}></{name} >{padding}")));
                assert!(accepts(&format!("<{name}></{name}>{padding}")), "{name:?} {padding:?}");
                assert!(accepts(&format!("<{name}>x</{name}>{padding}")), "{name:?} {padding:?}");
                for position in 0..name.len() {
                    let mut other = name.as_bytes().to_vec();
                    other[position] = if other[position] == b'x' { b'y' } else { b'x' };
                    let other = String::from_utf8(other).unwrap();
                    assert!(!accepts(&format!("<{name}></{other}>{padding}")), "{name:?} {other:?}");
                }
            }
        }
    }

    #[test]
    fn surrogates_are_taken_in_pairs_only() {
        let code_units = |text: &str, surrogate: &[u16]| {
            let mut code_units: Vec<u16> = text.encode_utf16().collect();
            let offset = code_units
                .iter()
                .position(|&code_unit| code_unit == u16::from(b'?'))
                .unwrap();
            code_units.splice(offset..offset + 1, surrogate.iter().copied());
            code_units
        };
        for text in ["a?b", "<div title='a?b'></div>"] {
            assert!(scan_to_text(&code_units(text, &[0xD83D, 0xDE00])).is_some());
            assert!(scan_to_text(&code_units(text, &[0xD83D])).is_none());
            assert!(scan_to_text(&code_units(text, &[0xDE00])).is_none());
            assert!(scan_to_text(&code_units(text, &[0xDE00, 0xD83D])).is_none());
        }
        assert_eq!(
            scan_to_text(&code_units("?", &[0xD83D, 0xDE00])).unwrap(),
            "text \"\u{1F600}\"~\n"
        );
    }
}
