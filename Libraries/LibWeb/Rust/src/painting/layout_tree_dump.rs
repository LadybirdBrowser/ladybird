/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_enums::{flex_direction, positioning};
use crate::dom::cssom_view::{forced_read, layout_node};
use crate::dom::document::serialized_document_url;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::html::image_provider::shown_image_data;
use crate::html::navigable_container::active_document_of_content_navigable;
use crate::layout::LayoutNodeArena;
use crate::layout::formatting_context::{FormattingContextType, formatting_context_type_created_by_node_data};
use crate::layout::node_data::{NodeData, NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts;
use crate::layout::svg_formatting_context::FfiAffineTransform;
use crate::painting::dump::{
    Utf8Sink, dump_block_fragments, dump_inline_piece_fragments, push_class_name, push_css_pixel_point,
    push_css_pixel_rect, push_css_pixels, push_indent,
};
use crate::painting::ffi::read_arena;
use crate::painting::host::FfiNodeIdentity;
use crate::painting::node_painting;
use crate::painting::paint_read::{GeometryRead, PaintRead};
use crate::painting::paintable_data::FfiPixelBox;
use crate::painting::paintable_geometry;
use crate::painting::paintable_rows::PaintableRowsRef;
use crate::stage::MainThread;
use ak::Utf16String;
use ak::float_format::format_f32;

/// Appends the string of `units` to `output` as WTF-8, straight from its storage: UTF-8 that encodes a lone surrogate
/// as it would encode the code point of the same value.
fn push_wtf8(output: &mut Vec<u8>, units: ak::Utf16StringUnits<'_>) {
    match units {
        ak::Utf16StringUnits::Ascii(units) => output.extend_from_slice(units),
        ak::Utf16StringUnits::Latin1(units) => units
            .iter()
            .for_each(|&unit| super::dump::push_code_point(output, u32::from(unit))),
        ak::Utf16StringUnits::Utf16(units) => super::dump::push_text_wtf8(output, units),
    }
}

/// The node of `document` that a row names, unless it has been removed.
fn dom_node_named(document: NodeRef, node: FfiNodeIdentity) -> Option<NodeRef> {
    if node.is_document {
        return Some(document);
    }
    (node.style_node != 0)
        .then(|| crate::css::style::style_nodes::node_for_style_node(document, node.style_node))
        .flatten()
}

/// Appends the name of the DOM node that a row names to `tag_name`: the local name of an element, or the
/// name of any other node, or "(detached)" for a row whose node has been removed. Appends the id and the classes of an
/// element to `identifier`.
fn describe_dom_node(
    main_thread: &mut MainThread<'_>,
    dom_node: Option<NodeRef>,
    tag_name: &mut Vec<u8>,
    identifier: &mut Vec<u8>,
) {
    // A row whose node has been removed no longer names one, and the dump says so.
    let Some(dom_node) = dom_node else {
        tag_name.extend_from_slice(b"(detached)");
        return;
    };
    let Some(element) = dom_node.read(main_thread).as_element() else {
        tag_name.extend_from_slice(match dom_node.node_type() {
            NodeType::TEXT_NODE => b"#text".as_slice(),
            NodeType::CDATA_SECTION_NODE => b"#cdata-section",
            _ => b"#document",
        });
        return;
    };
    push_wtf8(tag_name, element.local_name().units());
    if let Some(id) = element.id().filter(|id| !id.is_empty()) {
        identifier.push(b'#');
        push_wtf8(identifier, id.units());
    }
    for class_name in element.classes() {
        identifier.push(b'.');
        push_wtf8(identifier, class_name.units());
    }
}

/// The dump of the layout tree of `node` as it is, or none where it has no layout node. An `interactive` one is
/// in color.
pub(crate) fn layout_tree_dump(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    interactive: bool,
) -> Option<Utf16String> {
    let mut output = Vec::new();
    dump_layout_tree(main_thread, node, 0, interactive, &mut output)
        .then(|| Utf16String::from_wtf8(&output).expect("a dump is WTF-8"))
}

/// See [`layout_tree_dump`]. Answers the raw word of a string that the caller takes, or 0 for none.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_node_dump_layout_tree(node: EntryNode<'_>, interactive: bool) -> usize {
    let (mut main_thread, node) = node.enter();
    layout_tree_dump(&mut main_thread, node, interactive).map_or(0, Utf16String::into_raw)
}

