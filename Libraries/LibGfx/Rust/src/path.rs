/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::sync::OnceLock;

use foldhash::fast::RandomState;
use hashbrown::HashMap;
use liballocator::BoxedSlice;

use crate::geometry::{FloatPoint, FloatRect, FloatSize};
use crate::matrix::AffineTransform;
use crate::paint_enums::WindingRule;
pub use arcs::{CornerRadius, EllipseRotation, TangentArc, elliptical_arc_tangent_angles};
pub use geometry::PathVerb;
use geometry::{PathElement, PathGeometry, Segment};
pub use measure::PathVertex;

mod arcs;
mod curves;
mod encoding;
pub mod ffi;
pub(crate) mod geometry;
mod glyph_outlines;
mod hit_test;
mod measure;
mod stroke;
mod svg_text;

unsafe extern "C" {
    fn ladybird_gfx_process_next_path_identity() -> u64;
}

/// A shaped run of glyphs in one font, as the path operations below take one.
pub struct GlyphRun {
    pub font: crate::font::FontHandle,
    pub glyphs: crate::text_layout::GlyphBuffer,
}

const MAX_CACHED_GLYPH_OUTLINES: usize = 4096;

struct CachedGlyphOutline {
    verbs: BoxedSlice<PathVerb>,
    points: BoxedSlice<FloatPoint>,
    conic_weights: BoxedSlice<f32>,
}

impl CachedGlyphOutline {
    fn of(outline: &PathGeometry) -> Self {
        let (verbs, points, conic_weights) = outline.contours();
        Self {
            verbs: verbs.into(),
            points: points.into(),
            conic_weights: conic_weights.into(),
        }
    }
}

type GlyphOutlineCache = HashMap<(u64, u16), CachedGlyphOutline, RandomState>;

thread_local! {
    static GLYPH_OUTLINE_CACHE: RefCell<GlyphOutlineCache> = RefCell::new(HashMap::with_hasher(RandomState::default()));
}

fn populate_missing_glyph_outlines(
    cache: &mut GlyphOutlineCache,
    font: &crate::font::FontHandle,
    glyphs: &[crate::text_layout::DrawGlyph],
) {
    let font_id = font.id().0;
    if cache.len() >= MAX_CACHED_GLYPH_OUTLINES {
        cache.clear();
    }
    let mut missing: Vec<u16> = glyphs
        .iter()
        .map(|glyph| glyph.glyph_id)
        .filter(|&glyph_id| !cache.contains_key(&(font_id, glyph_id)))
        .collect();
    missing.sort_unstable();
    missing.dedup();
    if missing.is_empty() {
        return;
    }
    glyph_outlines::draw_glyph_outlines(font, &missing, |glyph_id, outline| {
        cache.insert((font_id, glyph_id), CachedGlyphOutline::of(outline));
    });
}

/// Adds the outline of each glyph, in pixels with its origin on the baseline, mapped by the transform at the same
/// index.
fn append_glyph_outlines(
    geometry: &mut PathGeometry,
    font: &crate::font::FontHandle,
    glyphs: &[crate::text_layout::DrawGlyph],
    transforms: &[AffineTransform],
) {
    debug_assert_eq!(glyphs.len(), transforms.len());
    if glyphs.is_empty() {
        return;
    }
    let font_id = font.id().0;
    GLYPH_OUTLINE_CACHE.with_borrow_mut(|cache| {
        populate_missing_glyph_outlines(cache, font, glyphs);
        for (glyph, transform) in glyphs.iter().zip(transforms) {
            if let Some(outline) = cache.get(&(font_id, glyph.glyph_id))
                && !outline.verbs.is_empty()
            {
                geometry.append_mapped_contours(&outline.verbs, &outline.points, &outline.conic_weights, |point| {
                    transform.map_point(point)
                });
            }
        }
    });
}

/// How a path is stroked, as `Path::stroke_to_fill()` takes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StrokeStyle {
    pub thickness: f32,
    pub cap_style: crate::CapStyle,
    pub join_style: crate::JoinStyle,
    pub miter_limit: f32,
    pub dash_array: Vec<f32>,
    pub dash_offset: f32,
}

pub struct Path {
    geometry: PathGeometry,
    // A process-unique, never-reused identity, so that consumers that hold a copied snapshot can
    // recognize an unchanged path without comparing contents. It is taken when first asked for, and a
    // change to the path drops it.
    identity: OnceLock<u64>,
}

impl Default for Path {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Path {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Path")
            .field("identity", &self.identity.get())
            .finish()
    }
}

/// The tangent points and control of each quarter ellipse, clockwise from the top right.
/// Keep the edge positions in double precision until the points are stored, as for SVG.
fn rounded_rect_corners(
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    [tl, tr, br, bl]: [FloatSize; 4],
) -> [(FloatPoint, FloatPoint, FloatPoint); 4] {
    let point = |x: f64, y: f64| FloatPoint {
        x: x as f32,
        y: y as f32,
    };
    [
        (
            point(right - f64::from(tr.width), top),
            point(right, top),
            point(right, top + f64::from(tr.height)),
        ),
        (
            point(right, bottom - f64::from(br.height)),
            point(right, bottom),
            point(right - f64::from(br.width), bottom),
        ),
        (
            point(left + f64::from(bl.width), bottom),
            point(left, bottom),
            point(left, bottom - f64::from(bl.height)),
        ),
        (
            point(left, top + f64::from(tl.height)),
            point(left, top),
            point(left + f64::from(tl.width), top),
        ),
    ]
}

impl Path {
    pub fn new() -> Self {
        Self::from_geometry(PathGeometry::new())
    }

    fn from_geometry(geometry: PathGeometry) -> Self {
        Self {
            geometry,
            identity: OnceLock::new(),
        }
    }

    #[inline]
    fn geometry_mut(&mut self) -> &mut PathGeometry {
        self.identity.take();
        &mut self.geometry
    }

    /// Empties the path, which stays ready to be built again.
    pub fn clear(&mut self) {
        self.geometry_mut().clear();
    }

