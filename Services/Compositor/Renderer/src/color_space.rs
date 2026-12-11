/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Conversions for interpolation in CSS Color 4. Hues use degrees and the L of Lab and LCH is from 0 to 100.

use crate::geometry::{Matrix3, apply, invert};
use crate::gradient::InterpolationColorSpace as Space;
use ak::math::{atan2, cbrt, hypot, pow, sincos};

type Vector = [f64; 3];

const LINEAR_SRGB_TO_XYZ: Matrix3 = [
    [506752.0 / 1228815.0, 87881.0 / 245763.0, 12673.0 / 70218.0],
    [87098.0 / 409605.0, 175762.0 / 245763.0, 12673.0 / 175545.0],
    [7918.0 / 409605.0, 87881.0 / 737289.0, 1001167.0 / 1053270.0],
];
const XYZ_TO_LINEAR_SRGB: Matrix3 = [
    [12831.0 / 3959.0, -329.0 / 214.0, -1974.0 / 3959.0],
    [-851781.0 / 878810.0, 1648619.0 / 878810.0, 36519.0 / 878810.0],
    [705.0 / 12673.0, -2585.0 / 12673.0, 705.0 / 667.0],
];

const LINEAR_DISPLAY_P3_TO_XYZ: Matrix3 = [
    [608311.0 / 1250200.0, 189793.0 / 714400.0, 198249.0 / 1000160.0],
    [35783.0 / 156275.0, 247089.0 / 357200.0, 198249.0 / 2500400.0],
    [0.0, 32229.0 / 714400.0, 5220557.0 / 5000800.0],
];
const XYZ_TO_LINEAR_DISPLAY_P3: Matrix3 = [
    [446124.0 / 178915.0, -333277.0 / 357830.0, -72051.0 / 178915.0],
    [-14852.0 / 17905.0, 63121.0 / 35810.0, 423.0 / 17905.0],
    [11844.0 / 330415.0, -50337.0 / 660830.0, 316169.0 / 330415.0],
];

// The rounded ICC matrices for A98 RGB go through XYZ D50. They can move a channel that is 0 slightly away from 0.
const LINEAR_SRGB_TO_XYZ_D50_ICC: Matrix3 = [
    [28578.0 / 65536.0, 25241.0 / 65536.0, 9376.0 / 65536.0],
    [14581.0 / 65536.0, 46981.0 / 65536.0, 3972.0 / 65536.0],
    [912.0 / 65536.0, 6362.0 / 65536.0, 46799.0 / 65536.0],
];
const XYZ_D50_TO_LINEAR_SRGB_ICC: Matrix3 = invert(&LINEAR_SRGB_TO_XYZ_D50_ICC).unwrap();
const LINEAR_A98_RGB_TO_XYZ_D50_ICC: Matrix3 = [
    [0.60974, 0.20528, 0.14919],
    [0.31111, 0.62567, 0.06322],
    [0.01947, 0.06087, 0.74457],
];
const XYZ_D50_TO_LINEAR_A98_RGB_ICC: Matrix3 = invert(&LINEAR_A98_RGB_TO_XYZ_D50_ICC).unwrap();
const A98_RGB_GAMMA: f64 = 2.2;

const LINEAR_REC2020_TO_XYZ: Matrix3 = [
    [
        63426534.0 / 99577255.0,
        20160776.0 / 139408157.0,
        47086771.0 / 278816314.0,
    ],
    [
        26158966.0 / 99577255.0,
        472592308.0 / 697040785.0,
        8267143.0 / 139408157.0,
    ],
    [0.0, 19567812.0 / 697040785.0, 295819943.0 / 278816314.0],
];
const XYZ_TO_LINEAR_REC2020: Matrix3 = [
    [
        30757411.0 / 17917100.0,
        -6372589.0 / 17917100.0,
        -4539589.0 / 17917100.0,
    ],
    [-19765991.0 / 29648200.0, 47925759.0 / 29648200.0, 467509.0 / 29648200.0],
    [792561.0 / 44930125.0, -1921689.0 / 44930125.0, 42328811.0 / 44930125.0],
];

// ProPhoto RGB and Lab use the D50 white point. The Bradford transform adapts XYZ between the two white points.