/// Appends the dump of the layout tree of `node`, indented by `indent`, to `output`, with those of the
/// documents nested in it. Answers whether the node has a layout node.
fn dump_layout_tree(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    indent: usize,
    interactive: bool,
    output: &mut Vec<u8>,
) -> bool {
    let document = node.document();
    let Some(host) = document.document_core().style_engine_host() else {
        return false;
    };
    let root = if node.is_document() {
        host.row_identities(forced_read()).bound_viewport_row()
    } else {
        layout_node(main_thread, host, node)
    };
    let Some(root) = root else {
        return false;
    };
    let plan = read_arena(
        host,
        forced_read(),
        (root, indent, interactive),
        |arena, (root, indent, interactive)| {
            arena.settle_scrollable_overflow();
            let mut plan = DumpPlan::default();
            // NB: One view of the rows serves the whole dump, so the absolute rects it memoizes are computed once.
            plan_layout_node(
                &mut plan,
                &arena.paintable_rows(),
                root,
                indent,
                &DumpPalette::new(interactive),
                interactive,
            );
            plan
        },
    );
    plan.write(main_thread, document, interactive, output);
    true
}

/// What a layout tree dump writes: the text the rows answer, and at points in it what only the document can say.
#[derive(Default)]
struct DumpPlan {
    text: Vec<u8>,
    /// Each point in `text` where the document says something, in order.
    document_parts: Vec<(usize, DocumentPart)>,
}

/// What the document says at a point of a layout tree dump.
enum DocumentPart {
    /// The tag name of the node, then the plan's text up to `identifier_at`, then the node's
    /// identifier.
    DomNode {
        node: FfiNodeIdentity,
        identifier_at: usize,
    },
    /// The URL and the layout tree of the document a navigable container shows, if it shows one.
    NavigableContent { node: FfiNodeIdentity, indent: usize },
    /// The isolated layout tree of the SVG-as-image the node shows, if it shows one.
    SvgAsImage { node: FfiNodeIdentity, indent: usize },
}

impl DumpPlan {
    /// Writes the dump to `output`, asking `document` what only it can say where the plan says so.
    fn write(self, main_thread: &mut MainThread<'_>, document: NodeRef, interactive: bool, output: &mut Vec<u8>) {
        let mut written = 0;
        for (at, part) in self.document_parts {
            output.extend_from_slice(&self.text[written..at]);
            written = at;
            match part {
                DocumentPart::DomNode { node, identifier_at } => {
                    let mut identifier = Vec::new();
                    describe_dom_node(main_thread, dom_node_named(document, node), output, &mut identifier);
                    output.extend_from_slice(&self.text[at..identifier_at]);
                    output.extend_from_slice(&identifier);
                    written = identifier_at;
                }
                DocumentPart::NavigableContent { node, indent } => {
                    let Some(content_document) =
                        dom_node_named(document, node).and_then(active_document_of_content_navigable)
                    else {
                        continue;
                    };
                    output.extend_from_slice(b" (url: ");
                    push_wtf8(output, serialized_document_url(content_document).as_units());
                    output.extend_from_slice(b")\n");
                    dump_layout_tree(main_thread, content_document, indent + 1, interactive, output);
                }
                DocumentPart::SvgAsImage { node, indent } => {
                    let image_document = dom_node_named(document, node)
                        .filter(|node| node.class_id() == NodeClassId::HTMLImageElement)
                        .and_then(|image| shown_image_data(image)?.0?.svg_root(main_thread))
                        .map(NodeRef::document);
                    let mut nested = Vec::new();
                    if let Some(image_document) = image_document
                        && dump_layout_tree(main_thread, image_document, indent + 1, interactive, &mut nested)
                    {
                        push_indent(output, indent + 1);
                        output.extend_from_slice(b"(SVG-as-image isolated context)\n");
                        output.extend_from_slice(&nested);
                    }
                }
            }
        }
        output.extend_from_slice(&self.text[written..]);
    }
}

