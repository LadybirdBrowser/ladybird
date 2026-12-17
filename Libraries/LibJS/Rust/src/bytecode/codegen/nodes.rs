/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Inline accessors over the columns of the syntax tree, for code generation. A node is only ever looked at through
//! what a generating function needs of it right then: nothing here builds a view of a whole node, and the small structs
//! are the fields of one tag, which are gone again once inlined.

use crate::ast::Name;
use crate::ast::SyntaxTree;
use crate::parser::literals;
pub(super) use crate::parser::literals::EscapeMode;
pub(super) use crate::parser::literals::StringLiteralText;
use crate::parser::literals::has_escape_sequence;
use crate::utf16::Utf16View;
use ak::Utf16String;
use libjs_abi::ClassElementKind;
use libjs_parser::columns::NONE;
use libjs_parser::columns::tag;

/// A node of the tree. Zero stands for no node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NodeId(pub(super) u32);

impl NodeId {
    #[inline(always)]
    pub(super) fn index(self) -> usize {
        self.0 as usize
    }
}

/// The nodes of a list of the tree.
#[derive(Clone, Copy)]
pub(super) struct NodeList<'t>(&'t [u32]);

impl<'t> NodeList<'t> {
    #[inline(always)]
    pub(super) fn len(self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    pub(super) fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    #[inline(always)]
    pub(super) fn at(self, index: usize) -> NodeId {
        NodeId(self.0[index])
    }

    #[inline(always)]
    pub(super) fn iter(self) -> impl DoubleEndedIterator<Item = NodeId> + ExactSizeIterator + 't {
        self.0.iter().map(|&node| NodeId(node))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Property {
    Member(Name),
    Index,
    SuperMember(Name),
    SuperIndex,
    PrivateMember(Name),
}

impl Property {
    #[inline(always)]
    pub(super) fn of_row(row_tag: u8, b: u32) -> Option<Self> {
        match row_tag {
            tag::MEMBER | tag::OPT_MEMBER | tag::OPT_MEMBER_CALLEE | tag::MEMBER_CALLEE..=tag::MEMBER_DELETE => {
                Some(Self::Member(Name(b)))
            }
            tag::INDEX | tag::OPT_INDEX | tag::OPT_INDEX_CALLEE | tag::INDEX_CALLEE..=tag::INDEX_DELETE => {
                Some(Self::Index)
            }
            tag::SUPER_MEMBER | tag::SUPER_MEMBER_CALLEE..=tag::SUPER_MEMBER_DELETE => Some(Self::SuperMember(Name(b))),
            tag::SUPER_INDEX | tag::SUPER_INDEX_CALLEE..=tag::SUPER_INDEX_DELETE => Some(Self::SuperIndex),
            tag::PRIVATE_MEMBER
            | tag::OPT_PRIVATE_MEMBER
            | tag::PRIVATE_MEMBER_CALLEE..=tag::PRIVATE_MEMBER_READ_TARGET => Some(Self::PrivateMember(Name(b))),
            _ => None,
        }
    }
}

/// The parts of a class node.
#[derive(Clone, Copy)]
pub(super) struct ClassData<'t> {
    pub(super) name: Option<Name>,
    pub(super) super_class: Option<NodeId>,
    /// The constructor that the class spells out, as a function node.
    pub(super) constructor: Option<NodeId>,
    /// Every element of the class, including the constructor that `constructor_index` tells apart.
    pub(super) elements: NodeList<'t>,
    pub(super) constructor_index: Option<usize>,
    pub(super) source_text_start: u32,
    pub(super) source_text_end: u32,
}

impl ClassData<'_> {
    /// The elements of the class, without its constructor.
    #[inline(always)]
    pub(super) fn elements_without_constructor(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.elements
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != self.constructor_index)
            .map(|(_, element)| element)
    }
}

/// The key of a class element.
#[derive(Clone, Copy)]
pub(super) enum ClassElementKey {
    Fixed(NodeId),
    Private(Name),
    Computed(NodeId),
}

impl ClassElementKey {
    /// Computed keys get their names when the class is evaluated.
    pub(super) fn identifier(self, tree: &SyntaxTree<'_>) -> Option<Utf16String> {
        match self {
            Self::Private(name) => Some(tree.private_name_text(name)),
            Self::Fixed(key) => Some(tree.fixed_key_text(key.0).into_string()),
            Self::Computed(_) => None,
        }
    }
}