    #[inline]
    pub fn identity(&self) -> u64 {
        // The counter is LibGfx's: this crate is compiled into more than one library, and a counter
        // here would let each of them hand out the same identities. See `LibGfx/RustProcessState.cpp`.
        // SAFETY: The counter is an atomic on the other side of the boundary.
        *self
            .identity
            .get_or_init(|| unsafe { ladybird_gfx_process_next_path_identity() })
    }

    pub fn move_to(&mut self, point: FloatPoint) {
        self.geometry_mut().move_to(point);
    }

    pub fn line_to(&mut self, point: FloatPoint) {
        self.geometry_mut().line_to(point);
    }

    pub fn quadratic_bezier_curve_to(&mut self, through: FloatPoint, point: FloatPoint) {
        self.geometry_mut().quadratic_bezier_curve_to(through, point);
    }

    pub fn conic_to(&mut self, control: FloatPoint, point: FloatPoint, weight: f32) {
        self.geometry_mut().conic_to(control, point, weight);
    }

    pub fn cubic_bezier_curve_to(&mut self, c1: FloatPoint, c2: FloatPoint, point: FloatPoint) {
        self.geometry_mut().cubic_bezier_curve_to(c1, c2, point);
    }

    /// The four quarters of an axis-aligned ellipse with non-negative radii, starting at its rightmost point.
    pub fn ellipse(center: FloatPoint, radii: FloatSize) -> Self {
        // One move followed by four conics.
        let mut geometry = PathGeometry::with_capacity(5, 9, 4);
        geometry.add_ellipse(
            curves::Point::from_float(center),
            f64::from(radii.width),
            f64::from(radii.height),
        );
        Self::from_geometry(geometry)
    }

    /// An arc of an ellipse, with the parameters of the SVG path command.
    /// The rotation can be given in radians or as a precomputed ellipse rotation.
    pub fn elliptical_arc_to(
        &mut self,
        point: FloatPoint,
        radii: FloatSize,
        rotation: impl Into<EllipseRotation>,
        large_arc: bool,
        sweep: bool,
    ) {
        self.geometry_mut()
            .elliptical_arc_to(point, (radii.width, radii.height), rotation.into(), large_arc, sweep);
    }

    pub fn arc_to(&mut self, point: FloatPoint, radius: f32, large_arc: bool, sweep: bool) {
        self.geometry_mut().arc_to(point, radius, large_arc, sweep);
    }

    /// Trace a full ellipse from the current point, through its opposite and back.
    pub fn ellipse_through(
        &mut self,
        opposite: FloatPoint,
        center: FloatPoint,
        radii: FloatSize,
        rotation: EllipseRotation,
        sweep: bool,
    ) {
        self.geometry_mut()
            .ellipse_through(opposite, center, (radii.width, radii.height), rotation, sweep);
    }

    pub fn close(&mut self) {
        self.geometry_mut().close();
    }

    /// Adds all the subpaths of the other path to this one.
    pub fn append_path(&mut self, other: &Path) {
        self.geometry_mut().append_path(&other.geometry, None);
    }

    pub fn append_transformed_path(&mut self, other: &Path, transform: AffineTransform) {
        self.geometry_mut().append_path(&other.geometry, Some(transform));
    }

    pub fn transform(&mut self, transform: AffineTransform) {
        self.geometry_mut().transform(transform);
    }

    pub fn set_fill_rule(&mut self, fill_rule: WindingRule) {
        self.geometry_mut().set_fill_rule(fill_rule);
    }

    /// Whether the path has no current point.
    pub fn is_empty(&self) -> bool {
        self.geometry.is_empty()
    }

    pub fn last_point(&self) -> FloatPoint {
        self.geometry.last_point()
    }

    pub fn bounding_box(&self) -> [f32; 4] {
        self.geometry.bounding_box()
    }

    pub fn length(&self) -> f32 {
        measure::length(&self.geometry)
    }

    /// The point at the given distance along the path, followed by the path's tangent there.
    pub fn point_at_length(&self, distance: f32) -> Option<[f32; 4]> {
        measure::point_at_length(&self.geometry, distance)
            .map(|(point, tangent)| [point.x, point.y, tangent.x, tangent.y])
    }

    /// The vertices of polylines through the path, with their distance along it (see [`measure::vertices`]).
    pub fn vertices(&self) -> Vec<PathVertex> {
        measure::vertices(&self.geometry)
    }

    /// Where each element of the path ends, which for a close is the start of its subpath.
    pub fn end_points_of_elements(&self) -> impl Iterator<Item = FloatPoint> {
        self.geometry.elements().map(|element| match element {
            PathElement::MoveTo(point) => point,
            PathElement::Segment(segment) => segment.end(),
            PathElement::Close([_, start]) => start,
        })
    }

    pub fn contains(&self, x: f32, y: f32, winding_rule: WindingRule) -> bool {
        hit_test::contains(&self.geometry, x, y, winding_rule)
    }

    /// Whether the fill of the path surely covers all of the rect (see [`hit_test::surely_covers_rect`]).
    pub fn surely_covers_rect(&self, rect: FloatRect, winding_rule: WindingRule) -> bool {
        hit_test::surely_covers_rect(&self.geometry, rect, winding_rule)
    }