struct DumpPalette {
    nonbox: &'static str,
    box_: &'static str,
    svg_box: &'static str,
    positioned: &'static str,
    floating: &'static str,
    inline: &'static str,
    flex: &'static str,
    table: &'static str,
    formatting_context: &'static str,
    off: &'static str,
}

impl DumpPalette {
    fn new(interactive: bool) -> Self {
        let color = |code: &'static str| if interactive { code } else { "" };
        Self {
            nonbox: color("\x1b[33m"),
            box_: color("\x1b[34m"),
            svg_box: color("\x1b[31m"),
            positioned: color("\x1b[31;1m"),
            floating: color("\x1b[32;1m"),
            inline: color("\x1b[36;1m"),
            flex: color("\x1b[34;1m"),
            table: color("\x1b[91;1m"),
            formatting_context: color("\x1b[37;1m"),
            off: color("\x1b[0m"),
        }
    }
}

fn formatting_context_name(formatting_context_type: FormattingContextType) -> Option<&'static str> {
    match formatting_context_type {
        FormattingContextType::Block => Some("BFC"),
        FormattingContextType::Flex => Some("FFC"),
        FormattingContextType::Grid => Some("GFC"),
        FormattingContextType::Table => Some("TFC"),
        FormattingContextType::Svg => Some("SVG"),
        FormattingContextType::Math => Some("MathFC"),
        _ => None,
    }
}

fn push_box_model_axis(output: &mut Vec<u8>, edges: [crate::css::css_pixels::CssPixels; 7]) {
    let mut sink = Utf8Sink(output);
    for (separator, edge) in ["", "+", "+", " ", " ", "+", "+"].into_iter().zip(edges) {
        sink.0.extend_from_slice(separator.as_bytes());
        push_css_pixels(&mut sink, edge);
    }
}

fn push_box_model(output: &mut Vec<u8>, rows: &PaintableRowsRef<'_>, slot: NodeSlotId) {
    let arena: &LayoutNodeArena = rows;
    let margin: FfiPixelBox = paintable_geometry::committed_margin(arena, slot);
    let border = paintable_geometry::committed_border(arena, slot);
    let padding = paintable_geometry::committed_padding(arena, slot);
    let content_size = paintable_geometry::committed_content_size(rows, slot);
    output.extend_from_slice(b" [");
    push_box_model_axis(
        output,
        [
            margin.left,
            border.left,
            padding.left,
            content_size.width,
            padding.right,
            border.right,
            margin.right,
        ],
    );
    output.extend_from_slice(b"] [");
    push_box_model_axis(
        output,
        [
            margin.top,
            border.top,
            padding.top,
            content_size.height,
            padding.bottom,
            border.bottom,
            margin.bottom,
        ],
    );
    output.push(b']');
}

fn push_box_fragments(output: &mut Vec<u8>, rows: &PaintableRowsRef<'_>, slot: NodeSlotId) {
    for index in 1..paintable_geometry::fragment_count(rows, slot) {
        let rect = paintable_geometry::page_fragment_rect(rows, slot, index).on_page();
        output.extend_from_slice(b" fragment at ");
        push_css_pixel_point(&mut Utf8Sink(output), rect.location());
        output.extend_from_slice(b" [");
        push_css_pixels(&mut Utf8Sink(output), rect.width);
        output.push(b' ');
        push_css_pixels(&mut Utf8Sink(output), rect.height);
        output.push(b']');
    }
}

fn push_position_and_box_model(
    output: &mut Vec<u8>,
    rows: &PaintableRowsRef<'_>,
    slot: NodeSlotId,
    has_committed_box: bool,
) {
    if !has_committed_box {
        output.extend_from_slice(b"(not painted)");
        return;
    }
    output.extend_from_slice(b"at ");
    push_css_pixel_point(
        &mut Utf8Sink(output),
        paintable_geometry::page_position(rows, slot).on_page(),
    );
    push_box_model(output, rows, slot);
    push_box_fragments(output, rows, slot);
}

