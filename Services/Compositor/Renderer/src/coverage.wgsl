/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The coverage of rects and rounded rects under a projective map.

struct Shape {
    // Rows of the map from a target pixel position to a local point in homogeneous form.
    to_local: array<vec3<f32>, 3>,
    rect: vec4<f32>,
    radii_x: vec4<f32>,
    radii_y: vec4<f32>,
}

fn to_local(m: array<vec3<f32>, 3>, pixel: vec2<f32>) -> vec3<f32> {
    let p = vec3<f32>(pixel, 1.0);
    return vec3<f32>(dot(m[0], p), dot(m[1], p), dot(m[2], p));
}

// Returns the part of the pixel area that lies at most `offset` pixels past the pixel center along `normal`, a unit vector.
fn area_before(offset: f32, normal: vec2<f32>) -> f32 {
    let wide = max(abs(normal.x), abs(normal.y));
    let narrow = min(abs(normal.x), abs(normal.y));
    let s = offset + 0.5 * (wide + narrow);
    if s <= 0.0 {
        return 0.0;
    }
    if s >= wide + narrow {
        return 1.0;
    }
    if s < narrow {
        return s * s / (2.0 * wide * narrow);
    }
    if s <= wide {
        return (s - 0.5 * narrow) / wide;
    }
    let rest = wide + narrow - s;
    return 1.0 - rest * rest / (2.0 * wide * narrow);
}

// `near` and `far` are the distances in pixels from the pixel center to the edges, positive toward the inside.
fn strip_coverage(near: f32, far: f32, normal: vec2<f32>) -> f32 {
    return clamp(area_before(far, normal) - area_before(-near, normal), 0.0, 1.0);
}

// The edge is `offset` box widths past the center along `normal`, which points away from the circle. `radius` is in box widths.
fn arc_coverage(offset: f32, normal: vec2<f32>, radius: f32) -> f32 {
    let wide = max(abs(normal.x), abs(normal.y));
    let narrow = min(abs(normal.x), abs(normal.y));
    let s = offset + 0.5 * (wide + narrow);
    if s <= 0.0 {
        return 0.0;
    }
    if s >= wide + narrow {
        return 1.0;
    }
    // The area before the tangent, and the length of the tangent inside the box, which is how fast that area grows.
    var area: f32;
    var tangent: f32;
    if s < narrow {
        area = s * s / (2.0 * wide * narrow);
        tangent = s / (wide * narrow);
    } else if s <= wide {
        area = (s - 0.5 * narrow) / wide;
        tangent = 1.0 / wide;
    } else {
        let rest = wide + narrow - s;
        area = 1.0 - rest * rest / (2.0 * wide * narrow);
        tangent = rest / (wide * narrow);
    }
    return clamp(area - tangent * tangent * tangent / (24.0 * radius), 0.0, 1.0);
}

const SMALLEST_ARC_RADIUS: f32 = 3.0;

struct BoxCoverage {
    value: f32,
    split: u32,
}