const LINEAR_PROPHOTO_RGB_TO_XYZ_D50: Matrix3 = [
    [
        0.797_766_644_900_642_3,
        0.135_181_297_400_533_08,
        0.031_347_734_128_392_29,
    ],
    [0.288_074_828_819_401_3, 0.711_835_234_241_873, 0.000_089_936_938_725_64],
    [0.0, 0.0, 0.825_104_602_510_460_2],
];
const XYZ_D50_TO_LINEAR_PROPHOTO_RGB: Matrix3 = [
    [
        1.345_786_881_647_158_3,
        -0.255_572_087_379_794_64,
        -0.051_101_864_975_545_26,
    ],
    [
        -0.544_630_705_124_901_9,
        1.508_247_742_845_146_8,
        0.020_527_447_436_421_39,
    ],
    [0.0, 0.0, 1.211_967_545_638_945_2],
];

const XYZ_D65_TO_D50: Matrix3 = [
    [
        1.047_929_792_544_997,
        0.022_946_870_601_609_652,
        -0.050_192_266_289_205_24,
    ],
    [
        0.029_627_808_770_055_99,
        0.990_434_426_753_879_9,
        -0.017_073_799_063_418_826,
    ],
    [
        -0.009_243_040_646_204_504,
        0.015_055_191_490_298_152,
        0.751_874_281_428_137_1,
    ],
];
const XYZ_D50_TO_D65: Matrix3 = [
    [
        0.955_473_421_488_075,
        -0.023_098_454_948_764_71,
        0.063_259_243_200_570_72,
    ],
    [
        -0.028_369_709_333_863_7,
        1.009_995_398_081_304_1,
        0.021_041_441_191_917_323,
    ],
    [
        0.012_314_014_864_481_998,
        -0.020_507_649_298_898_964,
        1.330_365_926_242_124,
    ],
];

const D50_WHITE: Vector = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

const XYZ_TO_LMS: Matrix3 = [
    [0.819_022_437_996_703, 0.361_906_260_052_890_4, -0.128_873_781_520_987_9],
    [
        0.032_983_653_932_388_5,
        0.929_286_861_586_343_4,
        0.036_144_666_350_642_4,
    ],
    [
        0.048_177_189_359_624_2,
        0.264_239_531_752_730_8,
        0.633_547_828_469_430_9,
    ],
];
const LMS_TO_XYZ: Matrix3 = [
    [
        1.226_879_875_845_924_3,
        -0.557_814_994_460_217_1,
        0.281_391_045_665_964_7,
    ],
    [
        -0.040_575_745_214_800_8,
        1.112_286_803_280_317,
        -0.071_711_058_065_516_4,
    ],
    [
        -0.076_372_936_674_660_1,
        -0.421_493_332_402_243_2,
        1.586_924_019_836_781_6,
    ],
];
const LMS_TO_OKLAB: Matrix3 = [
    [0.210_454_268_309_314, 0.793_617_774_702_305_4, -0.004_072_043_011_619_3],
    [1.977_998_532_431_168_4, -2.428_592_242_048_58, 0.450_593_709_617_411],
    [
        0.025_904_042_465_547_8,
        0.782_771_712_457_529_6,
        -0.808_675_754_923_077_4,
    ],
];
const OKLAB_TO_LMS: Matrix3 = [
    [1.0, 0.396_337_777_376_174_9, 0.215_803_757_309_913_6],
    [1.0, -0.105_561_345_815_658_6, -0.063_854_172_825_813_3],
    [1.0, -0.089_484_177_529_811_9, -1.291_485_548_019_409_2],
];

/// A hue is powerless where the chroma of an LCH color is below this. Every 8-bit gray has a chroma far below it,
/// and every other 8-bit color one far above it.
const LCH_ACHROMATIC: f64 = 1e-4;
const OKLCH_ACHROMATIC: f64 = 1e-6;

pub(crate) fn hue_index(space: Space) -> Option<usize> {
    match space {
        Space::Lch | Space::Oklch => Some(2),
        Space::Hsl | Space::Hwb => Some(0),
        _ => None,
    }
}

pub(crate) fn hue_is_powerless(space: Space, color: Vector) -> bool {
    match space {
        Space::Lch => color[1] < LCH_ACHROMATIC,
        Space::Oklch => color[1] < OKLCH_ACHROMATIC,
        Space::Hsl => color[1] == 0.0,
        Space::Hwb => color[1] + color[2] >= 1.0 - 1e-12,
        _ => false,
    }
}

