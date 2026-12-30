/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Compile-time UA style sheet parser and Rust static-data code generator.
//!
//! Parses `CSS/Default.css`, `CSS/QuirksMode.css`, `MathML/Default.css`, and `SVG/Default.css`
//! using the same CSS parser as the browser and emits a Rust source file defining `static`
//! read-only tables in `.rodata` / `.data.rel.ro` with immortal reference counts so renderer
//! processes neither parse the UA style sheets at startup nor allocate private heap copies.

use crate::css::calc::{CalcNode, CalcNumericValue, FfiNumericType};
use crate::css::css_string::CssString;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::descriptor_block::DescriptorBlockData;
use crate::css::parser::syntax_parser::{
    ParsedRule, ParsedRuleChild, ParsedRuleKind, ParsedRulePayload, ParsedStyleSheet, parse_shared_stylesheet,
};
use crate::css::parser::value_parser::ParseContext;
use crate::css::selector::Direction;
use crate::css::selector_arena::{
    ArgumentRare, AttributeRare, Component, ListStart, NthRare, PoolRange, PseudoElementRare, PseudoElementRareValue,
    QualifiedRare, SelectorArena,
};
use crate::css::style::atoms::AtomSnapshot;
use crate::css::style::index::StyleAtomID;
use crate::css::style::pipeline::rule_store::BlockCascadeData;
use crate::css::style_value::{
    ColorBase, RetainedNumericRangeList, RetainedStyleValueData, RetainedStyleValueDataList, StyleValueData,
};
use std::collections::HashMap;
use std::fmt::Write;

/// Parses the four UA style sheets and emits a Rust source file defining
/// `pub static PREPARSED_UA_STYLESHEETS: PreparsedUserAgentStyleSheets`.
pub fn compile_ua_stylesheets(default_css: &str, quirks_mode_css: &str, mathml_css: &str, svg_css: &str) -> String {
    let context = ParseContext {
        is_ua_style_sheet: true,
        is_content_blocker: false,
        ..Default::default()
    };

    let parse_one = |css: &str| {
        let utf16: Vec<u16> = css.encode_utf16().collect();
        parse_shared_stylesheet(TokenizerInput::Utf16(&utf16), Some(&context))
    };

    let default_sheet = parse_one(default_css);
    let quirks_mode_sheet = parse_one(quirks_mode_css);
    let mathml_sheet = parse_one(mathml_css);
    let svg_sheet = parse_one(svg_css);

    let atoms = crate::css::style::process_atoms().snapshot_atoms();

    let mut emitter = Emitter::new();
    emitter.emit_atoms(&atoms);
    emitter.emit_sheet("DEFAULT", default_css, &default_sheet, 1);
    emitter.emit_sheet("QUIRKS_MODE", quirks_mode_css, &quirks_mode_sheet, 2);
    emitter.emit_sheet("MATHML", mathml_css, &mathml_sheet, 3);
    emitter.emit_sheet("SVG", svg_css, &svg_sheet, 4);

    emitter.finish()
}

struct Emitter {
    decls: String,
    next_id: usize,
    utf16_slices: HashMap<Vec<u16>, String>,
    css_strings: HashMap<Vec<u16>, String>,
    style_values_by_ptr: HashMap<usize, String>,
    declaration_blocks_by_ptr: HashMap<usize, String>,
    descriptor_blocks_by_ptr: HashMap<usize, String>,
}