    /// A closed polygon with a corner radius clamped to half of each edge.
    pub fn polygon(vertices: &[FloatPoint], requested_radius: f32) -> Self {
        let Some(&first) = vertices.first() else {
            return Self::new();
        };
        let count = vertices.len();
        if requested_radius <= 0.0 || count < 3 {
            let mut path = PathGeometry::with_capacity(count + 2, count + 1, 0);
            path.move_to(first);
            for &vertex in &vertices[1..] {
                path.line_to(vertex);
            }
            path.close();
            return Self::from_geometry(path);
        }

        // https://drafts.csswg.org/css-shapes-1/#funcdef-basic-shape-polygon
        // The length is the radius of a circle whose center lies on the bisector of the smaller angle of the vertex, and
        // that is tangential to both sides of the vertex. To avoid rounding more than half of any line segment, the
        // rounding of each vertex must be clamped separately such that the radius is never more than the smaller of
        // tan(angle/2) segment / 2 evaluated against both vertex line segments.

        // Each vertex contributes one line and at most two conics.
        let mut path = PathGeometry::with_capacity(3 * count + 3, 5 * count + 2, 2 * count);
        let corner = |index: usize| {
            let previous = if index == 0 { count - 1 } else { index - 1 };
            let next = if index + 1 == count { 0 } else { index + 1 };
            TangentArc::new(
                vertices[previous],
                vertices[index],
                vertices[next],
                CornerRadius::ClampedToHalfEdges(requested_radius),
            )
        };
        // NB: The outline starts where the rounding of the first vertex ends, which is the first vertex where that isn't
        //     rounded, so an offset-path starts at its initial position, and ends with the rest of that rounding.
        let first_corner = corner(0);
        path.move_to(first_corner.map_or(first, TangentArc::end));
        for index in (1..count).chain([0]) {
            let arc = if index == 0 { first_corner } else { corner(index) };
            if let Some(arc) = arc {
                path.line_to(arc.start());
                if arc.start() != arc.end() {
                    arc.for_each_conic(|control, end, weight| path.conic_to(control, end, weight));
                }
            } else {
                path.line_to(vertices[index]);
            }
        }
        path.close();
        Self::from_geometry(path)
    }

    /// Trace a rectangle clockwise from the top left. Supply the resolved radii in that
    /// order, using two zero radii for a square corner.
    pub fn rounded_rect(left: f64, top: f64, right: f64, bottom: f64, radii: [FloatSize; 4]) -> Self {
        let corners = rounded_rect_corners(left, top, right, bottom, radii);
        // The four edges, up to four conics and the moves before and after the closed contour.
        let conics = radii.iter().filter(|radius| !radius.is_empty()).count();
        let mut geometry = PathGeometry::with_capacity(7 + conics, 6 + 2 * conics, conics);
        geometry.move_to(corners[3].2);
        for (from, corner, to) in corners {
            geometry.line_to(from);
            if from != to {
                geometry.conic_to(corner, to, std::f32::consts::FRAC_1_SQRT_2);
            }
        }
        geometry.close();
        Self::from_geometry(geometry)
    }

    pub fn matches_rounded_rect(&self, rect: FloatRect, radii: [FloatSize; 4]) -> bool {
        let [tl, tr, br, bl] = radii.map(|radius| {
            if radius.is_empty() {
                FloatSize::default()
            } else {
                radius
            }
        });
        if tl.width + tr.width > rect.width
            || bl.width + br.width > rect.width
            || tl.height + bl.height > rect.height
            || tr.height + br.height > rect.height
        {
            return false;
        }
        let corners = rounded_rect_corners(
            f64::from(rect.x),
            f64::from(rect.y),
            f64::from(rect.right()),
            f64::from(rect.bottom()),
            [tl, tr, br, bl],
        );
        let start = corners[3].2;
        let mut elements = self.geometry.elements();
        if elements.next() != Some(PathElement::MoveTo(start)) {
            return false;
        }
        let mut current = start;
        for (from, corner, to) in corners {
            if elements.next() != Some(PathElement::Segment(Segment::Line([current, from]))) {
                return false;
            }
            if from != to {
                let arc = Segment::Conic([from, corner, to], std::f32::consts::FRAC_1_SQRT_2);
                if elements.next() != Some(PathElement::Segment(arc)) {
                    return false;
                }
            }
            current = to;
        }
        elements.next() == Some(PathElement::Close([start, start])) && elements.next().is_none()
    }

    /// The outline of the area that stroking this path with the given style covers, as a path to fill with the
    /// nonzero winding rule.
    pub fn stroke_to_fill(&self, style: &StrokeStyle) -> Path {
        Self::from_geometry(stroke::stroke_to_fill(&self.geometry, style))
    }

    /// Whether a nonzero fill of the stroke outline covers the point.
    pub fn stroke_contains(&self, style: &StrokeStyle, x: f32, y: f32) -> bool {
        stroke::contains(&self.geometry, style, x, y)
    }

    /// Appends the path as a canvas stroke traces it, without zero-length segments or empty subpaths.
    pub fn serialize_for_canvas_stroke_into(&self, bytes: &mut Vec<u8>) {
        // OPTIMIZATION: Most strokes can use the existing contours. Like elements(), leave out the final move
        //               that close() adds for subsequent path operations.
        let verbs = self.geometry.verbs();
        let points = self.geometry.points();
        let trailing_move = usize::from(verbs.last() == Some(&PathVerb::Move));
        let verbs = &verbs[..verbs.len() - trailing_move];
        if !self.can_stroke_without_pruning(verbs) {
            self.without_zero_length_segments().serialize_into(bytes);
            return;
        }

        encoding::encode_contours_into(
            self.geometry.fill_rule(),
            verbs,
            &points[..points.len() - trailing_move],
            self.geometry.conic_weights(),
            bytes,
        );
    }

    fn can_stroke_without_pruning(&self, verbs: &[PathVerb]) -> bool {
        // A decoded conic with unit weight is rewritten as a quadratic by contour_conic_to().
        if !self.geometry.has_geometry() || verbs.is_empty() || self.geometry.conic_weights().contains(&1.0) {
            return false;
        }
        // Check the stored points in place instead of constructing a Segment for each verb.
        // Each segment starts at the last point of the previous move or segment. A close
        // stores no points, and the next contour starts with a move.
        let mut points = self.geometry.points();
        let mut previous = None;
        let mut empty_subpath = false;
        for verb in verbs {
            let (stored, rest) = points.split_at(verb.stored_point_count());
            points = rest;
            match verb {
                PathVerb::Move | PathVerb::Close if empty_subpath => return false,
                PathVerb::Move => empty_subpath = true,
                PathVerb::Close => {}
                _ => {
                    let Some(start) = previous else {
                        return false;
                    };
                    if stored.iter().all(|point| point == start) {
                        return false;
                    }
                    empty_subpath = false;
                }
            }
            previous = stored.last();
        }
        !empty_subpath
    }

