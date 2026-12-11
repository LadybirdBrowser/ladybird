/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The blend and Porter-Duff formulas in premultiplied form, from the Compositing and Blending specification, sections 5 and 9.

// The blend modes, as BlendMode in draw.rs.
const SOURCE_OVER: u32 = 0u;
const SOURCE: u32 = 1u;
const DESTINATION_OVER: u32 = 3u;
const SOURCE_IN: u32 = 4u;
const DESTINATION_IN: u32 = 5u;
const SOURCE_OUT: u32 = 6u;
const DESTINATION_OUT: u32 = 7u;
const SOURCE_ATOP: u32 = 8u;
const DESTINATION_ATOP: u32 = 9u;
const XOR: u32 = 10u;
const PLUS: u32 = 11u;
const PLUS_LIGHTER: u32 = 12u;
const PLUS_DARKER: u32 = 13u;
const MULTIPLY: u32 = 14u;
const SCREEN: u32 = 15u;
const OVERLAY: u32 = 16u;
const DARKEN: u32 = 17u;
const LIGHTEN: u32 = 18u;
const COLOR_DODGE: u32 = 19u;
const COLOR_BURN: u32 = 20u;
const HARD_LIGHT: u32 = 21u;
const SOFT_LIGHT: u32 = 22u;
const DIFFERENCE: u32 = 23u;
const EXCLUSION: u32 = 24u;
const HUE: u32 = 25u;
const SATURATION: u32 = 26u;
const COLOR: u32 = 27u;
const LUMINOSITY: u32 = 28u;

fn luminosity(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.3, 0.59, 0.11));
}

// ClipColor and SetLum of section 5.8.
fn with_luminosity(color: vec3<f32>, value: f32) -> vec3<f32> {
    let c = color + (value - luminosity(color));
    let l = luminosity(c);
    let low = min(min(c.r, c.g), c.b);
    let high = max(max(c.r, c.g), c.b);
    var result = c;
    if low < 0.0 {
        result = l + (result - l) * l / (l - low);
    }
    if high > 1.0 {
        result = l + (result - l) * (1.0 - l) / (high - l);
    }
    return result;
}

fn saturation(color: vec3<f32>) -> f32 {
    return max(max(color.r, color.g), color.b) - min(min(color.r, color.g), color.b);
}

// SetSat of section 5.8: the channels keep their order, the smallest becomes 0 and the largest `value`.
fn with_saturation(color: vec3<f32>, value: f32) -> vec3<f32> {
    let low = min(min(color.r, color.g), color.b);
    let range = max(max(color.r, color.g), color.b) - low;
    if range <= 0.0 {
        return vec3<f32>(0.0);
    }
    return (color - low) * value / range;
}

fn soft_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    }
    var d = sqrt(cb);
    if cb <= 0.25 {
        d = ((16.0 * cb - 12.0) * cb + 4.0) * cb;
    }
    return cb + (2.0 * cs - 1.0) * (d - cb);
}

fn color_dodge(cb: f32, cs: f32) -> f32 {
    if cb == 0.0 {
        return 0.0;
    }
    if cs >= 1.0 {
        return 1.0;
    }
    return min(1.0, cb / (1.0 - cs));
}

fn color_burn(cb: f32, cs: f32) -> f32 {
    if cb >= 1.0 {
        return 1.0;
    }
    if cs <= 0.0 {
        return 0.0;
    }
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}