pub(crate) fn from_srgb(space: Space, rgb: Vector) -> Vector {
    match space {
        Space::Srgb => rgb,
        Space::SrgbLinear => rgb.map(srgb_to_linear),
        Space::DisplayP3 => apply(&XYZ_TO_LINEAR_DISPLAY_P3, xyz_of_srgb(rgb)).map(linear_to_srgb),
        Space::A98Rgb => apply(
            &XYZ_D50_TO_LINEAR_A98_RGB_ICC,
            apply(&LINEAR_SRGB_TO_XYZ_D50_ICC, rgb.map(srgb_to_linear)),
        )
        .map(linear_to_a98_rgb),
        Space::ProphotoRgb => apply(&XYZ_D50_TO_LINEAR_PROPHOTO_RGB, xyz_d50_of_srgb(rgb)).map(linear_to_prophoto_rgb),
        Space::Rec2020 => apply(&XYZ_TO_LINEAR_REC2020, xyz_of_srgb(rgb)).map(linear_to_rec2020),
        Space::Lab => lab_of_xyz_d50(xyz_d50_of_srgb(rgb)),
        Space::Oklab => oklab_of_xyz(xyz_of_srgb(rgb)),
        Space::Lch => polar_of_rectangular(lab_of_xyz_d50(xyz_d50_of_srgb(rgb))),
        Space::Oklch => polar_of_rectangular(oklab_of_xyz(xyz_of_srgb(rgb))),
        Space::Hsl => hsl_of_srgb(rgb),
        Space::Hwb => hwb_of_srgb(rgb),
    }
}

/// The result can be outside of 0 to 1 where the color is outside of the sRGB gamut.
pub(crate) fn to_srgb(space: Space, color: Vector) -> Vector {
    match space {
        Space::Srgb => color,
        Space::SrgbLinear => color.map(linear_to_srgb),
        Space::DisplayP3 => srgb_of_xyz(apply(&LINEAR_DISPLAY_P3_TO_XYZ, color.map(srgb_to_linear))),
        Space::A98Rgb => apply(
            &XYZ_D50_TO_LINEAR_SRGB_ICC,
            apply(&LINEAR_A98_RGB_TO_XYZ_D50_ICC, color.map(a98_rgb_to_linear)),
        )
        .map(linear_to_srgb),
        Space::ProphotoRgb => srgb_of_xyz(apply(
            &XYZ_D50_TO_D65,
            apply(&LINEAR_PROPHOTO_RGB_TO_XYZ_D50, color.map(prophoto_rgb_to_linear)),
        )),
        Space::Rec2020 => srgb_of_xyz(apply(&LINEAR_REC2020_TO_XYZ, color.map(rec2020_to_linear))),
        Space::Lab => srgb_of_xyz(apply(&XYZ_D50_TO_D65, xyz_d50_of_lab(color))),
        Space::Oklab => srgb_of_xyz(xyz_of_oklab(color)),
        Space::Lch => srgb_of_xyz(apply(&XYZ_D50_TO_D65, xyz_d50_of_lab(rectangular_of_polar(color)))),
        Space::Oklch => srgb_of_xyz(xyz_of_oklab(rectangular_of_polar(color))),
        Space::Hsl => srgb_of_hsl(color),
        Space::Hwb => srgb_of_hwb(color),
    }
}

fn xyz_of_srgb(rgb: Vector) -> Vector {
    apply(&LINEAR_SRGB_TO_XYZ, rgb.map(srgb_to_linear))
}

fn xyz_d50_of_srgb(rgb: Vector) -> Vector {
    apply(&XYZ_D65_TO_D50, xyz_of_srgb(rgb))
}

fn srgb_of_xyz(xyz: Vector) -> Vector {
    apply(&XYZ_TO_LINEAR_SRGB, xyz).map(linear_to_srgb)
}

// The transfer functions keep the sign, so that values outside of the gamut convert back to themselves.

pub(crate) fn srgb_to_linear(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude <= 0.04045 {
        value / 12.92
    } else {
        pow((magnitude + 0.055) / 1.055, 2.4).copysign(value)
    }
}

pub(crate) fn linear_to_srgb(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude > 0.003_130_8 {
        (1.055 * pow(magnitude, 1.0 / 2.4) - 0.055).copysign(value)
    } else {
        12.92 * value
    }
}

fn a98_rgb_to_linear(value: f64) -> f64 {
    pow(value.abs(), A98_RGB_GAMMA).copysign(value)
}

fn linear_to_a98_rgb(value: f64) -> f64 {
    pow(value.abs(), 1.0 / A98_RGB_GAMMA).copysign(value)
}

fn prophoto_rgb_to_linear(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude <= 16.0 / 512.0 {
        value / 16.0
    } else {
        pow(magnitude, 1.8).copysign(value)
    }
}

fn linear_to_prophoto_rgb(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude >= 1.0 / 512.0 {
        pow(magnitude, 1.0 / 1.8).copysign(value)
    } else {
        16.0 * value
    }
}

const REC2020_ALPHA: f64 = 1.099_296_826_809_44;
const REC2020_BETA: f64 = 0.018_053_968_510_807;