    // https://html.spec.whatwg.org/multipage/canvas.html#trace-a-path
    // 2. Prune all zero-length line segments from path.
    // 3. Remove from path any subpaths containing no lines (i.e. subpaths with just one point).
    fn without_zero_length_segments(&self) -> Path {
        let mut pruned = PathGeometry::new();
        pruned.set_fill_rule(self.geometry.fill_rule());
        let mut subpath_has_lines = false;
        for element in self.geometry.elements() {
            let segment = match element {
                PathElement::MoveTo(_) => {
                    subpath_has_lines = false;
                    continue;
                }
                PathElement::Close(_) => {
                    if subpath_has_lines {
                        pruned.contour_close();
                    }
                    subpath_has_lines = false;
                    continue;
                }
                PathElement::Segment(segment) if segment.is_degenerate() => continue,
                PathElement::Segment(segment) => segment,
            };
            if !subpath_has_lines {
                pruned.contour_move_to(segment.start());
                subpath_has_lines = true;
            }
            match segment {
                Segment::Line([_, end]) => pruned.contour_line_to(end),
                Segment::Quad([_, control, end]) => pruned.contour_quad_to(control, end),
                Segment::Conic([_, control, end], weight) => pruned.contour_conic_to(control, end, weight),
                Segment::Cubic([_, control1, control2, end]) => pruned.contour_cubic_to(control1, control2, end),
            }
        }
        pruned.update_state_from_contours();
        Self::from_geometry(pruned)
    }

    pub fn copy_transformed(&self, affine_values: [f32; 6]) -> Path {
        Self::from_geometry(
            self.geometry
                .copy_transformed(AffineTransform { values: affine_values }),
        )
    }

    pub fn to_svg_string(&self) -> String {
        svg_text::to_svg_string(&self.geometry)
    }

    pub fn serialize_to_bytes(&self) -> Vec<u8> {
        encoding::encode(&self.geometry)
    }

    /// Appends the bytes that `serialize_to_bytes()` gives to `bytes`.
    pub fn serialize_into(&self, bytes: &mut Vec<u8>) {
        encoding::encode_into(&self.geometry, bytes);
    }

    /// The path that the bytes describe. Bytes that describe no path give an empty path.
    pub fn from_serialized_bytes(bytes: &[u8]) -> Path {
        Self::from_geometry(encoding::decode(bytes).unwrap_or_default())
    }

    /// The outlines of the given glyphs, as one path.
    pub fn from_glyph_runs(runs: &[GlyphRun]) -> Path {
        let mut geometry = PathGeometry::new();
        GLYPH_OUTLINE_CACHE.with_borrow_mut(|cache| {
            for run in runs {
                if run.font.is_invisible() || run.glyphs.is_empty() {
                    continue;
                }
                let ascent = run.font.facts().metrics.ascent;
                let font_id = run.font.id().0;
                populate_missing_glyph_outlines(cache, &run.font, &run.glyphs);
                for placed in run.glyphs.placed() {
                    if let Some(outline) = cache.get(&(font_id, placed.glyph.glyph_id))
                        && !outline.verbs.is_empty()
                    {
                        let dx = placed.x;
                        let dy = placed.y + ascent;
                        geometry.append_mapped_contours(
                            &outline.verbs,
                            &outline.points,
                            &outline.conic_weights,
                            |point| FloatPoint {
                                x: point.x + dx,
                                y: point.y + dy,
                            },
                        );
                    }
                }
            }
        });
        geometry.update_state_from_contours();
        Self::from_geometry(geometry)
    }

    /// The path drawn backwards: Its last subpath comes first, and each subpath starts at its end.
    pub fn reversed(&self) -> Path {
        let mut subpaths = Vec::new();
        for element in self.geometry.elements() {
            match element.drawn_segment() {
                Some(segment) => {
                    if subpaths.is_empty() {
                        subpaths.push(Vec::new());
                    }
                    subpaths.last_mut().expect("a segment is in a subpath").push(segment);
                }
                None => subpaths.push(Vec::new()),
            }
        }
        let mut reversed = Self::new();
        for subpath in subpaths.iter().rev() {
            let Some(last) = subpath.last() else {
                continue;
            };
            reversed.move_to(last.end());
            for segment in subpath.iter().rev() {
                match *segment {
                    Segment::Line([start, _]) => reversed.line_to(start),
                    Segment::Quad([start, control, _]) => reversed.quadratic_bezier_curve_to(control, start),
                    Segment::Conic([start, control, _], weight) => reversed.conic_to(control, start, weight),
                    Segment::Cubic([start, c1, c2, _]) => reversed.cubic_bezier_curve_to(c2, c1, start),
                }
            }
        }
        reversed
    }

    /// The verbs of the contours of the path, each of which takes as many of the points as it stores.
    pub fn verbs(&self) -> &[PathVerb] {
        self.geometry.verbs()
    }

    pub fn points(&self) -> &[FloatPoint] {
        self.geometry.points()
    }

    /// The weight of each conic of the contours, in order.
    pub fn conic_weights(&self) -> &[f32] {
        self.geometry.conic_weights()
    }

    /// The contours of the path, as C++ reads them, valid until the path changes or is dropped.
    pub fn geometry_data(&self) -> ffi::PathGeometryData {
        ffi::PathGeometryData::of(&self.geometry)
    }
}

/// A path that is measured once, to find the points at many distances along it.
pub struct MeasuredPath {
    /// The contours that have length, each with the distance along the path that it starts at.
    contours: Vec<(f32, measure::ContourMeasure)>,
    length: f32,
    start: Option<FloatPoint>,
}

impl MeasuredPath {
    pub fn new(path: &Path) -> Self {
        let mut length = 0.0;
        let contours = measure::ContourMeasure::contours_of(&path.geometry)
            .map(|contour| {
                let start = length;
                length += contour.length();
                (start, contour)
            })
            .collect();
        Self {
            contours,
            length,
            start: path.geometry.points().first().copied(),
        }
    }

    pub fn length(&self) -> f32 {
        self.length
    }

    /// Whether the distance is on the path, rather than off either end of it. Nothing is on a path without length.
    pub fn reaches(&self, distance: f32) -> bool {
        !self.contours.is_empty() && (0.0..=self.length).contains(&distance)
    }