impl Emitter {
    fn new() -> Self {
        Self {
            decls: String::with_capacity(256 * 1024),
            next_id: 0,
            utf16_slices: HashMap::new(),
            css_strings: HashMap::new(),
            style_values_by_ptr: HashMap::new(),
            declaration_blocks_by_ptr: HashMap::new(),
            descriptor_blocks_by_ptr: HashMap::new(),
        }
    }

    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id += 1;
        format!("{prefix}_{id}")
    }

    fn emit_utf16_slice(&mut self, units: &[u16]) -> String {
        if units.is_empty() {
            return "&[]".to_string();
        }
        if let Some(existing) = self.utf16_slices.get(units) {
            return format!("&{existing}");
        }
        let name = self.fresh("U16");
        write!(self.decls, "static {name}: [u16; {}] = [", units.len()).unwrap();
        for (i, &u) in units.iter().enumerate() {
            if i > 0 {
                self.decls.push(',');
            }
            write!(self.decls, "{u}").unwrap();
        }
        self.decls.push_str("];\n");
        self.utf16_slices.insert(units.to_vec(), name.clone());
        format!("&{name}")
    }

    fn emit_css_string(&mut self, s: &CssString) -> String {
        if s.as_ptr().is_null() {
            return "CssString::none()".to_string();
        }
        let units = s.units();
        if units.is_empty() {
            return "CssString::empty_static()".to_string();
        }
        if let Some(existing) = self.css_strings.get(units) {
            return format!("CssString::from_static(&{existing})");
        }
        let name = self.fresh("STR");
        write!(
            self.decls,
            "static {name}: StaticCssString<{}> = StaticCssString::new([",
            units.len()
        )
        .unwrap();
        for (i, &u) in units.iter().enumerate() {
            if i > 0 {
                self.decls.push(',');
            }
            write!(self.decls, "{u}").unwrap();
        }
        self.decls.push_str("]);\n");
        self.css_strings.insert(units.to_vec(), name.clone());
        format!("CssString::from_static(&{name})")
    }

    fn emit_atoms(&mut self, atoms: &[AtomSnapshot]) {
        let mut entries = String::new();
        for atom in atoms {
            match atom {
                AtomSnapshot::Raw(units) => {
                    let slice = self.emit_utf16_slice(units);
                    writeln!(entries, "    StaticAtomEntry::Raw({slice}),").unwrap();
                }
                AtomSnapshot::Qualified { namespace, local } => {
                    writeln!(
                        entries,
                        "    StaticAtomEntry::Qualified {{ namespace: {namespace}, local: {local} }},"
                    )
                    .unwrap();
                }
                AtomSnapshot::Free => entries.push_str("    StaticAtomEntry::Reserved,\n"),
            }
        }
        writeln!(
            self.decls,
            "static UA_ATOMS: [StaticAtomEntry; {}] = [\n{entries}];\n",
            atoms.len()
        )
        .unwrap();
    }

    fn emit_f64(value: f64) -> String {
        if value.is_nan() {
            "f64::NAN".to_string()
        } else if value == f64::INFINITY {
            "f64::INFINITY".to_string()
        } else if value == f64::NEG_INFINITY {
            "f64::NEG_INFINITY".to_string()
        } else {
            format!("f64::from_bits(0x{:016x}_u64)", value.to_bits())
        }
    }

    fn emit_color_base(base: &ColorBase) -> String {
        format!(
            "ColorBase {{ has_color_type: {}, color_type: {}, color_syntax: {} }}",
            base.has_color_type, base.color_type, base.color_syntax
        )
    }

    fn emit_retained_style_value(&mut self, value: &RetainedStyleValueData) -> String {
        let Some(data) = value.optional_data() else {
            return "RetainedStyleValueData::none_static()".to_string();
        };
        let ptr = value.pointer() as usize;
        let alloc_name = self.emit_style_value_alloc(ptr, data);
        format!("RetainedStyleValueData::from_static(&{alloc_name})")
    }

    fn emit_retained_style_value_list(&mut self, list: &RetainedStyleValueDataList) -> String {
        let slice = list.as_slice();
        if slice.is_empty() {
            return "RetainedStyleValueDataList::empty_static()".to_string();
        }
        let items: Vec<String> = slice.iter().map(|v| self.emit_retained_style_value(v)).collect();
        let name = self.fresh("VL");
        writeln!(
            self.decls,
            "static {name}: StaticRetainedStyleValueDataList<{}> = StaticRetainedStyleValueDataList::new([{}]);",
            items.len(),
            items.join(", ")
        )
        .unwrap();
        format!("unsafe {{ RetainedStyleValueDataList::from_static(&{name}) }}")
    }

    fn emit_numeric_range_list(&mut self, list: &RetainedNumericRangeList) -> String {
        let slice = list.as_slice();
        if slice.is_empty() {
            return "unsafe { RetainedNumericRangeList::from_static(&[]) }".to_string();
        }
        let name = self.fresh("NR");
        write!(
            self.decls,
            "static {name}: [RetainedNumericRangeByType; {}] = [",
            slice.len()
        )
        .unwrap();
        for (i, r) in slice.iter().enumerate() {
            if i > 0 {
                self.decls.push_str(", ");
            }
            write!(
                self.decls,
                "RetainedNumericRangeByType {{ value_type: {}, min: {}, max: {} }}",
                r.value_type,
                Self::emit_f64(r.min),
                Self::emit_f64(r.max),
            )
            .unwrap();
        }
        self.decls.push_str("];\n");
        format!("unsafe {{ RetainedNumericRangeList::from_static(&{name}) }}")
    }

    fn emit_calc_expr(&mut self, node: &CalcNode) -> String {
        match node {
            CalcNode::Numeric(num) => {
                let expr = match *num {
                    CalcNumericValue::Number { value, number_type } => {
                        format!(
                            "CalcNumericValue::Number {{ value: {}, number_type: {number_type} }}",
                            Self::emit_f64(value)
                        )
                    }
                    CalcNumericValue::Percentage(value) => {
                        format!("CalcNumericValue::Percentage({})", Self::emit_f64(value))
                    }
                    CalcNumericValue::Length { value, unit } => format!(
                        "CalcNumericValue::Length {{ value: {}, unit: {unit} }}",
                        Self::emit_f64(value)
                    ),
                    CalcNumericValue::Angle { value, unit } => format!(
                        "CalcNumericValue::Angle {{ value: {}, unit: {unit} }}",
                        Self::emit_f64(value)
                    ),
                    CalcNumericValue::Time { value, unit } => format!(
                        "CalcNumericValue::Time {{ value: {}, unit: {unit} }}",
                        Self::emit_f64(value)
                    ),
                    CalcNumericValue::Frequency { value, unit } => format!(
                        "CalcNumericValue::Frequency {{ value: {}, unit: {unit} }}",
                        Self::emit_f64(value)
                    ),
                    CalcNumericValue::Resolution { value, unit } => format!(
                        "CalcNumericValue::Resolution {{ value: {}, unit: {unit} }}",
                        Self::emit_f64(value)
                    ),
                    CalcNumericValue::Flex { value, unit } => format!(
                        "CalcNumericValue::Flex {{ value: {}, unit: {unit} }}",
                        Self::emit_f64(value)
                    ),
                };
                format!("StaticCalcExpr::Numeric({expr})")
            }
            CalcNode::Sum(children) => {
                let emitted: Vec<String> = children.iter().map(|c| self.emit_calc_expr(c)).collect();
                let name = self.fresh("CSUM");
                writeln!(
                    self.decls,
                    "static {name}: [StaticCalcExpr; {}] = [{}];",
                    emitted.len(),
                    emitted.join(", ")
                )
                .unwrap();
                format!("StaticCalcExpr::Sum(&{name})")
            }
            CalcNode::Product(children) => {
                let emitted: Vec<String> = children.iter().map(|c| self.emit_calc_expr(c)).collect();
                let name = self.fresh("CPROD");
                writeln!(
                    self.decls,
                    "static {name}: [StaticCalcExpr; {}] = [{}];",
                    emitted.len(),
                    emitted.join(", ")
                )
                .unwrap();
                format!("StaticCalcExpr::Product(&{name})")
            }
            CalcNode::Negate(child) => {
                let expr = self.emit_calc_expr(child);
                let name = self.fresh("CNEG");
                writeln!(self.decls, "static {name}: StaticCalcExpr = {expr};").unwrap();
                format!("StaticCalcExpr::Negate(&{name})")
            }
            CalcNode::Invert(child) => {
                let expr = self.emit_calc_expr(child);
                let name = self.fresh("CINV");
                writeln!(self.decls, "static {name}: StaticCalcExpr = {expr};").unwrap();
                format!("StaticCalcExpr::Invert(&{name})")
            }
            _ => panic!("unsupported CalcNode variant in UA stylesheet"),
        }
    }

    fn emit_ffi_numeric_type(t: &FfiNumericType) -> String {
        format!(
            "FfiNumericType {{ exponents: {:?}, has_exponent_bits: {}, has_percent_hint: {}, percent_hint: {}, valid: {} }}",
            t.exponents, t.has_exponent_bits, t.has_percent_hint, t.percent_hint, t.valid
        )
    }

    fn emit_style_value_alloc(&mut self, ptr: usize, data: &StyleValueData) -> String {
        if let Some(existing) = self.style_values_by_ptr.get(&ptr) {
            return existing.clone();
        }
        let expr = self.emit_style_value_data(data);
        let name = self.fresh("SV");
        writeln!(
            self.decls,
            "static {name}: StyleValueAllocation = StyleValueAllocation::new_static({expr});"
        )
        .unwrap();
        self.style_values_by_ptr.insert(ptr, name.clone());
        name
    }

    fn emit_style_value_data(&mut self, data: &StyleValueData) -> String {
        match data {
            StyleValueData::Keyword { keyword } => format!("StyleValueData::Keyword {{ keyword: {keyword} }}"),
            StyleValueData::Number { value } => {
                format!("StyleValueData::Number {{ value: {} }}", Self::emit_f64(*value))
            }
            StyleValueData::Integer { value } => format!("StyleValueData::Integer {{ value: {value} }}"),
            StyleValueData::Angle { unit, value } => {
                format!(
                    "StyleValueData::Angle {{ unit: {unit}, value: {} }}",
                    Self::emit_f64(*value)
                )
            }
            StyleValueData::Flex { unit, value } => {
                format!(
                    "StyleValueData::Flex {{ unit: {unit}, value: {} }}",
                    Self::emit_f64(*value)
                )
            }
            StyleValueData::Frequency { unit, value } => {
                format!(
                    "StyleValueData::Frequency {{ unit: {unit}, value: {} }}",
                    Self::emit_f64(*value)
                )
            }
            StyleValueData::Length { unit, value } => {
                format!(
                    "StyleValueData::Length {{ unit: {unit}, value: {} }}",
                    Self::emit_f64(*value)
                )
            }
            StyleValueData::Percentage { value } => {
                format!("StyleValueData::Percentage {{ value: {} }}", Self::emit_f64(*value))
            }
            StyleValueData::Resolution { unit, value } => {
                format!(
                    "StyleValueData::Resolution {{ unit: {unit}, value: {} }}",
                    Self::emit_f64(*value)
                )
            }
            StyleValueData::Time { unit, value } => {
                format!(
                    "StyleValueData::Time {{ unit: {unit}, value: {} }}",
                    Self::emit_f64(*value)
                )
            }
            StyleValueData::Display { raw } => format!("StyleValueData::Display {{ raw: {raw} }}"),
            StyleValueData::EmptyOptional => "StyleValueData::EmptyOptional".to_string(),
            StyleValueData::GuaranteedInvalid => "StyleValueData::GuaranteedInvalid".to_string(),
            StyleValueData::UnicodeRange {
                min_code_point,
                max_code_point,
            } => format!(
                "StyleValueData::UnicodeRange {{ min_code_point: {min_code_point}, max_code_point: {max_code_point} }}"
            ),
            StyleValueData::GridAutoFlow { row, dense } => {
                format!("StyleValueData::GridAutoFlow {{ row: {row}, dense: {dense} }}")
            }
            StyleValueData::TextUnderlinePosition { horizontal, vertical } => {
                format!("StyleValueData::TextUnderlinePosition {{ horizontal: {horizontal}, vertical: {vertical} }}")
            }
            StyleValueData::ScrollbarGutter { value } => {
                format!("StyleValueData::ScrollbarGutter {{ value: {value} }}")
            }
            StyleValueData::RepeatStyle { repeat_x, repeat_y } => {
                format!("StyleValueData::RepeatStyle {{ repeat_x: {repeat_x}, repeat_y: {repeat_y} }}")
            }
            StyleValueData::ColorInterpolationMethod {
                is_polar,
                color_space,
                hue_interpolation_method,
            } => format!(
                "StyleValueData::ColorInterpolationMethod {{ is_polar: {is_polar}, color_space: {color_space}, hue_interpolation_method: {hue_interpolation_method} }}"
            ),
            StyleValueData::String {
                serialize_without_quotes,
                string,
            } => {
                let s = self.emit_css_string(string);
                format!(
                    "StyleValueData::String {{ serialize_without_quotes: {serialize_without_quotes}, string: {s} }}"
                )
            }
            StyleValueData::CustomIdent { custom_ident } => {
                let s = self.emit_css_string(custom_ident);
                format!("StyleValueData::CustomIdent {{ custom_ident: {s} }}")
            }
            StyleValueData::OpacityValue { value } => {
                let v = self.emit_retained_style_value(value);
                format!("StyleValueData::OpacityValue {{ value: {v} }}")
            }
            StyleValueData::Edge { has_edge, edge, offset } => {
                let o = self.emit_retained_style_value(offset);
                format!("StyleValueData::Edge {{ has_edge: {has_edge}, edge: {edge}, offset: {o} }}")
            }
            StyleValueData::FontStyle {
                font_style,
                angle_value,
            } => {
                let a = self.emit_retained_style_value(angle_value);
                format!("StyleValueData::FontStyle {{ font_style: {font_style}, angle_value: {a} }}")
            }
            StyleValueData::TextIndent {
                hanging,
                each_line,
                length_percentage,
            } => {
                let lp = self.emit_retained_style_value(length_percentage);
                format!(
                    "StyleValueData::TextIndent {{ hanging: {hanging}, each_line: {each_line}, length_percentage: {lp} }}"
                )
            }
            StyleValueData::ValueList {
                separator,
                collapsible,
                values,
            } => {
                let v = self.emit_retained_style_value_list(values);
                format!(
                    "StyleValueData::ValueList {{ separator: {separator}, collapsible: {collapsible}, values: {v} }}"
                )
            }
            StyleValueData::Tuple { values } => {
                let v = self.emit_retained_style_value_list(values);
                format!("StyleValueData::Tuple {{ values: {v} }}")
            }
            StyleValueData::Ratio(payload) => {
                let num = self.emit_retained_style_value(&payload.numerator);
                let den = self.emit_retained_style_value(&payload.denominator);
                let name = self.fresh("RP");
                writeln!(
                    self.decls,
                    "static {name}: RatioPayload = RatioPayload {{ numerator: {num}, denominator: {den} }};"
                )
                .unwrap();
                format!("StyleValueData::Ratio(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::BorderRadius(payload) => {
                let h = self.emit_retained_style_value(&payload.horizontal_radius);
                let v = self.emit_retained_style_value(&payload.vertical_radius);
                let name = self.fresh("BR");
                writeln!(
                    self.decls,
                    "static {name}: BorderRadiusPayload = BorderRadiusPayload {{ is_elliptical: {}, horizontal_radius: {h}, vertical_radius: {v} }};",
                    payload.is_elliptical
                )
                .unwrap();
                format!("StyleValueData::BorderRadius(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::BorderRadiusRect(payload) => {
                let tl = self.emit_retained_style_value(&payload.top_left);
                let tr = self.emit_retained_style_value(&payload.top_right);
                let br = self.emit_retained_style_value(&payload.bottom_right);
                let bl = self.emit_retained_style_value(&payload.bottom_left);
                let name = self.fresh("BRR");
                writeln!(
                    self.decls,
                    "static {name}: BorderRadiusRectPayload = BorderRadiusRectPayload {{ top_left: {tl}, top_right: {tr}, bottom_right: {br}, bottom_left: {bl} }};"
                )
                .unwrap();
                format!("StyleValueData::BorderRadiusRect(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Position(payload) => {
                let x = self.emit_retained_style_value(&payload.edge_x);
                let y = self.emit_retained_style_value(&payload.edge_y);
                let name = self.fresh("POS");
                writeln!(
                    self.decls,
                    "static {name}: PositionPayload = PositionPayload {{ edge_x: {x}, edge_y: {y} }};"
                )
                .unwrap();
                format!("StyleValueData::Position(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Content(payload) => {
                let c = self.emit_retained_style_value(&payload.content);
                let a = self.emit_retained_style_value(&payload.alt_text);
                let name = self.fresh("CNT");
                writeln!(
                    self.decls,
                    "static {name}: ContentPayload = ContentPayload {{ content: {c}, alt_text: {a} }};"
                )
                .unwrap();
                format!("StyleValueData::Content(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Shadow(payload) => {
                let color = self.emit_retained_style_value(&payload.color);
                let ox = self.emit_retained_style_value(&payload.offset_x);
                let oy = self.emit_retained_style_value(&payload.offset_y);
                let blur = self.emit_retained_style_value(&payload.blur_radius);
                let spread = self.emit_retained_style_value(&payload.spread_distance);
                let name = self.fresh("SHW");
                writeln!(
                    self.decls,
                    "static {name}: ShadowPayload = ShadowPayload {{ shadow_type: {}, color: {color}, offset_x: {ox}, offset_y: {oy}, blur_radius: {blur}, spread_distance: {spread}, placement: {} }};",
                    payload.shadow_type, payload.placement
                )
                .unwrap();
                format!("StyleValueData::Shadow(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::ColorFunction(payload) => {
                let base = Self::emit_color_base(&payload.color_base);
                let c0 = self.emit_retained_style_value(&payload.channel_0);
                let c1 = self.emit_retained_style_value(&payload.channel_1);
                let c2 = self.emit_retained_style_value(&payload.channel_2);
                let alpha = self.emit_retained_style_value(&payload.alpha);
                let cname = self.emit_css_string(&payload.name);
                let origin = self.emit_retained_style_value(&payload.origin_color);
                let name = self.fresh("CF");
                writeln!(
                    self.decls,
                    "static {name}: ColorFunctionPayload = ColorFunctionPayload {{ color_base: {base}, channel_0: {c0}, channel_1: {c1}, channel_2: {c2}, alpha: {alpha}, has_name: {}, name: {cname}, origin_color: {origin} }};",
                    payload.has_name
                )
                .unwrap();
                format!("StyleValueData::ColorFunction(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::ColorMix(payload) => {
                let base = Self::emit_color_base(&payload.color_base);
                let method = self.emit_retained_style_value(&payload.color_interpolation_method);
                let colors = self.emit_retained_style_value_list(&payload.colors);
                let percentages = self.emit_retained_style_value_list(&payload.percentages);
                let name = self.fresh("CM");
                writeln!(
                    self.decls,
                    "static {name}: ColorMixPayload = ColorMixPayload {{ color_base: {base}, color_interpolation_method: {method}, colors: {colors}, percentages: {percentages} }};"
                )
                .unwrap();
                format!("StyleValueData::ColorMix(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::CounterStyleSystem(payload) => {
                let first = self.emit_retained_style_value(&payload.first_symbol);
                let sname = self.emit_css_string(&payload.name);
                let name = self.fresh("CSS");
                writeln!(
                    self.decls,
                    "static {name}: CounterStyleSystemPayload = CounterStyleSystemPayload {{ kind: {}, system: {}, first_symbol: {first}, name: {sname} }};",
                    payload.kind, payload.system
                )
                .unwrap();
                format!("StyleValueData::CounterStyleSystem(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::CounterStyle(payload) => {
                let sname = self.emit_css_string(&payload.name);
                let syms: Vec<String> = payload
                    .symbols
                    .as_slice()
                    .iter()
                    .map(|s| self.emit_css_string(s))
                    .collect();
                let syms_expr = if syms.is_empty() {
                    "unsafe { CssStringList::from_static(&[]) }".to_string()
                } else {
                    let sarr = self.fresh("CSL");
                    writeln!(
                        self.decls,
                        "static {sarr}: [CssString; {}] = [{}];",
                        syms.len(),
                        syms.join(", ")
                    )
                    .unwrap();
                    format!("unsafe {{ CssStringList::from_static(&{sarr}) }}")
                };
                let name = self.fresh("CS");
                writeln!(
                    self.decls,
                    "static {name}: CounterStylePayload = CounterStylePayload {{ is_symbols: {}, name: {sname}, symbols_type: {}, symbols: {syms_expr} }};",
                    payload.is_symbols, payload.symbols_type
                )
                .unwrap();
                format!("StyleValueData::CounterStyle(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Transformation(payload) => {
                let values = self.emit_retained_style_value_list(&payload.values);
                let matrix_values = self.emit_retained_style_value_list(&payload.matrix_values);
                let name = self.fresh("TR");
                writeln!(
                    self.decls,
                    "static {name}: TransformationPayload = TransformationPayload {{ property: {}, transform_function: {}, values: {values}, matrix_values: {matrix_values} }};",
                    payload.property, payload.transform_function
                )
                .unwrap();
                format!("StyleValueData::Transformation(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Shorthand(payload) => {
                let props = payload.sub_properties.as_slice();
                let props_expr = if props.is_empty() {
                    "unsafe { RetainedPropertyIdList::from_static(&[]) }".to_string()
                } else {
                    let pname = self.fresh("SP");
                    writeln!(self.decls, "static {pname}: [u16; {}] = {props:?};", props.len()).unwrap();
                    format!("unsafe {{ RetainedPropertyIdList::from_static(&{pname}) }}")
                };
                let values = self.emit_retained_style_value_list(&payload.values);
                let name = self.fresh("SH");
                writeln!(
                    self.decls,
                    "static {name}: ShorthandPayload = ShorthandPayload {{ shorthand_property: {}, sub_properties: {props_expr}, values: {values} }};",
                    payload.shorthand_property
                )
                .unwrap();
                format!("StyleValueData::Shorthand(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Calculated(payload) => {
                let calc_expr = self.emit_calc_expr(payload.rust_calculation.node());
                let calc_node_name = self.fresh("CN");
                writeln!(
                    self.decls,
                    "static {calc_node_name}: StaticCalcNode = StaticCalcNode::new({calc_expr});"
                )
                .unwrap();
                let resolved_type = Self::emit_ffi_numeric_type(&payload.resolved_type);
                let ranges = self.emit_numeric_range_list(&payload.accepted_ranges);
                let name = self.fresh("CALC");
                writeln!(
                    self.decls,
                    "static {name}: CalculatedPayload = CalculatedPayload {{ resolve_as_is_number: {}, resolve_as_base: {}, has_percentages_resolve_as: {}, percentages_resolve_as: {}, resolve_numbers_as_integers: {}, rust_calculation: CalcNodeHandle::from_static(&{calc_node_name}), resolved_type: {resolved_type}, accepted_ranges: {ranges} }};",
                    payload.resolve_as_is_number,
                    payload.resolve_as_base,
                    payload.has_percentages_resolve_as,
                    payload.percentages_resolve_as,
                    payload.resolve_numbers_as_integers,
                )
                .unwrap();
                format!("StyleValueData::Calculated(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Unresolved(unresolved_box) => {
                assert!(
                    !unresolved_box.has_custom_property_references(),
                    "UA stylesheet unresolved value with custom property references is not yet supported"
                );
                let parsed = self.emit_retained_style_value(&unresolved_box.parsed_value);
                let facts = unresolved_box.raw_facts_bits();
                let tainted = unresolved_box.contains_attr_tainted_values;
                let TokenizerInput::Latin1(bytes) = unresolved_box.source_text() else {
                    panic!("UA stylesheet unresolved value must be Latin-1");
                };
                let name = self.fresh("UNR");
                writeln!(
                    self.decls,
                    "static {name}: StaticUnresolvedLatin1<{}> = StaticUnresolvedLatin1::new({parsed}, {tainted}, {facts}, {bytes:?});",
                    bytes.len()
                )
                .unwrap();
                format!("StyleValueData::Unresolved(unsafe {{ UnresolvedBox::from_static(&{name}) }})")
            }
            StyleValueData::CounterDefinitions(payload) => {
                let defs: Vec<String> = payload
                    .counter_definitions
                    .as_slice()
                    .iter()
                    .map(|d| {
                        let cname = self.emit_css_string(&d.name);
                        let val = self.emit_retained_style_value(&d.value);
                        format!(
                            "RetainedCounterDefinition {{ name: {cname}, is_reversed: {}, value: {val} }}",
                            d.is_reversed
                        )
                    })
                    .collect();
                let defs_expr = if defs.is_empty() {
                    "unsafe { RetainedCounterDefinitionList::from_static(&[]) }".to_string()
                } else {
                    let arr = self.fresh("CDL");
                    writeln!(
                        self.decls,
                        "static {arr}: [RetainedCounterDefinition; {}] = [{}];",
                        defs.len(),
                        defs.join(", ")
                    )
                    .unwrap();
                    format!("unsafe {{ RetainedCounterDefinitionList::from_static(&{arr}) }}")
                };
                let name = self.fresh("CD");
                writeln!(
                    self.decls,
                    "static {name}: CounterDefinitionsPayload = CounterDefinitionsPayload {{ counter_definitions: {defs_expr} }};"
                )
                .unwrap();
                format!("StyleValueData::CounterDefinitions(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::GridTrackPlacement(payload) => {
                let value = self.emit_retained_style_value(&payload.value);
                let gname = self.emit_css_string(&payload.name);
                let istart = self.emit_css_string(&payload.implicit_start_name);
                let iend = self.emit_css_string(&payload.implicit_end_name);
                let name = self.fresh("GTP");
                writeln!(
                    self.decls,
                    "static {name}: GridTrackPlacementPayload = GridTrackPlacementPayload {{ kind: {}, value: {value}, has_name: {}, name: {gname}, implicit_start_name: {istart}, implicit_end_name: {iend} }};",
                    payload.kind, payload.has_name
                )
                .unwrap();
                format!("StyleValueData::GridTrackPlacement(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Counter(payload) => {
                let cname = self.emit_css_string(&payload.counter_name);
                let cstyle = self.emit_retained_style_value(&payload.counter_style);
                let join = self.emit_css_string(&payload.join_string);
                let name = self.fresh("CTR");
                writeln!(
                    self.decls,
                    "static {name}: CounterPayload = CounterPayload {{ function: {}, counter_name: {cname}, counter_style: {cstyle}, join_string: {join} }};",
                    payload.function
                )
                .unwrap();
                format!("StyleValueData::Counter(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::ColorScheme(payload) => {
                let schemes: Vec<String> = payload
                    .schemes
                    .as_slice()
                    .iter()
                    .map(|s| self.emit_css_string(s))
                    .collect();
                let schemes_expr = if schemes.is_empty() {
                    "unsafe { CssStringList::from_static(&[]) }".to_string()
                } else {
                    let arr = self.fresh("CSCH");
                    writeln!(
                        self.decls,
                        "static {arr}: [CssString; {}] = [{}];",
                        schemes.len(),
                        schemes.join(", ")
                    )
                    .unwrap();
                    format!("unsafe {{ CssStringList::from_static(&{arr}) }}")
                };
                let codes = payload.scheme_codes.as_slice();
                let codes_expr = if codes.is_empty() {
                    "unsafe { RetainedByteList::from_static(&[]) }".to_string()
                } else {
                    let arr = self.fresh("CSCHC");
                    writeln!(self.decls, "static {arr}: [u8; {}] = {codes:?};", codes.len()).unwrap();
                    format!("unsafe {{ RetainedByteList::from_static(&{arr}) }}")
                };
                let name = self.fresh("CSCHP");
                writeln!(
                    self.decls,
                    "static {name}: ColorSchemePayload = ColorSchemePayload {{ schemes: {schemes_expr}, scheme_codes: {codes_expr}, only: {} }};",
                    payload.only
                )
                .unwrap();
                format!("StyleValueData::ColorScheme(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::BackgroundSize(payload) => {
                let sx = self.emit_retained_style_value(&payload.size_x);
                let sy = self.emit_retained_style_value(&payload.size_y);
                let name = self.fresh("BGS");
                writeln!(
                    self.decls,
                    "static {name}: BackgroundSizePayload = BackgroundSizePayload {{ size_x: {sx}, size_y: {sy} }};"
                )
                .unwrap();
                format!("StyleValueData::BackgroundSize(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::BorderImageSlice(payload) => {
                let top = self.emit_retained_style_value(&payload.top);
                let right = self.emit_retained_style_value(&payload.right);
                let bottom = self.emit_retained_style_value(&payload.bottom);
                let left = self.emit_retained_style_value(&payload.left);
                let name = self.fresh("BIS");
                writeln!(
                    self.decls,
                    "static {name}: BorderImageSlicePayload = BorderImageSlicePayload {{ top: {top}, right: {right}, bottom: {bottom}, left: {left}, fill: {} }};",
                    payload.fill
                )
                .unwrap();
                format!("StyleValueData::BorderImageSlice(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Filter {
                kind,
                color_operation,
                value,
            } => {
                let v = self.emit_retained_style_value(value);
                format!("StyleValueData::Filter {{ kind: {kind}, color_operation: {color_operation}, value: {v} }}")
            }
            StyleValueData::PendingSubstitution {
                original_shorthand,
                original_shorthand_value,
            } => {
                let v = self.emit_retained_style_value(original_shorthand_value);
                format!(
                    "StyleValueData::PendingSubstitution {{ original_shorthand: {original_shorthand}, original_shorthand_value: {v} }}"
                )
            }
            StyleValueData::LightDark(payload) => {
                let base = Self::emit_color_base(&payload.color_base);
                let light = self.emit_retained_style_value(&payload.light);
                let dark = self.emit_retained_style_value(&payload.dark);
                let name = self.fresh("LD");
                writeln!(
                    self.decls,
                    "static {name}: LightDarkPayload = LightDarkPayload {{ color_base: {base}, light: {light}, dark: {dark} }};"
                )
                .unwrap();
                format!("StyleValueData::LightDark(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::ScrollbarColor(payload) => {
                let thumb = self.emit_retained_style_value(&payload.thumb_color);
                let track = self.emit_retained_style_value(&payload.track_color);
                let name = self.fresh("SBC");
                writeln!(
                    self.decls,
                    "static {name}: ScrollbarColorPayload = ScrollbarColorPayload {{ thumb_color: {thumb}, track_color: {track} }};"
                )
                .unwrap();
                format!("StyleValueData::ScrollbarColor(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Rect(payload) => {
                let top = self.emit_retained_style_value(&payload.top);
                let right = self.emit_retained_style_value(&payload.right);
                let bottom = self.emit_retained_style_value(&payload.bottom);
                let left = self.emit_retained_style_value(&payload.left);
                let name = self.fresh("RCT");
                writeln!(
                    self.decls,
                    "static {name}: RectPayload = RectPayload {{ top: {top}, right: {right}, bottom: {bottom}, left: {left} }};"
                )
                .unwrap();
                format!("StyleValueData::Rect(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::OverflowClipMargin {
                has_visual_box,
                visual_box,
                offset,
            } => {
                let o = self.emit_retained_style_value(offset);
                format!(
                    "StyleValueData::OverflowClipMargin {{ has_visual_box: {has_visual_box}, visual_box: {visual_box}, offset: {o} }}"
                )
            }
            StyleValueData::ContrastColor { color_base, color } => {
                let base = Self::emit_color_base(color_base);
                let c = self.emit_retained_style_value(color);
                format!("StyleValueData::ContrastColor {{ color_base: {base}, color: {c} }}")
            }
            StyleValueData::Function(payload) => {
                let fname = self.emit_css_string(&payload.name);
                let val = self.emit_retained_style_value(&payload.value);
                let name = self.fresh("FN");
                writeln!(
                    self.decls,
                    "static {name}: FunctionPayload = FunctionPayload {{ name: {fname}, value: {val} }};"
                )
                .unwrap();
                format!("StyleValueData::Function(unsafe {{ StyleValueBox::from_static(&{name}) }})")
            }
            StyleValueData::Superellipse { parameter } => {
                let p = self.emit_retained_style_value(parameter);
                format!("StyleValueData::Superellipse {{ parameter: {p} }}")
            }
            other => panic!(
                "unsupported StyleValueData variant in UA stylesheet (discriminant {:?})",
                std::mem::discriminant(other)
            ),
        }
    }

    fn emit_declaration_block(&mut self, block: &SharedDeclarationBlock) -> String {
        let ptr = block.as_ptr() as usize;
        if let Some(existing) = self.declaration_blocks_by_ptr.get(&ptr) {
            return format!("SharedDeclarationBlock::from_static(&{existing})");
        }
        // Pre-compute BlockCascadeData at compile time so the runtime never writes to the header.
        let cascade_ptr = BlockCascadeData::new(block);
        let (may_affect_layout_geometry, checks_raw): (bool, Vec<u32>) = {
            // SAFETY: cascade_ptr was just created by BlockCascadeData::new.
            let cascade = unsafe { cascade_ptr.as_ref() };
            let may_affect = cascade.may_affect_layout_geometry();
            let checks = cascade.checks().iter().map(|c| c.raw()).collect();
            (may_affect, checks)
        };
        // SAFETY: Free our temporary cascade allocation.
        unsafe { BlockCascadeData::free(cascade_ptr) };

        let cascade_name = self.fresh("BC");
        write!(
            self.decls,
            "static {cascade_name}: StaticBlockCascadeData<{}> = StaticBlockCascadeData::new({may_affect_layout_geometry}, [",
            checks_raw.len()
        )
        .unwrap();
        for (i, bits) in checks_raw.iter().enumerate() {
            if i > 0 {
                self.decls.push_str(", ");
            }
            write!(self.decls, "WrittenValueChecks::from_raw({bits})").unwrap();
        }
        self.decls.push_str("]);\n");

        let props = block.properties();
        let custom = block.custom_properties();
        let prop_count = props.values().len();
        let custom_count = custom.values().len();
        let total_count = prop_count + custom_count;

        let mut values = Vec::with_capacity(total_count);
        for v in props.values().iter().chain(custom.values().iter()) {
            let alloc = self.emit_style_value_alloc(crate::css::style_value_arc::StyleValueArc::as_ptr(v) as usize, v);
            values.push(format!("StyleValueArc::from_static(&{alloc})"));
        }

        let mut names = Vec::with_capacity(custom_count);
        for c in custom.iter() {
            names.push(self.emit_css_string(c.name));
        }

        let mut entries = Vec::with_capacity(total_count);
        for e in props.entries().iter().chain(custom.entries().iter()) {
            entries.push(format!("DeclarationEntry::from_raw_bits({})", e.raw_bits()));
        }

        let name = self.fresh("DB");
        writeln!(
            self.decls,
            "static {name}: StaticDeclarationBlock<{total_count}, {custom_count}> = StaticDeclarationBlock::new({}, {}, &{cascade_name}, [{}], [{}], [{}]);",
            block.declares_transitions(),
            block.reads_attributes(),
            values.join(", "),
            names.join(", "),
            entries.join(", "),
        )
        .unwrap();
        self.declaration_blocks_by_ptr.insert(ptr, name.clone());
        format!("SharedDeclarationBlock::from_static(&{name})")
    }

    fn emit_descriptor_block(&mut self, block: &crate::css::static_data::StaticArc<DescriptorBlockData>) -> String {
        let ptr = crate::css::static_data::StaticArc::as_ptr(block) as usize;
        if let Some(existing) = self.descriptor_blocks_by_ptr.get(&ptr) {
            return format!("StaticArc::from_static(&{existing})");
        }
        let items: Vec<String> = block
            .descriptors
            .iter()
            .map(|d| {
                let name = self.emit_css_string(&d.name);
                let alloc = self.emit_style_value_alloc(
                    crate::css::style_value_arc::StyleValueArc::as_ptr(&d.value) as usize,
                    &d.value,
                );
                format!(
                    "DescriptorData {{ name: {name}, id: {}, important: {}, value: StyleValueArc::from_static(&{alloc}) }}",
                    d.id, d.important
                )
            })
            .collect();
        let slice_expr = if items.is_empty() {
            "ThinSlice::new()".to_string()
        } else {
            let sname = self.fresh("DS");
            writeln!(
                self.decls,
                "static {sname}: StaticThinSlice<DescriptorData, {}> = StaticThinSlice::new([{}]);",
                items.len(),
                items.join(", ")
            )
            .unwrap();
            format!("unsafe {{ ThinSlice::from_static(&{sname}) }}")
        };
        let name = self.fresh("DBD");
        writeln!(
            self.decls,
            "static {name}: StaticArcInner<DescriptorBlockData> = StaticArcInner::new_static(DescriptorBlockData {{ descriptors: {slice_expr} }});"
        )
        .unwrap();
        self.descriptor_blocks_by_ptr.insert(ptr, name.clone());
        format!("StaticArc::from_static(&{name})")
    }

    fn emit_pool_range(r: PoolRange) -> String {
        format!("PoolRange {{ start: {}, length: {} }}", r.start, r.length)
    }

    fn emit_selector_arena(&mut self, prefix: &str, arena: &SelectorArena, serial: u64) -> String {
        let emit_slice = |decls: &mut String, suffix: &str, ty: &str, items: &[String]| -> String {
            if items.is_empty() {
                return "&[]".to_string();
            }
            let name = format!("{prefix}_ARENA_{suffix}");
            writeln!(
                decls,
                "static {name}: [{ty}; {}] = [{}];",
                items.len(),
                items.join(", ")
            )
            .unwrap();
            format!("&{name}")
        };

        let components: Vec<String> = arena
            .components
            .iter()
            .map(|c: &Component| format!("Component {{ bits: ComponentBits({}), data: {} }}", c.bits.0, c.data))
            .collect();
        let components_ref = emit_slice(&mut self.decls, "COMPONENTS", "Component", &components);

        let qualified: Vec<String> = arena
            .qualified
            .iter()
            .map(|q: &QualifiedRare| {
                format!(
                    "QualifiedRare {{ prefix: StyleAtomID({}), local: StyleAtomID({}) }}",
                    q.prefix.0, q.local.0
                )
            })
            .collect();
        let qualified_ref = emit_slice(&mut self.decls, "QUALIFIED", "QualifiedRare", &qualified);

        let attributes: Vec<String> = arena
            .attributes
            .iter()
            .map(|a: &AttributeRare| {
                format!(
                    "AttributeRare {{ name: QualifiedRare {{ prefix: StyleAtomID({}), local: StyleAtomID({}) }}, value: StyleAtomID({}), text: {} }}",
                    a.name.prefix.0,
                    a.name.local.0,
                    a.value.0,
                    Self::emit_pool_range(a.text)
                )
            })
            .collect();
        let attributes_ref = emit_slice(&mut self.decls, "ATTRIBUTES", "AttributeRare", &attributes);

        let nths: Vec<String> = arena
            .nths
            .iter()
            .map(|n: &NthRare| format!("NthRare {{ a: {}, b: {}, of: {} }}", n.a, n.b, n.of))
            .collect();
        let nths_ref = emit_slice(&mut self.decls, "NTHS", "NthRare", &nths);

        let arguments: Vec<String> = arena
            .arguments
            .iter()
            .map(|a: &ArgumentRare| match *a {
                ArgumentRare::Ident { text, atom, direction } => {
                    let dir = match direction {
                        None => "None",
                        Some(Direction::LeftToRight) => "Some(Direction::LeftToRight)",
                        Some(Direction::RightToLeft) => "Some(Direction::RightToLeft)",
                        Some(Direction::Other) => "Some(Direction::Other)",
                    };
                    format!(
                        "ArgumentRare::Ident {{ text: {}, atom: StyleAtomID({}), direction: {dir} }}",
                        Self::emit_pool_range(text),
                        atom.0
                    )
                }
                ArgumentRare::Languages { ranges } => {
                    format!(
                        "ArgumentRare::Languages {{ ranges: {} }}",
                        Self::emit_pool_range(ranges)
                    )
                }
                ArgumentRare::Levels { levels } => {
                    format!("ArgumentRare::Levels {{ levels: {} }}", Self::emit_pool_range(levels))
                }
                ArgumentRare::ViewTransitionTypes { names, states } => {
                    format!(
                        "ArgumentRare::ViewTransitionTypes {{ names: {}, states: {} }}",
                        Self::emit_pool_range(names),
                        Self::emit_pool_range(states)
                    )
                }
            })
            .collect();
        let arguments_ref = emit_slice(&mut self.decls, "ARGUMENTS", "ArgumentRare", &arguments);

        let pseudo_elements: Vec<String> = arena
            .pseudo_elements
            .iter()
            .map(|p: &PseudoElementRare| {
                let sname = match p.serialized_name {
                    None => "None".to_string(),
                    Some(r) => format!("Some({})", Self::emit_pool_range(r)),
                };
                let val = match p.value {
                    PseudoElementRareValue::None => "PseudoElementRareValue::None".to_string(),
                    PseudoElementRareValue::CompoundSelector(ListStart(s)) => {
                        format!("PseudoElementRareValue::CompoundSelector(ListStart({s}))")
                    }
                    PseudoElementRareValue::Identifiers(r) => {
                        format!("PseudoElementRareValue::Identifiers({})", Self::emit_pool_range(r))
                    }
                    PseudoElementRareValue::TransitionName { name, classes } => {
                        let name = match name {
                            None => "None".to_string(),
                            Some(range) => format!("Some({})", Self::emit_pool_range(range)),
                        };
                        format!(
                            "PseudoElementRareValue::TransitionName {{ name: {name}, classes: {} }}",
                            Self::emit_pool_range(classes)
                        )
                    }
                    PseudoElementRareValue::Universal => "PseudoElementRareValue::Universal".to_string(),
                };
                format!(
                    "PseudoElementRare {{ serialized_name: {sname}, value: {val}, identifier_identities: {} }}",
                    Self::emit_pool_range(p.identifier_identities)
                )
            })
            .collect();
        let pseudo_elements_ref = emit_slice(
            &mut self.decls,
            "PSEUDO_ELEMENTS",
            "PseudoElementRare",
            &pseudo_elements,
        );

        let atoms: Vec<String> = arena
            .atoms
            .iter()
            .map(|a: &StyleAtomID| format!("StyleAtomID({})", a.0))
            .collect();
        let atoms_ref = emit_slice(&mut self.decls, "ATOMS", "StyleAtomID", &atoms);

        let numbers: Vec<String> = arena.numbers.iter().map(|n| n.to_string()).collect();
        let numbers_ref = emit_slice(&mut self.decls, "NUMBERS", "i64", &numbers);

        let text_ranges: Vec<String> = arena.text_ranges.iter().map(|&r| Self::emit_pool_range(r)).collect();
        let text_ranges_ref = emit_slice(&mut self.decls, "TEXT_RANGES", "PoolRange", &text_ranges);

        let text_ref = self.emit_utf16_slice(&arena.text);

        let rule_lists: Vec<String> = arena
            .rule_lists
            .iter()
            .map(|l: &ListStart| format!("ListStart({})", l.0))
            .collect();
        let rule_lists_ref = emit_slice(&mut self.decls, "RULE_LISTS", "ListStart", &rule_lists);

        let blooms: Vec<String> = arena.compound_blooms.iter().map(|b| format!("{b}_u64")).collect();
        let blooms_ref = emit_slice(&mut self.decls, "BLOOMS", "u64", &blooms);

        let shapes: Vec<String> = arena.compound_shapes.iter().map(|s| s.to_string()).collect();
        let shapes_ref = emit_slice(&mut self.decls, "SHAPES", "u32", &shapes);

        let starts: Vec<String> = arena.compound_starts.iter().map(|s| format!("{s}_u64")).collect();
        let starts_ref = emit_slice(&mut self.decls, "STARTS", "u64", &starts);

        let ranks: Vec<String> = arena.compound_ranks.iter().map(|r| r.to_string()).collect();
        let ranks_ref = emit_slice(&mut self.decls, "RANKS", "u32", &ranks);

        let leased: Vec<String> = arena
            .leased_atoms_slice()
            .iter()
            .map(|a| format!("StyleAtomID({})", a.0))
            .collect();
        let leased_ref = emit_slice(&mut self.decls, "LEASED", "StyleAtomID", &leased);

        let default_ns = match arena.default_namespace {
            None => "None".to_string(),
            Some(StyleAtomID(id)) => format!("Some(StyleAtomID({id}))"),
        };

        let arena_name = format!("{prefix}_ARENA");
        writeln!(
            self.decls,
            "static {arena_name}: SelectorArena = SelectorArena::new_static({components_ref}, {qualified_ref}, {attributes_ref}, {nths_ref}, {arguments_ref}, {pseudo_elements_ref}, {atoms_ref}, {numbers_ref}, {text_ranges_ref}, {text_ref}, {rule_lists_ref}, {default_ns}, {}, SelectorArenaSerial::from_raw({serial}), {blooms_ref}, {shapes_ref}, {starts_ref}, {ranks_ref}, {leased_ref});\n",
            Self::emit_pool_range(arena.namespace_prefixes)
        )
        .unwrap();
        arena_name
    }

    fn emit_rule(&mut self, rule: &ParsedRule) -> String {
        let kind = match rule.rule_kind {
            ParsedRuleKind::Qualified => "ParsedRuleKind::Qualified",
            ParsedRuleKind::Invalid => "ParsedRuleKind::Invalid",
            ParsedRuleKind::Unknown => "ParsedRuleKind::Unknown",
            ParsedRuleKind::IgnoredVendor => "ParsedRuleKind::IgnoredVendor",
            ParsedRuleKind::Container => "ParsedRuleKind::Container",
            ParsedRuleKind::CounterStyle => "ParsedRuleKind::CounterStyle",
            ParsedRuleKind::FontFace => "ParsedRuleKind::FontFace",
            ParsedRuleKind::FontFeatureValues => "ParsedRuleKind::FontFeatureValues",
            ParsedRuleKind::FontFeatureValuesRule => "ParsedRuleKind::FontFeatureValuesRule",
            ParsedRuleKind::FontPaletteValues => "ParsedRuleKind::FontPaletteValues",
            ParsedRuleKind::Function => "ParsedRuleKind::Function",
            ParsedRuleKind::Import => "ParsedRuleKind::Import",
            ParsedRuleKind::Keyframes => "ParsedRuleKind::Keyframes",
            ParsedRuleKind::Layer => "ParsedRuleKind::Layer",
            ParsedRuleKind::Margin => "ParsedRuleKind::Margin",
            ParsedRuleKind::Media => "ParsedRuleKind::Media",
            ParsedRuleKind::Namespace => "ParsedRuleKind::Namespace",
            ParsedRuleKind::Page => "ParsedRuleKind::Page",
            ParsedRuleKind::PositionTry => "ParsedRuleKind::PositionTry",
            ParsedRuleKind::Property => "ParsedRuleKind::Property",
            ParsedRuleKind::Scope => "ParsedRuleKind::Scope",
            ParsedRuleKind::StartingStyle => "ParsedRuleKind::StartingStyle",
            ParsedRuleKind::Supports => "ParsedRuleKind::Supports",
        };

        let payload = match &rule.payload {
            ParsedRulePayload::None => "ParsedRulePayload::None".to_string(),
            ParsedRulePayload::Style {
                selectors,
                declaration_block,
            } => {
                let sel = match selectors {
                    None => "None".to_string(),
                    Some(s) => match s.0 {
                        None => "Some(RuleSelectors(None))".to_string(),
                        Some(ListStart(offset)) => format!("Some(RuleSelectors(Some(ListStart({offset}))))"),
                    },
                };
                let db = self.emit_declaration_block(declaration_block);
                format!("ParsedRulePayload::Style {{ selectors: {sel}, declaration_block: {db} }}")
            }
            ParsedRulePayload::Layer(layer_names) => {
                let names: Vec<String> = layer_names.names.iter().map(|s| self.emit_css_string(s)).collect();
                let arr_name = self.fresh("LN");
                writeln!(
                    self.decls,
                    "static {arr_name}: [CssString; {}] = [{}];",
                    names.len(),
                    names.join(", ")
                )
                .unwrap();
                let arc_name = self.fresh("LA");
                writeln!(
                    self.decls,
                    "static {arc_name}: StaticArcInner<LayerNames> = StaticArcInner::new_static(LayerNames {{ names: StaticSlice::from_static(&{arr_name}) }});"
                )
                .unwrap();
                format!("ParsedRulePayload::Layer(StaticArc::from_static(&{arc_name}))")
            }
            ParsedRulePayload::Namespace(ns) => {
                let prefix = self.emit_css_string(&ns.prefix);
                let uri = self.emit_css_string(&ns.uri);
                let arc_name = self.fresh("NS");
                writeln!(
                    self.decls,
                    "static {arc_name}: StaticArcInner<NamespaceRuleData> = StaticArcInner::new_static(NamespaceRuleData {{ prefix: {prefix}, uri: {uri} }});"
                )
                .unwrap();
                format!("ParsedRulePayload::Namespace(StaticArc::from_static(&{arc_name}))")
            }
            ParsedRulePayload::Media(media) => {
                let queries: Vec<String> = media
                    .queries
                    .iter()
                    .map(|q| {
                        let feature_id = q
                            .boolean_media_feature_id()
                            .expect("UA stylesheet @media rule must be a simple boolean media feature");
                        let qname = self.fresh("MQ");
                        writeln!(
                            self.decls,
                            "static {qname}: StaticArcInner<FfiQueryHandle> = StaticArcInner::new_static(FfiQueryHandle::new_static_boolean_media_feature({feature_id}));"
                        )
                        .unwrap();
                        format!("StaticArc::from_static(&{qname})")
                    })
                    .collect();
                let qslice = if queries.is_empty() {
                    "ThinSlice::new()".to_string()
                } else {
                    let sname = self.fresh("MQS");
                    writeln!(
                        self.decls,
                        "static {sname}: StaticThinSlice<StaticArc<FfiQueryHandle>, {}> = StaticThinSlice::new([{}]);",
                        queries.len(),
                        queries.join(", ")
                    )
                    .unwrap();
                    format!("unsafe {{ ThinSlice::from_static(&{sname}) }}")
                };
                let arc_name = self.fresh("ML");
                writeln!(
                    self.decls,
                    "static {arc_name}: StaticArcInner<MediaListData> = StaticArcInner::new_static(MediaListData {{ queries: {qslice} }});"
                )
                .unwrap();
                format!("ParsedRulePayload::Media(StaticArc::from_static(&{arc_name}))")
            }
            ParsedRulePayload::Keyframes(name) => {
                let s = self.emit_css_string(name);
                format!("ParsedRulePayload::Keyframes({s})")
            }
            ParsedRulePayload::Keyframe(kf) => {
                let keys: Vec<String> = kf
                    .keys
                    .iter()
                    .map(|key| {
                        format!(
                            "KeyframeSelector {{ range: {}, percentage: {} }}",
                            key.range,
                            Self::emit_f64(key.percentage)
                        )
                    })
                    .collect();
                let kname = self.fresh("KFK");
                writeln!(
                    self.decls,
                    "static {kname}: [KeyframeSelector; {}] = [{}];",
                    keys.len(),
                    keys.join(", ")
                )
                .unwrap();
                let db = self.emit_declaration_block(&kf.declarations);
                let arc_name = self.fresh("KF");
                writeln!(
                    self.decls,
                    "static {arc_name}: StaticArcInner<KeyframeData> = StaticArcInner::new_static(KeyframeData {{ keys: StaticSlice::from_static(&{kname}), declarations: {db} }});"
                )
                .unwrap();
                format!("ParsedRulePayload::Keyframe(StaticArc::from_static(&{arc_name}))")
            }
            ParsedRulePayload::CounterStyle(cs) => {
                let cname = self.emit_css_string(&cs.name);
                let desc = self.emit_descriptor_block(&cs.descriptors);
                let arc_name = self.fresh("CSR");
                writeln!(
                    self.decls,
                    "static {arc_name}: StaticArcInner<CounterStyleData> = StaticArcInner::new_static(CounterStyleData {{ name: {cname}, descriptors: {desc} }});"
                )
                .unwrap();
                format!("ParsedRulePayload::CounterStyle(StaticArc::from_static(&{arc_name}))")
            }
            _ => panic!("unsupported ParsedRulePayload variant in UA stylesheet"),
        };

        format!(
            "ParsedRule::new_static({}, {}, {kind}, {}, {}, {}, {}, {}, {}, {}, {}, {payload})",
            rule.local_identity,
            rule.is_qualified,
            rule.has_block,
            rule.has_source_position,
            rule.start_line,
            rule.start_column,
            rule.first_child,
            rule.child_count,
            rule.first_native_child,
            rule.native_child_count,
        )
    }

    fn emit_sheet(&mut self, prefix: &str, source: &str, sheet: &ParsedStyleSheet, serial: u64) {
        assert!(
            sheet.items.is_empty(),
            "UA stylesheet {prefix} has unexpected root items"
        );
        let arena_name = self.emit_selector_arena(prefix, sheet.selectors.frozen(), serial);

        let rules: Vec<String> = sheet.rules.iter().map(|r| self.emit_rule(r)).collect();
        writeln!(
            self.decls,
            "static {prefix}_RULES: [ParsedRule; {}] = [\n    {}\n];\n",
            rules.len(),
            rules.join(",\n    ")
        )
        .unwrap();

        let children: Vec<String> = sheet
            .children
            .iter()
            .map(|c| match c {
                ParsedRuleChild::Rule(r) => format!("ParsedRuleChild::Rule({r})"),
                ParsedRuleChild::Declarations(list) => {
                    let pos = match list.source_position {
                        None => "None".to_string(),
                        Some((line, col)) => format!("Some(({line}, {col}))"),
                    };
                    let decl = match &list.declaration_block {
                        None => "None".to_string(),
                        Some(db) => format!("Some({})", self.emit_declaration_block(db)),
                    };
                    let desc = match &list.descriptor_block {
                        None => "None".to_string(),
                        Some(db) => format!("Some({})", self.emit_descriptor_block(db)),
                    };
                    let lname = self.fresh("PDL");
                    writeln!(
                        self.decls,
                        "static {lname}: StaticArcInner<ParsedDeclarationList> = StaticArcInner::new_static(ParsedDeclarationList {{ local_identity: {}, source_position: {pos}, declaration_block: {decl}, descriptor_block: {desc} }});",
                        list.local_identity
                    )
                    .unwrap();
                    format!("ParsedRuleChild::Declarations(StaticArc::from_static(&{lname}))")
                }
            })
            .collect();
        writeln!(
            self.decls,
            "static {prefix}_CHILDREN: [ParsedRuleChild; {}] = [{}];",
            children.len(),
            children.join(", ")
        )
        .unwrap();

        writeln!(
            self.decls,
            "static {prefix}_ROOTS: [u32; {}] = {:?};",
            sheet.roots.len(),
            &*sheet.roots
        )
        .unwrap();
        writeln!(
            self.decls,
            "static {prefix}_NATIVE_CHILDREN: [u32; {}] = {:?};",
            sheet.native_children.len(),
            &*sheet.native_children
        )
        .unwrap();
        writeln!(
            self.decls,
            "static {prefix}_NATIVE_ROOTS: [u32; {}] = {:?};",
            sheet.native_roots.len(),
            &*sheet.native_roots
        )
        .unwrap();
        writeln!(
            self.decls,
            "static {prefix}_MEDIA_HOLDING_ROOTS: [u32; {}] = {:?};",
            sheet.media_holding_roots.len(),
            &*sheet.media_holding_roots
        )
        .unwrap();

        writeln!(self.decls, "static {prefix}_SOURCE: &str = {source:?};").unwrap();
        writeln!(
            self.decls,
            "static {prefix}_SHEET: ParsedStyleSheet = ParsedStyleSheet::new_static({}, &{prefix}_SOURCE, &{prefix}_RULES, {}, {}, {}, &{arena_name}, &{prefix}_ROOTS, &{prefix}_CHILDREN, &{prefix}_NATIVE_CHILDREN, &{prefix}_NATIVE_ROOTS, &{prefix}_MEDIA_HOLDING_ROOTS);\n",
            sheet.identity_count,
            sheet.has_layer_or_import_rules,
            sheet.has_font_rules,
            sheet.has_counter_style_rules,
        )
        .unwrap();
    }

    fn finish(self) -> String {
        let mut out = String::with_capacity(self.decls.len() + 1024);
        out.push_str("// Automatically generated by ua_stylesheet_compiler. Do not edit.\n\n");
        out.push_str(
            "// SAFETY: Every handle an `unsafe` block below makes over static storage is held by a\n\
             // static, which is never dropped, mutated or moved out of.\n\n",
        );
        out.push_str("use libweb_rust::ua_stylesheets::*;\n\n");
        out.push_str(&self.decls);
        out.push_str(
            "pub static PREPARSED_UA_STYLESHEETS: PreparsedUserAgentStyleSheets = PreparsedUserAgentStyleSheets {\n\
             \x20   atoms: &UA_ATOMS,\n\
             \x20   default: &DEFAULT_SHEET,\n\
             \x20   quirks_mode: &QUIRKS_MODE_SHEET,\n\
             \x20   mathml: &MATHML_SHEET,\n\
             \x20   svg: &SVG_SHEET,\n\
             };\n",
        );
        out
    }
}
