/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::code_units::CodeUnits;
use crate::code_units::InputRun;
use crate::code_units::contains_non_whitespace;
use crate::known_names::attribute_name;
use crate::known_names::tag_id;
use crate::known_names::tag_name;
use crate::token::AttributeList;
use crate::token::HtmlName;
use crate::token::KnownName;
use crate::token::TagId;
use crate::token::TagSet;
use crate::token::Token;
use crate::token::TokenPayload;
use crate::token::TokenType;
use crate::token::tag_name_is_one_of;
use crate::token::tag_set;
use crate::tokenizer::HtmlTokenizer;
use crate::tokenizer::State;
use ak::Utf16View;
use std::collections::HashMap;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ops::Deref;
use std::ops::DerefMut;
use std::ptr::NonNull;
use std::ptr::addr_of_mut;

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RustFfiHtmlNamespace {
    Html = 0,
    MathMl = 1,
    Svg = 2,
    Other = 3,
}

const HTML_PARSER_DEBUG: bool = false;

/// https://dom.spec.whatwg.org/#concept-document-mode
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuirksMode {
    No,
    Limited,
    Yes,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RustFfiHtmlShadowRootMode {
    Open = 0,
    Closed = 1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RustFfiHtmlSlotAssignmentMode {
    Named = 0,
    Manual = 1,
}

pub struct DeclarativeShadowRootInit {
    pub host: TreeNode,
    pub mode: RustFfiHtmlShadowRootMode,
    pub slot_assignment: RustFfiHtmlSlotAssignmentMode,
    pub clonable: bool,
    pub serializable: bool,
    pub delegates_focus: bool,
    pub keep_custom_element_registry_null: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RustFfiHtmlAttributeNamespace {
    None = 0,
    XLink = 1,
    Xml = 2,
    Xmlns = 3,
    Other = 4,
}

/// A node of the tree under construction, which the functions of a [`TreeHost`] take and give.
///
/// This is opaque to the tree builder, which only holds it on the stack, where it keeps the node alive, or in the state
/// whose nodes TreeConstruction::visit_nodes() visits.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub struct TreeNode {
    // NB: NonNull makes the node neither Send nor Sync.
    address: NonNull<c_void>,
}

impl TreeNode {
    /// # Safety
    ///
    /// `address` must be what the functions of the [`TreeHost`] that the node is for take a node to be, for as long as
    /// the node is held as its documentation says.
    #[inline(always)]
    pub unsafe fn from_address(address: NonNull<c_void>) -> Self {
        Self { address }
    }

    #[inline(always)]
    pub fn address(self) -> NonNull<c_void> {
        self.address
    }
}

/// The parser that a tree builder runs for, as the functions of its [`TreeHost`] know it.
///
/// There is one for each run, which can be neither copied nor cloned. So a function that takes it by `&mut` is the only
/// one that uses the parser's run, and one that takes it by `&` only reads.
pub struct HostParser<'run> {
    context: NonNull<c_void>,
    marker: PhantomData<&'run mut ()>,
}

impl HostParser<'_> {
    /// # Safety
    ///
    /// `context` must be what the functions of the [`TreeHost`] that this is passed to take it to be, which nothing else
    /// uses for as long as this lives.
    pub unsafe fn new(context: NonNull<c_void>) -> Self {
        Self {
            context,
            marker: PhantomData,
        }
    }

    #[inline(always)]
    pub fn context(&self) -> NonNull<c_void> {
        self.context
    }
}

/// Text to insert into the tree. Only the tree builder makes it, so what it says of its code units holds.
#[derive(Clone, Copy)]
pub struct TreeText<'a> {
    text: Utf16View<'a>,
    is_ascii: bool,
}

impl<'a> TreeText<'a> {
    pub fn text(self) -> Utf16View<'a> {
        self.text
    }

    /// Whether every code unit of the text is known to be ASCII.
    pub fn is_ascii(self) -> bool {
        self.is_ascii
    }
}

/// An attribute of a token, as an element is made of it.
pub struct TreeAttribute<'a> {
    pub local_name: HtmlName,
    pub prefix: Option<Utf16View<'a>>,
    pub namespace_: RustFfiHtmlAttributeNamespace,
    pub value: Utf16View<'a>,
}

/// What "create an element for the token" takes of the token and of the parser.
pub struct ElementForToken<'a> {
    pub intended_parent: TreeNode,
    pub namespace_: RustFfiHtmlNamespace,
    /// The namespace, if `namespace_` is Other and there is one.
    pub namespace_uri: Option<&'a [u16]>,
    pub local_name: &'a HtmlName,
    pub attributes: &'a [TreeAttribute<'a>],
    pub had_duplicate_attribute: bool,
    pub form_element: Option<TreeNode>,
    pub parsing_template_contents: bool,
}

