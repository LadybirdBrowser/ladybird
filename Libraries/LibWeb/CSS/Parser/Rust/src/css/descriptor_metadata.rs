/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

include!(concat!(env!("OUT_DIR"), "/descriptor_metadata_generated.rs"));

pub fn descriptor_shorthand(at_rule: u8, descriptor_id: u8) -> Option<&'static DescriptorShorthand> {
    descriptor_shorthands(at_rule)
        .iter()
        .find(|shorthand| shorthand.descriptor_id == descriptor_id)
}

pub fn descriptor_longhands(at_rule: u8, descriptor_id: u8) -> &'static [DescriptorLonghand] {
    descriptor_shorthand(at_rule, descriptor_id).map_or(&[], |shorthand| shorthand.longhands)
}

#[cfg(test)]
mod tests {
    use super::{
        CUSTOM_DESCRIPTOR_ID, DescriptorSyntax, DescriptorValueType, at_rule_id, descriptor_longhands,
        descriptor_metadata,
    };
    use crate::css::property_metadata::property_id;

    #[test]
    fn generates_descriptor_names_aliases_and_syntax() {
        let font_width =
            descriptor_metadata(at_rule_id::FONT_FACE, &"font-width".encode_utf16().collect::<Vec<_>>()).unwrap();
        let font_stretch = descriptor_metadata(
            at_rule_id::FONT_FACE,
            &"FoNt-StReTcH".encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(font_stretch.id, font_width.id);
        assert_eq!(font_stretch.syntax, font_width.syntax);
        assert_eq!(
            font_stretch.allow_arbitrary_substitution_functions,
            font_width.allow_arbitrary_substitution_functions
        );
        assert_eq!(font_stretch.allow_css_wide_keywords, font_width.allow_css_wide_keywords);
        assert!(matches!(
            font_width.syntax,
            [
                DescriptorSyntax::Keyword("auto"),
                DescriptorSyntax::ValueType(DescriptorValueType::FontWidthPair)
            ]
        ));

        let source = descriptor_metadata(at_rule_id::FONT_FACE, &"src".encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(
            source.syntax,
            [DescriptorSyntax::ValueType(DescriptorValueType::FontSrcList)]
        );

        let custom = descriptor_metadata(at_rule_id::FUNCTION, &"--result".encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(custom.id, CUSTOM_DESCRIPTOR_ID);
        assert!(custom.allow_arbitrary_substitution_functions);
        assert!(custom.allow_css_wide_keywords);
        assert!(descriptor_metadata(at_rule_id::PAGE, &"unknown".encode_utf16().collect::<Vec<_>>()).is_none());

        let margin = descriptor_metadata(at_rule_id::PAGE, &"margin".encode_utf16().collect::<Vec<_>>()).unwrap();
        let longhands = descriptor_longhands(1, margin.id);
        assert_eq!(longhands.len(), 4);
        assert_eq!(longhands[0].property_id, property_id::MARGIN_TOP);
        assert_eq!(longhands[1].property_id, property_id::MARGIN_RIGHT);
        assert_eq!(longhands[2].property_id, property_id::MARGIN_BOTTOM);
        assert_eq!(longhands[3].property_id, property_id::MARGIN_LEFT);
    }
}