    /// The point at the distance along the path, clamped to its ends, and the unit tangent of the path there. A path
    /// without length is only its start point, where it has no tangent.
    pub fn position_and_tangent(&self, distance: f32) -> Option<(FloatPoint, FloatPoint)> {
        // NB: The end of a contour is on that contour, rather than at the start of the next.
        let index = self
            .contours
            .partition_point(|(start, contour)| start + contour.length() < distance);
        match self.contours.get(index).or(self.contours.last()) {
            Some((start, contour)) => Some(contour.position_and_tangent(distance - start)),
            None => self.start.map(|start| (start, FloatPoint::default())),
        }
    }

    /// The outlines of the given glyphs, laid along this path, as SVG lays out text on a path: Each glyph is centered on
    /// the point at the distance of the middle of its advance (its x position plus the offset, plus half its advance),
    /// turned to the direction of the path there, and moved off the path, at a right angle to it, by as much as its
    /// baseline is shifted. A glyph whose middle is off either end isn't drawn. The x positions and the glyphs are scaled
    /// along the path by `x_scale` first.
    /// https://svgwg.org/svg2-draft/text.html#TextLayoutPath
    pub fn place_glyph_runs_along(&self, runs: &[GlyphRun], offset: f32, x_scale: f32) -> Path {
        let mut geometry = PathGeometry::new();
        for run in runs {
            if run.font.is_invisible() {
                continue;
            }
            let ascent = run.font.facts().metrics.ascent;
            let mut glyphs = Vec::with_capacity(run.glyphs.len());
            let mut transforms = Vec::with_capacity(run.glyphs.len());
            for placed in run.glyphs.placed() {
                let half_advance = placed.glyph.advance * x_scale / 2.0;
                let midpoint_distance = offset + placed.x * x_scale + half_advance;
                // "Glyphs whose midpoint-on-the-path are off the path are not rendered."
                if !self.reaches(midpoint_distance) {
                    continue;
                }
                // AD-HOC: The spec turns each glyph to the line through the start and the end of its advance on the
                //         path. Like other engines, this turns it to the direction of the path at its midpoint.
                let Some((midpoint, tangent)) = self.position_and_tangent(midpoint_distance) else {
                    continue;
                };
                // A glyph's y is the top of its em box, an ascent above its baseline.
                let baseline_shift = placed.y + ascent;
                let normal = (-tangent.y, tangent.x);
                transforms.push(AffineTransform {
                    values: [
                        tangent.x * x_scale,
                        tangent.y * x_scale,
                        normal.0,
                        normal.1,
                        midpoint.x - tangent.x * half_advance + normal.0 * baseline_shift,
                        midpoint.y - tangent.y * half_advance + normal.1 * baseline_shift,
                    ],
                });
                glyphs.push(placed.glyph);
            }
            append_glyph_outlines(&mut geometry, &run.font, &glyphs, &transforms);
        }
        geometry.update_state_from_contours();
        Path::from_geometry(geometry)
    }
}

/// A copy of the path, which has an identity of its own.
impl Clone for Path {
    fn clone(&self) -> Self {
        Self::from_geometry(self.geometry.clone())
    }
}

impl PartialEq for Path {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other) || self.geometry.has_same_contours(&other.geometry)
    }
}

// The contours are compared bit for bit, which is reflexive even for NaN.
impl Eq for Path {}

#[cfg(test)]
mod tests {
    use super::*;
    use ak::math;

    fn point(x: f32, y: f32) -> FloatPoint {
        FloatPoint { x, y }
    }

