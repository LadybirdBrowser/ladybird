/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checking how deeply, and how often, the glyphs of a face use other glyphs and paints.
//!
//! The rasterizers draw a COLR paint or a composite outline by drawing everything that it uses, each time that it uses
//! it, in one recursion. So a small font can overflow their stack, or keep them busy forever.
//!
//! FreeType accepts tables that are cut off or too short, and reads what follows them. The check has to find everything
//! that FreeType finds there, so it reads at least as much, or refuses the face.

use crate::sfnt::{Reader, find_table, tag};
use std::collections::HashMap;
use std::hash::Hash;

/// The most glyphs or paints that are nested in each other.
const MAX_DEPTH: usize = 64;

/// The most glyphs or paints that one glyph takes to draw. What the glyph uses more than once counts each time.
const MAX_NODES: usize = 16384;

/// The most uses of a glyph or a paint that the check itself looks at, for all glyphs of a face together.
const MAX_USES: usize = 1 << 22;

const CUT_OFF: &str = "Table is cut off";

const TOO_MUCH_NESTING: &str = "Font face has glyphs that nest too many others";

const INVALID_COLOR_TABLE: &str = "Font face has an invalid color table";

pub(crate) fn check_glyph_nesting(data: &[u8], face_index: u32) -> Result<(), &'static str> {
    check_color_bitmaps(data, face_index)?;

    let outlines = Outlines::of_face(data, face_index);
    let colors = match find_table(data, face_index, tag(b"COLR")) {
        Some(table) => ColorGlyphs::read(&data[table])?,
        None => ColorGlyphs::default(),
    };
    let glyph_count = outlines.as_ref().map_or(0, |outlines| outlines.glyph_count);
    let roots = (0..glyph_count)
        .map(Node::Outline)
        .chain(colors.layer_runs.iter().copied())
        .chain(colors.base_glyphs.iter().map(|&(_, paint)| Node::Paint(paint)));
    check_nesting(roots, |node, children| match node {
        Node::Outline(glyph) => {
            if let Some(outlines) = &outlines {
                outlines.push_components(glyph, children);
            }
        }
        Node::LayerRun { first, count } => colors.push_layers(first, count, children),
        Node::Paint(paint) => colors.push_paints(paint, children),
    })
}

/// Something that a rasterizer draws, along with everything that it uses.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Node {
    Outline(u16),
    /// The layers of a color glyph of version 0, each of them an outline, by their indices.
    LayerRun {
        first: u16,
        count: u16,
    },
    /// A paint, by its position in the COLR table.
    Paint(u32),
}

#[derive(Clone, Copy)]
struct Extent {
    depth: usize,
    nodes: usize,
}

#[derive(Clone, Copy)]
enum Visit {
    OnPath,
    Done(Extent),
}

struct Step<N> {
    node: N,
    /// Where the children of the node that are still to be walked start among those of the whole path.
    children_start: usize,
    extent: Extent,
    /// Whether the node is on a cycle, or leads to one.
    leads_to_cycle: bool,
}

/// Walks everything that the roots lead to, as a rasterizer does, which stops where a node leads back to one that it is
/// below. `push_children` adds what a node uses to the end of a list.
fn check_nesting<N: Copy + Eq + Hash>(
    roots: impl IntoIterator<Item = N>,
    mut push_children: impl FnMut(N, &mut Vec<N>),
) -> Result<(), &'static str> {
    let mut visits: HashMap<N, Visit> = HashMap::new();
    let mut path: Vec<Step<N>> = Vec::new();
    let mut children = Vec::new();
    let mut uses = 0;
    for root in roots {
        let mut next = Some(root);
        loop {
            if let Some(node) = next.take() {
                let found = match visits.get(&node) {
                    Some(&Visit::Done(extent)) => Some(extent),
                    Some(Visit::OnPath) => {
                        path.last_mut().expect("the node is on the path").leads_to_cycle = true;
                        Some(Extent { depth: 0, nodes: 1 })
                    }
                    None => None,
                };
                if let Some(extent) = found {
                    add_to_last_step(&mut path, extent)?;
                } else {
                    if path.len() == MAX_DEPTH {
                        return Err(TOO_MUCH_NESTING);
                    }
                    visits.insert(node, Visit::OnPath);
                    path.push(Step {
                        node,
                        children_start: children.len(),
                        extent: Extent { depth: 1, nodes: 1 },
                        leads_to_cycle: false,
                    });
                    push_children(node, &mut children);
                }
            }
            let Some(step) = path.last() else {
                break;
            };
            if children.len() > step.children_start {
                next = children.pop();
                uses += 1;
                if uses > MAX_USES {
                    return Err(TOO_MUCH_NESTING);
                }
                continue;
            }
            let step = path.pop().expect("the path has a last step");
            if step.leads_to_cycle {
                // Where the walk stops below the node depends on the path to it, so another path needs another walk.
                visits.remove(&step.node);
                if let Some(parent) = path.last_mut() {
                    parent.leads_to_cycle = true;
                }
            } else {
                visits.insert(step.node, Visit::Done(step.extent));
            }
            add_to_last_step(&mut path, step.extent)?;
        }
    }
    Ok(())
}