fn blend(s: vec4<f32>, d: vec4<f32>, mode: u32) -> vec4<f32> {
    let sa = s.a;
    let da = d.a;
    let over = s + d * (1.0 - sa);
    switch mode {
        case SOURCE_OVER: {
            return over;
        }
        case SOURCE: {
            return s;
        }
        case DESTINATION_OVER: {
            return s * (1.0 - da) + d;
        }
        case DESTINATION_OUT: {
            return d * (1.0 - sa);
        }
        case SOURCE_ATOP: {
            return s * da + d * (1.0 - sa);
        }
        case XOR: {
            return s * (1.0 - da) + d * (1.0 - sa);
        }
        case PLUS, PLUS_LIGHTER: {
            return min(s + d, vec4<f32>(1.0));
        }
        case PLUS_DARKER: {
            let sum = vec4<f32>(saturate(da + sa));
            return saturate(sum - saturate(da - d) - saturate(sa - s));
        }
        case SOURCE_IN: {
            return s * da;
        }
        case DESTINATION_IN: {
            return d * sa;
        }
        case SOURCE_OUT: {
            return s * (1.0 - da);
        }
        case DESTINATION_ATOP: {
            return d * sa + s * (1.0 - da);
        }
        case SCREEN: {
            return s + d - s * d;
        }
        case MULTIPLY: {
            return s * (1.0 - da) + d * (1.0 - sa) + s * d;
        }
        case DARKEN: {
            return vec4<f32>((s + d - max(s * da, d * sa)).rgb, over.a);
        }
        case LIGHTEN: {
            return vec4<f32>((s + d - min(s * da, d * sa)).rgb, over.a);
        }
        case DIFFERENCE: {
            return vec4<f32>((s + d - 2.0 * min(s * da, d * sa)).rgb, over.a);
        }
        case EXCLUSION: {
            return vec4<f32>((s + d - 2.0 * s * d).rgb, over.a);
        }
        case HARD_LIGHT, OVERLAY: {
            // HardLight(Cb, Cs) = Multiply(Cb, 2 Cs) for Cs <= 0.5, else Screen(Cb, 2 Cs - 1). Overlay is HardLight
            // with the source and the destination swapped.
            let low = 2.0 * s * d;
            let high = sa * da - 2.0 * (da - d) * (sa - s);
            let dark = select(2.0 * s <= vec4<f32>(sa), 2.0 * d <= vec4<f32>(da), mode == OVERLAY);
            let mixed = s * (1.0 - da) + d * (1.0 - sa) + select(high, low, dark);
            return vec4<f32>(mixed.rgb, over.a);
        }
        case COLOR_DODGE, COLOR_BURN, SOFT_LIGHT, HUE, SATURATION, COLOR, LUMINOSITY: {
            let cs = select(vec3<f32>(0.0), s.rgb / sa, sa > 0.0);
            let cb = select(vec3<f32>(0.0), d.rgb / da, da > 0.0);
            let rgb = s.rgb * (1.0 - da) + d.rgb * (1.0 - sa) + sa * da * blend_colors(cs, cb, mode);
            return vec4<f32>(rgb, over.a);
        }
        default: {
            return vec4<f32>(0.0);
        }
    }
}

fn blend_colors(cs: vec3<f32>, cb: vec3<f32>, mode: u32) -> vec3<f32> {
    switch mode {
        case COLOR_DODGE: {
            return vec3<f32>(color_dodge(cb.r, cs.r), color_dodge(cb.g, cs.g), color_dodge(cb.b, cs.b));
        }
        case COLOR_BURN: {
            return vec3<f32>(color_burn(cb.r, cs.r), color_burn(cb.g, cs.g), color_burn(cb.b, cs.b));
        }
        case SOFT_LIGHT: {
            return vec3<f32>(soft_light(cb.r, cs.r), soft_light(cb.g, cs.g), soft_light(cb.b, cs.b));
        }
        case HUE: {
            return with_luminosity(with_saturation(cs, saturation(cb)), luminosity(cb));
        }
        case SATURATION: {
            return with_luminosity(with_saturation(cb, saturation(cs)), luminosity(cb));
        }
        case COLOR: {
            return with_luminosity(cs, luminosity(cb));
        }
        default: {
            return with_luminosity(cb, luminosity(cs));
        }
    }
}

fn composite(source: vec4<f32>, opacity: f32, coverage: f32, destination: vec4<f32>, mode: u32) -> vec4<f32> {
    let result = blend(source * opacity, destination, mode);
    return destination + (result - destination) * coverage;
}