/// What the tree builder needs of the DOM it builds into, and of the HTML parser it runs for.
///
/// Any function that creates or inserts nodes can run script, which can run the parser again, so the tree builder holds
/// no reference into its state across a call.
/// NB: These are function pointers rather than a trait that the tree builder is generic over, so that the tree builder
///     is compiled here, where the tokenizer and the state it calls into can be inlined into it.
pub struct TreeHost {
    pub document_node: fn(&HostParser<'_>) -> TreeNode,
    pub document_html_element: fn(&HostParser<'_>) -> Option<TreeNode>,
    pub set_document_quirks_mode: fn(&mut HostParser<'_>, mode: QuirksMode),
    pub document_is_iframe_srcdoc_document: fn(&HostParser<'_>) -> bool,
    pub create_document_type:
        fn(&mut HostParser<'_>, name: Utf16View<'_>, public_id: Utf16View<'_>, system_id: Utf16View<'_>) -> TreeNode,
    pub create_comment: fn(&mut HostParser<'_>, data: Utf16View<'_>) -> TreeNode,
    pub create_processing_instruction: fn(&mut HostParser<'_>, target: Utf16View<'_>, data: Utf16View<'_>) -> TreeNode,
    pub insert_text: fn(&mut HostParser<'_>, location: AdjustedInsertionLocation, text: TreeText<'_>),
    pub add_missing_attribute: fn(&mut HostParser<'_>, element: TreeNode, local_name: &HtmlName, value: Utf16View<'_>),
    pub remove_node: fn(&mut HostParser<'_>, node: TreeNode),
    pub handle_element_popped: fn(&mut HostParser<'_>, element: TreeNode),
    pub set_script_source_line: fn(&mut HostParser<'_>, element: TreeNode, source_line_number: usize),
    pub mark_script_already_started: fn(&mut HostParser<'_>, element: TreeNode),
    pub parent_node: fn(&HostParser<'_>, node: TreeNode) -> Option<TreeNode>,
    pub element_cannot_be_inserted: fn(&HostParser<'_>, target_parent: TreeNode, element: TreeNode) -> bool,
    pub node_index: fn(&HostParser<'_>, node: TreeNode) -> usize,
    pub create_element: fn(&mut HostParser<'_>, ElementForToken<'_>) -> TreeNode,
    pub append_child: fn(&mut HostParser<'_>, parent: TreeNode, child: TreeNode),
    pub insert_node: fn(
        &mut HostParser<'_>,
        location: AdjustedInsertionLocation,
        child: TreeNode,
        queue_custom_element_reactions: bool,
    ),
    pub reinsert_last_node: fn(&mut HostParser<'_>, location: AdjustedInsertionLocation, last_node: TreeNode),
    pub move_all_children: fn(&mut HostParser<'_>, from: TreeNode, to: TreeNode),
    pub template_content: fn(&mut HostParser<'_>, element: TreeNode) -> TreeNode,
    pub attach_declarative_shadow_root: fn(&mut HostParser<'_>, DeclarativeShadowRootInit) -> Option<TreeNode>,
    pub is_shadow_host: fn(&HostParser<'_>, node: TreeNode) -> bool,
    pub sanitizer_action: fn(&HostParser<'_>, element: TreeNode) -> SanitizerAction,
    pub sanitizer_allows_processing_instruction_target: fn(&HostParser<'_>, target: Utf16View<'_>) -> bool,
    pub child_at_index: fn(&HostParser<'_>, parent: TreeNode, index: usize) -> Option<TreeNode>,
    pub declarative_shadow_root_attributes: fn(&HostParser<'_>, element: TreeNode) -> u32,
    pub set_script_text_from_parser: fn(&mut HostParser<'_>, element: TreeNode),
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-action
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SanitizerAction {
    Keep,
    Remove,
    ReplaceWithChildren,
}

// NB: Bit flags returned by TreeHost::declarative_shadow_root_attributes.
const SHADOW_ROOT_MODE_OPEN: u32 = 1;
const SHADOW_ROOT_MODE_CLOSED: u32 = 1 << 1;
const SHADOW_ROOT_DELEGATES_FOCUS: u32 = 1 << 2;
const SHADOW_ROOT_SERIALIZABLE: u32 = 1 << 3;
const SHADOW_ROOT_SLOT_ASSIGNMENT_MANUAL: u32 = 1 << 4;
const SHADOW_ROOT_CLONABLE: u32 = 1 << 5;
const SHADOW_ROOT_CUSTOM_ELEMENT_REGISTRY: u32 = 1 << 6;

// NB: An insertion location whose reference child is stored as a node, so that it stays valid while nodes are inserted
//     before it.
#[derive(Clone, Copy, Debug)]
struct RedirectedInsertionLocation {
    parent: TreeNode,
    reference_child: Option<TreeNode>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InsertionMode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTemplate,
    InTableText,
    InTable,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InFrameset,
    AfterFrameset,
    AfterBody,
    AfterAfterBody,
    AfterAfterFrameset,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OwnedAttribute {
    local_name: HtmlName,
    prefix: Option<CodeUnits>,
    namespace_: RustFfiHtmlAttributeNamespace,
    value: CodeUnits,
}

/// The attributes a tag token had, kept for as long as an element made of it can be made again. Every copy shares
/// them, and a tag without attributes keeps nothing.
#[derive(Clone, Debug, Default)]
struct OwnedAttributes(Option<std::rc::Rc<[OwnedAttribute]>>);

impl From<Vec<OwnedAttribute>> for OwnedAttributes {
    fn from(attributes: Vec<OwnedAttribute>) -> Self {
        Self((!attributes.is_empty()).then(|| attributes.into()))
    }
}

impl std::ops::Deref for OwnedAttributes {
    type Target = [OwnedAttribute];

    fn deref(&self) -> &[OwnedAttribute] {
        self.0.as_deref().unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
struct StackNode {
    handle: TreeNode,
    local_name: HtmlName,
    namespace_: RustFfiHtmlNamespace,
    namespace_uri: Option<Vec<u16>>,
    attributes: OwnedAttributes,
    template_content: Option<TreeNode>,
    /// Whether the element may be what a URL's fragment indicates, see may_be_an_indicated_element().
    may_be_indicated: bool,
}

fn requires_element_popped_callback(node: &StackNode) -> bool {
    tag_name_is_one_of!(node.local_name, "style")
        || (node.namespace_ == RustFfiHtmlNamespace::Html
            && tag_name_is_one_of!(node.local_name, "option", "video", "audio"))
        || node.may_be_indicated
}

/// Whether an element made again of a formatting element whose attributes are `attributes` may be what a URL's fragment
/// indicates, see may_be_an_indicated_element().
fn owned_attributes_may_be_indicated(local_name: &HtmlName, attributes: &OwnedAttributes) -> bool {
    let is_a = tag_name_is_one_of!(local_name, "a");
    attributes
        .iter()
        .any(|attribute| attribute.local_name.equals("id") || (is_a && attribute.local_name.equals("name")))
}

/// Whether an element made of `token` may be what a URL's fragment indicates, by its ID or, for an a element, by its
/// name, so that popping it may let the internal resource links of its document stop blocking rendering.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#find-a-potential-indicated-element
fn may_be_an_indicated_element(token: &Token, namespace_: RustFfiHtmlNamespace, local_name: &HtmlName) -> bool {
    let TokenPayload::Tag { attributes, .. } = &token.payload else {
        return false;
    };
    let is_a = namespace_ == RustFfiHtmlNamespace::Html && tag_name_is_one_of!(local_name, "a");
    attributes
        .iter()
        .any(|attribute| attribute.local_name.equals("id") || (is_a && attribute.local_name.equals("name")))
}

trait HtmlNameMatcher {
    fn matches(&self, name: &HtmlName) -> bool;
}

impl HtmlNameMatcher for str {
    fn matches(&self, name: &HtmlName) -> bool {
        name.equals(self)
    }
}

impl HtmlNameMatcher for &str {
    fn matches(&self, name: &HtmlName) -> bool {
        name.equals(self)
    }
}

impl HtmlNameMatcher for HtmlName {
    fn matches(&self, name: &HtmlName) -> bool {
        self == name
    }
}

impl HtmlNameMatcher for &HtmlName {
    fn matches(&self, name: &HtmlName) -> bool {
        *self == name
    }
}

impl HtmlNameMatcher for KnownName {
    fn matches(&self, name: &HtmlName) -> bool {
        name == self
    }
}

/// Where a node is inserted: before the child of `parent` at `offset`, or after its last child if that is
/// APPEND_CHILD_OFFSET.
#[derive(Clone, Copy, Debug)]
pub struct AdjustedInsertionLocation {
    pub parent: TreeNode,
    pub offset: usize,
}

/// The offset of an insertion location that appends to the children of its parent.
pub const APPEND_CHILD_OFFSET: usize = usize::MAX;

const MAX_NESTING_DEPTH: usize = 512;

struct FragmentParsingContext {
    root: TreeNode,
    root_insertion_target: TreeNode,
    context_element: StackNode,
    document_quirks_mode: QuirksMode,
    allow_declarative_shadow_roots: bool,
    form_element: Option<TreeNode>,
}

#[derive(Clone, Debug)]
struct ActiveFormattingElement {
    /// NB: Only a marker has none.
    handle: Option<TreeNode>,
    local_name: HtmlName,
    attributes: OwnedAttributes,
    is_marker: bool,
}

impl ActiveFormattingElement {
    fn node(&self) -> TreeNode {
        self.handle.expect("the entry is not a marker")
    }
}

const QUIRKS_PUBLIC_IDS: &[&str] = &[
    "+//Silmaril//dtd html Pro v0r11 19970101//",
    "-//AS//DTD HTML 3.0 asWedit + extensions//",
    "-//AdvaSoft Ltd//DTD HTML 3.0 asWedit + extensions//",
    "-//IETF//DTD HTML 2.0 Level 1//",
    "-//IETF//DTD HTML 2.0 Level 2//",
    "-//IETF//DTD HTML 2.0 Strict Level 1//",
    "-//IETF//DTD HTML 2.0 Strict Level 2//",
    "-//IETF//DTD HTML 2.0 Strict//",
    "-//IETF//DTD HTML 2.0//",
    "-//IETF//DTD HTML 2.1E//",
    "-//IETF//DTD HTML 3.0//",
    "-//IETF//DTD HTML 3.2 Final//",
    "-//IETF//DTD HTML 3.2//",
    "-//IETF//DTD HTML 3//",
    "-//IETF//DTD HTML Level 0//",
    "-//IETF//DTD HTML Level 1//",
    "-//IETF//DTD HTML Level 2//",
    "-//IETF//DTD HTML Level 3//",
    "-//IETF//DTD HTML Strict Level 0//",
    "-//IETF//DTD HTML Strict Level 1//",
    "-//IETF//DTD HTML Strict Level 2//",
    "-//IETF//DTD HTML Strict Level 3//",
    "-//IETF//DTD HTML Strict//",
    "-//IETF//DTD HTML//",
    "-//Metrius//DTD Metrius Presentational//",
    "-//Microsoft//DTD Internet Explorer 2.0 HTML Strict//",
    "-//Microsoft//DTD Internet Explorer 2.0 HTML//",
    "-//Microsoft//DTD Internet Explorer 2.0 Tables//",
    "-//Microsoft//DTD Internet Explorer 3.0 HTML Strict//",
    "-//Microsoft//DTD Internet Explorer 3.0 HTML//",
    "-//Microsoft//DTD Internet Explorer 3.0 Tables//",
    "-//Netscape Comm. Corp.//DTD HTML//",
    "-//Netscape Comm. Corp.//DTD Strict HTML//",
    "-//O'Reilly and Associates//DTD HTML 2.0//",
    "-//O'Reilly and Associates//DTD HTML Extended 1.0//",
    "-//O'Reilly and Associates//DTD HTML Extended Relaxed 1.0//",
    "-//SQ//DTD HTML 2.0 HoTMetaL + extensions//",
    "-//SoftQuad Software//DTD HoTMetaL PRO 6.0::19990601::extensions to HTML 4.0//",
    "-//SoftQuad//DTD HoTMetaL PRO 4.0::19971010::extensions to HTML 4.0//",
    "-//Spyglass//DTD HTML 2.0 Extended//",
    "-//Sun Microsystems Corp.//DTD HotJava HTML//",
    "-//Sun Microsystems Corp.//DTD HotJava Strict HTML//",
    "-//W3C//DTD HTML 3 1995-03-24//",
    "-//W3C//DTD HTML 3.2 Draft//",
    "-//W3C//DTD HTML 3.2 Final//",
    "-//W3C//DTD HTML 3.2//",
    "-//W3C//DTD HTML 3.2S Draft//",
    "-//W3C//DTD HTML 4.0 Frameset//",
    "-//W3C//DTD HTML 4.0 Transitional//",
    "-//W3C//DTD HTML Experimental 19960712//",
    "-//W3C//DTD HTML Experimental 970421//",
    "-//W3C//DTD W3 HTML//",
    "-//W3O//DTD W3 HTML 3.0//",
    "-//WebTechs//DTD Mozilla HTML 2.0//",
    "-//WebTechs//DTD Mozilla HTML//",
];

struct ParserState {
    stack_of_open_elements: Vec<StackNode>,
    list_of_active_formatting_elements: Vec<ActiveFormattingElement>,
    stack_of_template_insertion_modes: Vec<InsertionMode>,
    insertion_mode: InsertionMode,
    original_insertion_mode: InsertionMode,
    document_quirks_mode: QuirksMode,
    head_element: Option<TreeNode>,
    form_element: Option<TreeNode>,
    parsing_fragment: bool,
    root_insertion_target: Option<TreeNode>,
    context_element: Option<StackNode>,
    allow_declarative_shadow_roots: bool,
    scripting_enabled: bool,
    next_line_feed_can_be_ignored: bool,
    pending_text: PendingText,
    /// NB: Empty. This keeps the allocation for the attributes of the next element.
    attribute_buffer: Vec<TreeAttribute<'static>>,
    pending_table_text: Vec<u32>,
    pending_table_text_contains_non_whitespace: bool,
    pending_script: Option<TreeNode>,
    pending_svg_script: Option<TreeNode>,
    pending_meta_element: Option<TreeNode>,
    // https://html.spec.whatwg.org/multipage/parsing.html#stop-parsing
    // NB: The parser stops parsing once this run returns, see TreeConstruction::take_stop_parsing_request().
    stop_parsing_requested: bool,
    parser_pause_requested: bool,
    foster_parenting_enabled: bool,
    frameset_ok: bool,
    // https://html.spec.whatwg.org/multipage/parsing.html#parser-sanitizer-configuration
    // NB: The configuration itself lives on the C++ side. These record whether it is non-null and whether it allows
    //     comments.
    sanitizing: bool,
    sanitizer_allows_comments: bool,
    // https://html.spec.whatwg.org/multipage/parsing.html#insertion-target-redirection-map
    // NB: The entry for the root element of the HTML fragment parsing algorithm is represented by root_insertion_target.
    insertion_target_redirection_map: HashMap<TreeNode, RedirectedInsertionLocation>,
}

impl ParserState {
    fn new() -> Self {
        Self {
            stack_of_open_elements: Vec::new(),
            list_of_active_formatting_elements: Vec::new(),
            stack_of_template_insertion_modes: Vec::new(),
            insertion_mode: InsertionMode::Initial,
            original_insertion_mode: InsertionMode::Initial,
            document_quirks_mode: QuirksMode::No,
            head_element: None,
            form_element: None,
            parsing_fragment: false,
            root_insertion_target: None,
            context_element: None,
            allow_declarative_shadow_roots: false,
            scripting_enabled: true,
            next_line_feed_can_be_ignored: false,
            pending_text: PendingText::default(),
            attribute_buffer: Vec::new(),
            pending_table_text: Vec::new(),
            pending_table_text_contains_non_whitespace: false,
            pending_script: None,
            pending_svg_script: None,
            pending_meta_element: None,
            stop_parsing_requested: false,
            parser_pause_requested: false,
            foster_parenting_enabled: false,
            frameset_ok: true,
            sanitizing: false,
            sanitizer_allows_comments: false,
            insertion_target_redirection_map: HashMap::new(),
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
    fn begin_fragment(&mut self, fragment_context: FragmentParsingContext) {
        let context_namespace = fragment_context.context_element.namespace_;
        let context_local_name = fragment_context.context_element.local_name.clone();
        *self = Self::new();
        self.parsing_fragment = true;
        self.root_insertion_target = Some(fragment_context.root_insertion_target);
        self.document_quirks_mode = fragment_context.document_quirks_mode;
        self.allow_declarative_shadow_roots = fragment_context.allow_declarative_shadow_roots;
        self.context_element = Some(fragment_context.context_element);

        // 13. Set up the HTML parser's stack of open elements so that it contains just the single element root.
        self.stack_of_open_elements.push(StackNode {
            handle: fragment_context.root,
            local_name: HtmlName::from_utf8("html"),
            namespace_: RustFfiHtmlNamespace::Html,
            namespace_uri: None,
            attributes: OwnedAttributes::default(),
            template_content: None,
            may_be_indicated: false,
        });
        self.form_element = fragment_context.form_element;
        // 16. If context is a template element, then push "in template" onto the stack of template insertion modes
        //     so that it is the new current template insertion mode.
        if context_namespace == RustFfiHtmlNamespace::Html && context_local_name == tag_name!("template") {
            self.stack_of_template_insertion_modes.push(InsertionMode::InTemplate);
        }
        // 17. Create a start tag token whose name is the local name of context and whose attributes are the attributes
        //     of context.
        //     Let this start tag token be the start tag token of context; e.g. for the purposes of determining if it is
        //     an HTML integration point.
        // NB: The synthetic context token is represented by ParserState::context_element.

        // 18. Reset the parser's insertion mode appropriately.
        self.reset_the_insertion_mode_appropriately();
        self.original_insertion_mode = self.insertion_mode;
    }

    fn visit_nodes(&self, visit: &mut dyn FnMut(TreeNode)) {
        for node in self.stack_of_open_elements.iter().chain(&self.context_element) {
            visit(node.handle);
            if let Some(template_content) = node.template_content {
                visit(template_content);
            }
        }

        for (element, location) in &self.insertion_target_redirection_map {
            visit(*element);
            visit(location.parent);
            if let Some(reference_child) = location.reference_child {
                visit(reference_child);
            }
        }

        let formatting_elements = self.list_of_active_formatting_elements.iter().map(|entry| entry.handle);
        let other_nodes = [
            self.head_element,
            self.form_element,
            self.root_insertion_target,
            self.pending_script,
            self.pending_svg_script,
            self.pending_meta_element,
        ];
        for node in formatting_elements.chain(other_nodes).flatten() {
            visit(node);
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#reset-the-insertion-mode-appropriately
    fn reset_the_insertion_mode_appropriately(&mut self) {
        let mut last = false;

        for index in (0..self.stack_of_open_elements.len()).rev() {
            if index == 0 {
                last = true;
            }

            let node = if last && self.parsing_fragment {
                self.context_element
                    .as_ref()
                    .unwrap_or(&self.stack_of_open_elements[index])
            } else {
                &self.stack_of_open_elements[index]
            };

            if node.namespace_ == RustFfiHtmlNamespace::Html {
                if !last && tag_name_is_one_of!(node.local_name, "td", "th") {
                    self.insertion_mode = InsertionMode::InCell;
                    return;
                }

                if node.local_name == tag_name!("tr") {
                    self.insertion_mode = InsertionMode::InRow;
                    return;
                }

                if tag_name_is_one_of!(node.local_name, "tbody", "thead", "tfoot") {
                    self.insertion_mode = InsertionMode::InTableBody;
                    return;
                }

                if node.local_name == tag_name!("caption") {
                    self.insertion_mode = InsertionMode::InCaption;
                    return;
                }

                if node.local_name == tag_name!("colgroup") {
                    self.insertion_mode = InsertionMode::InColumnGroup;
                    return;
                }

                if node.local_name == tag_name!("table") {
                    self.insertion_mode = InsertionMode::InTable;
                    return;
                }

                if node.local_name == tag_name!("template") {
                    self.insertion_mode = self
                        .stack_of_template_insertion_modes
                        .last()
                        .copied()
                        .unwrap_or(InsertionMode::InTemplate);
                    return;
                }

                if !last && node.local_name == tag_name!("head") {
                    self.insertion_mode = InsertionMode::InHead;
                    return;
                }

                if node.local_name == tag_name!("body") {
                    self.insertion_mode = InsertionMode::InBody;
                    return;
                }

                if node.local_name == tag_name!("frameset") {
                    self.insertion_mode = InsertionMode::InFrameset;
                    return;
                }

                if node.local_name == tag_name!("html") {
                    if self.head_element.is_none() {
                        self.insertion_mode = InsertionMode::BeforeHead;
                    } else {
                        self.insertion_mode = InsertionMode::AfterHead;
                    }
                    return;
                }
            }

            if last {
                self.insertion_mode = InsertionMode::InBody;
                return;
            }
        }
    }
}

struct TreeBuilder<'run> {
    dom: &'static TreeHost,
    tokenizer: NonNull<HtmlTokenizer>,
    host: HostParser<'run>,
    state: NonNull<ParserState>,
}

impl Deref for TreeBuilder<'_> {
    type Target = ParserState;

    fn deref(&self) -> &Self::Target {
        // SAFETY: TreeBuilder is only constructed with a ParserState pointer owned by the
        // C++ HTMLParser handle, and the handle outlives each parser run.
        unsafe { self.state.as_ref() }
    }
}

impl DerefMut for TreeBuilder<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: TreeBuilder is only constructed with a ParserState pointer owned by the
        // C++ HTMLParser handle, and the handle outlives each parser run.
        unsafe { self.state.as_mut() }
    }
}

impl<'run> TreeBuilder<'run> {
    fn new(
        dom: &'static TreeHost,
        tokenizer: NonNull<HtmlTokenizer>,
        host: HostParser<'run>,
        state: NonNull<ParserState>,
    ) -> Self {
        Self {
            dom,
            tokenizer,
            host,
            state,
        }
    }

    fn next_token(&mut self, token: &mut Token, stop_at_insertion_point: bool, cdata_allowed: bool) -> bool {
        // SAFETY: TreeBuilder is only constructed with a tokenizer pointer owned by the C++
        // HTMLParser's Rust tokenizer handle, and the handle outlives each parser run.
        unsafe {
            let tokenizer = self.tokenizer.as_mut();
            if !stop_at_insertion_point && let Some(code_point) = tokenizer.try_fast_data_char() {
                *token = Token::new_character(code_point);
                return true;
            }
            tokenizer.next_token_into(token, stop_at_insertion_point, cdata_allowed)
        }
    }

    fn source_line_number_for_script_token(&mut self, token: &Token) -> usize {
        // SAFETY: TreeBuilder is only constructed with a tokenizer pointer owned by the C++
        // HTMLParser's Rust tokenizer handle, and the handle outlives each parser run.
        let end_position = unsafe { self.tokenizer.as_mut().position_at(token.end_offset) };
        end_position.line.saturating_add(1).min(usize::MAX as u64) as usize
    }

    fn switch_tokenizer_to(&mut self, state: State) {
        // SAFETY: TreeBuilder is only constructed with a tokenizer pointer owned by the C++
        // HTMLParser's Rust tokenizer handle, and the handle outlives each parser run.
        unsafe { self.tokenizer.as_mut().switch_to(state) };
    }

    fn run(&mut self, stop_at_insertion_point: bool) {
        // SAFETY: The parser owns the tokenizer for the duration of this run.
        unsafe { self.tokenizer.as_mut().parser_will_run(stop_at_insertion_point) };

        // NB: The tokenizer puts every token here, and the rules below read it where it is.
        let mut token = Token::default();
        loop {
            if !stop_at_insertion_point
                && !self.next_line_feed_can_be_ignored
                && self.insertion_mode == InsertionMode::InBody
                && self
                    .adjusted_current_node()
                    .is_some_and(|node| node.namespace_ == RustFfiHtmlNamespace::Html)
            {
                // SAFETY: TreeBuilder is only constructed with a tokenizer pointer owned by the
                // C++ HTMLParser's Rust tokenizer handle, and the handle outlives each parser run.
                let has_fast_data_run = unsafe { self.tokenizer.as_ref().has_fast_data_run() };
                if has_fast_data_run {
                    self.reconstruct_the_active_formatting_elements();
                    // SAFETY: See above.
                    // FIXME: Recheck the tokenizer state after reconstruction; custom element reactions can abort
                    //        the parser, invalidating the previously available Data-state run.
                    let run = unsafe { self.tokenizer.as_mut().try_fast_data_run().unwrap() };
                    // SAFETY: See above.
                    let input = unsafe { &self.tokenizer.as_ref().input };
                    if self.frameset_ok && contains_non_whitespace(input.slice(run.range.clone())) {
                        self.frameset_ok = false;
                    }
                    self.pending_text.push_input_run(run, input);
                    continue;
                }
            }

            // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incdata
            // OPTIMIZATION: Text of a script, a style element and the like is inserted a run of input at a time, which
            //               is what "insert the token's character" does for each character of it.
            if !stop_at_insertion_point
                && !self.next_line_feed_can_be_ignored
                && self.insertion_mode == InsertionMode::Text
                && self
                    .adjusted_current_node()
                    .is_some_and(|node| node.namespace_ == RustFfiHtmlNamespace::Html)
            {
                // SAFETY: See above.
                if let Some(run) = unsafe { self.tokenizer.as_mut().try_fast_element_text_run() } {
                    // SAFETY: See above.
                    let input = unsafe { &self.tokenizer.as_ref().input };
                    self.pending_text.push_input_run(run, input);
                    continue;
                }
            }

            let cdata_allowed = self
                .adjusted_current_node()
                .is_some_and(|node| node.namespace_ != RustFfiHtmlNamespace::Html);
            if !self.next_token(&mut token, stop_at_insertion_point, cdata_allowed) {
                break;
            }
            let is_character = token.token_type == TokenType::Character;
            // INTEROP: Browsers ignore nulls in HTML data before they can change the insertion
            //          mode, consume the initial newline of a pre or listing, or close an element.
            if is_character && token.code_point == 0 && self.should_process_token_using_html_rules(&token) {
                self.parse_error("U+0000 character token in HTML content");
                continue;
            }
            if self.next_line_feed_can_be_ignored {
                self.next_line_feed_can_be_ignored = false;
                if is_character && token.code_point == '\n' as u32 {
                    continue;
                }
            }
            if !is_character {
                self.flush_character_insertions();
            }
            let is_eof = token.token_type == TokenType::EndOfFile;
            if self.should_process_token_using_html_rules(&token) {
                self.process_using_the_rules_for(self.insertion_mode, &mut token);
            } else {
                self.process_using_the_rules_for_foreign_content(&mut token);
            }
            if self.pending_script.is_some()
                || self.pending_svg_script.is_some()
                || self.pending_meta_element.is_some()
                || self.parser_pause_requested
            {
                break;
            }
            if is_eof {
                break;
            }
        }
        self.flush_character_insertions();
    }

    fn process_using_the_rules_for(&mut self, mode: InsertionMode, token: &mut Token) {
        match mode {
            InsertionMode::Initial => self.handle_initial(token),
            InsertionMode::BeforeHtml => self.handle_before_html(token),
            InsertionMode::BeforeHead => self.handle_before_head(token),
            InsertionMode::InHead => self.handle_in_head(token),
            InsertionMode::InHeadNoscript => self.handle_in_head_noscript(token),
            InsertionMode::AfterHead => self.handle_after_head(token),
            InsertionMode::InBody => self.handle_in_body(token),
            InsertionMode::Text => self.handle_text(token),
            InsertionMode::InTemplate => self.handle_in_template(token),
            InsertionMode::InTableText => self.handle_in_table_text(token),
            InsertionMode::InTable => self.handle_in_table(token),
            InsertionMode::InCaption => self.handle_in_caption(token),
            InsertionMode::InColumnGroup => self.handle_in_column_group(token),
            InsertionMode::InTableBody => self.handle_in_table_body(token),
            InsertionMode::InRow => self.handle_in_row(token),
            InsertionMode::InCell => self.handle_in_cell(token),
            InsertionMode::InFrameset => self.handle_in_frameset(token),
            InsertionMode::AfterFrameset => self.handle_after_frameset(token),
            InsertionMode::AfterBody => self.handle_after_body(token),
            InsertionMode::AfterAfterBody => self.handle_after_after_body(token),
            InsertionMode::AfterAfterFrameset => self.handle_after_after_frameset(token),
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#tree-construction-dispatcher
    fn should_process_token_using_html_rules(&self, token: &Token) -> bool {
        if self.stack_of_open_elements.is_empty() || token.token_type == TokenType::EndOfFile {
            return true;
        }

        let Some(adjusted_current_node) = self.adjusted_current_node() else {
            return true;
        };

        if adjusted_current_node.namespace_ == RustFfiHtmlNamespace::Html {
            return true;
        }

        if is_mathml_text_integration_point(adjusted_current_node) {
            if token.is_start_tag() && !token.is_start_tag_one_of(tag_set!["mglyph", "malignmark"]) {
                return true;
            }
            if token.token_type == TokenType::Character {
                return true;
            }
        }

        if adjusted_current_node.namespace_ == RustFfiHtmlNamespace::MathMl
            && adjusted_current_node.local_name == tag_name!("annotation-xml")
            && token.is_start_tag_named(tag_id!("svg"))
        {
            return true;
        }

        if is_html_integration_point(adjusted_current_node)
            && (token.is_start_tag() || token.token_type == TokenType::Character)
        {
            return true;
        }

        false
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#the-initial-insertion-mode
    fn handle_initial(&mut self, token: &mut Token) {
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF),
        //    U+000C FORM FEED (FF), U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            return;
        }

        // -> A comment token
        if token.token_type == TokenType::Comment {
            let document = self.document_node();
            self.append_comment_to_node(document, token.comment_data());
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction given (the Document object, null).
            let document = self.document_node();
            self.append_processing_instruction_to_node(document, token);
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // If the DOCTYPE token's name is not "html", or the token's public identifier is not missing,
            // or the token's system identifier is neither missing nor "about:legacy-compat", then there is a parse error.
            let doctype = token.doctype_data();
            if doctype.name != "html"
                || !doctype.missing_public_identifier
                || (!doctype.missing_system_identifier && doctype.system_identifier != "about:legacy-compat")
            {
                self.parse_error("unexpected DOCTYPE token");
            }

            // Let doctype be the result of creating a doctype given the Document node, the name given in the DOCTYPE
            // token (or the empty string if the name was missing), the public identifier given in the DOCTYPE token
            // (or the empty string if the public identifier was missing), and the system identifier given in the DOCTYPE
            // token (or the empty string if the system identifier was missing). Then, if the Document node has neither
            // a DocumentType child nor an element child, append doctype to the Document node.
            // FIXME: Check for an existing DocumentType or element child before appending the new doctype.
            fn present(missing: bool, string: &CodeUnits) -> Utf16View<'_> {
                if missing {
                    Utf16View::Latin1(&[])
                } else {
                    string.as_slice()
                }
            }
            let name = present(doctype.missing_name, &doctype.name);
            let public_id = present(doctype.missing_public_identifier, &doctype.public_identifier);
            let system_id = present(doctype.missing_system_identifier, &doctype.system_identifier);
            let document_type = self.create_document_type(name, public_id, system_id);
            let document = self.document_node();
            self.append_child(document, document_type);

            // Then, if the document is not an iframe srcdoc document, and the parser cannot change the mode flag is
            // false, set the Document to quirks or limited-quirks mode where the DOCTYPE token calls for it.
            if !self.document_is_iframe_srcdoc_document() {
                self.set_document_quirks_mode(self.which_quirks_mode(token));
            }
            self.insertion_mode = InsertionMode::BeforeHtml;
            return;
        }

        // -> Anything else
        // If the document is not an iframe srcdoc document, then this is a parse error; if the parser cannot change the
        // mode flag is false, set the Document to quirks mode.
        if !self.document_is_iframe_srcdoc_document() {
            self.parse_error("anything else in initial insertion mode");
            self.set_document_quirks_mode(QuirksMode::Yes);
        }

        // In any case, switch the insertion mode to "before html", then reprocess the token.
        self.insertion_mode = InsertionMode::BeforeHtml;
        self.process_using_the_rules_for(InsertionMode::BeforeHtml, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#the-before-html-insertion-mode
    fn handle_before_html(&mut self, token: &mut Token) {
        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in before html insertion mode");
            return;
        }

        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF),
        //    U+000C FORM FEED (FF), U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            return;
        }

        if token.token_type == TokenType::Comment {
            let document = self.document_node();
            self.append_comment_to_node(document, token.comment_data());
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction given (the Document object, null).
            let document = self.document_node();
            self.append_processing_instruction_to_node(document, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("html")) {
            let document = self.document_node();
            self.insert_html_element_for_document(token, document);
            self.insertion_mode = InsertionMode::BeforeHead;
            return;
        }

        if token.is_end_tag_one_of(tag_set!["head", "body", "html", "br"]) || !token.is_end_tag() {
            let document = self.document_node();
            if let Some(html_element) = self.document_html_element() {
                self.stack_of_open_elements.push(StackNode {
                    handle: html_element,
                    local_name: HtmlName::from_utf8("html"),
                    namespace_: RustFfiHtmlNamespace::Html,
                    namespace_uri: None,
                    attributes: OwnedAttributes::default(),
                    template_content: None,
                    may_be_indicated: false,
                });
            } else {
                self.insert_html_element_for_document(&Token::synthetic_start_tag("html"), document);
            }
            self.insertion_mode = InsertionMode::BeforeHead;
            self.process_using_the_rules_for(InsertionMode::BeforeHead, token);
            return;
        }

        // -> Any other end tag
        if token.is_end_tag() {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in before html insertion mode");
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#the-before-head-insertion-mode
    fn handle_before_head(&mut self, token: &mut Token) {
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF),
        //    U+000C FORM FEED (FF), U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in before head insertion mode");
            return;
        }

        if token.token_type == TokenType::Comment {
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        if token.is_start_tag_named(tag_id!("html")) {
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("head")) {
            let head = self.insert_html_element_for(token);
            self.head_element = Some(head);
            self.insertion_mode = InsertionMode::InHead;
            return;
        }

        if token.is_end_tag_one_of(tag_set!["head", "body", "html", "br"]) || !token.is_end_tag() {
            let head = self.insert_html_element_named("head");
            self.head_element = Some(head);
            self.insertion_mode = InsertionMode::InHead;
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        // -> Any other end tag
        if token.is_end_tag() {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in before head insertion mode");
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inhead
    fn handle_in_head(&mut self, token: &mut Token) {
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
        //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            // Insert the character.
            self.insert_character(token.code_point);
            return;
        }

        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment.
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in in head insertion mode");
            return;
        }

        // -> A start tag whose tag name is "html"
        if token.is_start_tag_named(tag_id!("html")) {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> A start tag whose tag name is one of: "base", "basefont", "bgsound", "link"
        if token.is_start_tag_one_of(tag_set!["base", "basefont", "bgsound", "link"]) {
            // Insert an HTML element for the token. Immediately pop the current node off the stack of open elements.
            self.insert_html_element_for(token);
            self.pop_current_node();

            // FIXME: Acknowledge the token's self-closing flag, if it is set.
            return;
        }

        // -> A start tag whose tag name is "meta"
        if token.is_start_tag_named(tag_id!("meta")) {
            // Insert an HTML element for the token. Immediately pop the current node off the stack of open elements.
            let element = self.insert_html_element_for(token);
            self.pop_current_node();

            // FIXME: Acknowledge the token's self-closing flag, if it is set.

            // NB: The parser processes the element once this run stops, see RunResult::ProcessMetaElement.
            self.pending_meta_element = Some(element);
            return;
        }

        // -> A start tag whose tag name is "title"
        if token.is_start_tag_named(tag_id!("title")) {
            // Follow the generic RCDATA element parsing algorithm.
            self.parse_generic_rcdata_element(token);
            return;
        }

        // -> A start tag whose tag name is "noscript", if scripting mode is not Disabled
        // -> A start tag whose tag name is one of: "noframes", "style"
        if token.is_start_tag_one_of(tag_set!["style", "noframes"])
            || (token.is_start_tag_named(tag_id!("noscript")) && self.scripting_enabled)
        {
            // Follow the generic raw text element parsing algorithm.
            self.parse_generic_raw_text_element(token);
            return;
        }

        // -> A start tag whose tag name is "noscript", if scripting mode is Disabled
        if token.is_start_tag_named(tag_id!("noscript")) && !self.scripting_enabled {
            // Insert an HTML element for the token.
            self.insert_html_element_for(token);

            // Switch the insertion mode to "in head noscript".
            self.insertion_mode = InsertionMode::InHeadNoscript;
            return;
        }

        // -> A start tag whose tag name is "script"
        if token.is_start_tag_named(tag_id!("script")) {
            // Run these steps:
            //
            // 1. Create an element for the token in the HTML namespace, with the intended parent being the target parent
            //    of the appropriate place for inserting a node.
            // 2. If the scripting mode is not Fragment, then set the element's parser document to the Document and set
            //    its force async to false.
            // NOTE: The Fragment scripting mode treats parser-inserted scripts as if they were not parser-inserted
            //       (so external scripts execute asynchronously), allowing, for example, executing scripts when applying
            //       a fragment created by createContextualFragment().
            // NOTE: Setting force async to false ensures that, if the script is external, any document.write() calls
            //       in the script will execute in-line, instead of blowing the document away, as would happen in most
            //       other cases. It also prevents the script from executing until the end tag is seen.
            // 3. If the parser's scripting mode is Inert, then set the script element's already started to true.
            //    (fragment case)
            // 4. If the parser was invoked via the document.write() or document.writeln() methods, then optionally set
            //    the script element's already started to true. (For example, the user agent might use this clause to
            //    prevent execution of cross-origin scripts inserted via document.write() under slow network conditions,
            //    or when the page has already taken a long time to load.)
            // 5. Insert an element at the adjusted insertion location with the newly created element.
            // 6. Push the newly created element onto the stack of open elements so that it is the new current node.
            // NB: Creation, configuration, insertion, and the stack push are performed by the insertion helper.
            self.insert_html_element_for(token);

            // 7. Switch the tokenizer to the script data state.
            self.switch_tokenizer_to(State::ScriptData);

            // 8. Set the original insertion mode to the current insertion mode.
            self.original_insertion_mode = self.insertion_mode;

            // 9. Switch the insertion mode to "text".
            self.insertion_mode = InsertionMode::Text;
            return;
        }

        // -> An end tag whose tag name is "head"
        if token.is_end_tag_named(tag_id!("head")) {
            // Pop the current node (which will be the head element) off the stack of open elements.
            self.pop_current_node();

            // Switch the insertion mode to "after head".
            self.insertion_mode = InsertionMode::AfterHead;
            return;
        }

        // -> An end tag whose tag name is one of: "body", "html", "br"
        if token.is_end_tag_one_of(tag_set!["body", "html", "br"]) {
            // Act as described in the "anything else" entry below.
            self.pop_current_node();
            self.insertion_mode = InsertionMode::AfterHead;
            self.process_using_the_rules_for(InsertionMode::AfterHead, token);
            return;
        }

        // -> A start tag whose tag name is "template"
        if token.is_start_tag_named(tag_id!("template")) {
            self.handle_template_start_tag(token);
            return;
        }

        // -> An end tag whose tag name is "template"
        if token.is_end_tag_named(tag_id!("template")) {
            self.handle_template_end_tag();
            return;
        }

        // -> A start tag whose tag name is "head"
        // -> Any other end tag
        if token.is_start_tag_named(tag_id!("head")) || token.is_end_tag() {
            // Parse error. Ignore the token.
            self.parse_error("unexpected tag in in head insertion mode");
            return;
        }

        // -> Anything else
        // Pop the current node (which will be the head element) off the stack of open elements.
        self.pop_current_node();

        // Switch the insertion mode to "after head".
        self.insertion_mode = InsertionMode::AfterHead;

        // Reprocess the token.
        self.process_using_the_rules_for(InsertionMode::AfterHead, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inheadnoscript
    fn handle_in_head_noscript(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in in head noscript insertion mode");
            return;
        }

        if token.is_start_tag_named(tag_id!("html")) {
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        if token.is_end_tag_named(tag_id!("noscript")) {
            self.pop_current_node();
            self.insertion_mode = InsertionMode::InHead;
            return;
        }

        if token.is_parser_whitespace()
            || token.token_type == TokenType::Comment
            || token.token_type == TokenType::ProcessingInstruction
            || token.is_start_tag_one_of(tag_set!["basefont", "bgsound", "link", "meta", "noframes", "style"])
        {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        if token.is_start_tag_one_of(tag_set!["head", "noscript"])
            || (token.is_end_tag() && !token.is_end_tag_named(tag_id!("br")))
        {
            // Parse error. Ignore the token.
            self.parse_error("unexpected tag in in head noscript insertion mode");
            return;
        }

        // Parse error.
        self.parse_error("anything else in in head noscript insertion mode");

        // Pop the current node (which will be a noscript element) from the stack of open elements; the new current node will be a head element.
        self.pop_current_node();
        // Switch the insertion mode to "in head".
        self.insertion_mode = InsertionMode::InHead;
        // Reprocess the token.
        self.process_using_the_rules_for(InsertionMode::InHead, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#the-after-head-insertion-mode
    fn handle_after_head(&mut self, token: &mut Token) {
        if token.is_parser_whitespace() {
            self.insert_character(token.code_point);
            return;
        }

        if token.token_type == TokenType::Comment {
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in after head insertion mode");
            return;
        }

        if token.is_start_tag_named(tag_id!("html")) {
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("body")) {
            self.insert_html_element_for(token);
            self.frameset_ok = false;
            self.insertion_mode = InsertionMode::InBody;
            return;
        }

        if token.is_start_tag_named(tag_id!("frameset")) {
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InFrameset;
            return;
        }

        if token.is_start_tag_one_of(tag_set![
            "base", "basefont", "bgsound", "link", "meta", "noframes", "script", "style", "template", "title"
        ]) {
            // Parse error.
            self.parse_error("head-only start tag in after head insertion mode");
            if let Some(head) = self.head_element {
                self.stack_of_open_elements.push(StackNode {
                    handle: head,
                    local_name: HtmlName::from_utf8("head"),
                    namespace_: RustFfiHtmlNamespace::Html,
                    namespace_uri: None,
                    attributes: OwnedAttributes::default(),
                    template_content: None,
                    may_be_indicated: false,
                });
                self.process_using_the_rules_for(InsertionMode::InHead, token);
                self.stack_of_open_elements.retain(|node| node.handle != head);
            }
            return;
        }

        if token.is_end_tag_named(tag_id!("template")) {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        // An end tag whose tag name is one of: "body", "html", "br"
        if token.is_end_tag_one_of(tag_set!["body", "html", "br"]) {
            // Act as described in the "anything else" entry below.
            self.insert_html_element_named("body");
            self.frameset_ok = true;
            self.insertion_mode = InsertionMode::InBody;
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // A start tag whose tag name is "head"
        // Any other end tag
        if token.is_start_tag_named(tag_id!("head")) || token.is_end_tag() {
            // Parse error. Ignore the token.
            self.parse_error("unexpected tag in after head insertion mode");
            return;
        }

        // Anything else
        {
            // Insert an HTML element for a "body" start tag token with no attributes.
            self.insert_html_element_named("body");
            // Set the frameset-ok flag to "ok".
            self.frameset_ok = true;
            // Switch the insertion mode to "in body".
            self.insertion_mode = InsertionMode::InBody;
            // Reprocess the current token.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inbody
    fn handle_in_body(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Character {
            self.reconstruct_the_active_formatting_elements();
            self.insert_character(token.code_point);
            if !token.is_parser_whitespace() {
                self.frameset_ok = false;
            }
            return;
        }

        if token.token_type == TokenType::Comment {
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in in body insertion mode");
            return;
        }

        if token.token_type == TokenType::EndOfFile {
            if !self.stack_of_template_insertion_modes.is_empty() {
                self.process_using_the_rules_for(InsertionMode::InTemplate, token);
                return;
            }
            self.parse_error_if_stack_contains_unexpected_node_at_end_of_body();
            self.stop_parsing();
            return;
        }

        if token.is_start_tag_named(tag_id!("html")) {
            // Parse error.
            self.parse_error("html start tag in in body insertion mode");

            if !self.has_template_element_on_stack_of_open_elements() && !self.stack_of_open_elements.is_empty() {
                let html = self.stack_of_open_elements[0].handle;
                self.add_missing_attributes_to_element(html, token);
            }
            return;
        }

        if token.is_start_tag_named(tag_id!("body")) {
            // Parse error.
            self.parse_error("body start tag in in body insertion mode");

            if self.stack_of_open_elements.len() > 1
                && self.stack_of_open_elements.get(1).is_some_and(|node| {
                    node.local_name == tag_name!("body") && node.namespace_ == RustFfiHtmlNamespace::Html
                })
                && !self.has_template_element_on_stack_of_open_elements()
            {
                let body = self.stack_of_open_elements[1].handle;
                self.add_missing_attributes_to_element(body, token);
                self.frameset_ok = false;
            }
            return;
        }

        if token.is_start_tag_named(tag_id!("frameset")) {
            // Parse error.
            self.parse_error("frameset start tag in in body insertion mode");

            if self.stack_of_open_elements.len() == 1
                || !self.stack_of_open_elements.get(1).is_some_and(|node| {
                    node.local_name == tag_name!("body") && node.namespace_ == RustFfiHtmlNamespace::Html
                })
                || self.has_template_element_on_stack_of_open_elements()
                || !self.frameset_ok
            {
                return;
            }

            // 1. Remove the second element on the stack of open elements from its parent node, if it has one.
            // NB: The body element can have been removed from its parent, for example by script.
            let body = self.stack_of_open_elements[1].handle;
            if self.parent_node(body).is_some() {
                self.remove_node(body);
            }
            while self.stack_of_open_elements.len() > 1 && !self.current_node_named(tag_name!("html")) {
                self.pop_stack_node();
            }
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InFrameset;
            return;
        }

        if token.is_start_tag_one_of(tag_set![
            "base", "basefont", "bgsound", "link", "meta", "noframes", "script", "style", "title"
        ]) {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("template")) {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        if token.is_start_tag_one_of(tag_set![
            "address",
            "article",
            "aside",
            "blockquote",
            "center",
            "details",
            "dialog",
            "dir",
            "div",
            "dl",
            "fieldset",
            "figcaption",
            "figure",
            "footer",
            "header",
            "hgroup",
            "main",
            "menu",
            "nav",
            "ol",
            "search",
            "section",
            "summary",
            "ul"
        ]) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            return;
        }

        if token.is_start_tag_named(tag_id!("p")) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            return;
        }

        if token.is_start_tag_named(tag_id!("li")) {
            self.frameset_ok = false;
            for node in self.stack_of_open_elements.iter().rev() {
                if node.local_name == tag_name!("li") {
                    self.generate_implied_end_tags_except(tag_name!("li"));
                    if !self.current_node_named(tag_name!("li")) {
                        self.parse_error("current node is not li before closing li start tag");
                    }
                    self.pop_until_tag_name_has_been_popped(tag_name!("li"));
                    break;
                }

                if is_special_tag(node) && !tag_name_is_one_of!(node.local_name, "address", "div", "p") {
                    break;
                }
            }
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            return;
        }

        if token.is_start_tag_one_of(tag_set!["dd", "dt"]) {
            self.frameset_ok = false;
            for node in self.stack_of_open_elements.iter().rev() {
                if node.local_name == tag_name!("dd") || node.local_name == tag_name!("dt") {
                    let tag_name = node.local_name.clone();
                    self.generate_implied_end_tags_except(&tag_name);
                    if !self.current_node_named(&tag_name) {
                        self.parse_error("current node does not match definition-list item start tag");
                    }
                    self.pop_until_tag_name_has_been_popped(&tag_name);
                    break;
                }

                if is_special_tag(node) && !tag_name_is_one_of!(node.local_name, "address", "div", "p") {
                    break;
                }
            }
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            return;
        }

        if token.is_start_tag_named(tag_id!("button")) {
            if self.has_in_button_scope(tag_name!("button")) {
                // Parse error.
                self.parse_error("button start tag with button element in scope");
                self.generate_implied_end_tags();
                self.pop_until_tag_name_has_been_popped(tag_name!("button"));
            }
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            self.frameset_ok = false;
            return;
        }

        if token.is_start_tag_named(tag_id!("form")) {
            let parsing_template_contents = self.parsing_template_contents();
            if self.form_element.is_some() && !parsing_template_contents {
                // Parse error. Ignore the token.
                self.parse_error("form start tag with non-null form element pointer");
                return;
            }
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            let form = self.insert_html_element_for(token);
            if !parsing_template_contents {
                self.form_element = Some(form);
            }
            return;
        }

        if token.is_end_tag_named(tag_id!("form")) {
            if !self.parsing_template_contents() {
                let node = self.form_element.take();
                if let Some(node) = node {
                    if self.has_in_scope_by_handle(node) {
                        self.generate_implied_end_tags();
                        if self.current_node_handle() != Some(node) {
                            self.parse_error("current node is not form element pointer");
                        }
                        self.remove_from_stack_of_open_elements(node);
                    } else {
                        // Parse error. Ignore the token.
                        self.parse_error("form end tag without form element pointer in scope");
                    }
                } else {
                    // Parse error. Ignore the token.
                    self.parse_error("form end tag without form element pointer");
                }
                return;
            }

            if !self.has_in_scope(tag_name!("form")) {
                // Parse error. Ignore the token.
                self.parse_error("form end tag without form element in scope");
                return;
            }
            self.generate_implied_end_tags();
            if !self.current_node_named(tag_name!("form")) {
                self.parse_error("current node is not form element");
            }
            self.pop_until_tag_name_has_been_popped(tag_name!("form"));
            return;
        }

        // An end tag whose tag name is "li"
        if token.is_end_tag_named(tag_id!("li")) {
            if !self.has_in_list_item_scope(tag_name!("li")) {
                // Parse error. Ignore the token.
                self.parse_error("li end tag without li element in list item scope");
                return;
            }

            self.generate_implied_end_tags_except(tag_name!("li"));
            if !self.current_node_named(tag_name!("li")) {
                self.parse_error("current node is not li element");
            }
            self.pop_until_tag_name_has_been_popped(tag_name!("li"));
            return;
        }

        // An end tag whose tag name is one of: "dd", "dt"
        if token.is_end_tag_one_of(tag_set!["dd", "dt"]) {
            if !self.has_in_scope(token.tag_name()) {
                // Parse error. Ignore the token.
                self.parse_error("definition-list item end tag without matching element in scope");
                return;
            }

            self.generate_implied_end_tags_except(token.tag_name());
            if !self.current_node_named(token.tag_name()) {
                self.parse_error("current node does not match definition-list item end tag");
            }
            self.pop_until_tag_name_has_been_popped(token.tag_name());
            return;
        }

        if token.is_start_tag_one_of(tag_set!["h1", "h2", "h3", "h4", "h5", "h6"]) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            if self.current_node_is_heading() {
                // Parse error.
                self.parse_error("heading start tag with heading element as current node");
                self.pop_current_node();
            }
            self.insert_html_element_for(token);
            return;
        }

        // An end tag whose tag name is one of: "h1", "h2", "h3", "h4", "h5", "h6"
        if token.is_end_tag_one_of(tag_set!["h1", "h2", "h3", "h4", "h5", "h6"]) {
            if !self.has_heading_in_scope() {
                // Parse error. Ignore the token.
                self.parse_error("heading end tag without heading element in scope");
                return;
            }

            self.generate_implied_end_tags();
            if !self.current_node_named(token.tag_name()) {
                self.parse_error("current node does not match heading end tag");
            }
            self.pop_until_heading_has_been_popped();
            return;
        }

        if token.is_start_tag_one_of(tag_set!["pre", "listing"]) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            self.next_line_feed_can_be_ignored = true;
            self.frameset_ok = false;
            return;
        }

        if token.is_start_tag_named(tag_id!("plaintext")) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            self.switch_tokenizer_to(State::PLAINTEXT);
            return;
        }

        if token.is_start_tag_named(tag_id!("image")) {
            // Parse error. Change the token's tag name to "img" and reprocess it. (Don't ask.)
            self.parse_error("image start tag in in body insertion mode");
            token.set_tag_name(Utf16View::Latin1(b"img"));
            self.process_using_the_rules_for(self.insertion_mode, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("table")) {
            if self.document_quirks_mode != QuirksMode::Yes && self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.insert_html_element_for(token);
            self.frameset_ok = false;
            self.insertion_mode = InsertionMode::InTable;
            return;
        }

        if token.is_start_tag_named(tag_id!("select")) {
            if self.parsing_fragment
                && self.context_element.as_ref().is_some_and(|element| {
                    element.local_name == tag_name!("select") && element.namespace_ == RustFfiHtmlNamespace::Html
                })
            {
                // Parse error. Ignore the token.
                self.parse_error("select start tag in select fragment");
                return;
            }
            if self.has_in_scope(tag_name!("select")) {
                // Parse error.
                self.parse_error("select start tag with select element in scope");
                self.pop_until_tag_name_has_been_popped(tag_name!("select"));
                return;
            }
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            self.frameset_ok = false;
            return;
        }

        if token.is_end_tag_named(tag_id!("template")) {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("svg")) {
            self.reconstruct_the_active_formatting_elements();
            self.insert_foreign_element_for(token, RustFfiHtmlNamespace::Svg, false);
            if token.is_self_closing() {
                self.pop_current_node();
            }
            return;
        }

        if token.is_start_tag_named(tag_id!("math")) {
            self.reconstruct_the_active_formatting_elements();
            self.insert_foreign_element_for(token, RustFfiHtmlNamespace::MathMl, false);
            if token.is_self_closing() {
                self.pop_current_node();
            }
            return;
        }

        if token.is_start_tag_one_of(tag_set![
            "caption", "col", "colgroup", "frame", "head", "tbody", "td", "tfoot", "th", "thead", "tr"
        ]) {
            // Parse error. Ignore the token.
            self.parse_error("table-related start tag in in body insertion mode");
            return;
        }

        if token.is_start_tag_named(tag_id!("option")) {
            if self.has_in_scope(tag_name!("select")) {
                self.generate_implied_end_tags_except(tag_name!("optgroup"));
                if self.has_in_scope(tag_name!("option")) {
                    self.parse_error("option start tag with option element in scope");
                }
            } else if self.current_node_named(tag_name!("option")) {
                self.pop_current_node();
            }
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            return;
        }

        if token.is_start_tag_named(tag_id!("optgroup")) {
            if self.has_in_scope(tag_name!("select")) {
                self.generate_implied_end_tags();
                if self.has_in_scope(tag_name!("option")) || self.has_in_scope(tag_name!("optgroup")) {
                    self.parse_error("optgroup start tag with option or optgroup element in scope");
                }
            } else if self.current_node_named(tag_name!("option")) {
                self.pop_current_node();
            }
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            return;
        }

        // A start tag whose tag name is one of: "rb", "rtc"
        if token.is_start_tag_one_of(tag_set!["rb", "rtc"]) {
            // If the stack of open elements has a ruby element in scope, then generate implied end tags. If the current node is not now a ruby element, this is a parse error.
            if self.has_in_scope(tag_name!("ruby")) {
                self.generate_implied_end_tags();
            }
            if !self.current_node_named(tag_name!("ruby")) {
                self.parse_error("ruby child start tag without ruby as current node");
            }

            // Insert an HTML element for the token.
            self.insert_html_element_for(token);
            return;
        }

        // A start tag whose tag name is one of: "rp", "rt"
        if token.is_start_tag_one_of(tag_set!["rp", "rt"]) {
            // If the stack of open elements has a ruby element in scope, then generate implied end tags, except for rtc elements. If the current node is not now a rtc element or a ruby element, this is a parse error.
            if self.has_in_scope(tag_name!("ruby")) {
                self.generate_implied_end_tags_except(tag_name!("rtc"));
            }
            if !self.current_node_named(tag_name!("rtc")) && !self.current_node_named(tag_name!("ruby")) {
                self.parse_error("ruby text start tag without rtc or ruby as current node");
            }

            // Insert an HTML element for the token.
            self.insert_html_element_for(token);
            return;
        }

        if token.is_start_tag_one_of(tag_set!["textarea"]) {
            self.next_line_feed_can_be_ignored = true;
            self.parse_generic_rcdata_element(token);
            self.frameset_ok = false;
            return;
        }

        if token.is_start_tag_named(tag_id!("xmp")) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            self.reconstruct_the_active_formatting_elements();
            self.frameset_ok = false;
            self.parse_generic_raw_text_element(token);
            return;
        }

        if token.is_start_tag_named(tag_id!("iframe")) {
            self.frameset_ok = false;
            self.parse_generic_raw_text_element(token);
            return;
        }

        if token.is_start_tag_one_of(tag_set!["style", "noembed", "noframes"])
            || (token.is_start_tag_named(tag_id!("noscript")) && self.scripting_enabled)
        {
            self.parse_generic_raw_text_element(token);
            return;
        }

        if token.is_start_tag_named(tag_id!("hr")) {
            if self.has_in_button_scope(tag_name!("p")) {
                self.close_a_p_element();
            }
            if self.has_in_scope(tag_name!("select")) {
                self.generate_implied_end_tags();
                if self.has_in_scope(tag_name!("option")) || self.has_in_scope(tag_name!("optgroup")) {
                    self.parse_error("hr start tag with option or optgroup element in scope");
                }
            }
            self.insert_html_element_for(token);
            self.pop_current_node();
            self.frameset_ok = false;
            return;
        }

        if token.is_start_tag_named(tag_id!("br")) {
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            self.pop_current_node();
            self.frameset_ok = false;
            return;
        }

        if token.is_start_tag_named(tag_id!("input")) {
            if self.parsing_fragment
                && self.context_element.as_ref().is_some_and(|element| {
                    element.local_name == tag_name!("select") && element.namespace_ == RustFfiHtmlNamespace::Html
                })
            {
                // Parse error. Ignore the token.
                self.parse_error("input start tag in select fragment");
                return;
            }
            if self.has_in_scope(tag_name!("select")) {
                // Parse error.
                self.parse_error("input start tag with select element in scope");
                self.pop_until_tag_name_has_been_popped(tag_name!("select"));
            }
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            self.pop_current_node();
            if !token
                .attribute(attribute_name!("type"))
                .is_some_and(|value| value.eq_ignore_ascii_case("hidden"))
            {
                self.frameset_ok = false;
            }
            return;
        }

        if token.is_end_tag_named(tag_id!("p")) {
            if !self.has_in_button_scope(tag_name!("p")) {
                // Parse error.
                self.parse_error("p end tag without p element in button scope");
                self.insert_html_element_named("p");
            }
            self.close_a_p_element();
            return;
        }

        if token.is_end_tag_named(tag_id!("br")) {
            // Parse error.
            self.parse_error("br end tag in in body insertion mode");
            self.process_using_the_rules_for(self.insertion_mode, &mut Token::synthetic_start_tag("br"));
            return;
        }

        if token.is_end_tag_one_of(tag_set![
            "address",
            "article",
            "aside",
            "blockquote",
            "button",
            "center",
            "details",
            "dialog",
            "dir",
            "div",
            "dl",
            "fieldset",
            "figcaption",
            "figure",
            "footer",
            "header",
            "hgroup",
            "listing",
            "main",
            "menu",
            "nav",
            "ol",
            "pre",
            "search",
            "section",
            "select",
            "summary",
            "ul"
        ]) {
            if !self.has_in_scope(token.tag_name()) {
                // Parse error. Ignore the token.
                self.parse_error("end tag without matching element in scope");
                return;
            }
            self.generate_implied_end_tags();
            if !self.current_node_named(token.tag_name()) {
                self.parse_error("current node does not match end tag");
            }
            self.pop_until_tag_name_has_been_popped(token.tag_name());
            return;
        }

        if token.is_start_tag_named(tag_id!("a")) {
            let active_formatting_elements_after_last_marker =
                self.active_formatting_elements_after_last_marker_start_index();
            if let Some(active_index) = self
                .list_of_active_formatting_elements
                .iter()
                .enumerate()
                .skip(active_formatting_elements_after_last_marker)
                .rposition(|(_, entry)| entry.local_name == tag_name!("a"))
                .map(|index| active_formatting_elements_after_last_marker + index)
            {
                // Parse error.
                self.parse_error("a start tag with active a formatting element");
                let active_element = self.list_of_active_formatting_elements[active_index].node();
                self.run_the_adoption_agency_algorithm(tag_name!("a"));
                self.remove_active_formatting_element(active_element);
                self.remove_from_stack_of_open_elements(active_element);
            }
            self.reconstruct_the_active_formatting_elements();
            let element = self.insert_html_element_for(token);
            self.push_onto_the_list_of_active_formatting_elements(element, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("nobr")) {
            self.reconstruct_the_active_formatting_elements();
            if self.has_in_scope(tag_name!("nobr")) {
                // Parse error.
                self.parse_error("nobr start tag with nobr element in scope");
                self.run_the_adoption_agency_algorithm(tag_name!("nobr"));
                self.reconstruct_the_active_formatting_elements();
            }
            let element = self.insert_html_element_for(token);
            self.push_onto_the_list_of_active_formatting_elements(element, token);
            return;
        }

        if token.is_start_tag() && is_formatting_element(token.tag_name()) {
            self.reconstruct_the_active_formatting_elements();
            let element = self.insert_html_element_for(token);
            self.push_onto_the_list_of_active_formatting_elements(element, token);
            return;
        }

        if token.is_end_tag() && is_formatting_element(token.tag_name()) {
            self.run_the_adoption_agency_algorithm(token.tag_name());
            return;
        }

        if token.is_start_tag_one_of(tag_set!["applet", "marquee", "object"]) {
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            self.insert_marker_at_the_end_of_the_list_of_active_formatting_elements();
            self.frameset_ok = false;
            return;
        }

        if token.is_end_tag_one_of(tag_set!["applet", "marquee", "object"]) {
            if !self.has_in_scope(token.tag_name()) {
                // Parse error. Ignore the token.
                self.parse_error("end tag without matching applet, marquee, or object element in scope");
                return;
            }
            self.generate_implied_end_tags();
            if !self.current_node_named(token.tag_name()) {
                self.parse_error("current node does not match applet, marquee, or object end tag");
            }
            self.pop_until_tag_name_has_been_popped(token.tag_name());
            self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();
            return;
        }

        if token.is_start_tag_one_of(tag_set!["param", "source", "track"]) {
            self.insert_html_element_for(token);
            self.pop_current_node();
            return;
        }

        if token.is_start_tag() {
            self.reconstruct_the_active_formatting_elements();
            self.insert_html_element_for(token);
            if is_void_html_element(token.tag_name()) {
                self.pop_current_node();
            }
            if tag_name_is_one_of!(token.tag_name(), "area", "embed", "img", "keygen", "wbr") {
                self.frameset_ok = false;
            }
            return;
        }

        if token.is_end_tag_named(tag_id!("body")) {
            if !self.has_in_scope(tag_name!("body")) {
                // Parse error. Ignore the token.
                self.parse_error("body end tag without body element in scope");
                return;
            }
            self.parse_error_if_stack_contains_unexpected_node_at_end_of_body();
            self.insertion_mode = InsertionMode::AfterBody;
            return;
        }

        if token.is_end_tag_named(tag_id!("html")) {
            if !self.has_in_scope(tag_name!("body")) {
                // Parse error. Ignore the token.
                self.parse_error("html end tag without body element in scope");
                return;
            }
            self.parse_error_if_stack_contains_unexpected_node_at_end_of_body();
            self.insertion_mode = InsertionMode::AfterBody;
            self.process_using_the_rules_for(InsertionMode::AfterBody, token);
            return;
        }

        if token.is_end_tag() {
            self.process_any_other_end_tag(token.tag_name());
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inframeset
    fn handle_in_frameset(&mut self, token: &mut Token) {
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
        //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            // Insert the character.
            self.insert_character(token.code_point);
            return;
        }

        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment.
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in in frameset insertion mode");
            return;
        }

        // -> A start tag whose tag name is "html"
        if token.is_start_tag_named(tag_id!("html")) {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> A start tag whose tag name is "frameset"
        if token.is_start_tag_named(tag_id!("frameset")) {
            // Insert an HTML element for the token.
            self.insert_html_element_for(token);
            return;
        }

        // -> An end tag whose tag name is "frameset"
        if token.is_end_tag_named(tag_id!("frameset")) {
            // If the current node is the root html element, then this is a parse error; ignore the token. (fragment case)
            if self.stack_of_open_elements.len() == 1 {
                self.parse_error("frameset end tag with only root element on stack");
                return;
            }

            // Otherwise, pop the current node from the stack of open elements.
            self.pop_current_node();

            // If the parser's fragment context element is null and the current node is no longer a frameset element,
            // then switch the insertion mode to "after frameset".
            if !self.parsing_fragment && !self.current_node_named(tag_name!("frameset")) {
                self.insertion_mode = InsertionMode::AfterFrameset;
            }
            return;
        }

        // -> A start tag whose tag name is "frame"
        if token.is_start_tag_named(tag_id!("frame")) {
            // Insert an HTML element for the token. Immediately pop the current node off the stack of open elements.
            self.insert_html_element_for(token);
            self.pop_current_node();

            // FIXME: Acknowledge the token's self-closing flag, if it is set.
            return;
        }

        // -> A start tag whose tag name is "noframes"
        if token.is_start_tag_named(tag_id!("noframes")) {
            // Process the token using the rules for the "in head" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        // -> An end-of-file token
        if token.token_type == TokenType::EndOfFile {
            // If the current node is not the root html element, then this is a parse error.
            // NOTE: The current node can only be the root html element in the fragment case.
            if !self.current_node_named(tag_name!("html")) {
                self.parse_error("end of file in in frameset insertion mode with non-root current node");
            }

            // Stop parsing.
            self.stop_parsing();
            return;
        }

        // -> Anything else
        // Parse error. Ignore the token.
        self.parse_error("unexpected token in in frameset insertion mode");
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-afterframeset
    fn handle_after_frameset(&mut self, token: &mut Token) {
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
        //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            // Insert the character.
            self.insert_character(token.code_point);
            return;
        }

        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment.
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in after frameset insertion mode");
            return;
        }

        // -> A start tag whose tag name is "html"
        if token.is_start_tag_named(tag_id!("html")) {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // An end tag whose tag name is "html"
        if token.is_end_tag_named(tag_id!("html")) {
            // Switch the insertion mode to "after after frameset".
            self.insertion_mode = InsertionMode::AfterAfterFrameset;
            return;
        }

        // -> A start tag whose tag name is "noframes"
        if token.is_start_tag_named(tag_id!("noframes")) {
            // Process the token using the rules for the "in head" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        // -> An end-of-file token
        if token.token_type == TokenType::EndOfFile {
            // Stop parsing.
            self.stop_parsing();
            return;
        }

        // -> Anything else
        // Parse error. Ignore the token.
        self.parse_error("unexpected token in after frameset insertion mode");
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intable
    fn handle_in_table(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Character
            && self.current_node_is_one_of(&[
                tag_name!("table"),
                tag_name!("tbody"),
                tag_name!("template"),
                tag_name!("tfoot"),
                tag_name!("thead"),
                tag_name!("tr"),
            ])
        {
            self.pending_table_text.clear();
            self.pending_table_text_contains_non_whitespace = false;
            self.original_insertion_mode = self.insertion_mode;
            self.insertion_mode = InsertionMode::InTableText;
            self.process_using_the_rules_for(InsertionMode::InTableText, token);
            return;
        }

        if token.token_type == TokenType::Comment {
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in in table insertion mode");
            return;
        }

        if token.is_start_tag_one_of(tag_set!["script", "style", "template"])
            || token.is_end_tag_named(tag_id!("template"))
        {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("input"))
            && token
                .attribute(attribute_name!("type"))
                .is_some_and(|type_| type_.eq_ignore_ascii_case("hidden"))
        {
            // Parse error.
            self.parse_error("hidden input start tag in in table insertion mode");
            self.insert_html_element_for(token);
            self.pop_current_node();
            return;
        }

        if token.is_start_tag_named(tag_id!("form")) {
            // Parse error.
            self.parse_error("form start tag in in table insertion mode");
            let parsing_template_contents = self.parsing_template_contents();
            if self.form_element.is_some() && !parsing_template_contents {
                return;
            }
            let form = self.insert_html_element_for(token);
            if !parsing_template_contents {
                self.form_element = Some(form);
            }
            self.pop_current_node();
            return;
        }

        if token.is_start_tag_one_of(tag_set!["tbody", "tfoot", "thead"]) {
            self.clear_the_stack_back_to_a_table_context();
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InTableBody;
            return;
        }

        if token.is_start_tag_named(tag_id!("caption")) {
            self.clear_the_stack_back_to_a_table_context();
            self.insert_marker_at_the_end_of_the_list_of_active_formatting_elements();
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InCaption;
            return;
        }

        if token.is_start_tag_named(tag_id!("colgroup")) {
            self.clear_the_stack_back_to_a_table_context();
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InColumnGroup;
            return;
        }

        if token.is_start_tag_named(tag_id!("col")) {
            self.clear_the_stack_back_to_a_table_context();
            self.insert_html_element_named("colgroup");
            self.insertion_mode = InsertionMode::InColumnGroup;
            self.process_using_the_rules_for(InsertionMode::InColumnGroup, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("tr")) {
            self.clear_the_stack_back_to_a_table_context();
            self.insert_html_element_named("tbody");
            self.insertion_mode = InsertionMode::InTableBody;
            self.process_using_the_rules_for(InsertionMode::InTableBody, token);
            return;
        }

        if token.is_start_tag_one_of(tag_set!["td", "th"]) {
            self.clear_the_stack_back_to_a_table_context();
            self.insert_html_element_named("tbody");
            self.insertion_mode = InsertionMode::InTableBody;
            self.process_using_the_rules_for(InsertionMode::InTableBody, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("table")) {
            // Parse error.
            self.parse_error("table start tag in in table insertion mode");
            if !self.has_in_table_scope(tag_name!("table")) {
                return;
            }
            self.pop_until_tag_name_has_been_popped(tag_name!("table"));
            self.reset_the_insertion_mode_appropriately();
            self.process_using_the_rules_for(self.insertion_mode, token);
            return;
        }

        if token.is_end_tag_named(tag_id!("table")) {
            if !self.has_in_table_scope(tag_name!("table")) {
                // Parse error. Ignore the token.
                self.parse_error("table end tag without table element in table scope");
                return;
            }
            self.pop_until_tag_name_has_been_popped(tag_name!("table"));
            self.reset_the_insertion_mode_appropriately();
            return;
        }

        if token.is_end_tag_one_of(tag_set![
            "body", "caption", "col", "colgroup", "html", "tbody", "td", "tfoot", "th", "thead", "tr"
        ]) {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in in table insertion mode");
            return;
        }

        // Parse error.
        self.parse_error("anything else in in table insertion mode");
        let old_foster_parenting_enabled = self.foster_parenting_enabled;
        self.foster_parenting_enabled = true;
        self.process_using_the_rules_for(InsertionMode::InBody, token);
        self.flush_character_insertions();
        self.foster_parenting_enabled = old_foster_parenting_enabled;
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intabletext
    fn handle_in_table_text(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Character {
            if !token.is_parser_whitespace() {
                self.pending_table_text_contains_non_whitespace = true;
            }
            self.pending_table_text.push(token.code_point);
            return;
        }

        let pending_table_text = std::mem::take(&mut self.pending_table_text);
        if self.pending_table_text_contains_non_whitespace {
            // Parse error.
            self.parse_error("non-whitespace character token in table text insertion mode");
            let old_foster_parenting_enabled = self.foster_parenting_enabled;
            self.foster_parenting_enabled = true;
            for code_point in pending_table_text {
                self.process_using_the_rules_for(InsertionMode::InBody, &mut Token::synthetic_character(code_point));
                self.flush_character_insertions();
            }
            self.foster_parenting_enabled = old_foster_parenting_enabled;
        } else {
            for code_point in pending_table_text {
                self.insert_character(code_point);
            }
            self.flush_character_insertions();
        }
        self.pending_table_text_contains_non_whitespace = false;
        self.insertion_mode = self.original_insertion_mode;
        self.process_using_the_rules_for(self.insertion_mode, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incolgroup
    fn handle_in_column_group(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Character && token.is_parser_whitespace() {
            self.insert_character(token.code_point);
            return;
        }

        if token.token_type == TokenType::Comment {
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in in column group insertion mode");
            return;
        }

        if token.is_start_tag_named(tag_id!("html")) {
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("col")) {
            self.insert_html_element_for(token);
            self.pop_current_node();
            return;
        }

        if token.is_end_tag_named(tag_id!("colgroup")) {
            if !self.current_node_named(tag_name!("colgroup")) {
                // Parse error. Ignore the token.
                self.parse_error("colgroup end tag without colgroup as current node");
                return;
            }
            self.pop_current_node();
            self.insertion_mode = InsertionMode::InTable;
            return;
        }

        if token.is_end_tag_named(tag_id!("col")) {
            // Parse error. Ignore the token.
            self.parse_error("col end tag in in column group insertion mode");
            return;
        }

        if token.is_start_tag_named(tag_id!("template")) || token.is_end_tag_named(tag_id!("template")) {
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        if token.token_type == TokenType::EndOfFile {
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        if !self.current_node_named(tag_name!("colgroup")) {
            // Parse error. Ignore the token.
            self.parse_error("anything else in in column group insertion mode without colgroup as current node");
            return;
        }

        self.process_using_the_rules_for(InsertionMode::InColumnGroup, &mut Token::synthetic_end_tag("colgroup"));
        self.process_using_the_rules_for(InsertionMode::InTable, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incaption
    fn handle_in_caption(&mut self, token: &mut Token) {
        if token.is_end_tag_named(tag_id!("caption")) {
            if !self.has_in_table_scope(tag_name!("caption")) {
                // Parse error. Ignore the token.
                self.parse_error("caption end tag without caption element in table scope");
                return;
            }
            self.generate_implied_end_tags();
            if !self.current_node_named(tag_name!("caption")) {
                self.parse_error("current node is not caption element");
            }
            self.pop_until_tag_name_has_been_popped(tag_name!("caption"));
            self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();
            self.insertion_mode = InsertionMode::InTable;
            return;
        }

        if token.is_start_tag_one_of(tag_set![
            "caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr"
        ]) || token.is_end_tag_named(tag_id!("table"))
        {
            if !self.has_in_table_scope(tag_name!("caption")) {
                // Parse error. Ignore the token.
                self.parse_error("table token in caption insertion mode without caption element in table scope");
                return;
            }
            self.generate_implied_end_tags();
            if !self.current_node_named(tag_name!("caption")) {
                self.parse_error("current node is not caption element");
            }
            self.pop_until_tag_name_has_been_popped(tag_name!("caption"));
            self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();
            self.insertion_mode = InsertionMode::InTable;
            self.process_using_the_rules_for(InsertionMode::InTable, token);
            return;
        }

        if token.is_end_tag_one_of(tag_set![
            "body", "col", "colgroup", "html", "tbody", "td", "tfoot", "th", "thead", "tr"
        ]) {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in in caption insertion mode");
            return;
        }

        self.process_using_the_rules_for(InsertionMode::InBody, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intbody
    fn handle_in_table_body(&mut self, token: &mut Token) {
        if token.is_start_tag_one_of(tag_set!["caption", "col", "colgroup", "tbody", "tfoot", "thead"])
            || token.is_end_tag_named(tag_id!("table"))
        {
            if !self.has_in_table_scope(tag_name!("tbody"))
                && !self.has_in_table_scope(tag_name!("thead"))
                && !self.has_in_table_scope(tag_name!("tfoot"))
            {
                // Parse error. Ignore the token.
                self.parse_error("table body boundary token without table body element in table scope");
                return;
            }
            self.clear_the_stack_back_to_a_table_body_context();
            self.pop_current_node();
            self.insertion_mode = InsertionMode::InTable;
            self.process_using_the_rules_for(InsertionMode::InTable, token);
            return;
        }

        if token.is_start_tag_named(tag_id!("tr")) {
            self.clear_the_stack_back_to_a_table_body_context();
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InRow;
            return;
        }

        if token.is_start_tag_one_of(tag_set!["td", "th"]) {
            // Parse error.
            self.parse_error("cell start tag in in table body insertion mode");
            self.clear_the_stack_back_to_a_table_body_context();
            self.insert_html_element_named("tr");
            self.insertion_mode = InsertionMode::InRow;
            self.process_using_the_rules_for(InsertionMode::InRow, token);
            return;
        }

        if token.is_end_tag_one_of(tag_set!["tbody", "tfoot", "thead"]) {
            if !self.has_in_table_scope(token.tag_name()) {
                // Parse error. Ignore the token.
                self.parse_error("table body end tag without matching element in table scope");
                return;
            }
            self.clear_the_stack_back_to_a_table_body_context();
            self.pop_current_node();
            self.insertion_mode = InsertionMode::InTable;
            return;
        }

        if token.is_end_tag_one_of(tag_set!["body", "caption", "col", "colgroup", "html", "td", "th", "tr"]) {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in in table body insertion mode");
            return;
        }

        self.process_using_the_rules_for(InsertionMode::InTable, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intr
    fn handle_in_row(&mut self, token: &mut Token) {
        // -> A start tag whose tag name is one of: "th", "td"
        if token.is_start_tag_one_of(tag_set!["td", "th"]) {
            // Clear the stack back to a table row context. (See below.)
            self.clear_the_stack_back_to_a_table_row_context();

            // Insert an HTML element for the token, then switch the insertion mode to "in cell".
            self.insert_html_element_for(token);
            self.insertion_mode = InsertionMode::InCell;

            // Insert a marker at the end of the list of active formatting elements.
            self.insert_marker_at_the_end_of_the_list_of_active_formatting_elements();
            return;
        }

        // -> An end tag whose tag name is "tr"
        if token.is_end_tag_named(tag_id!("tr")) {
            // If the stack of open elements does not have a tr element in table scope, this is a parse error; ignore the token.
            if !self.has_in_table_scope(tag_name!("tr")) {
                // Parse error. Ignore the token.
                self.parse_error("tr end tag without tr element in table scope");
                return;
            }
            // Otherwise:
            // 1. Clear the stack back to a table row context. (See below.)
            self.clear_the_stack_back_to_a_table_row_context();

            // 2. Pop the current node (which will be a tr element) from the stack of open elements.
            //    Switch the insertion mode to "in table body".
            self.pop_until_tag_name_has_been_popped(tag_name!("tr"));
            self.insertion_mode = InsertionMode::InTableBody;
            return;
        }

        // -> A start tag whose tag name is one of: "caption", "col", "colgroup", "tbody", "tfoot", "thead", "tr"
        // -> An end tag whose tag name is "table"
        if token.is_start_tag_one_of(tag_set!["caption", "col", "colgroup", "tbody", "tfoot", "thead", "tr"])
            || token.is_end_tag_named(tag_id!("table"))
        {
            // If the stack of open elements does not have a tr element in table scope, this is a parse error; ignore the token.
            if !self.has_in_table_scope(tag_name!("tr")) {
                self.parse_error("table token in row insertion mode without tr element in table scope");
                return;
            }

            // Otherwise:
            // 1. Clear the stack back to a table row context. (See below.)
            // 2. Pop the current node (which will be a tr element) from the stack of open elements.
            //    Switch the insertion mode to "in table body".
            // 3. Reprocess the token.
            self.process_using_the_rules_for(InsertionMode::InRow, &mut Token::synthetic_end_tag("tr"));
            self.process_using_the_rules_for(InsertionMode::InTableBody, token);
            return;
        }

        // -> An end tag whose tag name is one of: "tbody", "tfoot", "thead"
        if token.is_end_tag_one_of(tag_set!["tbody", "tfoot", "thead"]) {
            // If the stack of open elements does not have an element in table scope that is an HTML element with the same
            // tag name as the token, this is a parse error; ignore the token.
            if !self.has_in_table_scope(token.tag_name()) {
                self.parse_error("table body end tag in row insertion mode without matching element in table scope");
                return;
            }

            // If the stack of open elements does not have a tr element in table scope, ignore the token.
            if !self.has_in_table_scope(tag_name!("tr")) {
                return;
            }

            // Otherwise:
            // 1. Clear the stack back to a table row context. (See below.)
            // 2. Pop the current node (which will be a tr element) from the stack of open elements.
            //    Switch the insertion mode to "in table body".
            // 3. Reprocess the token.
            self.process_using_the_rules_for(InsertionMode::InRow, &mut Token::synthetic_end_tag("tr"));
            self.process_using_the_rules_for(InsertionMode::InTableBody, token);
            return;
        }

        // -> An end tag whose tag name is one of: "body", "caption", "col", "colgroup", "html", "td", "th"
        if token.is_end_tag_one_of(tag_set!["body", "caption", "col", "colgroup", "html", "td", "th"]) {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in in row insertion mode");
            return;
        }

        // -> Anything else
        // Process the token using the rules for the "in table" insertion mode.
        self.process_using_the_rules_for(InsertionMode::InTable, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intd
    fn handle_in_cell(&mut self, token: &mut Token) {
        // -> An end tag whose tag name is one of: "td", "th"
        if token.is_end_tag_one_of(tag_set!["td", "th"]) {
            // If the stack of open elements does not have an element in table scope that is an HTML element with the
            // same tag name as that of the token, then this is a parse error; ignore the token.
            if !self.has_in_table_scope(token.tag_name()) {
                self.parse_error("cell end tag without matching element in table scope");
                return;
            }

            // Otherwise:
            // 1. Generate implied end tags.
            self.generate_implied_end_tags();

            // 2. Now, if the current node is not an HTML element with the same tag name as the token, then this is a parse error.
            if !self.current_node_named(token.tag_name()) {
                self.parse_error("current node does not match cell end tag");
            }

            // 3. Pop elements from the stack of open elements until an HTML element with the same tag name as the token
            // has been popped from the stack.
            self.pop_until_tag_name_has_been_popped(token.tag_name());

            // 4. Clear the list of active formatting elements up to the last marker.
            self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();

            // 5. Switch the insertion mode to "in row".
            self.insertion_mode = InsertionMode::InRow;
            return;
        }

        // -> A start tag whose tag name is one of: "caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr"
        if token.is_start_tag_one_of(tag_set![
            "caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr"
        ]) {
            // FIXME: Assert: the stack of open elements has a td or th element in table scope.
            if !self.has_in_table_scope(tag_name!("td")) && !self.has_in_table_scope(tag_name!("th")) {
                self.parse_error("table token in cell insertion mode without cell element in table scope");
                return;
            }

            // Close the cell (see below) and reprocess the token.
            self.close_the_cell();
            self.process_using_the_rules_for(self.insertion_mode, token);
            return;
        }

        // -> An end tag whose tag name is one of: "body", "caption", "col", "colgroup", "html"
        if token.is_end_tag_one_of(tag_set!["body", "caption", "col", "colgroup", "html"]) {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in in cell insertion mode");
            return;
        }

        // -> An end tag whose tag name is one of: "table", "tbody", "tfoot", "thead", "tr"
        if token.is_end_tag_one_of(tag_set!["table", "tbody", "tfoot", "thead", "tr"]) {
            // If the stack of open elements does not have an element in table scope that is an HTML element with the same
            // tag name as that of the token, then this is a parse error; ignore the token.
            if !self.has_in_table_scope(token.tag_name()) {
                self.parse_error("table end tag in cell insertion mode without matching element in table scope");
                return;
            }

            // Otherwise, close the cell (see below) and reprocess the token.
            self.close_the_cell();
            self.process_using_the_rules_for(self.insertion_mode, token);
            return;
        }

        // -> Anything else
        // Process the token using the rules for the "in body" insertion mode.
        self.process_using_the_rules_for(InsertionMode::InBody, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incdata
    fn handle_text(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Character {
            self.insert_character(token.code_point);
            return;
        }

        if token.token_type == TokenType::EndOfFile {
            // Parse error.
            self.parse_error("end of file in text insertion mode");
            if self.current_node_named(tag_name!("script")) {
                self.mark_script_already_started(self.expect_current_node());
            }
            self.pop_current_node();
            self.insertion_mode = self.original_insertion_mode;
            self.process_using_the_rules_for(self.insertion_mode, token);
            return;
        }

        if token.is_end_tag_named(tag_id!("script")) && self.current_node_named(tag_name!("script")) {
            self.flush_character_insertions();
            let script = self.expect_current_node();
            self.pop_current_node();
            self.insertion_mode = self.original_insertion_mode;
            // https://html.spec.whatwg.org/multipage/parsing.html#scripting-mode
            // The Fragment scripting mode treats parser-inserted scripts as if they were not parser-inserted, allowing,
            // for example, executing scripts when applying a fragment created by createContextualFragment().
            if self.parsing_fragment {
                // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
                // NB: The parser does not prepare scripts in the fragment case, but their script text value still
                //     has to be set to their child text content, so that they can run once inserted into a document.
                (self.dom.set_script_text_from_parser)(&mut self.host, script);
                return;
            }
            self.pending_script = Some(script);
            return;
        }

        if token.is_end_tag() {
            self.pop_current_node();
            self.insertion_mode = self.original_insertion_mode;
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-intemplate
    fn handle_in_template(&mut self, token: &mut Token) {
        // -> A character token
        // -> A comment token
        // -> A processing instruction token
        // -> A DOCTYPE token
        if token.token_type == TokenType::Character
            || token.token_type == TokenType::Comment
            || token.token_type == TokenType::ProcessingInstruction
            || token.token_type == TokenType::Doctype
        {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> A start tag whose tag name is one of: "base", "basefont", "bgsound", "link", "meta", "noframes", "script", "style", "template", "title"
        // -> An end tag whose tag name is "template"
        if token.is_start_tag_one_of(tag_set![
            "base", "basefont", "bgsound", "link", "meta", "noframes", "script", "style", "template", "title"
        ]) || token.is_end_tag_named(tag_id!("template"))
        {
            // Process the token using the rules for the "in head" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        // -> A start tag whose tag name is one of: "caption", "colgroup", "tbody", "tfoot", "thead"
        if token.is_start_tag_one_of(tag_set!["caption", "colgroup", "tbody", "tfoot", "thead"]) {
            // Pop the current template insertion mode off the stack of template insertion modes.
            self.stack_of_template_insertion_modes.pop();
            // Push "in table" onto the stack of template insertion modes so that it is the new current template insertion mode.
            self.stack_of_template_insertion_modes.push(InsertionMode::InTable);
            // Switch the insertion mode to "in table", and reprocess the token.
            self.insertion_mode = InsertionMode::InTable;
            self.process_using_the_rules_for(InsertionMode::InTable, token);
            return;
        }

        // -> A start tag whose tag name is "col"
        if token.is_start_tag_named(tag_id!("col")) {
            // Pop the current template insertion mode off the stack of template insertion modes.
            self.stack_of_template_insertion_modes.pop();
            // Push "in column group" onto the stack of template insertion modes so that it is the new current template insertion mode.
            self.stack_of_template_insertion_modes
                .push(InsertionMode::InColumnGroup);
            // Switch the insertion mode to "in column group", and reprocess the token.
            self.insertion_mode = InsertionMode::InColumnGroup;
            self.process_using_the_rules_for(InsertionMode::InColumnGroup, token);
            return;
        }

        // -> A start tag whose tag name is "tr"
        if token.is_start_tag_named(tag_id!("tr")) {
            // Pop the current template insertion mode off the stack of template insertion modes.
            self.stack_of_template_insertion_modes.pop();
            // Push "in table body" onto the stack of template insertion modes so that it is the new current template insertion mode.
            self.stack_of_template_insertion_modes.push(InsertionMode::InTableBody);
            // Switch the insertion mode to "in table body", and reprocess the token.
            self.insertion_mode = InsertionMode::InTableBody;
            self.process_using_the_rules_for(InsertionMode::InTableBody, token);
            return;
        }

        // -> A start tag whose tag name is one of: "td", "th"
        if token.is_start_tag_one_of(tag_set!["td", "th"]) {
            // Pop the current template insertion mode off the stack of template insertion modes.
            self.stack_of_template_insertion_modes.pop();
            // Push "in row" onto the stack of template insertion modes so that it is the new current template insertion mode.
            self.stack_of_template_insertion_modes.push(InsertionMode::InRow);
            // Switch the insertion mode to "in row", and reprocess the token.
            self.insertion_mode = InsertionMode::InRow;
            self.process_using_the_rules_for(InsertionMode::InRow, token);
            return;
        }

        // -> Any other start tag
        if token.is_start_tag() {
            // Pop the current template insertion mode off the stack of template insertion modes.
            self.stack_of_template_insertion_modes.pop();
            // Push "in body" onto the stack of template insertion modes so that it is the new current template insertion mode.
            self.stack_of_template_insertion_modes.push(InsertionMode::InBody);
            // Switch the insertion mode to "in body", and reprocess the token.
            self.insertion_mode = InsertionMode::InBody;
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> Any other end tag
        if token.is_end_tag() {
            // Parse error. Ignore the token.
            self.parse_error("unexpected end tag in in template insertion mode");
            return;
        }

        // -> An end-of-file token
        if token.token_type == TokenType::EndOfFile {
            // If there is no template element on the stack of open elements, then stop parsing. (fragment case)
            if !self.has_template_element_on_stack_of_open_elements() {
                self.stop_parsing();
                return;
            }

            // Otherwise, this is a parse error.
            self.parse_error("end of file in in template insertion mode");

            // Pop elements from the stack of open elements until a template element has been popped from the stack.
            self.pop_until_tag_name_has_been_popped(tag_name!("template"));

            // Clear the list of active formatting elements up to the last marker.
            self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();

            // Pop the current template insertion mode off the stack of template insertion modes.
            self.stack_of_template_insertion_modes.pop();

            // Reset the insertion mode appropriately.
            self.reset_the_insertion_mode_appropriately();

            // Reprocess the token.
            self.process_using_the_rules_for(self.insertion_mode, token);
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-afterbody
    fn handle_after_body(&mut self, token: &mut Token) {
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
        //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        if token.is_parser_whitespace() {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment as the last child of the first element in the stack of open elements (the html element).
            if let Some(html) = self.stack_of_open_elements.first() {
                self.append_comment_to_node(html.handle, token.comment_data());
            }
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction given (the first element in the stack of open elements (the html
            // element), null).
            if let Some(html) = self.stack_of_open_elements.first() {
                self.append_processing_instruction_to_node(html.handle, token);
            }
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in after body insertion mode");
            return;
        }

        // -> A start tag whose tag name is "html"
        if token.is_start_tag_named(tag_id!("html")) {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> An end tag whose tag name is "html"
        if token.is_end_tag_named(tag_id!("html")) {
            // If the parser's fragment context element is non-null, this is a parse error; ignore the token.
            // (fragment case)
            if self.parsing_fragment {
                // Parse error. Ignore the token.
                self.parse_error("html end tag in after body insertion mode for fragment");
            }
            // Otherwise, switch the insertion mode to "after after body".
            else {
                self.insertion_mode = InsertionMode::AfterAfterBody;
            }
            return;
        }

        // -> An end-of-file token
        if token.token_type == TokenType::EndOfFile {
            // Stop parsing.
            self.stop_parsing();
            return;
        }

        // -> Anything else
        // Parse error. Switch the insertion mode to "in body" and reprocess the token.
        self.parse_error("unexpected token in after body insertion mode");
        self.insertion_mode = InsertionMode::InBody;
        self.process_using_the_rules_for(InsertionMode::InBody, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#the-after-after-body-insertion-mode
    fn handle_after_after_body(&mut self, token: &mut Token) {
        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment as the last child of the Document object.
            let document = self.document_node();
            self.append_comment_to_node(document, token.comment_data());
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction given (the Document object, null).
            let document = self.document_node();
            self.append_processing_instruction_to_node(document, token);
            return;
        }

        // -> A DOCTYPE token
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
        //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        // -> A start tag whose tag name is "html"
        if token.token_type == TokenType::Doctype
            || token.is_parser_whitespace()
            || token.is_start_tag_named(tag_id!("html"))
        {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> An end-of-file token
        if token.token_type == TokenType::EndOfFile {
            // Stop parsing.
            self.stop_parsing();
            return;
        }

        // Parse error.
        self.parse_error("unexpected token in after after body insertion mode");
        self.insertion_mode = InsertionMode::InBody;
        self.process_using_the_rules_for(InsertionMode::InBody, token);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#the-after-after-frameset-insertion-mode
    fn handle_after_after_frameset(&mut self, token: &mut Token) {
        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment as the last child of the Document object.
            let document = self.document_node();
            self.append_comment_to_node(document, token.comment_data());
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction given (the Document object, null).
            let document = self.document_node();
            self.append_processing_instruction_to_node(document, token);
            return;
        }

        // -> A DOCTYPE token
        // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
        //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
        // -> A start tag whose tag name is "html"
        if token.token_type == TokenType::Doctype
            || token.is_parser_whitespace()
            || token.is_start_tag_named(tag_id!("html"))
        {
            // Process the token using the rules for the "in body" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InBody, token);
            return;
        }

        // -> An end-of-file token
        if token.token_type == TokenType::EndOfFile {
            // Stop parsing.
            self.stop_parsing();
            return;
        }

        // -> A start tag whose tag name is "noframes"
        if token.is_start_tag_named(tag_id!("noframes")) {
            // Process the token using the rules for the "in head" insertion mode.
            self.process_using_the_rules_for(InsertionMode::InHead, token);
            return;
        }

        // -> Anything else
        // Parse error. Ignore the token.
        self.parse_error("unexpected token in after after frameset insertion mode");
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inforeign
    fn process_using_the_rules_for_foreign_content(&mut self, token: &mut Token) {
        if token.token_type == TokenType::Character {
            // -> A character token that is U+0000 NULL
            if token.code_point == 0 {
                // Parse error. Insert a U+FFFD REPLACEMENT CHARACTER character.
                self.parse_error("U+0000 character token in foreign content");
                self.insert_character(0xfffd);
                return;
            }

            // -> A character token that is one of U+0009 CHARACTER TABULATION, U+000A LINE FEED (LF), U+000C FORM FEED (FF),
            //    U+000D CARRIAGE RETURN (CR), or U+0020 SPACE
            //        Insert the token's character.
            // -> Any other character token
            //        Insert the token's character.
            //        Set the frameset-ok flag to "not ok".
            self.insert_character(token.code_point);
            if !token.is_parser_whitespace() {
                self.frameset_ok = false;
            }
            return;
        }

        // -> A comment token
        if token.token_type == TokenType::Comment {
            // Insert a comment.
            self.insert_comment(token.comment_data(), None);
            return;
        }

        // -> A processing instruction token
        if token.token_type == TokenType::ProcessingInstruction {
            // Insert a processing instruction.
            self.insert_processing_instruction(token, None);
            return;
        }

        // -> A DOCTYPE token
        if token.token_type == TokenType::Doctype {
            // Parse error. Ignore the token.
            self.parse_error("DOCTYPE token in foreign content");
            return;
        }

        // -> A start tag whose tag name is one of: "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div",
        //    "dl", "dt", "em", "embed", "h1", "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing",
        //    "menu", "meta", "nobr", "ol", "p", "pre", "ruby", "s", "small", "span", "strong", "strike", "sub", "sup",
        //    "table", "tt", "u", "ul", "var"
        // -> A start tag whose tag name is "font", if the token has any attributes named "color", "face", or "size"
        // -> An end tag whose tag name is "br", "p"
        if is_foreign_content_breakout_token(token) {
            // Parse error.
            self.parse_error("HTML breakout token in foreign content");

            // While the current node is not a MathML text integration point, an HTML integration point, or an element in
            // the HTML namespace, pop elements from the stack of open elements.
            while self.stack_of_open_elements.last().is_some_and(|node| {
                node.namespace_ != RustFfiHtmlNamespace::Html
                    && !is_mathml_text_integration_point(node)
                    && !is_html_integration_point(node)
            }) {
                self.pop_current_node();
            }
            // Reprocess the token according to the rules given in the section corresponding to the current insertion
            // mode in HTML content.
            self.process_using_the_rules_for(self.insertion_mode, token);
            return;
        }

        // -> Any other start tag
        if token.is_start_tag() {
            // If the adjusted current node is an element in the MathML namespace, adjust MathML attributes for the token.
            // (This fixes the case of MathML attributes that are not all lowercase.)

            // If the adjusted current node is an element in the SVG namespace, and the token's tag name is one of
            // the ones in the first column of the following table, change the tag name to the name given in the
            // corresponding cell in the second column. (This fixes the case of SVG elements that are not all lowercase.)

            // If the adjusted current node is an element in the SVG namespace, adjust SVG attributes for the token.
            // (This fixes the case of SVG attributes that are not all lowercase.)

            // Adjust foreign attributes for the token. (This fixes the use of namespaced attributes, in particular
            // XLink in SVG.)
            let namespace_ = self
                .adjusted_current_node()
                .map(|node| node.namespace_)
                .unwrap_or(RustFfiHtmlNamespace::Html);

            // Insert a foreign element for the token, with the adjusted current node's namespace.
            // NB: The insertion helper applies the tag-name and attribute adjustments described above.
            let element = self.insert_foreign_element_for(token, namespace_, false);

            // If the token has its self-closing flag set, then run the appropriate steps from the following list:
            if token.is_self_closing() {
                // -> If the token's tag name is "script", and the new current node is in the SVG namespace
                //        Acknowledge the token's self-closing flag, and then act as described in the steps for a
                //        "script" end tag below.
                // -> Otherwise
                //        Pop the current node off the stack of open elements and acknowledge the token's self-closing flag.
                // NB: Self-closing and explicit SVG script end tags use the same pending-script helper.
                self.pop_current_node();
                if namespace_ == RustFfiHtmlNamespace::Svg && *token.tag_name() == tag_name!("script") {
                    self.process_svg_script(element);
                }
            }
            return;
        }

        // -> An end tag whose tag name is "script", if the current node is an SVG script element
        if token.is_end_tag_named(tag_id!("script"))
            && self.stack_of_open_elements.last().is_some_and(|node| {
                node.namespace_ == RustFfiHtmlNamespace::Svg && node.local_name == tag_name!("script")
            })
        {
            self.flush_character_insertions();
            let script = self.expect_current_node();

            // Pop the current node off the stack of open elements.
            self.pop_current_node();
            self.process_svg_script(script);
            return;
        }

        // -> Any other end tag
        if token.is_end_tag() {
            // 1. Initialize node to be the current node (the bottommost node of the stack).
            assert!(!self.stack_of_open_elements.is_empty());
            let mut index = self.stack_of_open_elements.len() - 1;

            // FIXME: 2. If node's tag name, converted to ASCII lowercase, is not the same as the tag name of the token, then this is a parse error.

            // 3. Loop: If node is the topmost element in the stack of open elements, then return. (fragment case)
            loop {
                if index == 0 {
                    return;
                }

                // 4. If node's tag name, converted to ASCII lowercase, is the same as the tag name of the token, pop
                //    elements from the stack of open elements until node has been popped from the stack, and then return.
                if self.stack_of_open_elements[index]
                    .local_name
                    .eq_ignore_ascii_case(token.tag_name())
                {
                    self.flush_character_insertions();
                    while self.stack_of_open_elements.len() > index {
                        self.pop_stack_node();
                    }
                    return;
                }

                // 5. Set node to the previous entry in the stack of open elements.
                index -= 1;

                // 6. If node is not an element in the HTML namespace, return to the step labeled loop.
                if self.stack_of_open_elements[index].namespace_ != RustFfiHtmlNamespace::Html {
                    continue;
                }

                // 7. Otherwise, process the token according to the rules given in the section corresponding to the
                //    current insertion mode in HTML content.
                self.process_using_the_rules_for(self.insertion_mode, token);
                return;
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#generic-rcdata-element-parsing-algorithm
    fn parse_generic_rcdata_element(&mut self, token: &mut Token) {
        // 1. Insert an HTML element for the token.
        self.insert_html_element_for(token);
        // 2. Switch the tokenizer to the RCDATA state.
        self.switch_tokenizer_to(State::RCDATA);
        // 3. Set the original insertion mode to the current insertion mode.
        self.original_insertion_mode = self.insertion_mode;
        // 4. Then, switch the insertion mode to "text".
        self.insertion_mode = InsertionMode::Text;
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#generic-raw-text-element-parsing-algorithm
    fn parse_generic_raw_text_element(&mut self, token: &mut Token) {
        // 1. Insert an HTML element for the token.
        self.insert_html_element_for(token);
        // 2. Switch the tokenizer to the RAWTEXT state.
        self.switch_tokenizer_to(State::RAWTEXT);
        // 3. Set the original insertion mode to the current insertion mode.
        self.original_insertion_mode = self.insertion_mode;
        // 4. Then, switch the insertion mode to "text".
        self.insertion_mode = InsertionMode::Text;
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#quirks-mode-doctypes
    fn which_quirks_mode(&self, token: &Token) -> QuirksMode {
        let doctype = token.doctype_data();
        if doctype.force_quirks {
            return QuirksMode::Yes;
        }
        if doctype.name != "html" {
            return QuirksMode::Yes;
        }
        let public_identifier = doctype.public_identifier.as_slice();
        let system_identifier = doctype.system_identifier.as_slice();
        if public_identifier.eq_ignore_ascii_case("-//W3O//DTD W3 HTML Strict 3.0//EN//")
            || public_identifier.eq_ignore_ascii_case("-/W3C/DTD HTML 4.0 Transitional/EN")
            || public_identifier.eq_ignore_ascii_case("HTML")
            || system_identifier.eq_ignore_ascii_case("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd")
        {
            return QuirksMode::Yes;
        }
        if QUIRKS_PUBLIC_IDS
            .iter()
            .any(|public_id| public_identifier.starts_with_ignore_ascii_case(public_id))
        {
            return QuirksMode::Yes;
        }
        if public_identifier.starts_with_ignore_ascii_case("-//W3C//DTD HTML 4.01 Frameset//")
            || public_identifier.starts_with_ignore_ascii_case("-//W3C//DTD HTML 4.01 Transitional//")
        {
            return if system_identifier.is_empty() {
                QuirksMode::Yes
            } else {
                QuirksMode::Limited
            };
        }
        if public_identifier.starts_with_ignore_ascii_case("-//W3C//DTD XHTML 1.0 Frameset//")
            || public_identifier.starts_with_ignore_ascii_case("-//W3C//DTD XHTML 1.0 Transitional//")
        {
            return QuirksMode::Limited;
        }
        QuirksMode::No
    }

    fn document_node(&self) -> TreeNode {
        (self.dom.document_node)(&self.host)
    }

    fn document_html_element(&self) -> Option<TreeNode> {
        (self.dom.document_html_element)(&self.host)
    }

    fn current_node_handle(&self) -> Option<TreeNode> {
        self.stack_of_open_elements.last().map(|node| node.handle)
    }

    fn expect_current_node(&self) -> TreeNode {
        self.current_node_handle()
            .expect("the stack of open elements has a current node")
    }

    fn current_insertion_parent_handle(&self) -> Option<TreeNode> {
        self.stack_of_open_elements
            .last()
            .map(|node| node.template_content.unwrap_or(node.handle))
    }

    fn current_node_named(&self, tag_name: impl HtmlNameMatcher) -> bool {
        self.stack_of_open_elements
            .last()
            .is_some_and(|node| tag_name.matches(&node.local_name) && node.namespace_ == RustFfiHtmlNamespace::Html)
    }

    fn current_node_is_one_of(&self, tag_names: &[KnownName]) -> bool {
        self.stack_of_open_elements
            .last()
            .is_some_and(|node| node.namespace_ == RustFfiHtmlNamespace::Html && node.local_name.is_one_of(tag_names))
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#adjusted-current-node
    fn adjusted_current_node(&self) -> Option<&StackNode> {
        // The adjusted current node is the parser's fragment context element if that element is non-null and the stack
        // of open elements has only one element in it (fragment case); otherwise, the adjusted current node is the
        // current node.
        if self.parsing_fragment && self.stack_of_open_elements.len() == 1 {
            return self.context_element.as_ref();
        }
        self.stack_of_open_elements.last()
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-an-html-element
    fn insert_html_element_named(&mut self, name: &str) -> TreeNode {
        // To insert an HTML element given a token token: insert a foreign element given token and the HTML namespace.
        self.insert_foreign_element_for(&Token::synthetic_start_tag(name), RustFfiHtmlNamespace::Html, false)
    }

    fn insert_html_element_for_document(&mut self, token: &Token, document: TreeNode) -> TreeNode {
        self.flush_character_insertions();
        let attributes = attributes_of_token(self.take_attribute_buffer(), token, RustFfiHtmlNamespace::Html);
        let local_name = token.tag_name();
        let element = self.create_element(
            document,
            RustFfiHtmlNamespace::Html,
            None,
            local_name,
            &attributes,
            token.had_duplicate_attribute(),
        );
        self.recycle_attribute_buffer(attributes);
        // NB: Creating element can run a custom element constructor, which can insert element or another element into
        //     the Document. Skip the insertion in that case, as step 2 of "insert an element at the adjusted insertion
        //     location" does.
        let cannot_be_inserted = (self.dom.element_cannot_be_inserted)(&self.host, document, element);
        // NB: When the parser's parser sanitizer configuration is not null, the element is inserted as described in
        //     "insert an element at the adjusted insertion location" with (the Document, null), so that a removed html
        //     element is not inserted.
        if !cannot_be_inserted && self.sanitizer_action(element) == SanitizerAction::Keep {
            self.append_child(document, element);
        }
        self.stack_of_open_elements.push(StackNode {
            handle: element,
            local_name: local_name.clone(),
            namespace_: RustFfiHtmlNamespace::Html,
            namespace_uri: None,
            attributes: OwnedAttributes::default(),
            template_content: None,
            may_be_indicated: may_be_an_indicated_element(token, RustFfiHtmlNamespace::Html, local_name),
        });
        element
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-an-html-element
    fn insert_html_element_for(&mut self, token: &Token) -> TreeNode {
        // To insert an HTML element given a token token: insert a foreign element given token and the HTML namespace.
        self.insert_foreign_element_for(token, RustFfiHtmlNamespace::Html, false)
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-a-foreign-element
    // To insert a foreign element, given a token token and a string namespace:
    // NB: only_add_to_element_stack is an implementation parameter used to defer template insertion.
    fn insert_foreign_element_for(
        &mut self,
        token: &Token,
        namespace_: RustFfiHtmlNamespace,
        only_add_to_element_stack: bool,
    ) -> TreeNode {
        self.flush_character_insertions();
        // 1. Let element be the result of creating an element for the token given token, namespace, and the target
        //    parent of the appropriate place for inserting a node.
        let adjusted_insertion_location = self.appropriate_place_for_inserting_node(None);
        let local_name = adjusted_foreign_tag_name(token.tag_name(), namespace_);
        let attributes = attributes_of_token(self.take_attribute_buffer(), token, namespace_);
        let owned_attributes =
            if namespace_ == RustFfiHtmlNamespace::MathMl && local_name == tag_name!("annotation-xml") {
                owned_attributes_from_token(token, namespace_)
            } else {
                OwnedAttributes::default()
            };
        let namespace_uri = if namespace_ == RustFfiHtmlNamespace::Other {
            self.adjusted_current_node()
                .and_then(|node| node.namespace_uri.as_ref())
                .map(ToOwned::to_owned)
        } else {
            None
        };
        let element = self.create_element(
            adjusted_insertion_location.parent,
            namespace_,
            namespace_uri.as_deref(),
            &local_name,
            &attributes,
            token.had_duplicate_attribute(),
        );
        if local_name == tag_name!("script")
            && (namespace_ == RustFfiHtmlNamespace::Html || namespace_ == RustFfiHtmlNamespace::Svg)
        {
            let source_line = self.source_line_number_for_script_token(token);
            self.set_script_source_line(element, source_line);
        }
        self.recycle_attribute_buffer(attributes);
        // 2. Insert an element at the adjusted insertion location with element.
        // NOTE: The location is computed anew in that algorithm, since creating element can run script that changes
        //       the DOM.
        // NB: Deferred template insertion skips this step using the implementation parameter.
        if !only_add_to_element_stack {
            self.insert_element_at_adjusted_insertion_location(element, None, false);
        }
        let template_content = if namespace_ == RustFfiHtmlNamespace::Html && local_name == tag_name!("template") {
            Some(self.template_content(element))
        } else {
            None
        };
        // 3. Push element onto the stack of open elements so that it is the new current node.
        self.stack_of_open_elements.push(StackNode {
            handle: element,
            local_name: local_name.clone(),
            namespace_,
            namespace_uri,
            attributes: owned_attributes,
            template_content,
            may_be_indicated: may_be_an_indicated_element(token, namespace_, &local_name),
        });
        // 4. Return element.
        element
    }

    fn insert_html_element_for_active_formatting_element(
        &mut self,
        entry: &ActiveFormattingElement,
        parent: TreeNode,
    ) -> TreeNode {
        let adjusted_insertion_location = self.appropriate_place_for_inserting_node(Some(parent));
        let element = self.create_html_element_for_active_formatting_element(entry, adjusted_insertion_location.parent);
        self.insert_element_at_adjusted_insertion_location(element, None, false);
        self.stack_of_open_elements.push(StackNode {
            handle: element,
            local_name: entry.local_name.clone(),
            namespace_: RustFfiHtmlNamespace::Html,
            namespace_uri: None,
            may_be_indicated: owned_attributes_may_be_indicated(&entry.local_name, &entry.attributes),
            attributes: entry.attributes.clone(),
            template_content: None,
        });
        element
    }

    fn create_html_element_for_active_formatting_element(
        &mut self,
        entry: &ActiveFormattingElement,
        parent: TreeNode,
    ) -> TreeNode {
        self.flush_character_insertions();
        let mut attributes: Vec<TreeAttribute<'_>> = self.take_attribute_buffer();
        attributes.extend(entry.attributes.iter().map(|attribute| TreeAttribute {
            local_name: attribute.local_name.clone(),
            prefix: attribute.prefix.as_ref().map(CodeUnits::as_slice),
            namespace_: attribute.namespace_,
            value: attribute.value.as_slice(),
        }));
        let element = self.create_element(
            parent,
            RustFfiHtmlNamespace::Html,
            None,
            &entry.local_name,
            &attributes,
            false,
        );
        self.recycle_attribute_buffer(attributes);
        element
    }

    fn take_attribute_buffer(&mut self) -> Vec<TreeAttribute<'static>> {
        std::mem::take(&mut self.attribute_buffer)
    }

    fn recycle_attribute_buffer(&mut self, mut attributes: Vec<TreeAttribute<'_>>) {
        attributes.clear();
        if attributes.capacity() <= 64 {
            // OPTIMIZATION: Collecting the items of a vector into one of the same layout keeps its allocation.
            self.attribute_buffer = attributes
                .into_iter()
                .map(|_| unreachable!("the buffer is empty"))
                .collect();
        }
    }

    fn create_element(
        &mut self,
        intended_parent: TreeNode,
        namespace_: RustFfiHtmlNamespace,
        namespace_uri: Option<&[u16]>,
        local_name: &HtmlName,
        attributes: &[TreeAttribute<'_>],
        had_duplicate_attribute: bool,
    ) -> TreeNode {
        // https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token
        // NB: An element is not associated with a form element that was replaced with its children as part of
        //     sanitization, nor while the parser's fragment context element is non-null, see step 22 of "create an
        //     element for the token", so the form element is null then.
        let form_element = self.form_element.filter(|form_element| {
            !self.parsing_fragment && !self.insertion_target_redirection_map.contains_key(form_element)
        });
        let parsing_template_contents = self.parsing_template_contents();
        (self.dom.create_element)(
            &mut self.host,
            ElementForToken {
                intended_parent,
                namespace_,
                namespace_uri,
                local_name,
                attributes,
                had_duplicate_attribute,
                form_element,
                parsing_template_contents,
            },
        )
    }

    fn parse_error(&self, message: &str) {
        if HTML_PARSER_DEBUG {
            ak::dbgln!("HTML parse error: {message}");
        }
    }

    fn stop_parsing(&mut self) {
        self.stop_parsing_requested = true;
    }

    fn mark_script_already_started(&mut self, element: TreeNode) {
        (self.dom.mark_script_already_started)(&mut self.host, element);
    }

    fn parse_error_if_stack_contains_unexpected_node_at_end_of_body(&self) {
        for node in &self.stack_of_open_elements {
            if node.namespace_ != RustFfiHtmlNamespace::Html
                || !tag_name_is_one_of!(
                    node.local_name,
                    "dd",
                    "dt",
                    "li",
                    "optgroup",
                    "option",
                    "p",
                    "rb",
                    "rp",
                    "rt",
                    "rtc",
                    "tbody",
                    "td",
                    "tfoot",
                    "th",
                    "thead",
                    "tr",
                    "body",
                    "html"
                )
            {
                self.parse_error("unexpected node on stack at end of body");
                break;
            }
        }
    }

    fn create_document_type(
        &mut self,
        name: Utf16View<'_>,
        public_id: Utf16View<'_>,
        system_id: Utf16View<'_>,
    ) -> TreeNode {
        (self.dom.create_document_type)(&mut self.host, name, public_id, system_id)
    }

    fn create_comment(&mut self, data: Utf16View<'_>) -> TreeNode {
        (self.dom.create_comment)(&mut self.host, data)
    }

    fn append_child(&mut self, parent: TreeNode, child: TreeNode) {
        (self.dom.append_child)(&mut self.host, parent, child);
    }

    fn remove_node(&mut self, node: TreeNode) {
        (self.dom.remove_node)(&mut self.host, node);
    }

    fn insert_node_at_insertion_location(&mut self, insertion_location: AdjustedInsertionLocation, child: TreeNode) {
        (self.dom.insert_node)(&mut self.host, insertion_location, child, false);
    }

    fn reinsert_last_node_at_insertion_location(
        &mut self,
        insertion_location: AdjustedInsertionLocation,
        last_node: TreeNode,
    ) {
        (self.dom.reinsert_last_node)(&mut self.host, insertion_location, last_node);
    }

    // https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#get-the-sanitizer-action-for-an-element-name
    // NB: Returns "Keep" when the parser's parser sanitizer configuration is null.
    fn sanitizer_action(&self, element: TreeNode) -> SanitizerAction {
        if !self.sanitizing {
            return SanitizerAction::Keep;
        }
        (self.dom.sanitizer_action)(&self.host, element)
    }

    fn set_insertion_target_redirection(&mut self, element: TreeNode, location: AdjustedInsertionLocation) {
        let reference_child = if location.offset == APPEND_CHILD_OFFSET {
            None
        } else {
            (self.dom.child_at_index)(&self.host, location.parent, location.offset)
        };
        self.insertion_target_redirection_map.insert(
            element,
            RedirectedInsertionLocation {
                parent: location.parent,
                reference_child,
            },
        );
    }

    fn insertion_target_redirection(&self, target_parent: TreeNode) -> Option<AdjustedInsertionLocation> {
        if self.insertion_target_redirection_map.is_empty() {
            return None;
        }
        let location = self.insertion_target_redirection_map.get(&target_parent)?;
        // AD-HOC: If the reference child has been removed or moved to another node, nodes are instead appended to the
        //         parent.
        let offset = location
            .reference_child
            .filter(|reference_child| self.parent_node(*reference_child) == Some(location.parent))
            .map_or(APPEND_CHILD_OFFSET, |reference_child| self.node_index(reference_child));
        Some(AdjustedInsertionLocation {
            parent: location.parent,
            offset,
        })
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-an-element-at-the-adjusted-insertion-location
    fn insert_element_at_adjusted_insertion_location(
        &mut self,
        element: TreeNode,
        insertion_location: Option<AdjustedInsertionLocation>,
        already_sanitized: bool,
    ) {
        // 1. Let (targetParent, referenceChild) be the adjusted insertion location given overrideLocation.
        // NB: The implementation names overrideLocation insertion_location.
        let insertion_location = self.limit_nesting_depth(self.adjusted_insertion_location(insertion_location));

        // 2. If any of the following are true:
        //    - element's parent is non-null;
        //    - element is a host-including inclusive ancestor of targetParent; or
        //    - targetParent is a Document node that already has an element child,
        //    then return.
        // NB: Creating element can run a custom element constructor, which can move element or targetParent.
        if (self.dom.element_cannot_be_inserted)(&self.host, insertion_location.parent, element) {
            return;
        }

        // 3. If alreadySanitized is false and the parser's parser sanitizer configuration is not null:
        if !already_sanitized && self.sanitizing {
            // 1. Let action be the result of getting the sanitizer action for an element name given element's local
            //    name, element's namespace, and the parser's parser sanitizer configuration.
            let action = self.sanitizer_action(element);

            // 2. For each attribute of element's attribute list:
            //    1. Assert: the result of checking if a sanitizer config allows an attribute given attribute's local
            //       name, attribute's namespace, attribute's value, element's local name, element's namespace, and the
            //       parser's parser sanitizer configuration is true.
            //    NOTE: Attributes are sanitized when the element is created from the token.

            // 3. Assert: if targetParent is a Document, then action is not "Replace with children".
            debug_assert!(
                action != SanitizerAction::ReplaceWithChildren || insertion_location.parent != self.document_node()
            );

            // 4. Switch on action:
            match action {
                // -> "Replace with children"
                //    Set the parser's insertion target redirection map[element] to (targetParent, referenceChild),
                //    and return.
                SanitizerAction::ReplaceWithChildren => {
                    self.set_insertion_target_redirection(element, insertion_location);
                    return;
                }
                // -> "Remove"
                //    Return.
                SanitizerAction::Remove => return,
                // -> "Keep"
                //    Do nothing.
                SanitizerAction::Keep => {}
            }
        }

        // FIXME: 4. Assert: ensure pre-insert validity given element, targetParent, referenceChild, and « » does not throw.
        // 5. If the parser's fragment context element is null, then push a new element queue onto element's relevant
        //    agent's custom element reactions stack.
        // 6. Insert element into targetParent before referenceChild.
        // 7. If the parser's fragment context element is null, then pop the element queue from element's relevant agent's
        //    custom element reactions stack, and invoke custom element reactions in that queue.
        // NB: Steps 5 through 7 are implemented by the host.
        let queue_custom_element_reactions = !self.parsing_fragment;
        (self.dom.insert_node)(
            &mut self.host,
            insertion_location,
            element,
            queue_custom_element_reactions,
        );
    }

    fn parent_node(&self, node: TreeNode) -> Option<TreeNode> {
        (self.dom.parent_node)(&self.host, node)
    }

    fn node_index(&self, node: TreeNode) -> usize {
        (self.dom.node_index)(&self.host, node)
    }

    fn handle_element_popped(&mut self, node: &StackNode) {
        if requires_element_popped_callback(node) {
            (self.dom.handle_element_popped)(&mut self.host, node.handle);
        }
    }

    fn set_script_source_line(&mut self, element: TreeNode, source_line_number: usize) {
        (self.dom.set_script_source_line)(&mut self.host, element, source_line_number);
    }

    fn process_svg_script(&mut self, element: TreeNode) {
        self.pending_svg_script = Some(element);
    }

    fn move_all_children(&mut self, from: TreeNode, to: TreeNode) {
        (self.dom.move_all_children)(&mut self.host, from, to);
    }

    fn template_content(&mut self, element: TreeNode) -> TreeNode {
        (self.dom.template_content)(&mut self.host, element)
    }

    fn attach_declarative_shadow_root(&mut self, init: DeclarativeShadowRootInit) -> Option<TreeNode> {
        (self.dom.attach_declarative_shadow_root)(&mut self.host, init)
    }

    fn is_shadow_host(&self, node: TreeNode) -> bool {
        (self.dom.is_shadow_host)(&self.host, node)
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inhead:attr-template-shadowrootmode
    fn handle_template_start_tag(&mut self, token: &Token) {
        // 1. Let templateStartTag be the start tag.
        // 2. Insert a marker at the end of the list of active formatting elements.
        self.insert_marker_at_the_end_of_the_list_of_active_formatting_elements();

        // 3. Set the frameset-ok flag to "not ok".
        self.frameset_ok = false;

        // 4. Switch the insertion mode to "in template".
        self.insertion_mode = InsertionMode::InTemplate;

        // 5. Push "in template" onto the stack of template insertion modes so that it is the new current template insertion mode.
        self.stack_of_template_insertion_modes.push(InsertionMode::InTemplate);

        // 6. Let declarativeShadowHostElement be the current node.
        // NOTE: This is not the adjusted current node, so that in the fragment case a top-level template element never
        //       attaches a shadow root to the parser's fragment context element.
        let declarative_shadow_host_element = self.expect_current_node();

        // 7. Let hostIsRoot be true if declarativeShadowHostElement is the topmost element in the stack of open elements;
        //    otherwise false.
        let host_is_root = self
            .stack_of_open_elements
            .first()
            .is_some_and(|topmost_element| topmost_element.handle == declarative_shadow_host_element);

        // 8. Let template be the result of creating an element for the token given templateStartTag, the HTML
        //    namespace, and the target parent of the appropriate place for inserting a node.
        // 9. Let insertionLocation be the appropriate place for inserting a node.
        // NOTE: This is computed after template is created, since creating a customized built-in element can run
        //       script that changes the DOM, and before template is pushed onto the stack of open elements, since
        //       afterwards the appropriate place for inserting a node would be inside template's template contents.
        // 10. Push template onto the stack of open elements so that it is the new current node.
        // NB: This helper creates template (step 8) and pushes it (step 10) without inserting it into the DOM. It computes
        //     the target parent before creating template, and we compute insertionLocation (step 9) afterwards, below.
        let template = self.insert_foreign_element_for(token, RustFfiHtmlNamespace::Html, true);
        let template_node = self.stack_of_open_elements.pop().unwrap();
        let insertion_location = self.appropriate_place_for_inserting_node(None);
        self.stack_of_open_elements.push(template_node);

        // 11. Let sanitizerAction be "Keep".
        // 12. If the parser's parser sanitizer configuration is not null, then set sanitizerAction to the result of
        //     getting the sanitizer action for an element name given template's local name, template's namespace, and
        //     the parser's parser sanitizer configuration.
        let sanitizer_action = self.sanitizer_action(template);

        // 13. Switch on sanitizerAction:
        match sanitizer_action {
            // -> "Remove"
            // -> "Replace with children"
            //    Return.
            //    NOTE: A template element has no children (its parsed contents are placed in its template contents
            //          DocumentFragment), so replacing it with its children has the same effect as removing it.
            SanitizerAction::Remove | SanitizerAction::ReplaceWithChildren => return,
            // -> "Keep"
            SanitizerAction::Keep => {}
        }

        // NB: The shadowroot* attributes are read from template, whose attributes were sanitized when it was created
        //     from the token.
        let shadow_root_attributes = (self.dom.declarative_shadow_root_attributes)(&self.host, template);

        // 1. If template's shadowrootmode attribute is not in the None state:
        let mode = if shadow_root_attributes & SHADOW_ROOT_MODE_OPEN != 0 {
            Some(RustFfiHtmlShadowRootMode::Open)
        } else if shadow_root_attributes & SHADOW_ROOT_MODE_CLOSED != 0 {
            Some(RustFfiHtmlShadowRootMode::Closed)
        } else {
            None
        };
        let Some(mode) = mode else {
            // FIXME: 2. Otherwise, if template has a for attribute:
            //           1. Let scope be the target parent of the adjusted insertion location given insertionLocation.
            //           2. If scope is the body element of its node document, then set scope to its parent.
            //           3. Let success be the result of preparing content patching given scope and template.
            //           4. If success is false, then insert an element at the adjusted insertion location with template,
            //              insertionLocation, and true.
            // 3. Otherwise, insert an element at the adjusted insertion location with template, insertionLocation, and
            //    true.
            self.insert_element_at_adjusted_insertion_location(template, Some(insertion_location), true);
            return;
        };

        // 1. If any of the following are true:
        //    - the parser's allow declarative shadow roots is false;
        //    - hostIsRoot is true; or
        //    - the parser's insertion target redirection map[declarativeShadowHostElement] exists,
        //    then insert an element at the adjusted insertion location with template, insertionLocation, and true, and
        //    return.
        //    NOTE: The last condition applies when declarativeShadowHostElement is replaced with its children as part
        //          of sanitization. Since that element is never inserted, a shadow root attached to it would be lost.
        //          Instead, template is inserted as a regular template element, where the replaced element's children
        //          are inserted.
        if !self.allow_declarative_shadow_roots
            || host_is_root
            || self
                .insertion_target_redirection_map
                .contains_key(&declarative_shadow_host_element)
        {
            self.insert_element_at_adjusted_insertion_location(template, Some(insertion_location), true);
            return;
        }

        // 2. Let mode be template's shadowrootmode attribute's value.
        // 3. Let delegatesFocus be true if template has a shadowrootdelegatesfocus attribute; otherwise false.
        let delegates_focus = shadow_root_attributes & SHADOW_ROOT_DELEGATES_FOCUS != 0;

        // 4. Let serializable be true if template has a shadowrootserializable attribute; otherwise false.
        let serializable = shadow_root_attributes & SHADOW_ROOT_SERIALIZABLE != 0;

        // 5. Let slotAssignment be "named".
        // 6. If template's shadowrootslotassignment attribute is in the Manual state, then set slotAssignment to
        //    "manual".
        let slot_assignment = if shadow_root_attributes & SHADOW_ROOT_SLOT_ASSIGNMENT_MANUAL != 0 {
            RustFfiHtmlSlotAssignmentMode::Manual
        } else {
            RustFfiHtmlSlotAssignmentMode::Named
        };

        // 7. Let clonable be true if template has a shadowrootclonable attribute; otherwise false.
        let clonable = shadow_root_attributes & SHADOW_ROOT_CLONABLE != 0;

        // 8. If declarativeShadowHostElement is a shadow host, then insert an element at the adjusted insertion location
        //    with template, insertionLocation, and true.
        if self.is_shadow_host(declarative_shadow_host_element) {
            self.insert_element_at_adjusted_insertion_location(template, Some(insertion_location), true);
            return;
        }

        // 9. Otherwise:
        // 1. Let registry be null if template has a shadowrootcustomelementregistry attribute; otherwise
        //    declarativeShadowHostElement's node document's custom element registry.
        // 2. Attach a shadow root with declarativeShadowHostElement, mode, delegatesFocus, serializable,
        //    slotAssignment, clonable, and registry.
        let shadow_root = self.attach_declarative_shadow_root(DeclarativeShadowRootInit {
            host: declarative_shadow_host_element,
            mode,
            slot_assignment,
            clonable,
            serializable,
            delegates_focus,
            keep_custom_element_registry_null: shadow_root_attributes & SHADOW_ROOT_CUSTOM_ELEMENT_REGISTRY != 0,
        });

        //    If an exception is thrown, then catch it and:
        let Some(shadow_root) = shadow_root else {
            // 1. Insert an element at the adjusted insertion location with template, insertionLocation, and true.
            self.insert_element_at_adjusted_insertion_location(template, Some(insertion_location), true);

            // 2. The user agent may report an error to the developer console.

            // 3. Return.
            return;
        };

        // 3. Let shadow be declarativeShadowHostElement's shadow root.
        // 4. Set shadow's available to element internals to true.
        // 5. Set shadow's declarative to true.
        // NB: The C++ attachment helper performs steps 3 through 5.

        // 6. Set template's template contents to shadow.
        // AD-HOC: Only template's entry on the stack of open elements has shadow as its contents. The element keeps the
        //         contents it was created with, since the constructor of a customized built-in element can hand it to
        //         script, which could then insert it into shadow, and so into its own contents.
        self.stack_of_open_elements.last_mut().unwrap().template_content = Some(shadow_root);

        // 7. If template has a shadowrootcustomelementregistry attribute, then set shadow's keep custom element
        //    registry null to true.
        // NB: The C++ attachment helper also sets this flag.
    }

    fn handle_template_end_tag(&mut self) {
        // If there is no template element on the stack of open elements, then this is a parse error; ignore the token.
        if !self.has_template_element_on_stack_of_open_elements() {
            self.parse_error("template end tag without template element on stack");
            return;
        }

        // Otherwise, run these steps:

        // 1. Generate all implied end tags thoroughly.
        self.generate_all_implied_end_tags_thoroughly();

        // 2. If the current node is not a template element, then this is a parse error.
        if !self.current_node_named(tag_name!("template")) {
            self.parse_error("template end tag with different current node");
        }

        // FIXME: 3. Let template be the last template element in the stack of open elements.
        // FIXME: 4. If template's insertion target is not null:
        //           1. Let start be template's insertion start marker.
        //           2. Let end be template's insertion end marker.
        //           3. Assert: start is not null.
        //           4. If start's parent is not null, then remove start.
        //           5. If end is not null and end's parent is not null, then remove end.
        //           6. Set template's insertion target to null.
        //           7. Set template's insertion start marker to null.
        //           8. Set template's insertion end marker to null.
        // 5. Pop elements from the stack of open elements until a template element has been popped from the stack.
        self.pop_until_tag_name_has_been_popped(tag_name!("template"));
        // 6. Clear the list of active formatting elements up to the last marker.
        self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();
        // 7. Pop the current template insertion mode off the stack of template insertion modes.
        self.stack_of_template_insertion_modes.pop();
        // 8. Reset the insertion mode appropriately.
        self.reset_the_insertion_mode_appropriately();
    }

    fn set_document_quirks_mode(&mut self, mode: QuirksMode) {
        self.document_quirks_mode = mode;
        (self.dom.set_document_quirks_mode)(&mut self.host, mode);
    }

    fn document_is_iframe_srcdoc_document(&self) -> bool {
        (self.dom.document_is_iframe_srcdoc_document)(&self.host)
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-a-comment
    fn insert_comment(&mut self, data: Utf16View<'_>, insertion_location: Option<AdjustedInsertionLocation>) {
        // 1. If the parser's parser sanitizer configuration is non-null and the parser's parser sanitizer configuration
        //    does not allow comments, then return.
        if self.sanitizing && !self.sanitizer_allows_comments {
            return;
        }

        // 2. Let data be the data given in the comment token being processed.
        self.flush_character_insertions();

        // 3. Let (targetParent, referenceChild) be the adjusted insertion location given insertionLocation.
        let insertion_location = self.limit_nesting_depth(self.adjusted_insertion_location(insertion_location));

        // 4. Let comment be the result of creating a comment node given targetParent's node document and data.
        // NB: The host creates the comment in the parser document; insertion adopts it into targetParent's document.
        let comment = self.create_comment(data);

        // 5. Insert comment into targetParent before referenceChild.
        self.insert_node_at_insertion_location(insertion_location, comment);
    }

    fn append_comment_to_node(&mut self, parent: TreeNode, data: Utf16View<'_>) {
        let insertion_location = AdjustedInsertionLocation {
            parent,
            offset: APPEND_CHILD_OFFSET,
        };
        self.insert_comment(data, Some(insertion_location));
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-a-processing-instruction
    fn insert_processing_instruction(&mut self, token: &Token, insertion_location: Option<AdjustedInsertionLocation>) {
        // 1. Let piTarget be the target given in the processing instruction token being processed.
        // 3. Let data be the data given in the processing instruction token being processed.
        let TokenPayload::ProcessingInstruction { target, data } = &token.payload else {
            panic!("insert_processing_instruction called with another token");
        };
        let (target, data) = (target.as_slice(), data.as_slice());

        // 2. If the parser's parser sanitizer configuration is non-null and the parser's parser sanitizer configuration
        //    does not allow processing instruction target piTarget, then return.
        if self.sanitizing && !(self.dom.sanitizer_allows_processing_instruction_target)(&self.host, target) {
            return;
        }
        self.flush_character_insertions();

        // 4. Let (targetParent, referenceChild) be the adjusted insertion location given insertionLocation.
        let insertion_location = self.limit_nesting_depth(self.adjusted_insertion_location(insertion_location));

        // FIXME: 5. If the parser's fragment parser abort requested is true, or if referenceChild is non-null and
        //           referenceChild's parent is not targetParent, then return.

        // 6. Let pi be the result of creating a processing instruction node given targetParent's node document,
        //    piTarget, and data.
        // NB: The host creates the node in the parser document; insertion adopts it into targetParent's document.
        let pi = (self.dom.create_processing_instruction)(&mut self.host, target, data);

        // 7. Insert pi into targetParent before referenceChild.
        self.insert_node_at_insertion_location(insertion_location, pi);
    }

    fn append_processing_instruction_to_node(&mut self, parent: TreeNode, token: &Token) {
        let insertion_location = AdjustedInsertionLocation {
            parent,
            offset: APPEND_CHILD_OFFSET,
        };
        self.insert_processing_instruction(token, Some(insertion_location));
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-a-character
    fn insert_character(&mut self, code_point: u32) {
        // SAFETY: TreeBuilder is only constructed with a tokenizer pointer owned by the C++ HTMLParser's Rust
        //         tokenizer handle, and the handle outlives each parser run.
        let input = unsafe { &self.tokenizer.as_ref().input };
        self.pending_text.push_code_point(code_point, input);
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#insert-a-character
    fn flush_character_insertions(&mut self) {
        if self.pending_text.is_empty() {
            return;
        }
        // AD-HOC: Coalesce consecutive character tokens before asking the host to insert text. The host still runs the
        // same DOM insertion logic for the adjusted insertion location.
        let input_run = self.pending_text.input_run.take();
        let mut code_units = std::mem::take(&mut self.pending_text.code_units);

        let insertion_location = self.adjusted_insertion_location_for_text();
        if let Some(input_run) = input_run {
            // OPTIMIZATION: Text that is one run of the input is handed to the host from the input buffer itself.
            // SAFETY: TreeBuilder is only constructed with a tokenizer pointer owned by the C++ HTMLParser's Rust
            //         tokenizer handle, and the handle outlives each parser run.
            let input = unsafe { &self.tokenizer.as_ref().input };
            self.insert_text(insertion_location, input.slice(input_run.range), input_run.is_ascii);
        } else {
            self.insert_text(insertion_location, Utf16View::Utf16(&code_units), false);
        }
        // OPTIMIZATION: Keep small text buffers for the next run without retaining large text nodes.
        if code_units.capacity() <= 4096 && self.pending_text.is_empty() {
            code_units.clear();
            self.pending_text.code_units = code_units;
        }
    }

    fn insert_text(&mut self, insertion_location: AdjustedInsertionLocation, text: Utf16View<'_>, is_ascii: bool) {
        (self.dom.insert_text)(&mut self.host, insertion_location, TreeText { text, is_ascii });
    }

    fn add_missing_attributes_to_element(&mut self, element: TreeNode, token: &Token) {
        let TokenPayload::Tag { attributes, .. } = &token.payload else {
            return;
        };
        for attribute in attributes {
            (self.dom.add_missing_attribute)(
                &mut self.host,
                element,
                &attribute.local_name,
                attribute.value.as_slice(),
            );
        }
    }

    /// Removes `element` from the stack of open elements, wherever it is in it.
    // https://html.spec.whatwg.org/multipage/parsing.html#remove-an-element-from-the-stack-of-open-elements
    fn remove_from_stack_of_open_elements(&mut self, element: TreeNode) {
        while let Some(index) = self
            .stack_of_open_elements
            .iter()
            .position(|node| node.handle == element)
        {
            let node = self.stack_of_open_elements.remove(index);
            self.handle_element_popped(&node);
        }
    }

    fn pop_current_node(&mut self) {
        self.flush_character_insertions();
        self.pop_stack_node();
    }

    fn pop_stack_node(&mut self) -> Option<StackNode> {
        if self.stack_of_open_elements.len() <= 1 {
            return None;
        }
        let node = self.stack_of_open_elements.pop();
        if let Some(node) = node.as_ref() {
            // https://html.spec.whatwg.org/multipage/parsing.html#stack-of-open-elements
            // FIXME: When the current node is removed from the stack of open elements, process internal resource links
            //        given the current node's node document.
            //
            // AD-HOC: Callers flush buffered text before popping so option selectedcontent cloning sees up-to-date text.
            self.handle_element_popped(node);
        }
        node
    }

    fn pop_until_tag_name_has_been_popped(&mut self, tag_name: impl HtmlNameMatcher) {
        self.flush_character_insertions();
        while self.stack_of_open_elements.len() > 1 {
            let node = self.pop_stack_node().unwrap();
            if tag_name.matches(&node.local_name) && node.namespace_ == RustFfiHtmlNamespace::Html {
                break;
            }
        }
    }

    fn pop_until_one_of_tag_names_has_been_popped(&mut self, tag_names: &[KnownName]) {
        self.flush_character_insertions();
        while self.stack_of_open_elements.len() > 1 {
            let node = self.pop_stack_node().unwrap();
            if node.namespace_ == RustFfiHtmlNamespace::Html && node.local_name.is_one_of(tag_names) {
                break;
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#generate-implied-end-tags
    fn generate_implied_end_tags(&mut self) {
        self.generate_implied_end_tags_except("");
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#generate-implied-end-tags
    fn generate_implied_end_tags_except(&mut self, exception: impl HtmlNameMatcher) {
        self.flush_character_insertions();
        while self.stack_of_open_elements.len() > 1
            && self
                .stack_of_open_elements
                .last()
                .is_some_and(|node| !exception.matches(&node.local_name) && is_implied_end_tag(&node.local_name))
        {
            self.pop_stack_node();
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#generate-implied-end-tags
    fn generate_all_implied_end_tags_thoroughly(&mut self) {
        self.flush_character_insertions();
        while self
            .stack_of_open_elements
            .last()
            .is_some_and(|node| is_thoroughly_implied_end_tag(&node.local_name))
        {
            self.pop_stack_node();
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#clear-the-stack-back-to-a-table-context
    fn clear_the_stack_back_to_a_table_context(&mut self) {
        self.flush_character_insertions();
        // While the current node is not a table, template, or html element, pop elements from the stack of open
        // elements.
        while self.stack_of_open_elements.len() > 1
            && !self.current_node_named(tag_name!("table"))
            && !self.current_node_named(tag_name!("template"))
            && !self.current_node_named(tag_name!("html"))
        {
            self.pop_stack_node();
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#clear-the-stack-back-to-a-table-body-context
    fn clear_the_stack_back_to_a_table_body_context(&mut self) {
        self.flush_character_insertions();
        // While the current node is not a tbody, tfoot, thead, template, or html element, pop elements from the stack
        // of open elements.
        while self.stack_of_open_elements.len() > 1
            && !self.current_node_named(tag_name!("tbody"))
            && !self.current_node_named(tag_name!("tfoot"))
            && !self.current_node_named(tag_name!("thead"))
            && !self.current_node_named(tag_name!("template"))
            && !self.current_node_named(tag_name!("html"))
        {
            self.pop_stack_node();
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#clear-the-stack-back-to-a-table-row-context
    fn clear_the_stack_back_to_a_table_row_context(&mut self) {
        self.flush_character_insertions();
        // While the current node is not a tr, template, or html element, pop elements from the stack of open elements.
        while self.stack_of_open_elements.len() > 1
            && !self.current_node_named(tag_name!("tr"))
            && !self.current_node_named(tag_name!("template"))
            && !self.current_node_named(tag_name!("html"))
        {
            self.pop_stack_node();
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-scope
    fn has_heading_in_scope(&self) -> bool {
        [
            tag_name!("h1"),
            tag_name!("h2"),
            tag_name!("h3"),
            tag_name!("h4"),
            tag_name!("h5"),
            tag_name!("h6"),
        ]
        .iter()
        .any(|tag_name| self.has_in_scope(*tag_name))
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-button-scope
    fn has_in_button_scope(&self, tag_name: KnownName) -> bool {
        for node in self.stack_of_open_elements.iter().rev() {
            if node.namespace_ == RustFfiHtmlNamespace::Html && node.local_name == tag_name {
                return true;
            }
            if is_scope_boundary(node)
                || (node.namespace_ == RustFfiHtmlNamespace::Html && node.local_name == tag_name!("button"))
            {
                return false;
            }
        }
        false
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-list-item-scope
    fn has_in_list_item_scope(&self, tag_name: KnownName) -> bool {
        for node in self.stack_of_open_elements.iter().rev() {
            if node.namespace_ == RustFfiHtmlNamespace::Html && node.local_name == tag_name {
                return true;
            }
            if is_scope_boundary(node)
                || (node.namespace_ == RustFfiHtmlNamespace::Html && tag_name_is_one_of!(node.local_name, "ol", "ul"))
            {
                return false;
            }
        }
        false
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-scope
    fn has_in_scope(&self, tag_name: impl HtmlNameMatcher) -> bool {
        for node in self.stack_of_open_elements.iter().rev() {
            if node.namespace_ == RustFfiHtmlNamespace::Html && tag_name.matches(&node.local_name) {
                return true;
            }
            if is_scope_boundary(node) {
                return false;
            }
        }
        false
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-scope
    fn has_in_scope_by_handle(&self, handle: TreeNode) -> bool {
        for node in self.stack_of_open_elements.iter().rev() {
            if node.handle == handle {
                return true;
            }
            if is_scope_boundary(node) {
                return false;
            }
        }
        false
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-table-scope
    fn has_in_table_scope(&self, tag_name: impl HtmlNameMatcher) -> bool {
        for node in self.stack_of_open_elements.iter().rev() {
            if node.namespace_ == RustFfiHtmlNamespace::Html && tag_name.matches(&node.local_name) {
                return true;
            }
            if node.namespace_ == RustFfiHtmlNamespace::Html
                && tag_name_is_one_of!(node.local_name, "html", "table", "template")
            {
                return false;
            }
        }
        false
    }

    fn current_node_is_heading(&self) -> bool {
        self.stack_of_open_elements.last().is_some_and(|node| {
            node.namespace_ == RustFfiHtmlNamespace::Html
                && tag_name_is_one_of!(node.local_name, "h1", "h2", "h3", "h4", "h5", "h6")
        })
    }

    fn has_on_stack_of_open_elements(&self, tag_name: KnownName) -> bool {
        self.stack_of_open_elements
            .iter()
            .any(|node| node.namespace_ == RustFfiHtmlNamespace::Html && node.local_name == tag_name)
    }

    fn has_template_element_on_stack_of_open_elements(&self) -> bool {
        self.has_on_stack_of_open_elements(tag_name!("template"))
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-template-contents
    fn parsing_template_contents(&self) -> bool {
        // An HTML parser is parsing template contents if there is a template element on the stack of open elements, or
        // the parser's fragment context element is a template element.
        self.has_template_element_on_stack_of_open_elements()
            || self.context_element.as_ref().is_some_and(|element| {
                element.local_name == tag_name!("template") && element.namespace_ == RustFfiHtmlNamespace::Html
            })
    }

    fn pop_until_heading_has_been_popped(&mut self) {
        self.flush_character_insertions();
        while self.stack_of_open_elements.len() > 1 {
            let node = self.pop_stack_node().unwrap();
            if node.namespace_ == RustFfiHtmlNamespace::Html
                && tag_name_is_one_of!(node.local_name, "h1", "h2", "h3", "h4", "h5", "h6")
            {
                break;
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#close-a-p-element
    fn close_a_p_element(&mut self) {
        // 1. Generate implied end tags, except for p elements.
        self.generate_implied_end_tags_except(tag_name!("p"));
        // 2. If the current node is not a p element, then this is a parse error.
        if !self.current_node_named(tag_name!("p")) {
            self.parse_error("current node is not p element while closing p element");
        }
        // 3. Pop elements from the stack of open elements until a p element has been popped from the stack.
        self.pop_until_tag_name_has_been_popped(tag_name!("p"));
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#close-the-cell
    fn close_the_cell(&mut self) {
        // 1. Generate implied end tags.
        self.generate_implied_end_tags();
        // 2. If the current node is not now a td element or a th element, then this is a parse error.
        if !self.current_node_is_one_of(&[tag_name!("td"), tag_name!("th")]) {
            self.parse_error("current node is not a cell element while closing cell");
        }
        // 3. Pop elements from the stack of open elements until a td element or a th element has been popped from the
        //    stack.
        self.pop_until_one_of_tag_names_has_been_popped(&[tag_name!("td"), tag_name!("th")]);
        // 4. Clear the list of active formatting elements up to the last marker.
        self.clear_the_list_of_active_formatting_elements_up_to_the_last_marker();
        // 5. Switch the insertion mode to "in row".
        self.insertion_mode = InsertionMode::InRow;
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#appropriate-place-for-inserting-a-node
    // To find the appropriate place for inserting a node, given an optional Node overrideTarget (default null), perform
    // the following steps. They return an insertion location.
    fn appropriate_place_for_inserting_node(&self, override_target: Option<TreeNode>) -> AdjustedInsertionLocation {
        // 1. Let targetParent be overrideTarget if it is not null; otherwise the current node.
        let target = override_target.unwrap_or_else(|| self.expect_current_node());
        // OPTIMIZATION: Without an override the target is already at the top of the stack.
        let target_node = match override_target {
            None => self.stack_of_open_elements.last(),
            Some(_) => self.stack_of_open_elements.iter().find(|node| node.handle == target),
        };
        let Some(target_node) = target_node else {
            return AdjustedInsertionLocation {
                parent: target,
                offset: APPEND_CHILD_OFFSET,
            };
        };

        // 2. Let referenceChild be null.
        // NB: A null referenceChild is represented by APPEND_CHILD_OFFSET; otherwise offset is the child's index.
        let mut adjusted_insertion_location;

        // 3. If foster parenting is enabled and targetParent is a table, tbody, tfoot, thead, or tr element:
        //  NOTE: Foster parenting happens when content is misnested in tables.
        if self.foster_parenting_enabled
            && target_node.namespace_ == RustFfiHtmlNamespace::Html
            && tag_name_is_one_of!(target_node.local_name, "table", "tbody", "tfoot", "thead", "tr")
        {
            // 1. Let lastTemplateOrTable be the last template or table element in the stack of open elements if there
            //    is one; otherwise null.
            // NB: Separate template and table searches find which is last in the stack.
            let last_template_index = self.stack_of_open_elements.iter().rposition(|node| {
                node.local_name == tag_name!("template") && node.namespace_ == RustFfiHtmlNamespace::Html
            });

            let last_table_index = self.stack_of_open_elements.iter().rposition(|node| {
                node.local_name == tag_name!("table") && node.namespace_ == RustFfiHtmlNamespace::Html
            });

            // 3. If lastTemplateOrTable is a template element, then set targetParent to lastTemplateOrTable.
            if let Some(template_index) = last_template_index
                && last_table_index.is_none_or(|table_index| template_index > table_index)
            {
                let template = &self.stack_of_open_elements[template_index];
                adjusted_insertion_location = AdjustedInsertionLocation {
                    parent: template.handle,
                    offset: APPEND_CHILD_OFFSET,
                };
            } else {
                match last_table_index {
                    // 2. If lastTemplateOrTable is null, then return (the first element in the stack of open elements
                    //    (the html element), null). (fragment case)
                    // NB: The common return below produces this insertion location.
                    None => {
                        adjusted_insertion_location = AdjustedInsertionLocation {
                            parent: self.stack_of_open_elements[0].handle,
                            offset: APPEND_CHILD_OFFSET,
                        };
                    }
                    Some(table_index) => {
                        let table = self.stack_of_open_elements[table_index].handle;
                        // 4. Otherwise, if lastTemplateOrTable's parent is not null, then set targetParent to
                        //    lastTemplateOrTable's parent and set referenceChild to lastTemplateOrTable.
                        if let Some(parent) = self.parent_node(table) {
                            adjusted_insertion_location = AdjustedInsertionLocation {
                                parent,
                                offset: self.node_index(table),
                            };
                        } else {
                            // 5. Otherwise, set targetParent to the element immediately above lastTemplateOrTable in
                            //    the stack of open elements.
                            let previous_element = &self.stack_of_open_elements[table_index - 1];

                            adjusted_insertion_location = AdjustedInsertionLocation {
                                parent: previous_element.handle,
                                offset: APPEND_CHILD_OFFSET,
                            };
                        }
                    }
                }
            }

            // NOTE: These steps are involved in part because it's possible for elements, the table element in this case
            //       in particular, to have been moved by a script around in the DOM, or indeed removed from the DOM entirely,
            //       after the element was inserted by the parser.
        } else {
            // NB: When foster parenting does not apply, keep targetParent and the null referenceChild.
            adjusted_insertion_location = AdjustedInsertionLocation {
                parent: target_node.handle,
                offset: APPEND_CHILD_OFFSET,
            };
        }

        // 4. If targetParent is not a template element, then return (targetParent, referenceChild).
        // 5. Let patchInsertionTarget be targetParent's insertion target.
        // 6. If patchInsertionTarget is null, then return (targetParent's template contents, null).
        // FIXME: 7. If targetParent's insertion end marker is not null and its parent is patchInsertionTarget, then
        //           return (patchInsertionTarget, targetParent's insertion end marker).
        // FIXME: 8. Return (patchInsertionTarget, null).
        // NB: Templates currently always use their template contents; content-patching insertion targets are not stored.
        let parent = adjusted_insertion_location.parent;
        let template_content = if parent == target {
            target_node.template_content
        } else {
            self.stack_of_open_elements
                .iter()
                .find(|node| node.handle == parent)
                .and_then(|node| node.template_content)
        };
        if let Some(template_content) = template_content {
            adjusted_insertion_location.parent = template_content;
            adjusted_insertion_location.offset = APPEND_CHILD_OFFSET;
        }

        adjusted_insertion_location
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#adjusted-insertion-location
    // To compute the adjusted insertion location with an optional insertion location insertionLocation (default null):
    fn adjusted_insertion_location(
        &self,
        insertion_location: Option<AdjustedInsertionLocation>,
    ) -> AdjustedInsertionLocation {
        // 1. Let location be insertionLocation if insertionLocation is non-null; otherwise the appropriate place for
        //    inserting a node.
        // FIXME: Preserve a supplied insertion location, including its reference child, instead of recomputing it.
        let override_target = insertion_location.map(|insertion_location| insertion_location.parent);

        // 2. Let (targetParent, refChild) be location.
        // NB: The implementation currently recomputes the location using only the supplied parent.
        let adjusted_insertion_location = self.appropriate_place_for_inserting_node(override_target);

        // 3. If the parser's insertion target redirection map[targetParent] does not exist, then return location.
        // 4. Assert: refChild is null.
        // 5. Return the parser's insertion target redirection map[targetParent].
        if let Some(redirected_location) = self.insertion_target_redirection(adjusted_insertion_location.parent) {
            return redirected_location;
        }
        self.apply_root_insertion_target(adjusted_insertion_location)
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#adjusted-insertion-location
    // NB: The adjusted insertion location given an insertion location, without recomputing the appropriate place for
    //     inserting a node from the location's parent.
    fn adjusted_insertion_location_for_location(
        &self,
        location: AdjustedInsertionLocation,
    ) -> AdjustedInsertionLocation {
        if let Some(redirected_location) = self.insertion_target_redirection(location.parent) {
            return redirected_location;
        }
        self.apply_root_insertion_target(location)
    }

    fn apply_root_insertion_target(
        &self,
        mut adjusted_insertion_location: AdjustedInsertionLocation,
    ) -> AdjustedInsertionLocation {
        if let Some(root_insertion_target) = self.root_insertion_target
            && self
                .stack_of_open_elements
                .first()
                .is_some_and(|node| node.handle == adjusted_insertion_location.parent)
        {
            adjusted_insertion_location.parent = root_insertion_target;
            adjusted_insertion_location.offset = APPEND_CHILD_OFFSET;
        }
        adjusted_insertion_location
    }

    fn limit_nesting_depth(&self, location: AdjustedInsertionLocation) -> AdjustedInsertionLocation {
        // AD-HOC: Once the stack of open elements holds more than 512 elements, elements and comments are inserted into
        //         the parent of targetParent instead, so that parsing does not nest elements any deeper. Only a parent
        //         that has a parent of its own takes them, so nothing goes into a document, template contents or a
        //         shadow root this way, and what goes into an element the sanitizer removed stays there.
        if self.stack_of_open_elements.len() <= MAX_NESTING_DEPTH
            || location.offset != APPEND_CHILD_OFFSET
            || Some(location.parent) == self.root_insertion_target
        {
            return location;
        }
        let Some(parent) = self
            .parent_node(location.parent)
            .filter(|parent| self.parent_node(*parent).is_some())
        else {
            return location;
        };
        AdjustedInsertionLocation {
            parent,
            offset: APPEND_CHILD_OFFSET,
        }
    }

    fn adjusted_insertion_location_for_text(&self) -> AdjustedInsertionLocation {
        let insertion_location = self.appropriate_place_for_inserting_node(None);
        if let Some(redirected_location) = self.insertion_target_redirection(insertion_location.parent) {
            return redirected_location;
        }
        if self.root_insertion_target.is_none() {
            return insertion_location;
        }
        self.apply_root_insertion_target(insertion_location)
    }

    fn insert_marker_at_the_end_of_the_list_of_active_formatting_elements(&mut self) {
        self.list_of_active_formatting_elements.push(ActiveFormattingElement {
            handle: None,
            local_name: HtmlName::default(),
            attributes: OwnedAttributes::default(),
            is_marker: true,
        });
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#push-onto-the-list-of-active-formatting-elements
    fn push_onto_the_list_of_active_formatting_elements(&mut self, element: TreeNode, token: &Token) {
        let attributes = owned_attributes_from_token(token, RustFfiHtmlNamespace::Html);

        // 1. If there are already three elements in the list of active formatting elements after the last marker, if any, or anywhere in the list if there are no markers,
        //    that have the same tag name, namespace, and attributes as element, then remove the earliest such element from the list of active formatting elements.
        //    For these purposes, the attributes must be compared as they were on the tokens for which the elements were created; two elements have the same attributes if all their parsed attributes
        //    can be paired such that the two attributes in each pair have identical names, namespaces, and values (the order of the attributes does not matter).
        let first_index_after_last_marker = self.active_formatting_elements_after_last_marker_start_index();
        let matching_entries = self.list_of_active_formatting_elements[first_index_after_last_marker..]
            .iter()
            .filter(|entry| {
                !entry.is_marker
                    && entry.local_name == token.tag_name()
                    && active_formatting_element_has_same_attributes(entry, &attributes)
            })
            .count();
        if matching_entries >= 3
            && let Some(index) = self.list_of_active_formatting_elements[first_index_after_last_marker..]
                .iter()
                .position(|entry| {
                    !entry.is_marker
                        && entry.local_name == token.tag_name()
                        && active_formatting_element_has_same_attributes(entry, &attributes)
                })
                .map(|index| first_index_after_last_marker + index)
        {
            self.list_of_active_formatting_elements.remove(index);
        }

        // 2. Add element to the list of active formatting elements.
        self.list_of_active_formatting_elements.push(ActiveFormattingElement {
            handle: Some(element),
            local_name: token.tag_name().clone(),
            attributes,
            is_marker: false,
        });
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#clear-the-list-of-active-formatting-elements-up-to-the-last-marker
    fn clear_the_list_of_active_formatting_elements_up_to_the_last_marker(&mut self) {
        // 1. Let entry be the last (most recently added) entry in the list of active formatting elements.
        while let Some(entry) = self.list_of_active_formatting_elements.pop() {
            // 2. Remove entry from the list of active formatting elements.
            if entry.is_marker {
                // 3. If entry was a marker, then stop the algorithm at this point.
                break;
            }
            // 4. Go to step 1.
        }
    }

    fn active_formatting_elements_after_last_marker_start_index(&self) -> usize {
        self.list_of_active_formatting_elements
            .iter()
            .rposition(|entry| entry.is_marker)
            .map_or(0, |index| index + 1)
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#reconstruct-the-active-formatting-elements
    fn reconstruct_the_active_formatting_elements(&mut self) {
        let mut first_missing_index = None;
        for (index, entry) in self.list_of_active_formatting_elements.iter().enumerate().rev() {
            if entry.is_marker {
                break;
            }
            if self
                .stack_of_open_elements
                .iter()
                .any(|node| Some(node.handle) == entry.handle)
            {
                break;
            }
            first_missing_index = Some(index);
        }

        let Some(first_missing_index) = first_missing_index else {
            return;
        };

        for index in first_missing_index..self.list_of_active_formatting_elements.len() {
            let entry = self.list_of_active_formatting_elements[index].clone();
            if entry.is_marker {
                continue;
            }
            let parent = self
                .current_insertion_parent_handle()
                .expect("the stack of open elements has a current node");
            let element = self.insert_html_element_for_active_formatting_element(&entry, parent);
            self.list_of_active_formatting_elements[index].handle = Some(element);
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#adoptionAgency
    fn run_the_adoption_agency_algorithm(&mut self, tag_name: impl HtmlNameMatcher + Copy) {
        // 1. Let subject be token's tag name.
        let subject = tag_name;

        // 2. If the current node is an HTML element whose tag name is subject,
        //    and the current node is not in the list of active formatting elements,
        //    then pop the current node off the stack of open elements, and return.
        if self.current_node_named(subject) {
            let current_node = self.current_node_handle();
            if !self
                .list_of_active_formatting_elements
                .iter()
                .any(|entry| entry.handle == current_node)
            {
                self.pop_current_node();
                return;
            }
        }

        // 3. Let outerLoopCounter be 0.
        let mut outer_loop_counter: u8 = 0;

        // 4. While true:
        loop {
            // 1. If outerLoopCounter is greater than or equal to 8, then return.
            if outer_loop_counter >= 8 {
                return;
            }

            // 2. Increment outerLoopCounter by 1.
            outer_loop_counter += 1;

            // 3. Let formattingElement be the last element in the list of active formatting elements that:
            //    - is between the end of the list and the last marker in the list, if any, or the start of the list otherwise, and
            //    - has the tag name subject.
            let active_formatting_elements_after_last_marker =
                self.active_formatting_elements_after_last_marker_start_index();
            let Some(formatting_index) = self
                .list_of_active_formatting_elements
                .iter()
                .enumerate()
                .skip(active_formatting_elements_after_last_marker)
                .rposition(|(_, entry)| subject.matches(&entry.local_name))
                .map(|index| active_formatting_elements_after_last_marker + index)
            else {
                //    If there is no such element, then act as described in the "any other end tag" entry above and return.
                self.process_any_other_end_tag(tag_name);
                return;
            };
            let formatting_element = self.list_of_active_formatting_elements[formatting_index].node();

            // 4. If formattingElement is not in the stack of open elements,
            let Some(stack_index) = self
                .stack_of_open_elements
                .iter()
                .position(|node| node.handle == formatting_element)
            else {
                // then this is a parse error;
                self.parse_error("adoption agency formatting element is not on stack of open elements");
                // remove the element from the list,
                self.list_of_active_formatting_elements.remove(formatting_index);
                // and return.
                return;
            };

            // 5. If formattingElement is in the stack of open elements, but the element is not in scope,
            if !self.has_in_scope_by_handle(formatting_element) {
                // then this is a parse error;
                self.parse_error("adoption agency formatting element is not in scope");
                // return.
                return;
            }

            // 6. If formattingElement is not the current node,
            // this is a parse error. (But do not return.)
            if self.current_node_handle() != Some(formatting_element) {
                self.parse_error("adoption agency formatting element is not the current node");
            }

            // 7. Let furthestBlock be the topmost node in the stack of open elements that is lower in the stack than formattingElement,
            //    and is an element in the special category. There might not be one.
            let Some(furthest_block_index) = self.stack_of_open_elements[stack_index + 1..]
                .iter()
                .position(is_special_tag)
                .map(|index| stack_index + 1 + index)
            else {
                // 8. If there is no furthestBlock,
                // then the UA must first pop all the nodes from the bottom of the stack of open elements,
                // from the current node up to and including formattingElement,
                while self.current_node_handle() != Some(formatting_element) {
                    self.pop_current_node();
                }
                self.pop_current_node();

                // then remove formattingElement from the list of active formatting elements,
                self.remove_active_formatting_element(formatting_element);
                // and finally return.
                return;
            };
            let furthest_block = self.stack_of_open_elements[furthest_block_index].clone();

            // 9. Let commonAncestor be the element immediately above formattingElement in the stack of open elements.
            if stack_index == 0 {
                return;
            }
            let common_ancestor = self.stack_of_open_elements[stack_index - 1].handle;

            // 10. Let a bookmark note the position of formattingElement in the list of active formatting elements
            //     relative to the elements on either side of it in the list.
            let mut bookmark = formatting_index;

            // 11. Let node and lastNode be furthestBlock.
            let mut node_index = furthest_block_index;
            let mut last_node = Some(furthest_block.handle);

            // 12. Let pendingRedirects be an empty list.
            let mut pending_redirects: Vec<TreeNode> = Vec::new();

            // 13. If the parser's parser sanitizer configuration is not null:
            if self.sanitizing {
                // 1. Let action be the result of getting the sanitizer action for an element name given lastNode's local
                //    name, lastNode's namespace, and the parser's parser sanitizer configuration.
                let action = self.sanitizer_action(furthest_block.handle);

                // 2. If action is not "Keep", then set lastNode to null.
                if action != SanitizerAction::Keep {
                    last_node = None;
                }

                // 3. If action is "Replace with children", then append furthestBlock to pendingRedirects.
                if action == SanitizerAction::ReplaceWithChildren {
                    pending_redirects.push(furthest_block.handle);
                }
            }

            // 14. Let innerLoopCounter be 0.
            let mut inner_loop_counter: u8 = 0;

            // 15. Let bookmarkMoved be false.
            let mut bookmark_moved = false;

            // 16. While true:
            loop {
                // 1. Increment innerLoopCounter by 1.
                inner_loop_counter += 1;

                // 2. Let node be the element immediately above node in the stack of open elements,
                //    or if node is no longer in the stack of open elements (e.g. because it got removed by this algorithm),
                //    the element that was immediately above node in the stack of open elements before node was removed.
                if node_index == 0 {
                    return;
                }
                node_index -= 1;
                let node = self.stack_of_open_elements[node_index].clone();

                // 3. If node is formattingElement, then break.
                if node.handle == formatting_element {
                    break;
                }

                // 4. If innerLoopCounter is greater than 3 and node is in the list of active formatting elements,
                let mut active_index = self
                    .list_of_active_formatting_elements
                    .iter()
                    .position(|entry| entry.handle == Some(node.handle));
                if inner_loop_counter > 3
                    && let Some(index) = active_index
                {
                    if index < bookmark {
                        bookmark -= 1;
                    }
                    // then remove node from the list of active formatting elements.
                    self.list_of_active_formatting_elements.remove(index);
                    active_index = None;
                }

                // 5. If node is not in the list of active formatting elements,
                let Some(active_index) = active_index else {
                    // then remove node from the stack of open elements and continue.
                    let node = self.stack_of_open_elements.remove(node_index);
                    self.handle_element_popped(&node);
                    continue;
                };

                // 6. Create an element for the token for which the element node was created,
                //    in the HTML namespace, with commonAncestor as the intended parent;
                let entry = self.list_of_active_formatting_elements[active_index].clone();
                let new_element = self.create_html_element_for_active_formatting_element(&entry, common_ancestor);
                //    replace the entry for node in the list of active formatting elements with an entry for the new element,
                self.list_of_active_formatting_elements[active_index].handle = Some(new_element);
                //    replace the entry for node in the stack of open elements with an entry for the new element,
                let replaced_node = std::mem::replace(
                    &mut self.stack_of_open_elements[node_index],
                    StackNode {
                        handle: new_element,
                        may_be_indicated: owned_attributes_may_be_indicated(&entry.local_name, &entry.attributes),
                        local_name: entry.local_name,
                        namespace_: RustFfiHtmlNamespace::Html,
                        namespace_uri: None,
                        attributes: entry.attributes,
                        template_content: None,
                    },
                );
                self.handle_element_popped(&replaced_node);

                // 7. If bookmarkMoved is false, then move the aforementioned bookmark to be immediately after the new
                //    node in the list of active formatting elements, and set bookmarkMoved to true.
                if !bookmark_moved {
                    bookmark = active_index + 1;
                    bookmark_moved = true;
                }

                // 8. Let nodeAction be "Keep".
                // 9. If the parser's parser sanitizer configuration is not null, then set nodeAction to the result of
                //    getting the sanitizer action for an element name given node's local name, node's namespace, and the
                //    parser's parser sanitizer configuration.
                let node_action = self.sanitizer_action(new_element);

                // 10. If nodeAction is not "Replace with children":
                if node_action != SanitizerAction::ReplaceWithChildren {
                    // 1. For each replacedElement of pendingRedirects: set the parser's insertion target redirection
                    //    map[replacedElement] to (node, null).
                    // 2. Empty pendingRedirects.
                    for replaced_element in pending_redirects.drain(..) {
                        self.insertion_target_redirection_map.insert(
                            replaced_element,
                            RedirectedInsertionLocation {
                                parent: new_element,
                                reference_child: None,
                            },
                        );
                    }
                }

                // 11. Switch on nodeAction:
                match node_action {
                    // -> "Keep"
                    //    If lastNode is non-null, then append lastNode to node. Set lastNode to node.
                    SanitizerAction::Keep => {
                        if let Some(last_node) = last_node {
                            self.append_child(new_element, last_node);
                        }
                        last_node = Some(new_element);
                    }
                    // -> "Remove"
                    //    If lastNode is non-null and lastNode's parent is non-null, then remove lastNode. Set lastNode
                    //    to null.
                    SanitizerAction::Remove => {
                        if let Some(last_node) = last_node
                            && self.parent_node(last_node).is_some()
                        {
                            self.remove_node(last_node);
                        }
                        last_node = None;
                    }
                    // -> "Replace with children"
                    //    Append node to pendingRedirects.
                    SanitizerAction::ReplaceWithChildren => pending_redirects.push(new_element),
                }
            }

            // 17. Let insertionLocation be the appropriate place for inserting a node given commonAncestor.
            // 18. Let (target, refNode) be the adjusted insertion location given insertionLocation.
            // NB: The adjusted-insertion-location helper currently performs the appropriate-place computation too.
            let adjusted_insertion_location = self.adjusted_insertion_location(Some(AdjustedInsertionLocation {
                parent: common_ancestor,
                offset: APPEND_CHILD_OFFSET,
            }));

            // 19. For each replacedElement of pendingRedirects: set the parser's insertion target redirection
            //     map[replacedElement] to (target, refNode).
            for replaced_element in pending_redirects {
                self.set_insertion_target_redirection(replaced_element, adjusted_insertion_location);
            }

            // NB: Steps 20 and 21 are implemented by the host. Both steps do nothing if lastNode is null.
            if let Some(last_node) = last_node {
                self.reinsert_last_node_at_insertion_location(adjusted_insertion_location, last_node);
            }

            // 22. Let newElement be the result of creating an element for the token for which formattingElement was
            //     created, in the HTML namespace, with furthestBlock as the intended parent.
            let Some(formatting_element_index) = self
                .list_of_active_formatting_elements
                .iter()
                .position(|entry| entry.handle == Some(formatting_element))
            else {
                return;
            };
            let entry = self.list_of_active_formatting_elements[formatting_element_index].clone();
            let new_element = self.create_html_element_for_active_formatting_element(&entry, furthest_block.handle);

            // FIXME: Perform steps 23 and 24 before the child mutations in step 27.
            // 25. Let sanitizerAction be "Keep".
            // 26. If the parser's parser sanitizer configuration is not null, then set sanitizerAction to the result of
            //     getting the sanitizer action for an element name given newElement's local name, newElement's
            //     namespace, and the parser's parser sanitizer configuration.
            let sanitizer_action = self.sanitizer_action(new_element);

            // 27. Switch on sanitizerAction:
            let furthest_block_location = AdjustedInsertionLocation {
                parent: furthest_block.handle,
                offset: APPEND_CHILD_OFFSET,
            };
            match sanitizer_action {
                // -> "Replace with children"
                //    Set the parser's insertion target redirection map[newElement] to the adjusted insertion location
                //    given (furthestBlock, null).
                SanitizerAction::ReplaceWithChildren => {
                    let location = self.adjusted_insertion_location_for_location(furthest_block_location);
                    self.set_insertion_target_redirection(new_element, location);
                }
                // -> "Remove"
                //    Take all of the child nodes of furthestBlock and append them to newElement.
                SanitizerAction::Remove => self.move_all_children(furthest_block.handle, new_element),
                // -> "Keep"
                SanitizerAction::Keep => {
                    // 1. Take all of the child nodes of furthestBlock and append them to newElement.
                    self.move_all_children(furthest_block.handle, new_element);

                    // 2. Let (newElementParent, newElementRefNode) be the adjusted insertion location given
                    //    (furthestBlock, null).
                    // 3. Insert newElement into newElementParent before newElementRefNode.
                    // NB: Without sanitization, the adjusted insertion location given (furthestBlock, null) is
                    //     (furthestBlock, null).
                    if self.sanitizing {
                        let location = self.adjusted_insertion_location_for_location(furthest_block_location);
                        self.insert_node_at_insertion_location(location, new_element);
                    } else {
                        self.append_child(furthest_block.handle, new_element);
                    }
                }
            }

            // 23. Remove formattingElement from the list of active formatting elements, and insert newElement into the
            //     list of active formatting elements at the position of the aforementioned bookmark.
            if formatting_element_index < bookmark {
                bookmark -= 1;
            }
            self.list_of_active_formatting_elements.remove(formatting_element_index);
            let active_formatting_insertion_index = bookmark.min(self.list_of_active_formatting_elements.len());
            self.list_of_active_formatting_elements.insert(
                active_formatting_insertion_index,
                ActiveFormattingElement {
                    handle: Some(new_element),
                    local_name: entry.local_name.clone(),
                    attributes: entry.attributes.clone(),
                    is_marker: false,
                },
            );

            // 24. Remove formattingElement from the stack of open elements, and insert newElement into the stack of
            //     open elements immediately below the position of furthestBlock in that stack.
            if let Some(formatting_element_stack_index) = self
                .stack_of_open_elements
                .iter()
                .position(|node| node.handle == formatting_element)
            {
                let node = self.stack_of_open_elements.remove(formatting_element_stack_index);
                self.handle_element_popped(&node);
            }
            let Some(furthest_block_stack_index) = self
                .stack_of_open_elements
                .iter()
                .position(|node| node.handle == furthest_block.handle)
            else {
                return;
            };
            self.stack_of_open_elements.insert(
                furthest_block_stack_index + 1,
                StackNode {
                    handle: new_element,
                    may_be_indicated: owned_attributes_may_be_indicated(&entry.local_name, &entry.attributes),
                    local_name: entry.local_name,
                    namespace_: RustFfiHtmlNamespace::Html,
                    namespace_uri: None,
                    attributes: entry.attributes,
                    template_content: None,
                },
            );
            // 28. Let belowNode be the element immediately below newElement in the stack of open elements, if any;
            //     otherwise null.
            // 29. While belowNode is non-null and the parser's insertion target redirection map[belowNode] exists:
            //     1. Set the parser's insertion target redirection map[belowNode] to the adjusted insertion location
            //        given (newElement, null).
            //     2. Set belowNode to the element immediately below belowNode in the stack of open elements, if any;
            //        otherwise null.
            //     NOTE: Elements below furthestBlock in the stack that were replaced with their children now have
            //           newElement between them and furthestBlock. They are usually popped before anything else is
            //           inserted, but if the outer loop reaches its limit they remain on the stack, so their entries are
            //           updated here.
            if !self.insertion_target_redirection_map.is_empty() {
                let new_element_location = AdjustedInsertionLocation {
                    parent: new_element,
                    offset: APPEND_CHILD_OFFSET,
                };
                let mut below_node_index = furthest_block_stack_index + 2;
                while below_node_index < self.stack_of_open_elements.len() {
                    let below_node = self.stack_of_open_elements[below_node_index].handle;
                    if !self.insertion_target_redirection_map.contains_key(&below_node) {
                        break;
                    }
                    let location = self.adjusted_insertion_location_for_location(new_element_location);
                    self.set_insertion_target_redirection(below_node, location);
                    below_node_index += 1;
                }
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inbody
    fn process_any_other_end_tag(&mut self, tag_name: impl HtmlNameMatcher + Copy) {
        // Run these steps:
        for index in (0..self.stack_of_open_elements.len()).rev() {
            let node = &self.stack_of_open_elements[index];
            // 1. Initialize node to be the current node (the bottommost node of the stack).
            // 2. If node is an HTML element with the same tag name as the token, then:
            if node.namespace_ == RustFfiHtmlNamespace::Html && tag_name.matches(&node.local_name) {
                let node_handle = node.handle;
                // 1. Generate implied end tags, except for HTML elements with the same tag name as the token.
                self.generate_implied_end_tags_except(tag_name);
                // 2. If node is not the current node, then this is a parse error.
                if self.current_node_handle() != Some(node_handle) {
                    self.parse_error("matching node is not current node for any other end tag");
                }
                // 3. Pop all the nodes from the current node up to node, including node.
                while self
                    .stack_of_open_elements
                    .last()
                    .is_some_and(|current_node| current_node.handle != node_handle)
                {
                    self.pop_stack_node();
                }
                if self
                    .stack_of_open_elements
                    .last()
                    .is_some_and(|current_node| current_node.handle == node_handle)
                {
                    self.pop_stack_node();
                }
                return;
            }

            // 3. Otherwise, if node is in the special category, then this is a parse error; return.
            if is_special_tag(node) {
                self.parse_error("special element reached while processing any other end tag");
                return;
            }
            // 4. Set node to the previous entry in the stack of open elements.
        }
    }

    fn remove_active_formatting_element(&mut self, handle: TreeNode) {
        self.list_of_active_formatting_elements
            .retain(|entry| entry.handle != Some(handle));
    }
}

/// The text of the character tokens that haven't been inserted yet.
#[derive(Default)]
struct PendingText {
    /// The run of tokenizer input that is all of the text, for as long as the text is exactly that. The run doesn't
    /// outlive a parser run, so the input can't change under it.
    input_run: Option<InputRun>,
    /// The text, once it is anything other than a single run of input.
    code_units: Vec<u16>,
}

impl PendingText {
    fn is_empty(&self) -> bool {
        self.input_run.is_none() && self.code_units.is_empty()
    }

    fn push_code_point(&mut self, code_point: u32, input: &CodeUnits) {
        self.copy_input_run(input);
        ak::unicode_utils::code_point_to_utf16(code_point, |unit| self.code_units.push(unit));
    }

    fn push_input_run(&mut self, run: InputRun, input: &CodeUnits) {
        if self.is_empty() {
            self.input_run = Some(run);
            return;
        }
        if let Some(input_run) = &mut self.input_run
            && input_run.range.end == run.range.start
        {
            input_run.range.end = run.range.end;
            input_run.is_ascii &= run.is_ascii;
            return;
        }
        self.copy_input_run(input);
        input.slice(run.range).append_to(&mut self.code_units);
    }

    fn copy_input_run(&mut self, input: &CodeUnits) {
        if let Some(input_run) = self.input_run.take() {
            input.slice(input_run.range).append_to(&mut self.code_units);
        }
    }
}

struct AdjustedAttributeName {
    local_name: HtmlName,
    prefix: Option<&'static str>,
    namespace_: RustFfiHtmlAttributeNamespace,
}

fn owned_attributes_from_token(token: &Token, namespace_: RustFfiHtmlNamespace) -> OwnedAttributes {
    let TokenPayload::Tag {
        attributes: token_attributes,
        ..
    } = &token.payload
    else {
        return OwnedAttributes::default();
    };

    let mut attributes = Vec::with_capacity(token_attributes.len());
    for attribute in token_attributes {
        let adjusted_name = adjusted_foreign_attribute_name(&attribute.local_name, namespace_);
        attributes.push(OwnedAttribute {
            local_name: adjusted_name.local_name,
            prefix: adjusted_name
                .prefix
                .map(|prefix| CodeUnits::from(Utf16View::Latin1(prefix.as_bytes()))),
            namespace_: adjusted_name.namespace_,
            value: attribute.value.clone(),
        });
    }
    attributes.into()
}

fn active_formatting_element_has_same_attributes(
    active_formatting_element: &ActiveFormattingElement,
    attributes: &[OwnedAttribute],
) -> bool {
    active_formatting_element.attributes.len() == attributes.len()
        && active_formatting_element.attributes.iter().all(|attribute| {
            attributes.iter().any(|other_attribute| {
                attribute.local_name == other_attribute.local_name
                    && attribute.namespace_ == other_attribute.namespace_
                    && attribute.value == other_attribute.value
            })
        })
}

/// The attributes of `token` for an element in the namespace `namespace_`, in `attributes`, which is empty.
fn attributes_of_token<'a>(
    mut attributes: Vec<TreeAttribute<'a>>,
    token: &'a Token,
    namespace_: RustFfiHtmlNamespace,
) -> Vec<TreeAttribute<'a>> {
    let TokenPayload::Tag {
        attributes: token_attributes,
        ..
    } = &token.payload
    else {
        return attributes;
    };
    attributes.extend(token_attributes.iter().map(|attribute| {
        let adjusted_name = adjusted_foreign_attribute_name(&attribute.local_name, namespace_);
        TreeAttribute {
            local_name: adjusted_name.local_name,
            prefix: adjusted_name.prefix.map(|prefix| Utf16View::Latin1(prefix.as_bytes())),
            namespace_: adjusted_name.namespace_,
            value: attribute.value.as_slice(),
        }
    }));
    attributes
}

fn adjusted_foreign_tag_name(tag_name: &HtmlName, namespace_: RustFfiHtmlNamespace) -> HtmlName {
    if namespace_ != RustFfiHtmlNamespace::Svg {
        return tag_name.clone();
    }
    // https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inforeign
    // If the adjusted current node is an element in the SVG namespace, and the token's tag name is one of the ones in
    // the first column of the following table, change the tag name to the name given in the corresponding cell in the
    // second column.
    static ADJUSTMENTS: &[(&str, &str)] = &[
        ("altglyph", "altGlyph"),
        ("altglyphdef", "altGlyphDef"),
        ("altglyphitem", "altGlyphItem"),
        ("animatecolor", "animateColor"),
        ("animatemotion", "animateMotion"),
        ("animatetransform", "animateTransform"),
        ("clippath", "clipPath"),
        ("feblend", "feBlend"),
        ("fecolormatrix", "feColorMatrix"),
        ("fecomponenttransfer", "feComponentTransfer"),
        ("fecomposite", "feComposite"),
        ("feconvolvematrix", "feConvolveMatrix"),
        ("fediffuselighting", "feDiffuseLighting"),
        ("fedisplacementmap", "feDisplacementMap"),
        ("fedistantlight", "feDistantLight"),
        ("fedropshadow", "feDropShadow"),
        ("feflood", "feFlood"),
        ("fefunca", "feFuncA"),
        ("fefuncb", "feFuncB"),
        ("fefuncg", "feFuncG"),
        ("fefuncr", "feFuncR"),
        ("fegaussianblur", "feGaussianBlur"),
        ("feimage", "feImage"),
        ("femerge", "feMerge"),
        ("femergenode", "feMergeNode"),
        ("femorphology", "feMorphology"),
        ("feoffset", "feOffset"),
        ("fepointlight", "fePointLight"),
        ("fespecularlighting", "feSpecularLighting"),
        ("fespotlight", "feSpotLight"),
        ("fetile", "feTile"),
        ("feturbulence", "feTurbulence"),
        ("foreignobject", "foreignObject"),
        ("glyphref", "glyphRef"),
        ("lineargradient", "linearGradient"),
        ("radialgradient", "radialGradient"),
        ("textpath", "textPath"),
    ];
    ADJUSTMENTS
        .iter()
        .find_map(|(name, adjusted_name)| tag_name.equals(name).then(|| HtmlName::from_utf8(adjusted_name)))
        .unwrap_or_else(|| tag_name.clone())
}

fn adjusted_foreign_attribute_name(
    attribute_name: &HtmlName,
    namespace_: RustFfiHtmlNamespace,
) -> AdjustedAttributeName {
    if namespace_ == RustFfiHtmlNamespace::Html {
        return AdjustedAttributeName {
            local_name: attribute_name.clone(),
            prefix: None,
            namespace_: RustFfiHtmlAttributeNamespace::None,
        };
    }

    let adjusted_name = if namespace_ == RustFfiHtmlNamespace::MathMl && attribute_name.equals("definitionurl") {
        HtmlName::from_utf8("definitionURL")
    } else if namespace_ == RustFfiHtmlNamespace::Svg {
        static ADJUSTMENTS: &[(&str, &str)] = &[
            ("attributename", "attributeName"),
            ("attributetype", "attributeType"),
            ("basefrequency", "baseFrequency"),
            ("baseprofile", "baseProfile"),
            ("calcmode", "calcMode"),
            ("clippathunits", "clipPathUnits"),
            ("diffuseconstant", "diffuseConstant"),
            ("edgemode", "edgeMode"),
            ("filterunits", "filterUnits"),
            ("glyphref", "glyphRef"),
            ("gradienttransform", "gradientTransform"),
            ("gradientunits", "gradientUnits"),
            ("kernelmatrix", "kernelMatrix"),
            ("kernelunitlength", "kernelUnitLength"),
            ("keypoints", "keyPoints"),
            ("keysplines", "keySplines"),
            ("keytimes", "keyTimes"),
            ("lengthadjust", "lengthAdjust"),
            ("limitingconeangle", "limitingConeAngle"),
            ("markerheight", "markerHeight"),
            ("markerunits", "markerUnits"),
            ("markerwidth", "markerWidth"),
            ("maskcontentunits", "maskContentUnits"),
            ("maskunits", "maskUnits"),
            ("numoctaves", "numOctaves"),
            ("pathlength", "pathLength"),
            ("patterncontentunits", "patternContentUnits"),
            ("patterntransform", "patternTransform"),
            ("patternunits", "patternUnits"),
            ("pointsatx", "pointsAtX"),
            ("pointsaty", "pointsAtY"),
            ("pointsatz", "pointsAtZ"),
            ("preservealpha", "preserveAlpha"),
            ("preserveaspectratio", "preserveAspectRatio"),
            ("primitiveunits", "primitiveUnits"),
            ("refx", "refX"),
            ("refy", "refY"),
            ("repeatcount", "repeatCount"),
            ("repeatdur", "repeatDur"),
            ("requiredextensions", "requiredExtensions"),
            ("requiredfeatures", "requiredFeatures"),
            ("specularconstant", "specularConstant"),
            ("specularexponent", "specularExponent"),
            ("spreadmethod", "spreadMethod"),
            ("startoffset", "startOffset"),
            ("stddeviation", "stdDeviation"),
            ("stitchtiles", "stitchTiles"),
            ("surfacescale", "surfaceScale"),
            ("systemlanguage", "systemLanguage"),
            ("tablevalues", "tableValues"),
            ("targetx", "targetX"),
            ("targety", "targetY"),
            ("textlength", "textLength"),
            ("viewbox", "viewBox"),
            ("viewtarget", "viewTarget"),
            ("xchannelselector", "xChannelSelector"),
            ("ychannelselector", "yChannelSelector"),
            ("zoomandpan", "zoomAndPan"),
        ];
        ADJUSTMENTS
            .iter()
            .find_map(|(name, adjusted_name)| attribute_name.equals(name).then(|| HtmlName::from_utf8(adjusted_name)))
            .unwrap_or_else(|| attribute_name.clone())
    } else {
        attribute_name.clone()
    };

    // https://html.spec.whatwg.org/multipage/parsing.html#adjust-foreign-attributes
    // When the steps below require the user agent to adjust foreign attributes for a token, then, if any of the
    // attributes on the token match the strings given in the first column of the following table, let the attribute be
    // a namespaced attribute, with the prefix being the string given in the corresponding cell in the second column,
    // the local name being the string given in the corresponding cell in the third column, and the namespace being the
    // namespace given in the corresponding cell in the fourth column.
    let namespaced_adjustments = [
        (
            "xlink:actuate",
            "actuate",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        (
            "xlink:arcrole",
            "arcrole",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        (
            "xlink:href",
            "href",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        (
            "xlink:role",
            "role",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        (
            "xlink:show",
            "show",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        (
            "xlink:title",
            "title",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        (
            "xlink:type",
            "type",
            Some("xlink"),
            RustFfiHtmlAttributeNamespace::XLink,
        ),
        ("xml:lang", "lang", Some("xml"), RustFfiHtmlAttributeNamespace::Xml),
        ("xml:space", "space", Some("xml"), RustFfiHtmlAttributeNamespace::Xml),
        ("xmlns", "xmlns", None, RustFfiHtmlAttributeNamespace::Xmlns),
        (
            "xmlns:xlink",
            "xlink",
            Some("xmlns"),
            RustFfiHtmlAttributeNamespace::Xmlns,
        ),
    ];
    let adjusted_namespace = namespaced_adjustments
        .iter()
        .find(|(name, ..)| adjusted_name.equals(name));
    let (local_name, prefix, namespace_) = adjusted_namespace.map_or_else(
        || (adjusted_name, None, RustFfiHtmlAttributeNamespace::None),
        |(_, local_name, prefix, namespace_)| (HtmlName::from_utf8(local_name), *prefix, *namespace_),
    );

    AdjustedAttributeName {
        local_name,
        prefix,
        namespace_,
    }
}

// https://html.spec.whatwg.org/multipage/parsing.html#mathml-text-integration-point
fn is_mathml_text_integration_point(node: &StackNode) -> bool {
    if node.namespace_ != RustFfiHtmlNamespace::MathMl {
        return false;
    }

    // A node is a MathML text integration point if it is one of the following elements:
    // - A MathML mi element
    // - A MathML mo element
    // - A MathML mn element
    // - A MathML ms element
    // - A MathML mtext element
    tag_name_is_one_of!(node.local_name, "mi", "mo", "mn", "ms", "mtext")
}

// https://html.spec.whatwg.org/multipage/parsing.html#html-integration-point
fn is_html_integration_point(node: &StackNode) -> bool {
    // A node is an HTML integration point if it is one of the following elements:
    // - A MathML annotation-xml element whose start tag token had an attribute with the name "encoding" whose value was an ASCII case-insensitive match for the string "text/html"
    // - A MathML annotation-xml element whose start tag token had an attribute with the name "encoding" whose value was an ASCII case-insensitive match for the string "application/xhtml+xml"
    if node.namespace_ == RustFfiHtmlNamespace::MathMl
        && node.local_name == tag_name!("annotation-xml")
        && node
            .attributes
            .iter()
            .find(|attribute| {
                attribute.namespace_ == RustFfiHtmlAttributeNamespace::None
                    && attribute.prefix.is_none()
                    && attribute.local_name == "encoding"
            })
            .is_some_and(|attribute| {
                attribute.value.as_slice().eq_ignore_ascii_case("text/html")
                    || attribute.value.as_slice().eq_ignore_ascii_case("application/xhtml+xml")
            })
    {
        return true;
    }

    // - An SVG foreignObject element
    // - An SVG desc element
    // - An SVG title element
    if node.namespace_ == RustFfiHtmlNamespace::Svg {
        return tag_name_is_one_of!(node.local_name, "foreignObject", "desc", "title");
    }

    false
}

// https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-the-specific-scope
fn is_scope_boundary(node: &StackNode) -> bool {
    if node.namespace_ == RustFfiHtmlNamespace::Html {
        return tag_name_is_one_of!(
            node.local_name,
            "applet",
            "caption",
            "html",
            "table",
            "td",
            "th",
            "marquee",
            "object",
            "select",
            "template"
        );
    }

    is_html_integration_point(node)
        || is_mathml_text_integration_point(node)
        || (node.namespace_ == RustFfiHtmlNamespace::MathMl && node.local_name == tag_name!("annotation-xml"))
}

pub(crate) fn is_foreign_content_breakout_token(token: &Token) -> bool {
    // -> A start tag whose tag name is one of: "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div", "dl", "dt", "em", "embed", "h1", "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing", "menu", "meta", "nobr", "ol", "p", "pre", "ruby", "s", "small", "span", "strong", "strike", "sub", "sup", "table", "tt", "u", "ul", "var"
    if token.is_start_tag_one_of(tag_set![
        "b",
        "big",
        "blockquote",
        "body",
        "br",
        "center",
        "code",
        "dd",
        "div",
        "dl",
        "dt",
        "em",
        "embed",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "head",
        "hr",
        "i",
        "img",
        "li",
        "listing",
        "menu",
        "meta",
        "nobr",
        "ol",
        "p",
        "pre",
        "ruby",
        "s",
        "small",
        "span",
        "strong",
        "strike",
        "sub",
        "sup",
        "table",
        "tt",
        "u",
        "ul",
        "var"
    ]) {
        return true;
    }

    // -> A start tag whose tag name is "font", if the token has any attributes named "color", "face", or "size"
    if token.is_start_tag_named(tag_id!("font"))
        && (token.has_attribute(attribute_name!("color"))
            || token.has_attribute(attribute_name!("face"))
            || token.has_attribute(attribute_name!("size")))
    {
        return true;
    }

    // -> An end tag whose tag name is "br", "p"
    token.is_end_tag_one_of(tag_set!["br", "p"])
}

fn is_formatting_element(tag_name: &HtmlName) -> bool {
    tag_name_is_one_of!(
        tag_name, "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"
    )
}

fn is_implied_end_tag(tag_name: &HtmlName) -> bool {
    tag_name_is_one_of!(
        tag_name, "dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"
    )
}

fn is_thoroughly_implied_end_tag(tag_name: &HtmlName) -> bool {
    tag_name_is_one_of!(
        tag_name, "caption", "colgroup", "dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc", "tbody",
        "td", "tfoot", "th", "thead", "tr"
    )
}

// https://html.spec.whatwg.org/multipage/parsing.html#special
fn is_special_tag(node: &StackNode) -> bool {
    match node.namespace_ {
        RustFfiHtmlNamespace::Html => tag_name_is_one_of!(
            node.local_name,
            "address",
            "applet",
            "area",
            "article",
            "aside",
            "base",
            "basefont",
            "bgsound",
            "blockquote",
            "body",
            "br",
            "button",
            "caption",
            "center",
            "col",
            "colgroup",
            "dd",
            "details",
            "dir",
            "div",
            "dl",
            "dt",
            "embed",
            "fieldset",
            "figcaption",
            "figure",
            "footer",
            "form",
            "frame",
            "frameset",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "head",
            "header",
            "hgroup",
            "hr",
            "html",
            "iframe",
            "img",
            "input",
            "keygen",
            "li",
            "link",
            "listing",
            "main",
            "marquee",
            "menu",
            "meta",
            "nav",
            "noembed",
            "noframes",
            "noscript",
            "object",
            "ol",
            "p",
            "param",
            "plaintext",
            "pre",
            "script",
            "search",
            "section",
            "select",
            "source",
            "style",
            "summary",
            "table",
            "tbody",
            "td",
            "template",
            "textarea",
            "tfoot",
            "th",
            "thead",
            "title",
            "tr",
            "track",
            "ul",
            "wbr",
            "xmp"
        ),
        RustFfiHtmlNamespace::Svg => {
            tag_name_is_one_of!(node.local_name, "desc", "foreignObject", "title")
        }
        RustFfiHtmlNamespace::MathMl => {
            tag_name_is_one_of!(node.local_name, "mi", "mo", "mn", "ms", "mtext", "annotation-xml")
        }
        RustFfiHtmlNamespace::Other => false,
    }
}

fn is_void_html_element(tag_name: &HtmlName) -> bool {
    tag_name_is_one_of!(
        tag_name, "area", "base", "br", "col", "embed", "hr", "img", "input", "keygen", "link", "meta", "param",
        "source", "track", "wbr"
    )
}

trait TokenExt {
    fn is_start_tag(&self) -> bool;
    fn is_end_tag(&self) -> bool;
    fn is_start_tag_named(&self, id: TagId) -> bool;
    fn is_end_tag_named(&self, id: TagId) -> bool;
    fn is_start_tag_one_of(&self, names: &TagSet) -> bool;
    fn is_end_tag_one_of(&self, names: &TagSet) -> bool;
    fn is_parser_whitespace(&self) -> bool;
    fn comment_data(&self) -> Utf16View<'_>;
    fn doctype_data(&self) -> &crate::token::DoctypeData;
    fn attribute(&self, name: KnownName) -> Option<Utf16View<'_>>;
    fn has_attribute(&self, name: KnownName) -> bool;
}

impl TokenExt for Token {
    fn is_start_tag(&self) -> bool {
        self.token_type == TokenType::StartTag
    }

    fn is_end_tag(&self) -> bool {
        self.token_type == TokenType::EndTag
    }

    #[inline(always)]
    fn is_start_tag_named(&self, id: TagId) -> bool {
        self.is_start_tag() && self.tag_id() == id
    }

    #[inline(always)]
    fn is_end_tag_named(&self, id: TagId) -> bool {
        self.is_end_tag() && self.tag_id() == id
    }

    #[inline(always)]
    fn is_start_tag_one_of(&self, names: &TagSet) -> bool {
        self.is_start_tag() && names.contains(self.tag_id())
    }

    #[inline(always)]
    fn is_end_tag_one_of(&self, names: &TagSet) -> bool {
        self.is_end_tag() && names.contains(self.tag_id())
    }

    fn is_parser_whitespace(&self) -> bool {
        if self.token_type != TokenType::Character {
            return false;
        }
        matches!(self.code_point, 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
    }

    fn comment_data(&self) -> Utf16View<'_> {
        let TokenPayload::Comment(data) = &self.payload else {
            return Utf16View::Latin1(&[]);
        };
        data.as_slice()
    }

    fn doctype_data(&self) -> &crate::token::DoctypeData {
        let TokenPayload::Doctype(data) = &self.payload else {
            panic!("doctype_data called on non-doctype token");
        };
        data
    }

    fn attribute(&self, name: KnownName) -> Option<Utf16View<'_>> {
        let TokenPayload::Tag { attributes, .. } = &self.payload else {
            return None;
        };
        attributes.iter().find_map(|attribute| {
            if attribute.local_name == name {
                Some(attribute.value.as_slice())
            } else {
                None
            }
        })
    }

    fn has_attribute(&self, name: KnownName) -> bool {
        self.attribute(name).is_some()
    }
}

impl Token {
    fn synthetic_character(code_point: u32) -> Self {
        Self {
            token_type: TokenType::Character,
            code_point,
            ..Default::default()
        }
    }

    fn synthetic_end_tag(tag_name: &str) -> Self {
        Self {
            token_type: TokenType::EndTag,
            payload: TokenPayload::Tag {
                tag_name: HtmlName::from_utf8(tag_name),
                tag_id: TagId::for_name(tag_name),
                self_closing: false,
                had_duplicate_attribute: false,
                attributes: AttributeList::new(),
            },
            ..Default::default()
        }
    }

    fn synthetic_start_tag(tag_name: &str) -> Self {
        Self {
            token_type: TokenType::StartTag,
            payload: TokenPayload::Tag {
                tag_name: HtmlName::from_utf8(tag_name),
                tag_id: TagId::for_name(tag_name),
                self_closing: false,
                had_duplicate_attribute: false,
                attributes: AttributeList::new(),
            },
            ..Default::default()
        }
    }
}

/// Why a run of the tree builder stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunResult {
    /// The tokenizer ran out of input, or reached the insertion point it was told to stop at.
    Ok,
    /// Tree construction reached the end tag of a script, which the parser has to process before tokenization can go
    /// on, see TreeConstruction::take_pending_script().
    ExecuteScript,
    /// As ExecuteScript, for the end tag of an SVG script, see TreeConstruction::take_pending_svg_script().
    ExecuteSvgScript,
    /// Tree construction inserted a meta element whose encoding declaration the parser has to look at before
    /// tokenization can go on, see TreeConstruction::take_pending_meta_element().
    ProcessMetaElement,
}

/// What the HTML fragment parsing algorithm gives the tree construction stage.
pub struct FragmentToParse<'a> {
    pub root: TreeNode,
    pub root_insertion_target: TreeNode,
    pub context_element: TreeNode,
    pub context_namespace: RustFfiHtmlNamespace,
    /// The namespace of the context element, if `context_namespace` is Other and there is one.
    pub context_namespace_uri: Option<Vec<u16>>,
    pub context_local_name: HtmlName,
    pub context_attributes: Vec<TreeAttribute<'a>>,
    pub document_quirks_mode: QuirksMode,
    pub allow_declarative_shadow_roots: bool,
    pub form_element: Option<TreeNode>,
}

/// The tree construction stage of an HTML parser, https://html.spec.whatwg.org/multipage/parsing.html#tree-construction
pub struct TreeConstruction {
    state: ParserState,
}

impl Default for TreeConstruction {
    fn default() -> Self {
        Self {
            state: ParserState::new(),
        }
    }
}

impl TreeConstruction {
    /// Whether the parser has yet to get past the head element, to where it inserts a body or frameset element.
    pub fn is_before_body(&self) -> bool {
        let state = &self.state;
        matches!(
            if state.insertion_mode == InsertionMode::Text {
                state.original_insertion_mode
            } else {
                state.insertion_mode
            },
            InsertionMode::Initial
                | InsertionMode::BeforeHtml
                | InsertionMode::BeforeHead
                | InsertionMode::InHead
                | InsertionMode::InHeadNoscript
                | InsertionMode::AfterHead
        )
    }

    /// Initializes the tree construction stage for the HTML fragment parsing algorithm.
    pub fn begin_fragment(
        &mut self,
        tokenizer: &mut HtmlTokenizer,
        scripting_mode_is_disabled: bool,
        fragment: FragmentToParse<'_>,
    ) {
        let context_namespace = fragment.context_namespace;
        let context_local_name = fragment.context_local_name;

        // 10. Set the state of the HTML parser's tokenization stage as follows, switching on context:
        if context_namespace == RustFfiHtmlNamespace::Html {
            // - title
            // - textarea
            if tag_name_is_one_of!(context_local_name, "title", "textarea") {
                // Switch the tokenizer to the RCDATA state.
                tokenizer.switch_to_rcdata_for_fragment();
            }
            // - style
            // - xmp
            // - iframe
            // - noembed
            // - noframes
            else if tag_name_is_one_of!(context_local_name, "style", "xmp", "iframe", "noembed", "noframes") {
                // Switch the tokenizer to the RAWTEXT state.
                tokenizer.switch_to(State::RAWTEXT);
            }
            // - script
            else if context_local_name == tag_name!("script") {
                // Switch the tokenizer to the script data state.
                tokenizer.switch_to(State::ScriptData);
            }
            // - noscript
            else if context_local_name == tag_name!("noscript") {
                // If scripting mode is not Disabled, switch the tokenizer to the RAWTEXT state. Otherwise, leave the
                // tokenizer in the data state.
                if !scripting_mode_is_disabled {
                    tokenizer.switch_to(State::RAWTEXT);
                }
            }
            // - plaintext
            else if context_local_name == tag_name!("plaintext") {
                // Switch the tokenizer to the PLAINTEXT state.
                tokenizer.switch_to(State::PLAINTEXT);
            }
            // Any other element
            //     Leave the tokenizer in the data state.
        }

        let context_attributes: Vec<OwnedAttribute> = fragment
            .context_attributes
            .into_iter()
            .map(|attribute| OwnedAttribute {
                local_name: attribute.local_name,
                prefix: attribute.prefix.map(CodeUnits::from),
                namespace_: attribute.namespace_,
                value: CodeUnits::from(attribute.value),
            })
            .collect();

        self.state.begin_fragment(FragmentParsingContext {
            root: fragment.root,
            root_insertion_target: fragment.root_insertion_target,
            context_element: StackNode {
                handle: fragment.context_element,
                local_name: context_local_name,
                namespace_: context_namespace,
                namespace_uri: fragment.context_namespace_uri,
                attributes: context_attributes.into(),
                template_content: None,
                may_be_indicated: false,
            },
            document_quirks_mode: fragment.document_quirks_mode,
            allow_declarative_shadow_roots: fragment.allow_declarative_shadow_roots,
            form_element: fragment.form_element,
        });
    }

    /// Records that the parser's parser sanitizer configuration is non-null, and whether it allows comments. This must
    /// come after begin_fragment(), which resets the state.
    pub fn set_sanitizer(&mut self, sanitizing: bool, allows_comments: bool) {
        self.state.sanitizing = sanitizing;
        self.state.sanitizer_allows_comments = allows_comments;
    }

    /// Runs the tree builder on the tokens of `tokenizer`, until it runs out of input or something has to happen
    /// before it can go on, which the result says.
    ///
    /// # Safety
    ///
    /// `this` and `tokenizer` must be live, and `host` and the nodes of `this` must be for `dom`. Its functions can run
    /// script, which can run this again, so this holds no reference into `this` or `tokenizer` across a call into them.
    pub unsafe fn run(
        this: *mut Self,
        dom: &'static TreeHost,
        tokenizer: *mut HtmlTokenizer,
        host: HostParser<'_>,
        scripting_enabled: bool,
        allow_declarative_shadow_roots: bool,
        stop_at_insertion_point: bool,
    ) -> RunResult {
        // SAFETY: Guaranteed by the caller. The writes end before anything calls into the host.
        unsafe {
            (*this).state.scripting_enabled = scripting_enabled;
            (*this).state.allow_declarative_shadow_roots = allow_declarative_shadow_roots;
            (*this).state.parser_pause_requested = false;
        }
        let tokenizer = NonNull::new(tokenizer).unwrap();
        // SAFETY: Guaranteed by the caller.
        let state = NonNull::new(unsafe { addr_of_mut!((*this).state) }).unwrap();
        let mut tree_builder = TreeBuilder::new(dom, tokenizer, host, state);
        tree_builder.run(stop_at_insertion_point);
        // SAFETY: Guaranteed by the caller.
        let state = unsafe { &(*this).state };
        if state.pending_script.is_some() {
            return RunResult::ExecuteScript;
        }
        if state.pending_svg_script.is_some() {
            return RunResult::ExecuteSvgScript;
        }
        if state.pending_meta_element.is_some() {
            return RunResult::ProcessMetaElement;
        }
        RunResult::Ok
    }

    /// Pops all the nodes off the stack of open elements.
    ///
    /// # Safety
    ///
    /// As for run().
    pub unsafe fn pop_all_open_elements(this: *mut Self, dom: &TreeHost, mut host: HostParser<'_>) {
        // SAFETY: Guaranteed by the caller. Each pop ends before the call into the host.
        while let Some(node) = unsafe { (*this).state.stack_of_open_elements.pop() } {
            if requires_element_popped_callback(&node) {
                (dom.handle_element_popped)(&mut host, node.handle);
            }
        }
    }

    /// Calls `visit` with all the nodes the state keeps alive.
    pub fn visit_nodes(&self, mut visit: impl FnMut(TreeNode)) {
        self.state.visit_nodes(&mut visit);
    }

    /// Takes the script element that made the last run stop with ExecuteScript.
    pub fn take_pending_script(&mut self) -> Option<TreeNode> {
        self.state.pending_script.take()
    }

    /// Takes the SVG script element that made the last run stop with ExecuteSvgScript.
    pub fn take_pending_svg_script(&mut self) -> Option<TreeNode> {
        self.state.pending_svg_script.take()
    }

    /// Whether the last run reached a point where the parser stops parsing, which this forgets.
    pub fn take_stop_parsing_request(&mut self) -> bool {
        core::mem::take(&mut self.state.stop_parsing_requested)
    }

    /// Takes the meta element that made the last run stop with ProcessMetaElement.
    pub fn take_pending_meta_element(&mut self) -> Option<TreeNode> {
        self.state.pending_meta_element.take()
    }
}

#[cfg(test)]
mod test_host;

#[cfg(test)]
mod tests;