fn push_affine_transform(output: &mut Vec<u8>, transform: FfiAffineTransform) {
    let components = [
        transform.a,
        transform.b,
        transform.c,
        transform.d,
        transform.e,
        transform.f,
    ];
    output.push(b'[');
    output.extend_from_slice(components.map(format_f32).join(" ").as_bytes());
    output.push(b']');
}

fn push_box_tokens(
    output: &mut Vec<u8>,
    arena: &LayoutNodeArena,
    data: &NodeData,
    slot: NodeSlotId,
    palette: &DumpPalette,
) {
    let style = arena.node_style_if_live(slot);
    let display = node_facts::node_display(style);
    let flex_direction_name = flex_direction::NAMES
        .get(style.map_or(flex_direction::ROW, |style| style.flex_direction()) as usize)
        .copied()
        .unwrap_or("");
    let tokens: [(bool, &str, &[&str]); 13] = [
        (
            node_facts::node_position(style) != positioning::STATIC,
            palette.positioned,
            &["positioned"],
        ),
        (
            node_facts::node_is_floating(data, style),
            palette.floating,
            &["floating"],
        ),
        (display.is_inline_block(), palette.inline, &["inline-block"]),
        (
            display.is_inline_outside() && display.is_table_inside(),
            palette.inline,
            &["inline-table"],
        ),
        (
            display.is_flex_inside(),
            palette.flex,
            &["flex-container(", flex_direction_name, ")"],
        ),
        (
            node_facts::has_flag(data, NodeFlag::IsFlexItem),
            palette.flex,
            &["flex-item"],
        ),
        (display.is_table_inside(), palette.table, &["table-box"]),
        (display.is_table_row_group(), palette.table, &["table-row-group"]),
        (display.is_table_column_group(), palette.table, &["table-column-group"]),
        (display.is_table_header_group(), palette.table, &["table-header-group"]),
        (display.is_table_footer_group(), palette.table, &["table-footer-group"]),
        (display.is_table_row(), palette.table, &["table-row"]),
        (display.is_table_cell(), palette.table, &["table-cell"]),
    ];
    for (is_set, color_on, parts) in tokens {
        if !is_set {
            continue;
        }
        output.push(b' ');
        output.extend_from_slice(color_on.as_bytes());
        for part in parts {
            output.extend_from_slice(part.as_bytes());
        }
        output.extend_from_slice(palette.off.as_bytes());
    }
}

fn push_box_suffix(
    output: &mut Vec<u8>,
    arena: &LayoutNodeArena,
    data: &NodeData,
    slot: NodeSlotId,
    has_committed_box: bool,
    palette: &DumpPalette,
) {
    if has_committed_box && let Some(transform) = paintable_geometry::committed_svg_viewport_transform(arena, slot) {
        output.extend_from_slice(b" viewport-transform=");
        push_affine_transform(output, transform);
    }
    let parent_style = arena
        .node_parent_if_live(slot)
        .and_then(|parent| arena.node_style_if_live(parent));
    if let Some(name) = formatting_context_type_created_by_node_data(
        data,
        arena.node_style_if_live(slot),
        crate::layout::node_facts::node_is_flex_or_grid_container(parent_style),
        || parent_style.map(|style| style.writing_mode()),
        || arena.uses_math_layout(slot),
    )
    .and_then(formatting_context_name)
    {
        output.extend_from_slice(b" [");
        output.extend_from_slice(palette.formatting_context.as_bytes());
        output.extend_from_slice(name.as_bytes());
        output.extend_from_slice(palette.off.as_bytes());
        output.push(b']');
    }
    output.extend_from_slice(if node_facts::has_flag(data, NodeFlag::ChildrenAreInline) {
        b" children: inline"
    } else {
        b" children: not-inline"
    });
}