// The box is `size` pixels wide and its center maps to `local`. The two gradients are with respect to the pixel position.
fn box_coverage(
    shape: Shape,
    local: vec2<f32>,
    gradient_x: vec2<f32>,
    gradient_y: vec2<f32>,
    size: f32,
) -> BoxCoverage {
    let length_x = length(gradient_x);
    let length_y = length(gradient_y);
    let normal_x = gradient_x / length_x;
    let normal_y = gradient_y / length_y;
    let rect = shape.rect;
    // Distances in box widths from the box center to the edges, positive toward the inside.
    let left = (local.x - rect.x) / (length_x * size);
    let right = (rect.z - local.x) / (length_x * size);
    let top = (local.y - rect.y) / (length_y * size);
    let bottom = (rect.w - local.y) / (length_y * size);
    var result = BoxCoverage(strip_coverage(left, right, normal_x) * strip_coverage(top, bottom, normal_y), 1u);
    let reach_x = 0.5 * (abs(normal_x.x) + abs(normal_x.y));
    let reach_y = 0.5 * (abs(normal_y.x) + abs(normal_y.y));
    let crosses_x = min(abs(left), abs(right)) < reach_x;
    let crosses_y = min(abs(top), abs(bottom)) < reach_y;
    let tilted = min(abs(normal_x.x), abs(normal_x.y)) > 1e-4 || min(abs(normal_y.x), abs(normal_y.y)) > 1e-4;
    if crosses_x && crosses_y && tilted {
        result.split = 4u;
    }

    let half_extent =
        0.5 * size * vec2<f32>(abs(gradient_x.x) + abs(gradient_x.y), abs(gradient_y.x) + abs(gradient_y.y));
    let keeps_circles = abs(length_x - length_y) <= 1e-4 * length_x && abs(dot(normal_x, normal_y)) <= 1e-4;
    // The boxes of two opposite corners can overlap.
    for (var corner = 0u; corner < 4u; corner++) {
        let radius = vec2<f32>(shape.radii_x[corner], shape.radii_y[corner]);
        if radius.x <= 0.0 {
            continue;
        }
        let right = corner == 1u || corner == 2u;
        let bottom = corner >= 2u;
        let inward = vec2<f32>(select(1.0, -1.0, right), select(1.0, -1.0, bottom));
        let center = vec2<f32>(select(rect.x, rect.z, right), select(rect.y, rect.w, bottom)) + inward * radius;
        let past = (center - local) * inward;
        // A large circular arc needs no finer split: the circle limits the shape inside the corner box, and the straight edges do elsewhere.
        let arc_radius = radius.x / length_x;
        if keeps_circles && radius.x == radius.y && arc_radius >= SMALLEST_ARC_RADIUS {
            if all(past > vec2<f32>(0.0)) {
                let offset = local - center;
                let outward = gradient_x * offset.x + gradient_y * offset.y;
                let outward_length = length(outward);
                if outward_length > 0.0 {
                    let distance = (radius.x - length(offset)) / (length_x * size);
                    result.value = min(result.value, arc_coverage(distance, outward / outward_length, arc_radius / size));
                }
            }
            continue;
        }
        if any(past <= -half_extent) {
            continue;
        }
        // The distance to it is about (1 - k) / |gradient of k|. Near the ellipse, it is treated as a straight edge.
        let scaled = (local - center) / radius;
        let k = length(scaled);
        let local_gradient = scaled / (radius * max(k, 1e-6));
        let gradient = gradient_x * local_gradient.x + gradient_y * local_gradient.y;
        let gradient_length = length(gradient);
        if gradient_length > 0.0 {
            let distance = (1.0 - k) / (gradient_length * size);
            if all(past > vec2<f32>(0.0)) {
                result.value = min(result.value, area_before(distance, gradient / gradient_length));
            }
            // The distance is poor far from the ellipse. But k changes by at most |scaled offset| across the box.
            if abs(k - 1.0) <= length(half_extent / radius) {
                // The straight edge model fails near the tip of an ellipse whose small radius is below one pixel.
                let thin = min(radius.x / length_x, radius.y / length_y) < 1.0;
                result.split = max(result.split, select(4u, 8u, thin));
            }
        }
    }
    return result;
}

// The pixel box lies within the rect and outside each corner box by a rounding margin. box_coverage() then gives exactly 1.
fn is_inside(shape: Shape, local: vec2<f32>, gradient_x: vec2<f32>, gradient_y: vec2<f32>) -> bool {
    let reach = (0.5 * 1.0001) * vec2<f32>(abs(gradient_x.x) + abs(gradient_x.y), abs(gradient_y.x) + abs(gradient_y.y));
    let rect = shape.rect;
    if any(local - rect.xy < reach) || any(rect.zw - local < reach) {
        return false;
    }
    let rx = shape.radii_x;
    let ry = shape.radii_y;
    let past_x = vec4<f32>(rect.x - local.x, local.x - rect.z, local.x - rect.z, rect.x - local.x) + rx;
    let past_y = vec4<f32>(rect.y - local.y, rect.y - local.y, local.y - rect.w, local.y - rect.w) + ry;
    let near = ones_where(rx > vec4<f32>(0.0)) * ones_where(past_x > vec4<f32>(-reach.x))
        * ones_where(past_y > vec4<f32>(-reach.y));
    return all(near == vec4<f32>(0.0));
}

fn ones_where(condition: vec4<bool>) -> vec4<f32> {
    return select(vec4<f32>(0.0), vec4<f32>(1.0), condition);
}