fn add_to_last_step<N>(path: &mut [Step<N>], child: Extent) -> Result<(), &'static str> {
    if path.len() + child.depth > MAX_DEPTH {
        return Err(TOO_MUCH_NESTING);
    }
    if let Some(step) = path.last_mut() {
        step.extent.depth = step.extent.depth.max(child.depth + 1);
        step.extent.nodes += child.nodes;
        if step.extent.nodes > MAX_NODES {
            return Err(TOO_MUCH_NESTING);
        }
    }
    Ok(())
}

/// Reads the offset or the glyph index at a position. None if the table is cut off before its end.
fn read_u16(table: &[u8], position: usize) -> Option<u16> {
    Reader::new(table.get(position..)?, CUT_OFF).u16().ok()
}

fn read_u32(table: &[u8], position: usize) -> Option<u32> {
    Reader::new(table.get(position..)?, CUT_OFF).u32().ok()
}

fn read_u24(table: &[u8], position: usize) -> Option<u32> {
    let &[high, middle, low] = table.get(position..)?.first_chunk()?;
    Some(u32::from_be_bytes([0, high, middle, low]))
}

/// The glyphs of a COLR table.
///
/// https://learn.microsoft.com/en-us/typography/opentype/spec/colr
#[derive(Default)]
struct ColorGlyphs<'a> {
    table: &'a [u8],
    layer_records: usize,
    layer_runs: Vec<Node>,
    /// The glyphs of version 1 in order, each with the position of its paint.
    base_glyphs: Vec<(u16, u32)>,
    layer_list: u32,
    layer_count: u32,
}