fn rec2020_to_linear(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude < REC2020_BETA * 4.5 {
        value / 4.5
    } else {
        pow((magnitude + REC2020_ALPHA - 1.0) / REC2020_ALPHA, 1.0 / 0.45).copysign(value)
    }
}

fn linear_to_rec2020(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude > REC2020_BETA {
        (REC2020_ALPHA * pow(magnitude, 0.45) - (REC2020_ALPHA - 1.0)).copysign(value)
    } else {
        4.5 * value
    }
}

const LAB_EPSILON: f64 = 216.0 / 24389.0;
const LAB_KAPPA: f64 = 24389.0 / 27.0;

fn lab_of_xyz_d50(xyz: Vector) -> Vector {
    let f = std::array::from_fn::<f64, 3, _>(|i| {
        let value = xyz[i] / D50_WHITE[i];
        if value > LAB_EPSILON {
            cbrt(value)
        } else {
            (LAB_KAPPA * value + 16.0) / 116.0
        }
    });
    [116.0 * f[1] - 16.0, 500.0 * (f[0] - f[1]), 200.0 * (f[1] - f[2])]
}

fn xyz_d50_of_lab(lab: Vector) -> Vector {
    let f1 = (lab[0] + 16.0) / 116.0;
    let f0 = lab[1] / 500.0 + f1;
    let f2 = f1 - lab[2] / 200.0;
    let curve = |f: f64| {
        let cube = f * f * f;
        if cube > LAB_EPSILON {
            cube
        } else {
            (116.0 * f - 16.0) / LAB_KAPPA
        }
    };
    let y = if lab[0] > LAB_KAPPA * LAB_EPSILON {
        f1 * f1 * f1
    } else {
        lab[0] / LAB_KAPPA
    };
    [curve(f0) * D50_WHITE[0], y * D50_WHITE[1], curve(f2) * D50_WHITE[2]]
}

fn oklab_of_xyz(xyz: Vector) -> Vector {
    apply(&LMS_TO_OKLAB, apply(&XYZ_TO_LMS, xyz).map(cbrt))
}

fn xyz_of_oklab(oklab: Vector) -> Vector {
    apply(
        &LMS_TO_XYZ,
        apply(&OKLAB_TO_LMS, oklab).map(|value| value * value * value),
    )
}

fn polar_of_rectangular(color: Vector) -> Vector {
    let hue = atan2(color[2], color[1]).to_degrees();
    [
        color[0],
        hypot(color[1], color[2]),
        if hue < 0.0 { hue + 360.0 } else { hue },
    ]
}

fn rectangular_of_polar(color: Vector) -> Vector {
    let (sin, cos) = sincos(color[2].to_radians());
    [color[0], color[1] * cos, color[1] * sin]
}

fn hsl_of_srgb(rgb: Vector) -> Vector {
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    let lightness = (min + max) / 2.0;
    let range = max - min;
    if range == 0.0 {
        return [0.0, 0.0, lightness];
    }
    let saturation = if lightness == 0.0 || lightness == 1.0 {
        0.0
    } else {
        (max - lightness) / lightness.min(1.0 - lightness)
    };
    let hue = if max == rgb[0] {
        (rgb[1] - rgb[2]) / range + if rgb[1] < rgb[2] { 6.0 } else { 0.0 }
    } else if max == rgb[1] {
        (rgb[2] - rgb[0]) / range + 2.0
    } else {
        (rgb[0] - rgb[1]) / range + 4.0
    };
    [hue * 60.0, saturation, lightness]
}

fn srgb_of_hsl(hsl: Vector) -> Vector {
    let [hue, saturation, lightness] = hsl;
    let hue = hue.rem_euclid(360.0);
    let chroma = saturation * lightness.min(1.0 - lightness);
    let channel = |n: f64| {
        let k = (n + hue / 30.0) % 12.0;
        lightness - chroma * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [channel(0.0), channel(8.0), channel(4.0)]
}

fn hwb_of_srgb(rgb: Vector) -> Vector {
    let white = rgb[0].min(rgb[1]).min(rgb[2]);
    let black = 1.0 - rgb[0].max(rgb[1]).max(rgb[2]);
    [hsl_of_srgb(rgb)[0], white, black]
}

fn srgb_of_hwb(hwb: Vector) -> Vector {
    let [hue, white, black] = hwb;
    if white + black >= 1.0 {
        let gray = white / (white + black);
        return [gray; 3];
    }
    srgb_of_hsl([hue, 1.0, 0.5]).map(|channel| channel * (1.0 - white - black) + white)
}