// Scale, translation and quarter turns keep the pixel box a box in local space. Returns -1 where this cannot give the value of box_coverage().
fn aligned_coverage(shape: Shape, pixel: vec2<f32>) -> f32 {
    let m = shape.to_local;
    if any(m[2] != vec3<f32>(0.0, 0.0, 1.0)) || m[0].x * m[0].y != 0.0 || m[1].x * m[1].y != 0.0 {
        return -1.0;
    }
    let local = vec2<f32>(dot(m[0].xy, pixel) + m[0].z, dot(m[1].xy, pixel) + m[1].z);
    let unit = vec2<f32>(abs(m[0].x) + abs(m[0].y), abs(m[1].x) + abs(m[1].y));
    let half = 0.5 * unit;
    let rect = shape.rect;
    let rx = shape.radii_x;
    let ry = shape.radii_y;
    let kept = clamp((min(local + half, rect.zw) - max(local - half, rect.xy)) / unit, vec2<f32>(0.0), vec2<f32>(1.0));
    var value = kept.x * kept.y;
    if value <= 0.0 {
        return 0.0;
    }
    let past_x = vec4<f32>(rect.x - local.x, local.x - rect.z, local.x - rect.z, rect.x - local.x) + rx;
    let past_y = vec4<f32>(rect.y - local.y, rect.y - local.y, local.y - rect.w, local.y - rect.w) + ry;
    let rounded = ones_where(rx > vec4<f32>(0.0));
    let reached = rounded * ones_where(past_x > vec4<f32>(-half.x)) * ones_where(past_y > vec4<f32>(-half.y));
    if all(reached == vec4<f32>(0.0)) {
        return value;
    }
    let keeps_circles = abs(unit.x - unit.y) <= 1e-4 * unit.x;
    let arcs = ones_where(rx == ry) * ones_where(rx / unit.x >= vec4<f32>(SMALLEST_ARC_RADIUS));
    if !keeps_circles || any(reached > arcs) {
        return -1.0;
    }
    let inside = rounded * ones_where(past_x > vec4<f32>(0.0)) * ones_where(past_y > vec4<f32>(0.0));
    for (var corner = 0u; corner < 4u; corner++) {
        if inside[corner] == 0.0 {
            continue;
        }
        let right = corner == 1u || corner == 2u;
        let bottom = corner >= 2u;
        let inward = vec2<f32>(select(1.0, -1.0, right), select(1.0, -1.0, bottom));
        let radius = rx[corner];
        let offset = local - (vec2<f32>(select(rect.x, rect.z, right), select(rect.y, rect.w, bottom)) + inward * radius);
        let distance = (radius - length(offset)) / unit.x;
        let outward = m[0].xy * offset.x + m[1].xy * offset.y;
        let outward_length = length(outward);
        if outward_length > 0.0 {
            value = min(value, arc_coverage(distance, outward / outward_length, radius / unit.x));
        }
    }
    return value;
}

fn fill_coverage(shape: Shape, pixel: vec2<f32>) -> f32 {
    let aligned = aligned_coverage(shape, pixel);
    if aligned >= 0.0 {
        return aligned;
    }
    let m = shape.to_local;
    let q = to_local(m, pixel);
    let gradient_x = (m[0].xy * q.z - q.x * m[2].xy) / (q.z * q.z);
    let gradient_y = (m[1].xy * q.z - q.y * m[2].xy) / (q.z * q.z);
    if is_inside(shape, q.xy / q.z, gradient_x, gradient_y) {
        return 1.0;
    }
    let whole = box_coverage(shape, q.xy / q.z, gradient_x, gradient_y, 1.0);
    if whole.split == 1u {
        return whole.value;
    }
    // Split the pixel into smaller boxes. A corner or a curve then fills a smaller part of each box that it crosses,
    // so the error shrinks with the box area.
    let size = 1.0 / f32(whole.split);
    var sum = 0.0;
    for (var row = 0u; row < whole.split; row++) {
        for (var column = 0u; column < whole.split; column++) {
            let offset = (vec2<f32>(f32(column), f32(row)) + 0.5) * size - 0.5;
            let sub = to_local(m, pixel + offset);
            sum += box_coverage(shape, sub.xy / sub.z, gradient_x, gradient_y, size).value;
        }
    }
    return sum * size * size;
}