impl<'a> ColorGlyphs<'a> {
    fn read(table: &'a [u8]) -> Result<Self, &'static str> {
        // uint16 version, uint16 numBaseGlyphRecords, Offset32 baseGlyphRecordsOffset, Offset32 layerRecordsOffset,
        // uint16 numLayerRecords.
        let offset_at = |position| read_u32(table, position).unwrap_or(0);
        let layer_run = |index: usize| {
            // BaseGlyph: uint16 glyphID, uint16 firstLayerIndex, uint16 numLayers.
            let record = offset_at(4) as usize + 6 * index;
            Some(Node::LayerRun {
                first: read_u16(table, record + 2)?,
                count: read_u16(table, record + 4)?,
            })
        };
        let layer_run_count = read_u16(table, 2).unwrap_or(0).into();
        let mut glyphs = Self {
            table,
            layer_records: offset_at(8) as usize,
            layer_runs: (0..layer_run_count).map_while(layer_run).collect(),
            ..Self::default()
        };

        // Version 1 adds: Offset32 baseGlyphListOffset, Offset32 layerListOffset, Offset32 clipListOffset.
        if read_u16(table, 0).is_none_or(|version| version == 0) {
            return Ok(glyphs);
        }

        // BaseGlyphList: uint32 numBaseGlyphPaintRecords, BaseGlyphPaintRecord[] of uint16 glyphID and Offset32
        // paintOffset.
        let base_glyph_list = offset_at(14);
        if base_glyph_list != 0 {
            let count = list_length(table, base_glyph_list, 6)?;
            glyphs.base_glyphs.reserve(count as usize);
            for record in table[base_glyph_list as usize + 4..]
                .as_chunks::<6>()
                .0
                .iter()
                .take(count as usize)
            {
                let mut record = Reader::new(record, CUT_OFF);
                let glyph = record.u16()?;
                let paint = base_glyph_list.checked_add(record.u32()?).ok_or(INVALID_COLOR_TABLE)?;
                glyphs.base_glyphs.push((glyph, paint));
            }
            // The rasterizers search for a glyph in different ways, which find different paints if the glyphs are not
            // in order.
            if !glyphs.base_glyphs.is_sorted_by(|a, b| a.0 < b.0) {
                return Err("Font face has color glyphs out of order");
            }
        } else if offset_at(0) as usize <= table.len() / 6 {
            // FreeType takes the start of the table for the list, if the table is large enough for its "length".
            return Err(INVALID_COLOR_TABLE);
        }

        // LayerList: uint32 numLayers, Offset32 paintOffsets[numLayers].
        glyphs.layer_list = offset_at(18);
        if glyphs.layer_list != 0 {
            glyphs.layer_count = list_length(table, glyphs.layer_list, 4)?;
        }

        // ClipList: uint8 format, uint32 numClips, Clip[numClips]. FreeType goes through the list for each color glyph
        // that it draws, and each clip is for at least one glyph.
        let clip_list = offset_at(22);
        if clip_list != 0 && read_u32(table, clip_list as usize + 1).is_some_and(|count| count > 0x10000) {
            return Err(INVALID_COLOR_TABLE);
        }
        Ok(glyphs)
    }

    fn push_layers(&self, first: u16, count: u16, children: &mut Vec<Node>) {
        // Layer: uint16 glyphID, uint16 paletteIndex.
        let layer = |index: usize| Some(Node::Outline(read_u16(self.table, self.layer_records + 4 * index)?));
        // One layer more than the limit is enough to be over it.
        let count = usize::from(count).min(MAX_NODES + 1);
        children.extend((first.into()..usize::from(first) + count).map_while(layer));
    }

    /// https://learn.microsoft.com/en-us/typography/opentype/spec/colr#paint-tables
    fn push_paints(&self, paint: u32, children: &mut Vec<Node>) {
        let table = self.table;
        let position = paint as usize;
        let paint_at = |offset: usize| Some(Node::Paint(paint.checked_add(read_u24(table, position + offset)?)?));
        match table.get(position) {
            // PaintColrLayers: uint8 numLayers, uint32 firstLayerIndex.
            Some(1) => {
                let count = table.get(position + 1).copied().unwrap_or(0);
                let first = read_u32(table, position + 2).unwrap_or(u32::MAX);
                let layer = |index: u32| {
                    let offset = read_u32(table, self.layer_list as usize + 4 + 4 * index as usize)?;
                    Some(Node::Paint(self.layer_list.checked_add(offset)?))
                };
                children.extend((first..first.saturating_add(count.into()).min(self.layer_count)).filter_map(layer));
            }
            // PaintGlyph: Offset24 paintOffset, uint16 glyphID.
            Some(10) => {
                children.extend(paint_at(1));
                children.extend(read_u16(table, position + 4).map(Node::Outline));
            }
            Some(33) => {
                children.extend(paint_at(1));
                let glyph = read_u24(table, position + 4).and_then(|glyph| u16::try_from(glyph).ok());
                children.extend(glyph.map(Node::Outline));
            }
            // PaintColrGlyph: uint16 glyphID.
            Some(11) => {
                let index = read_u16(table, position + 1)
                    .and_then(|glyph| self.base_glyphs.binary_search_by_key(&glyph, |&(glyph, _)| glyph).ok());
                children.extend(index.map(|index| Node::Paint(self.base_glyphs[index].1)));
            }
            // Every paint that transforms another one: Offset24 paintOffset.
            Some(12..=31) => children.extend(paint_at(1)),
            // PaintComposite: Offset24 sourcePaintOffset, uint8 compositeMode, Offset24 backdropPaintOffset.
            Some(32) => children.extend([paint_at(1), paint_at(5)].into_iter().flatten()),
            _ => {}
        }
    }
}

/// The length of a list in the COLR table that starts with it, if the whole list is in the table.
fn list_length(table: &[u8], list: u32, item_size: usize) -> Result<u32, &'static str> {
    let items = table
        .get(list as usize..)
        .and_then(|list| list.split_first_chunk::<4>());
    let (length, items) = items.ok_or(INVALID_COLOR_TABLE)?;
    let length = u32::from_be_bytes(*length);
    if length as usize > items.len() / item_size {
        return Err(INVALID_COLOR_TABLE);
    }
    Ok(length)
}