/// A class element, with `static` taken off.
#[derive(Clone, Copy)]
pub(super) struct ClassElementData {
    pub(super) kind: ClassElementKind,
    pub(super) is_static: bool,
    pub(super) key: Option<ClassElementKey>,
    /// The node whose `b` is the row of the function of the element.
    pub(super) function: Option<NodeId>,
    pub(super) initializer: Option<NodeId>,
}

#[derive(Clone, Copy)]
pub(super) struct SwitchData<'t> {
    pub(super) cases: NodeList<'t>,
}

/// The parts of a try statement.
#[derive(Clone, Copy)]
pub(super) struct TryData {
    pub(super) block: NodeId,
    pub(super) parameter: Option<NodeId>,
    /// The body of the catch clause, if there is one.
    pub(super) handler: Option<NodeId>,
    pub(super) finalizer: Option<NodeId>,
}

impl SyntaxTree<'_> {
    #[inline(always)]
    pub(super) fn node_tag(&self, node: NodeId) -> u8 {
        self.ast.tag[node.index()]
    }

    #[inline(always)]
    pub(super) fn node_pos(&self, node: NodeId) -> u32 {
        self.ast.pos[node.index()]
    }

    #[inline(always)]
    pub(super) fn node_a(&self, node: NodeId) -> u32 {
        self.ast.a[node.index()]
    }

    #[inline(always)]
    pub(super) fn node_b(&self, node: NodeId) -> u32 {
        self.ast.b[node.index()]
    }

    #[inline(always)]
    pub(super) fn extra_at(&self, index: u32) -> u32 {
        self.ast.extra[index as usize]
    }

    #[inline(always)]
    pub(super) fn node_list(&self, start: u32) -> NodeList<'_> {
        let start = start as usize;
        let count = self.ast.extra[start] as usize;
        NodeList(&self.ast.extra[start + 1..start + 1 + count])
    }

    /// The expression at `node`, which a pair of parentheses leaves as it is.
    #[inline(always)]
    pub(super) fn skip_parens(&self, mut node: NodeId) -> NodeId {
        while self.node_tag(node) == tag::PAREN {
            node = NodeId(self.node_a(node));
        }
        node
    }

    /// The child in the `a` operand of `node`, as an expression.
    #[inline(always)]
    pub(super) fn expression_a(&self, node: NodeId) -> NodeId {
        self.skip_parens(NodeId(self.node_a(node)))
    }

    /// The value of a numeric literal node.
    #[inline(always)]
    pub(super) fn number_value(&self, node: NodeId) -> f64 {
        self.number_at(self.node_pos(node), self.node_a(node))
    }

    /// The value of the numeric literal between two offsets of the source.
    #[inline(always)]
    pub(super) fn number_at(&self, start: u32, end: u32) -> f64 {
        let text = self.source_units(start, end);
        // OPTIMIZATION: Nearly all numbers in code are short decimal integers, which an f64 holds exactly.
        if let Utf16View::Ascii(digits) | Utf16View::Latin1(digits) = text
            && digits.len() <= 15
            && (digits.len() == 1 || digits[0] != b'0')
            && digits.iter().all(u8::is_ascii_digit)
        {
            let value = digits
                .iter()
                .fold(0u64, |value, digit| value * 10 + u64::from(digit - b'0'));
            return value as f64;
        }
        literals::parse_numeric_value(text)
    }

    /// The text of a template chunk node, as the source has it.
    #[inline(always)]
    pub(super) fn template_chunk_units(&self, chunk: NodeId) -> Utf16View<'_> {
        let start = self.node_a(chunk);
        self.source_units(start, start + (self.node_b(chunk) >> 1))
    }

    /// The value of a template chunk node, or `None` if an escape sequence in it makes it have none.
    #[inline(always)]
    pub(super) fn template_chunk_text(&self, chunk: NodeId, mode: EscapeMode) -> Option<StringLiteralText<'_>> {
        let units = self.template_chunk_units(chunk);
        // NB: A template normalizes the line terminators in it as well.
        if !has_escape_sequence(units) && !units.code_units().any(|unit| unit == u16::from(b'\r')) {
            return Some(StringLiteralText::Source(units));
        }
        let result = literals::process_escape_sequences_impl(units, mode);
        (!result.failed || mode != EscapeMode::TaggedTemplate).then_some(StringLiteralText::Processed(result.value))
    }

    /// Whether the element of a template is a string with nothing in it, which leaves no trace in the result.
    #[inline(always)]
    pub(super) fn is_empty_template_element(&self, element: NodeId) -> bool {
        if self.node_tag(element) == tag::TEMPLATE_CHUNK {
            return match self.template_chunk_text(element, EscapeMode::StringLiteral) {
                Some(text) => text.view().length_in_code_units() == 0,
                None => false,
            };
        }
        let element = self.skip_parens(element);
        self.node_tag(element) == tag::STR && self.string_literal_text(element.0).view().length_in_code_units() == 0
    }

    /// The cases of a switch statement.
    #[inline(always)]
    pub(super) fn switch_data(&self, node: NodeId) -> SwitchData<'_> {
        SwitchData {
            cases: self.node_list(self.node_b(node)),
        }
    }

    /// The parts of a class node.
    pub(super) fn class_data(&self, class: NodeId) -> ClassData<'_> {
        let name = self.node_a(class);
        let extra = self.node_b(class);
        let super_class = self.extra_at(extra);
        let elements = self.node_list(self.extra_at(extra + 1));
        let constructor_index = self.extra_at(extra + 2);
        let constructor_index = (constructor_index != NONE).then_some(constructor_index as usize);
        ClassData {
            name: (name != NONE).then_some(Name(name)),
            super_class: (super_class != 0).then_some(NodeId(super_class)),
            constructor: constructor_index.map(|index| NodeId(self.node_b(elements.at(index)))),
            elements,
            constructor_index,
            source_text_start: self.node_pos(class),
            source_text_end: self.extra_at(extra + 3),
        }
    }

    #[inline(always)]
    pub(super) fn class_element_key(&self, key: NodeId, computed: bool) -> ClassElementKey {
        if computed {
            return ClassElementKey::Computed(self.skip_parens(key));
        }
        match self.node_tag(key) {
            tag::PRIVATE_NAME => ClassElementKey::Private(Name(self.node_a(key))),
            _ => ClassElementKey::Fixed(key),
        }
    }

    /// What the class element at `element` is.
    pub(super) fn class_element(&self, element: NodeId) -> ClassElementData {
        let is_static = self.node_tag(element) == tag::STATIC_ELEMENT;
        let inner = if is_static {
            NodeId(self.node_a(element))
        } else {
            element
        };
        let (a, b) = (NodeId(self.node_a(inner)), self.node_b(inner));
        let inner_tag = self.node_tag(inner);
        let kind = match inner_tag {
            tag::CLASS_FIELD | tag::COMPUTED_CLASS_FIELD => ClassElementKind::Field,
            tag::CLASS_STATIC_BLOCK => ClassElementKind::StaticInitializer,
            tag::GETTER | tag::COMPUTED_GETTER => ClassElementKind::Getter,
            tag::SETTER | tag::COMPUTED_SETTER => ClassElementKind::Setter,
            _ => ClassElementKind::Method,
        };
        let is_computed = matches!(
            inner_tag,
            tag::COMPUTED_CLASS_FIELD | tag::COMPUTED_METHOD | tag::COMPUTED_GETTER | tag::COMPUTED_SETTER
        );
        let field_initializer = (kind == ClassElementKind::Field && b != 0).then_some(NodeId(b));
        ClassElementData {
            kind,
            is_static: is_static || kind == ClassElementKind::StaticInitializer,
            key: (kind != ClassElementKind::StaticInitializer).then(|| self.class_element_key(a, is_computed)),
            function: match kind {
                ClassElementKind::Field => field_initializer,
                ClassElementKind::StaticInitializer => Some(inner),
                _ => Some(self.skip_parens(NodeId(b))),
            },
            initializer: field_initializer.map(|initializer| self.expression_a(initializer)),
        }
    }

    /// The one child of a node that holds a statement as its `a` operand, as a list.
    #[inline(always)]
    pub(super) fn try_data(&self, node: NodeId) -> TryData {
        let extra = self.node_b(node);
        let optional = |index: u32| {
            let node = self.extra_at(index);
            (node != 0).then_some(NodeId(node))
        };
        TryData {
            block: NodeId(self.node_a(node)),
            parameter: optional(extra),
            handler: optional(extra + 1),
            finalizer: optional(extra + 2),
        }
    }
}
