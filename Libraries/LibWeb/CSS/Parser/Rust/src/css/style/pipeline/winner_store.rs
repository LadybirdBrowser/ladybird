/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::style_compute::{ExternalValueDependencies, RootFontReads};

/// Set on a packed `ExternalValueDependencies` word that has been computed.
pub const DEPENDENCIES_COMPUTED: u32 = 1 << 31;

/// The bits a packed `ExternalValueDependencies` word may set: those `pack_dependencies` sets.
pub const DEPENDENCY_BITS: u32 = DEPENDENCIES_COMPUTED | ((1 << 22) - 1);

pub fn pack_dependencies(dependencies: ExternalValueDependencies) -> u32 {
    let ExternalValueDependencies {
        uses_tree_counting_function,
        container_relative_length_unit_mask,
        has_unfixed_random_sharing,
        uses_random_function,
        needs_document_base_url,
        may_need_style_sheet_resource_context,
        inheritance_dependent,
        root_font_reads,
        font_metric_relative_length,
        color_scheme_dependent,
        device_pixel_ratio_dependent,
        viewport_axes,
        ideographic_advance_relative_length,
    } = dependencies;
    DEPENDENCIES_COMPUTED
        | u32::from(container_relative_length_unit_mask)
        | (u32::from(uses_tree_counting_function) << 8)
        | (u32::from(has_unfixed_random_sharing) << 9)
        | (u32::from(uses_random_function) << 10)
        | (u32::from(needs_document_base_url) << 11)
        | (u32::from(may_need_style_sheet_resource_context) << 12)
        | (u32::from(inheritance_dependent) << 13)
        | (u32::from(root_font_reads as u8) << 14)
        | (u32::from(color_scheme_dependent) << 17)
        | (u32::from(device_pixel_ratio_dependent) << 18)
        | (u32::from(viewport_axes) << 19)
        | (u32::from(font_metric_relative_length) << 16)
        | (u32::from(ideographic_advance_relative_length) << 21)
}

pub fn unpack_dependencies(bits: u32) -> ExternalValueDependencies {
    ExternalValueDependencies {
        uses_tree_counting_function: bits & (1 << 8) != 0,
        container_relative_length_unit_mask: (bits & 0xff) as u8,
        has_unfixed_random_sharing: bits & (1 << 9) != 0,
        uses_random_function: bits & (1 << 10) != 0,
        needs_document_base_url: bits & (1 << 11) != 0,
        may_need_style_sheet_resource_context: bits & (1 << 12) != 0,
        inheritance_dependent: bits & (1 << 13) != 0,
        root_font_reads: match (bits >> 14) & 0b11 {
            0 => RootFontReads::None,
            1 => RootFontReads::FontSize,
            _ => RootFontReads::Metrics,
        },
        font_metric_relative_length: bits & (1 << 16) != 0,
        color_scheme_dependent: bits & (1 << 17) != 0,
        device_pixel_ratio_dependent: bits & (1 << 18) != 0,
        viewport_axes: ((bits >> 19) & 0b11) as u8,
        ideographic_advance_relative_length: bits & (1 << 21) != 0,
    }
}
