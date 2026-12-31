# Adding or Modifying a CSS Property

There are several different places you need to make changes in order to add or modify a CSS property.
These are listed below in the order that Ladybird deals with them, starting at parsing and ending with them being used.

## Data

The first place you will need to go to is `CSS/Properties.json`. This file contains the definition for each
property, and is used to generate the `PropertyID` enum and a selection of functions. You may also need to
modify `CSS/Keywords.json`, `CSS/Enums.json`, and `CSS/LogicalPropertyGroups.json`.
See [CSSGeneratedFiles.md](CSSGeneratedFiles.md) for details.

## Parsing

For many properties, there is no need to add custom parsing code. Properties that take a single value, or shorthands
that are a list of their longhand properties, will be parsed automatically using the data in `Properties.json`.
However, there are many CSS properties with more complicated grammar and so they require custom parsing.

Property-parsing code goes in `CSS/Parser/PropertyParsing.cpp`, and `CSS/Parser/Parser.h`. First,
`Parser::parse_css_value()` is called, which has a switch for specific properties. Call your method from there. It
should return a `RefPtr` to a `StyleValue` or one of its subclasses.

For shorthands, you should normally use `ShorthandStyleValue`, which automatically expands its longhand values. You
might need to modify `ShorthandStyleValue::to_string` if your shorthand has special serialization rules. For example,
`border-radius` serializes with a `/` separating the horizontal and vertical components.

If your property's value can't be represented with an existing type, you might need to add a new style value class.
If you need to do this, pester @AtkinsSJ until he gets around to documenting it. ;^)

## Computed style

After parsing and style computation, a style holds the computed value of each longhand property. Any shorthands have been
expanded out, and so we do not need to store them directly.

Layout and painting read values in a more compact form. These are stored in groups of related properties, such as
`BoxValues` and `EffectsValues`, whose types are in `Libraries/LibWeb/Rust/src/css/computed_value_types.rs`.
`Libraries/LibWeb/Rust/src/css/computed_values.rs` owns the groups. If your property is used by layout or painting, it
needs a field in the group that fits it.

Then, add a getter with the name of the property to `ComputedValuesView` in
`Libraries/LibWeb/Rust/src/css/computed_value_views.rs`, and read the value with that getter.

## JavaScript

Some properties have special rules for getting the computed value from JS. For these, you will need to add to
`resolved_value_of_box()` or `resolved_value_of_style()` in `Libraries/LibWeb/Rust/src/css/resolved_value.rs`.
Shorthands that are serialized in an unusual way also need handling inside `CSSShorthandStyleValue::to_string()`.