struct Outlines<'a> {
    glyph_count: u16,
    glyf: &'a [u8],
    /// The loca table, and everything after it: FreeType reads on after a table that is too short for all glyphs.
    loca: &'a [u8],
    has_long_offsets: bool,
}

impl<'a> Outlines<'a> {
    fn of_face(data: &'a [u8], face_index: u32) -> Option<Self> {
        let table = |name| find_table(data, face_index, tag(name));
        // FreeType reads the headers with their fixed sizes, even if the tables are shorter.
        Some(Self {
            glyph_count: read_u16(data, table(b"maxp")?.start + 4)?,
            glyf: &data[table(b"glyf")?],
            loca: &data[table(b"loca")?.start..],
            has_long_offsets: read_u16(data, table(b"head")?.start + 50) != Some(0),
        })
    }

    fn offset_of_glyph(&self, index: usize) -> Option<usize> {
        if self.has_long_offsets {
            read_u32(self.loca, 4 * index).map(|offset| offset as usize)
        } else {
            read_u16(self.loca, 2 * index).map(|offset| 2 * usize::from(offset))
        }
    }

    /// By the rules of FreeType, a glyph whose end comes before its start goes on to the end of the table.
    fn description_of_glyph(&self, index: usize) -> Option<&'a [u8]> {
        let start = self.offset_of_glyph(index)?;
        let rest = self.glyf.get(start..)?;
        let length = self.offset_of_glyph(index + 1).and_then(|end| end.checked_sub(start));
        Some(&rest[..length.unwrap_or(rest.len()).min(rest.len())])
    }

    /// https://learn.microsoft.com/en-us/typography/opentype/spec/glyf#composite-glyph-description
    fn push_components(&self, glyph: u16, children: &mut Vec<Node>) {
        const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
        const WE_HAVE_A_SCALE: u16 = 0x0008;
        const MORE_COMPONENTS: u16 = 0x0020;
        const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
        const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
        const GLYPH_HEADER_SIZE: usize = 10;

        if glyph >= self.glyph_count {
            return;
        }
        let Some(description) = self.description_of_glyph(glyph.into()) else {
            return;
        };
        // A composite glyph has a negative number of contours.
        if read_u16(description, 0).is_none_or(|contour_count| contour_count & 0x8000 == 0) {
            return;
        }
        let mut position = GLYPH_HEADER_SIZE;
        // One component more than the limit is enough to be over it.
        for _ in 0..=MAX_NODES {
            let (Some(flags), Some(component)) = (read_u16(description, position), read_u16(description, position + 2))
            else {
                break;
            };
            children.push(Node::Outline(component));
            position += if flags & ARG_1_AND_2_ARE_WORDS != 0 { 8 } else { 6 };
            if flags & WE_HAVE_A_SCALE != 0 {
                position += 2;
            } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
                position += 4;
            } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
                position += 8;
            }
            if flags & MORE_COMPONENTS == 0 {
                break;
            }
        }
    }
}