    fn assert_approximately(actual: f32, expected: f32, tolerance: f32) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} is not within {tolerance} of {expected}"
        );
    }

    fn assert_point_along_path(path: &Path, distance: f32, expected_point: FloatPoint, expected_tangent: FloatPoint) {
        let [x, y, tangent_x, tangent_y] = path
            .point_at_length(distance)
            .expect("a path with a point has a point at every distance");
        for (actual, expected) in [
            (x, expected_point.x),
            (y, expected_point.y),
            (tangent_x, expected_tangent.x),
            (tangent_y, expected_tangent.y),
        ] {
            assert_approximately(actual, expected, 0.000_000_5);
        }
    }

    #[test]
    fn a_reversed_path_starts_with_the_end_of_its_last_subpath() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.cubic_bezier_curve_to(point(1.0, 0.0), point(2.0, 1.0), point(2.0, 2.0));
        path.move_to(point(10.0, 0.0));
        path.line_to(point(20.0, 0.0));
        path.line_to(point(20.0, 5.0));
        path.close();

        let mut expected = Path::new();
        expected.move_to(point(10.0, 0.0));
        expected.line_to(point(20.0, 5.0));
        expected.line_to(point(20.0, 0.0));
        expected.line_to(point(10.0, 0.0));
        expected.move_to(point(2.0, 2.0));
        expected.cubic_bezier_curve_to(point(2.0, 1.0), point(1.0, 0.0), point(0.0, 0.0));
        assert_eq!(path.reversed(), expected);
        assert!(Path::new().reversed().is_empty());
    }

    #[test]
    fn path_elements_keep_endpoints_and_weights_across_closed_contours() {
        let [a, b, c, d] = [point(1.0, 0.0), point(0.0, 1.0), point(-1.0, 0.0), point(0.0, -1.0)];
        let mut path = Path::new();
        path.move_to(a);
        path.line_to(b);
        path.quadratic_bezier_curve_to(a, c);
        path.conic_to(b, d, 0.75);
        path.close();
        path.cubic_bezier_curve_to(b, c, d);
        path.conic_to(a, c, 0.5);
        path.close();

        assert!(path.geometry.elements().eq([
            PathElement::MoveTo(a),
            PathElement::Segment(Segment::Line([a, b])),
            PathElement::Segment(Segment::Quad([b, a, c])),
            PathElement::Segment(Segment::Conic([c, b, d], 0.75)),
            PathElement::Close([d, a]),
            PathElement::MoveTo(a),
            PathElement::Segment(Segment::Cubic([a, b, c, d])),
            PathElement::Segment(Segment::Conic([d, a, c], 0.5)),
            PathElement::Close([c, a]),
        ]));
    }

    #[test]
    fn transformed_paths_check_every_point_and_keep_conic_weights() {
        let mut arc = Path::new();
        arc.move_to(point(1.0, 0.0));
        arc.conic_to(point(2.0, 1.0), point(0.0, 1.0), 0.75);
        let transformed = arc.copy_transformed([2.0, 1.0, -1.0, 2.0, 3.0, 4.0]);
        let mut path = Path::new();
        path.move_to(point(f32::INFINITY, 0.0));
        path.append_path(&transformed);
        assert!(path.geometry.has_geometry());
        assert_eq!(path.verbs(), &[PathVerb::Move, PathVerb::Conic]);
        assert_eq!(path.points(), &[point(5.0, 5.0), point(6.0, 8.0), point(2.0, 6.0)]);
        assert_eq!(path.conic_weights(), &[0.75]);

        // Only the control point overflows. The endpoint must still be transformed.
        let overflow = arc.copy_transformed([f32::MAX, 0.0, 0.0, 2.0, 0.0, 3.0]);
        assert!(!overflow.geometry.has_geometry());
        assert_eq!(overflow.last_point(), point(0.0, 5.0));
        path.append_path(&overflow);
        assert!(path.geometry.has_geometry());
        assert_eq!(path.verbs(), &[PathVerb::Move, PathVerb::Conic]);
    }

    #[test]
    fn mapping_into_a_path_matches_appending_a_transformed_copy() {
        let mut source = Path::new();
        source.move_to(point(1.0, -0.0));
        source.conic_to(point(2.0, 1.0), point(0.0, 1.0), 0.75);
        for transform in [
            AffineTransform::identity(),
            AffineTransform::new(1.0, 2.0, -3.0, 4.0, 5.0, -6.0),
            // Only the control point overflows.
            AffineTransform::new(f32::MAX, 0.0, 0.0, 1.0, 0.0, 0.0),
        ] {
            let copy = source.copy_transformed(transform.values);
            let mut in_place = source.clone();
            in_place.identity.set(1).unwrap();
            in_place.transform(transform);
            assert!(in_place.identity.get().is_none());
            assert_eq!(in_place, copy);

            for x in [7.0, f32::INFINITY] {
                let mut actual = Path::new();
                actual.move_to(point(0.0, 0.0));
                actual.line_to(point(1.0, 1.0));
                actual.move_to(point(x, 8.0));
                let mut expected = actual.clone();
                expected.append_path(&copy);
                actual.append_transformed_path(&source, transform);
                assert_eq!(actual, expected);
                assert_eq!(actual.geometry.has_geometry(), expected.geometry.has_geometry());

                // Closing also tests the stored opening point of the last subpath.
                actual.close();
                expected.close();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn ellipse_quarters_have_axis_aligned_tangents() {
        let ellipse = Path::ellipse(
            point(2.0, 3.0),
            FloatSize {
                width: 5.0,
                height: 7.0,
            },
        );
        assert_eq!(
            ellipse.points(),
            &[
                point(7.0, 3.0),
                point(7.0, 10.0),
                point(2.0, 10.0),
                point(-3.0, 10.0),
                point(-3.0, 3.0),
                point(-3.0, -4.0),
                point(2.0, -4.0),
                point(7.0, -4.0),
                point(7.0, 3.0),
            ]
        );
        assert_eq!(ellipse.conic_weights(), &[std::f32::consts::FRAC_1_SQRT_2; 4]);
        let flat = Path::ellipse(
            point(2.0, 3.0),
            FloatSize {
                width: 0.0,
                height: 7.0,
            },
        );
        assert_eq!(
            flat.points(),
            &[
                point(2.0, 3.0),
                point(2.0, 10.0),
                point(2.0, 3.0),
                point(2.0, -4.0),
                point(2.0, 3.0)
            ]
        );
        assert!(flat.conic_weights().is_empty());
    }

    #[test]
    fn rounded_rect_preserves_the_edges_and_corners_before_rounding_to_floats() {
        let zero = FloatSize::default();
        let radii = [
            FloatSize {
                width: 1.3,
                height: 2.7,
            },
            zero,
            FloatSize {
                width: 2.3,
                height: 4.5,
            },
            zero,
        ];
        let rect = Path::rounded_rect(1.0, 2.0, 65.0, 34.0, radii);
        assert!(rect.matches_rounded_rect(FloatRect::new(1.0, 2.0, 64.0, 32.0), radii));
        assert_eq!(rect.conic_weights(), &[std::f32::consts::FRAC_1_SQRT_2; 2]);

        // Rounding the edge to a float before subtracting the radius would lose a unit.
        let radii = [FloatSize {
            width: 1.0,
            height: 2.0,
        }; 4];
        let rect = Path::rounded_rect(0.0, 0.0, 16_777_217.0, 32.0, radii);
        assert_eq!(rect.points()[1], point(16_777_216.0, 0.0));
    }

    #[test]
    fn polygon_rounding_clamps_each_corner_and_keeps_the_start_of_the_outline() {
        let mut square = [
            point(0.0, 0.0),
            point(100.0, 0.0),
            point(100.0, 100.0),
            point(0.0, 100.0),
        ];
        for (requested, radius) in [(20.0, 20.0), (500.0, 50.0)] {
            let path = Path::polygon(&square, requested);
            assert_eq!(
                path.points()[..4],
                [
                    point(radius, 0.0),
                    point(100.0 - radius, 0.0),
                    square[1],
                    point(100.0, radius)
                ]
            );
            assert_eq!(path.last_point(), point(radius, 0.0));
            assert_eq!(path.conic_weights(), &[std::f32::consts::FRAC_1_SQRT_2; 4]);
        }
        let straight = [point(50.0, 0.0), square[1], square[2], square[3], square[0]];
        let path = Path::polygon(&straight, 10.0);
        assert_eq!(path.points()[0], straight[0]);
        assert_eq!(path.last_point(), straight[0]);
        assert_eq!(path.conic_weights().len(), 4);

        square.reverse();
        assert_eq!(Path::polygon(&square, 10.0).points()[0], point(10.0, 100.0));
        square[1] = square[0];
        let repeated = Path::polygon(&square, 10.0);
        assert_eq!(repeated.points()[0], square[0]);
        assert!(repeated.geometry.has_geometry());
    }

    #[test]
    fn conic_to_starts_at_the_control_point_without_a_current_point() {
        let mut path = Path::new();
        let control = point(2.0, 3.0);
        let end = point(4.0, 5.0);
        path.conic_to(control, end, 0.75);
        assert_eq!(path.verbs(), &[PathVerb::Move, PathVerb::Conic]);
        assert_eq!(path.points(), &[control, control, end]);
        assert_eq!(path.conic_weights(), &[0.75]);
        assert_eq!(path.last_point(), end);
    }

    #[test]
    fn path_storage_stays_data_across_reuse_and_decoding() {
        use liballocator::{Element, Storage};

        assert_eq!(PathVerb::STORAGE, Storage::Data);
        assert_eq!(FloatPoint::STORAGE, Storage::Data);
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.arc_to(point(20.0, 0.0), 10.0, false, true);
        path.close();
        assert!(!path.geometry.conic_weights().is_empty());
        let original = path.clone();
        let bytes = path.serialize_to_bytes();

        path.clear();
        path.move_to(point(1.0, 2.0));
        path.line_to(point(3.0, 4.0));
        assert_eq!(Path::from_serialized_bytes(&bytes), original);
        assert_ne!(path, original);
        assert!(path.geometry.conic_weights().is_empty());
    }

    #[test]
    fn canvas_stroke_bytes_match_the_pruned_path() {
        let check = |path: &Path| {
            let mut bytes = vec![1, 2, 3, 4];
            path.serialize_for_canvas_stroke_into(&mut bytes);
            assert_eq!(bytes[..4], [1, 2, 3, 4]);
            assert_eq!(bytes[4..], path.without_zero_length_segments().serialize_to_bytes());
        };

        let mut path = Path::new();
        path.set_fill_rule(WindingRule::EvenOdd);
        path.move_to(point(0.0, 0.0));
        check(&path);
        path.arc_to(point(20.0, 0.0), 10.0, false, true);
        check(&path);
        path.close();
        check(&path);
        path.move_to(point(1.0, 1.0));
        path.line_to(point(3.0, 4.0));
        check(&path);
        path.move_to(point(f32::NAN, 1.0));
        check(&path);
        path.move_to(point(3.0, 4.0));
        path.line_to(point(3.0, 4.0));
        check(&path);

        path.clear();
        path.move_to(point(1.0, 1.0));
        path.close();
        path.line_to(point(3.0, 4.0));
        check(&path);

        path.clear();
        let start = point(2.0, 3.0);
        let control = point(4.0, 5.0);
        path.move_to(start);
        path.quadratic_bezier_curve_to(control, start);
        path.close();
        path.cubic_bezier_curve_to(start, control, start);
        check(&path);
        path.cubic_bezier_curve_to(start, start, start);
        check(&path);
        path.clear();
        path.move_to(start);
        path.line_to(control);
        path.close();
        path.quadratic_bezier_curve_to(start, start);
        check(&path);

        let mut bytes = Vec::new();
        encoding::encode_contours_into(
            WindingRule::Nonzero,
            &[PathVerb::Move, PathVerb::Conic],
            &[point(0.0, 0.0), point(0.0, 2.0), point(2.0, 2.0)],
            &[1.0],
            &mut bytes,
        );
        check(&Path::from_serialized_bytes(&bytes));
    }

    #[test]
    fn cached_glyph_owns_its_outline() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.arc_to(point(20.0, 0.0), 10.0, false, true);
        let original = path.clone();
        let outline = CachedGlyphOutline::of(&path.geometry);
        drop(path);

        assert_eq!(&*outline.verbs, original.geometry.verbs());
        assert_eq!(&*outline.points, original.geometry.points());
        assert_eq!(&*outline.conic_weights, original.geometry.conic_weights());
    }

    #[test]
    fn point_at_length_along_a_line() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.line_to(point(100.0, 0.0));

        assert_point_along_path(&path, 25.0, point(25.0, 0.0), point(1.0, 0.0));
        assert_point_along_path(&path, -10.0, point(0.0, 0.0), point(1.0, 0.0));
        assert_point_along_path(&path, 1000.0, point(100.0, 0.0), point(1.0, 0.0));
    }

    #[test]
    fn point_at_length_skips_the_gaps_between_subpaths() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.line_to(point(10.0, 0.0));
        path.move_to(point(50.0, 50.0));
        path.move_to(point(100.0, 100.0));
        path.line_to(point(100.0, 110.0));

        assert_point_along_path(&path, 5.0, point(5.0, 0.0), point(1.0, 0.0));
        assert_point_along_path(&path, 15.0, point(100.0, 105.0), point(0.0, 1.0));
        assert_point_along_path(&path, 25.0, point(100.0, 110.0), point(0.0, 1.0));
    }

    #[test]
    fn point_at_length_along_a_closed_path() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.line_to(point(10.0, 0.0));
        path.line_to(point(10.0, 10.0));
        path.line_to(point(0.0, 10.0));
        path.close();

        assert_point_along_path(&path, 15.0, point(10.0, 5.0), point(0.0, 1.0));
        assert_point_along_path(&path, 35.0, point(0.0, 5.0), point(0.0, -1.0));
    }

    #[test]
    fn point_at_length_of_a_path_without_length() {
        let mut path = Path::new();
        path.move_to(point(10.0, 20.0));
        assert_point_along_path(&path, 5.0, point(10.0, 20.0), point(0.0, 0.0));

        assert!(Path::new().point_at_length(0.0).is_none());
    }

    fn vertex(x: f32, y: f32, distance: f32, direction_x: f32, direction_y: f32) -> PathVertex {
        PathVertex {
            point: point(x, y),
            distance,
            direction: point(direction_x, direction_y),
        }
    }

    fn assert_vertices(path: &Path, expected_vertices: &[PathVertex]) {
        let vertices = path.vertices();
        assert_eq!(vertices.len(), expected_vertices.len());
        for (actual, expected) in vertices.iter().zip(expected_vertices) {
            for (actual, expected) in [
                (actual.point.x, expected.point.x),
                (actual.point.y, expected.point.y),
                (actual.distance, expected.distance),
                (actual.direction.x, expected.direction.x),
                (actual.direction.y, expected.direction.y),
            ] {
                assert_approximately(actual, expected, 0.0001);
            }
        }
    }

    #[test]
    fn vertices_of_subpaths_of_lines() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.line_to(point(10.0, 0.0));
        path.line_to(point(10.0, 10.0));
        path.close();
        path.move_to(point(50.0, 50.0));
        path.line_to(point(60.0, 50.0));

        let diagonal = 200.0_f32.sqrt();
        let inverse_sqrt_2 = 1.0 / 2.0_f32.sqrt();
        assert_vertices(
            &path,
            &[
                vertex(0.0, 0.0, 0.0, 1.0, 0.0),
                vertex(10.0, 0.0, 10.0, 1.0, 0.0),
                vertex(10.0, 0.0, 10.0, 0.0, 1.0),
                vertex(10.0, 10.0, 20.0, 0.0, 1.0),
                vertex(10.0, 10.0, 20.0, -inverse_sqrt_2, -inverse_sqrt_2),
                vertex(0.0, 0.0, 20.0 + diagonal, -inverse_sqrt_2, -inverse_sqrt_2),
                vertex(50.0, 50.0, 20.0 + diagonal, 1.0, 0.0),
                vertex(60.0, 50.0, 30.0 + diagonal, 1.0, 0.0),
            ],
        );
    }

    #[test]
    fn vertices_along_curves() {
        let mut path = Path::new();
        path.move_to(point(0.0, 0.0));
        path.quadratic_bezier_curve_to(point(50.0, 0.0), point(100.0, 0.0));
        assert_vertices(
            &path,
            &[vertex(0.0, 0.0, 0.0, 1.0, 0.0), vertex(100.0, 0.0, 100.0, 1.0, 0.0)],
        );

        let mut long_path = Path::new();
        long_path.move_to(point(0.0, 0.0));
        long_path.quadratic_bezier_curve_to(point(10_000_000.0, 0.0), point(20_000_000.0, 0.0));
        assert_vertices(
            &long_path,
            &[
                vertex(0.0, 0.0, 0.0, 1.0, 0.0),
                vertex(20_000_000.0, 0.0, 20_000_000.0, 1.0, 0.0),
            ],
        );

        let mut circle = Path::new();
        circle.move_to(point(10.0, 0.0));
        circle.arc_to(point(-10.0, 0.0), 10.0, false, true);
        circle.arc_to(point(10.0, 0.0), 10.0, false, true);
        let vertices = circle.vertices();
        assert!(vertices.len() > 40);
        for vertex in &vertices {
            assert_approximately(math::hypot(vertex.point.x, vertex.point.y), 10.0, 0.001);
            assert_approximately(math::hypot(vertex.direction.x, vertex.direction.y), 1.0, 0.001);
            assert_approximately(
                vertex.direction.x * vertex.point.x + vertex.direction.y * vertex.point.y,
                0.0,
                0.01,
            );
        }
        for pair in vertices.windows(2) {
            let midpoint = point(
                (pair[0].point.x + pair[1].point.x) / 2.0,
                (pair[0].point.y + pair[1].point.y) / 2.0,
            );
            assert!(math::hypot(midpoint.x, midpoint.y) > 10.0 - 0.5 / 16.0);
        }
        assert_approximately(vertices.first().unwrap().point.x, 10.0, 0.000_000_5);
        assert_approximately(vertices.last().unwrap().point.x, 10.0, 0.000_000_5);
        assert_approximately(vertices.last().unwrap().distance, 20.0 * std::f32::consts::PI, 0.05);
    }

    #[test]
    fn half_turns_around_the_center_of_a_circle_are_the_arcs_between_their_end_points() {
        let mut by_end_points = Path::new();
        by_end_points.move_to(point(8.0, 7.0));
        by_end_points.arc_to(point(2.0, 7.0), 3.0, false, true);
        by_end_points.arc_to(point(8.0, 7.0), 3.0, false, true);

        let mut around_center = Path::new();
        around_center.move_to(point(8.0, 7.0));
        let radii = FloatSize {
            width: 3.0,
            height: 3.0,
        };
        around_center.ellipse_through(point(2.0, 7.0), point(5.0, 7.0), radii, 0.0.into(), true);

        assert_eq!(around_center.verbs().len(), 5);
        assert!(around_center == by_end_points);
    }

    #[test]
    fn an_ellipse_with_one_endpoint_at_the_center_keeps_the_other_half() {
        let center = point(16_777_216.0, 1.0);
        let edge = point(16_777_215.0, 1.0);
        let radii = FloatSize {
            width: 1.0,
            height: 1.0,
        };
        for (start, opposite) in [(center, edge), (edge, center)] {
            let mut path = Path::new();
            path.move_to(start);
            path.ellipse_through(opposite, center, radii, 0.0.into(), true);
            let mut expected = [PathVerb::Move, PathVerb::Line, PathVerb::Conic, PathVerb::Conic];
            if start == edge {
                expected[1..].reverse();
            }
            assert_eq!(path.verbs(), expected);
            assert_eq!(path.last_point(), start);
        }
    }

    #[test]
    fn vertices_of_a_path_without_length() {
        let mut path = Path::new();
        path.move_to(point(10.0, 20.0));
        assert_vertices(&path, &[vertex(10.0, 20.0, 0.0, 0.0, 0.0)]);

        let mut zero_length_line = Path::new();
        zero_length_line.move_to(point(10.0, 20.0));
        zero_length_line.line_to(point(10.0, 20.0));
        assert_vertices(&zero_length_line, &[vertex(10.0, 20.0, 0.0, 0.0, 0.0)]);

        assert_vertices(&Path::new(), &[]);
    }
}