fn push_layout_node_line(
    plan: &mut DumpPlan,
    rows: &PaintableRowsRef<'_>,
    data: &NodeData,
    slot: NodeSlotId,
    palette: &DumpPalette,
) {
    let arena: &LayoutNodeArena = rows;
    let output = &mut plan.text;
    let kind = data.kind.get();
    let is_box = node_facts::kind_is_box(kind);
    let has_committed_box = arena.paintable_row_is_populated(slot);
    let class_color = match (is_box, node_facts::kind_is_svg_box(kind)) {
        (false, _) => palette.nonbox,
        (true, false) => palette.box_,
        (true, true) => palette.svg_box,
    };
    let tag_name_color = if is_box { class_color } else { "" };
    let identifier_color = if is_box { "" } else { class_color };

    output.extend_from_slice(class_color.as_bytes());
    push_class_name(output, kind);
    output.extend_from_slice(palette.off.as_bytes());
    output.extend_from_slice(b" <");
    output.extend_from_slice(tag_name_color.as_bytes());
    let described = if node_facts::has_flag(data, NodeFlag::Anonymous) {
        output.extend_from_slice(b"(anonymous)");
        None
    } else {
        Some((
            output.len(),
            crate::painting::hit_test::resolve::row_node_identity(arena, slot, false),
        ))
    };
    output.extend_from_slice(if is_box { palette.off } else { "" }.as_bytes());
    output.extend_from_slice(identifier_color.as_bytes());
    if let Some((at, node)) = described {
        let identifier_at = output.len();
        plan.document_parts
            .push((at, DocumentPart::DomNode { node, identifier_at }));
    }
    let output = &mut plan.text;
    output.extend_from_slice(if is_box { "" } else { palette.off }.as_bytes());
    output.extend_from_slice(b"> ");

    if !is_box {
        push_position_and_box_model(output, rows, slot, has_committed_box);
        return;
    }
    if has_committed_box {
        output.extend_from_slice(b"at ");
        push_css_pixel_point(
            &mut Utf8Sink(output),
            paintable_geometry::page_position(rows, slot).on_page(),
        );
    } else {
        output.extend_from_slice(b"(not painted)");
    }
    push_box_tokens(output, arena, data, slot, palette);
    if has_committed_box {
        push_box_model(output, rows, slot);
        push_box_fragments(output, rows, slot);
    }
    push_box_suffix(output, arena, data, slot, has_committed_box, palette);
}

/// Plans the dump of the row in `slot` and its subtree, indented by `indent`.
fn plan_layout_node(
    plan: &mut DumpPlan,
    rows: &PaintableRowsRef<'_>,
    slot: NodeSlotId,
    indent: usize,
    palette: &DumpPalette,
    interactive: bool,
) {
    let arena: &LayoutNodeArena = rows;
    let Some(data) = arena.node_data_if_live(slot) else {
        return;
    };
    push_indent(&mut plan.text, indent);
    push_layout_node_line(plan, rows, data, slot, palette);
    let kind = data.kind.get();
    // The document finds the row's DOM node, which the row names by identity.
    let layout_node = arena
        .node_is_dom_backed(slot)
        .then(|| crate::painting::hit_test::resolve::row_node_identity(arena, slot, false));
    if let Some(node) = layout_node.filter(|_| kind == NodeKind::NavigableContainerViewport) {
        plan.document_parts
            .push((plan.text.len(), DocumentPart::NavigableContent { node, indent }));
    }
    let has_committed_box = arena.paintable_row_is_populated(slot);
    if paintable_geometry::has_scrollable_overflow(rows, slot)
        && let Some(rect) = paintable_geometry::page_scrollable_overflow_rect(rows, slot)
    {
        plan.text.extend_from_slice(b" overflow: ");
        push_css_pixel_rect(&mut Utf8Sink(&mut plan.text), rect.on_page());
    }
    plan.text.push(b'\n');
    if let Some(node) = layout_node {
        plan.document_parts
            .push((plan.text.len(), DocumentPart::SvgAsImage { node, indent }));
    }
    if has_committed_box
        && node_facts::kind_is_block_container(kind)
        && node_facts::has_flag(data, NodeFlag::ChildrenAreInline)
        && node_painting::has_lines(arena, slot)
    {
        dump_block_fragments(&mut plan.text, rows, slot, indent, interactive);
    }
    if has_committed_box && node_painting::is_fragmented_inline(arena, slot) {
        dump_inline_piece_fragments(&mut plan.text, rows, slot, indent, interactive);
    }
    for child in arena.children(slot) {
        plan_layout_node(plan, rows, child, indent + 1, palette, interactive);
    }
}