/// Checks that a face has no color bitmaps that are composed of others. FreeType limits how deeply they are nested, but
/// not how many of them it draws for one glyph.
///
/// https://learn.microsoft.com/en-us/typography/opentype/spec/cblc
fn check_color_bitmaps(data: &[u8], face_index: u32) -> Result<(), &'static str> {
    const STRIKES_START: usize = 8;
    const STRIKE_SIZE: usize = 48;

    let Some(strikes) = find_table(data, face_index, tag(b"CBLC")) else {
        return Ok(());
    };
    let strikes = &data[strikes];
    let strike_count = read_u32(strikes, 4).unwrap_or(0);

    // BitmapSize: Offset32 indexSubtableListOffset, uint32 indexSubtableListSize, uint32 numberOfIndexSubtables, ...
    let mut subtables_left = MAX_USES;
    for strike in strikes
        .get(STRIKES_START..)
        .unwrap_or_default()
        .as_chunks::<STRIKE_SIZE>()
        .0
        .iter()
        .take(strike_count as usize)
    {
        let (Some(list), Some(count)) = (read_u32(strike, 0), read_u32(strike, 8)) else {
            break;
        };
        // IndexSubtableRecord: uint16 firstGlyphIndex, uint16 lastGlyphIndex, Offset32 indexSubtableOffset.
        let records = strikes
            .get(list as usize..)
            .unwrap_or_default()
            .as_chunks::<8>()
            .0
            .iter();
        for record in records.take(count as usize) {
            subtables_left = subtables_left.checked_sub(1).ok_or(TOO_MUCH_NESTING)?;
            // IndexSubHeader: uint16 indexFormat, uint16 imageFormat, Offset32 imageDataOffset.
            let image_format =
                read_u32(record, 4).and_then(|offset| read_u16(strikes, list as usize + offset as usize + 2));
            if matches!(image_format, Some(8 | 9)) {
                return Err("Font face has bitmaps that are composed of others");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks a graph in which `uses[node]` has what each node uses, from every node.
    fn check(uses: &[Vec<u32>]) -> Result<(), &'static str> {
        check_nesting(0..uses.len() as u32, |node, children| {
            children.extend(&uses[node as usize]);
        })
    }

    /// Nodes that each use the next one `times` times.
    fn chain(length: u32, times: usize) -> Vec<Vec<u32>> {
        (1..=length)
            .map(|next| if next < length { vec![next; times] } else { vec![] })
            .collect()
    }

    #[test]
    fn depth_has_a_limit_from_whichever_node_the_walk_starts() {
        let reversed = |length: u32| (0..length).map(|node| node.checked_sub(1).into_iter().collect());
        for length in [1, 64] {
            assert_eq!(check(&chain(length, 1)), Ok(()));
            assert_eq!(check(&reversed(length).collect::<Vec<_>>()), Ok(()));
        }
        for length in [65, 100_000] {
            assert!(check(&chain(length, 1)).is_err());
            assert!(check(&reversed(length).collect::<Vec<_>>()).is_err());
        }
    }

    #[test]
    fn repeated_uses_count_each_time() {
        // A chain of n nodes that each use the next one twice takes 2^n - 1 nodes to draw.
        assert_eq!(check(&chain(14, 2)), Ok(()));
        assert!(check(&chain(15, 2)).is_err());
        assert!(check(&chain(64, 2)).is_err());
    }

    #[test]
    fn a_cycle_ends_where_it_closes() {
        assert_eq!(check(&[vec![0]]), Ok(()));
        assert_eq!(check(&[vec![1, 2], vec![0], vec![1]]), Ok(()));
        let complete_graph = |size: u32| vec![(0..size).collect::<Vec<_>>(); size as usize];
        assert_eq!(check(&complete_graph(6)), Ok(()));
        assert!(check(&complete_graph(12)).is_err());
        assert!(check(&complete_graph(1000)).is_err());
    }

    #[test]
    fn a_node_below_a_cycle_counts_again_for_another_path() {
        // The walk from node 0 ends at once below node 1. From node 2, the chain below node 0 is below node 1, too.
        let graph = |length: u32| {
            let mut uses = vec![vec![3, 1], vec![0], vec![1]];
            uses.extend(
                chain(length, 1)
                    .into_iter()
                    .map(|nodes| nodes.iter().map(|node| node + 3).collect::<Vec<_>>()),
            );
            uses
        };
        assert_eq!(check(&graph(61)), Ok(()));
        assert!(check(&graph(62)).is_err());
    }

    /// A font with these tables, in this order.
    fn font(tables: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut offset = 12 + 16 * tables.len() as u32;
        let mut font = 0x0001_0000u32.to_be_bytes().to_vec();
        font.extend((tables.len() as u16).to_be_bytes());
        font.extend([0; 6]);
        for (name, table) in tables {
            font.extend(*name);
            for field in [0, offset, table.len() as u32] {
                font.extend(field.to_be_bytes());
            }
            offset += table.len() as u32;
        }
        font.extend(tables.iter().flat_map(|(_, table)| table.iter()));
        font
    }

    /// A composite outline of these glyphs.
    fn composite(components: &[u16]) -> Vec<u8> {
        let mut description = [[0xff; 2], [0; 2], [0; 2], [0; 2], [0; 2]].concat();
        for (index, component) in components.iter().enumerate() {
            let flags: u16 = if index + 1 < components.len() { 0x20 } else { 0 };
            description.extend([flags.to_be_bytes(), component.to_be_bytes(), [0; 2]].concat());
        }
        description
    }

    /// A font with these outlines, and maybe another table. Only the first offsets count for the length of the loca
    /// table, and the rest follow it.
    fn outline_font(outlines: &[Vec<u8>], offsets_in_loca: usize, table: Option<(&[u8; 4], &[u8])>) -> Vec<u8> {
        let mut head = [0; 54];
        head[51] = 1;
        let maxp = [&[0, 1, 0, 0], &(outlines.len() as u16).to_be_bytes()[..]].concat();
        let mut loca = vec![0; 4];
        for end in 1..=outlines.len() {
            loca.extend((outlines[..end].iter().map(Vec::len).sum::<usize>() as u32).to_be_bytes());
        }
        let (loca, rest) = loca.split_at(4 * offsets_in_loca);
        let mut tables: Vec<(&[u8; 4], &[u8])> = vec![(b"head", &head), (b"hhea", &[0; 36]), (b"maxp", &maxp)];
        let glyf = outlines.concat();
        tables.extend(table);
        tables.push((b"glyf", &glyf));
        tables.push((b"loca", loca));
        [font(&tables), rest.to_vec()].concat()
    }

    fn check_outlines(outlines: &[Vec<u8>]) -> Result<(), &'static str> {
        check_glyph_nesting(&outline_font(outlines, outlines.len() + 1, None), 0)
    }

    fn check_colors(table: &[u8]) -> Result<(), &'static str> {
        check_glyph_nesting(&font(&[(b"COLR", table)]), 0)
    }

    /// A COLR table of version 1 with these offsets of the BaseGlyphList, the LayerList, and the ClipList.
    fn color_table(lists: [u32; 3], rest: &[u8]) -> Vec<u8> {
        let mut table = vec![0; 34];
        table[1] = 1;
        for (index, offset) in lists.into_iter().enumerate() {
            table[14 + 4 * index..18 + 4 * index].copy_from_slice(&offset.to_be_bytes());
        }
        table.extend(rest);
        table
    }

    /// Nested paints that end in one without a fill.
    fn nested_paints(length: usize) -> Vec<u8> {
        [[14, 0, 0, 4].repeat(length - 1), vec![0]].concat()
    }

    #[test]
    fn outlines_have_limits() {
        let nested = |length: u16| (1..=length).map(|next| composite(&[next])).collect::<Vec<_>>();
        // The component of the last glyph is missing, but counts.
        assert_eq!(check_outlines(&nested(63)), Ok(()));
        assert!(check_outlines(&nested(64)).is_err());
        assert!(check_outlines(&nested(1000)).is_err());
        assert_eq!(check_outlines(&[composite(&[1; 16383]), vec![]]), Ok(()));
        assert!(check_outlines(&[composite(&[1; 16384]), vec![]]).is_err());
    }

    #[test]
    fn missing_components_count() {
        assert!(check_outlines(&[composite(&[&[9; 16384][..], &[0]].concat())]).is_err());
    }

    #[test]
    fn tables_that_are_too_short_go_on_after_their_end() {
        let outlines: Vec<_> = (1..=1000).map(|next| composite(&[next])).collect();
        assert!(check_glyph_nesting(&outline_font(&outlines, 1, None), 0).is_err());

        let mut font = outline_font(&outlines, 1001, None);
        let maxp_length = 12 + 2 * 16 + 12;
        assert_eq!(font[maxp_length..maxp_length + 4], [0, 0, 0, 6]);
        font[maxp_length + 3] = 1;
        assert!(check_glyph_nesting(&font, 0).is_err());
    }

    #[test]
    fn paints_have_limits() {
        let table = |length| {
            let list = [&[0, 0, 0, 1], &[0, 1][..], &[0, 0, 0, 10]].concat();
            color_table([34, 0, 0], &[list, nested_paints(length)].concat())
        };
        assert_eq!(check_colors(&table(64)), Ok(()));
        assert!(check_colors(&table(65)).is_err());
        assert!(check_colors(&table(100_000)).is_err());
    }

    #[test]
    fn color_lists_must_be_whole() {
        let base_glyphs = [&[0, 0, 0, 2], &[0, 1][..], &[0, 0, 0, 0], &[0, 2], &[0, 0, 0, 0]].concat();
        assert_eq!(check_colors(&color_table([34, 0, 0], &base_glyphs)), Ok(()));
        for length in [0, 3, 12, 15] {
            assert!(check_colors(&color_table([34, 0, 0], &base_glyphs[..length])).is_err());
            assert!(
                check_colors(&color_table(
                    [0, 34, 0],
                    &[&[0, 0, 0, 4], &[0; 12][..]].concat()[..length]
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn the_start_of_the_color_table_is_not_a_list() {
        assert_eq!(check_colors(&color_table([0; 3], &[])), Ok(()));
        assert_eq!(check_colors(&color_table([0; 3], &vec![0; 0x10000 * 6 - 35])), Ok(()));
        assert!(check_colors(&color_table([0; 3], &vec![0; 0x10000 * 6 - 34])).is_err());
    }

    #[test]
    fn outlines_of_color_glyphs_count() {
        // Each layer of version 0, or PaintGlyph, draws an outline with 1000 components.
        let outlines = [composite(&[1; 1000]), vec![]];
        let layers = |count: u8| {
            let header = [0, 0, 0, 1, 0, 0, 0, 14, 0, 0, 0, 20, 0, count, 0, 0, 0, 0, 0, count];
            [&header[..], &vec![0; 4 * usize::from(count)]].concat()
        };
        let glyph_paints = |count: usize| {
            let list = [&[0, 0, 0, 1], &[0, 1][..], &[0, 0, 0, 10]].concat();
            color_table([34, 0, 0], &[list, [10, 0, 0, 6, 0, 0].repeat(count), vec![0]].concat())
        };
        let check = |table: &[u8]| check_glyph_nesting(&outline_font(&outlines, 3, Some((b"COLR", table))), 0);
        assert_eq!(check(&layers(16)), Ok(()));
        assert!(check(&layers(17)).is_err());
        assert_eq!(check(&glyph_paints(16)), Ok(()));
        assert!(check(&glyph_paints(17)).is_err());
    }

    /// A table of bitmap strikes, one of them with this format of its images.
    fn strikes(image_format: u8) -> Vec<u8> {
        let mut table = vec![0; 72];
        table[1] = 2;
        table[7] = 1;
        table[11] = 56;
        table[19] = 1;
        table[63] = 8;
        table[67] = image_format;
        table
    }

    #[test]
    fn composed_color_bitmaps_are_refused() {
        let check = |strikes: &[u8]| {
            let font = outline_font(&[vec![0; 10]], 2, Some((b"CBLC", strikes)));
            check_glyph_nesting(&font, 0)
        };
        assert_eq!(check(&strikes(17)), Ok(()));
        assert!(check(&strikes(8)).is_err());
        assert!(check(&strikes(9)).is_err());
        let mut without_strikes = strikes(8);
        without_strikes[7] = 0;
        assert_eq!(check(&without_strikes), Ok(()));
    }

    #[test]
    fn embedded_bitmaps_are_dropped() {
        use crate::sfnt::{drop_embedded_bitmaps, has_embedded_bitmaps};

        for name in [b"EBDT", b"EBLC", b"bdat", b"bloc"] {
            let mut font = outline_font(&[vec![0; 10]], 2, Some((name, &strikes(8))));
            let table = |font: &[u8], name| find_table(font, 0, tag(name));
            let outlines = table(&font, b"glyf");
            assert!(has_embedded_bitmaps(&font, 0));
            assert_eq!(drop_embedded_bitmaps(&mut font, 0), Ok(()));
            assert!(!has_embedded_bitmaps(&font, 0));
            assert_eq!(table(&font, name), None);
            assert_eq!(table(&font, b"glyf"), outlines);
        }
        assert!(drop_embedded_bitmaps(&mut font(&[(b"EBLC", &strikes(1))]), 0).is_err());
    }
}
