/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <LibTest/TestCase.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/Layout/RenderDocument.h>

// The first style engine of a process interns the names in the user agent style sheets, which the process keeps.
static void intern_the_names_of_the_user_agent_style_sheets()
{
    Web::CSS::StyleEngine engine;
}

static void submit_recorded_input(Web::CSS::StyleEngine& engine)
{
    Web::CSS::StyleEngineFFI::style_engine_submit_staged_input(engine.host());
}

static void run_style_update(Web::CSS::StyleEngine& engine, Web::Layout::BegunRead const& read, Web::CSS::StyleNodeID root)
{
    submit_recorded_input(engine);
    Web::CSS::StyleEngineFFI::style_engine_run_style_update(engine.host(), &read, root.value());
}

TEST_CASE(interned_atoms_are_released_with_the_style_engine)
{
    intern_the_names_of_the_user_agent_style_sheets();
    auto initial_fly_string_count = Utf16FlyString::number_of_utf16_fly_strings();
    {
        auto name = Utf16FlyString::from_utf8_without_validation("style-engine-atom-lifetime-test-name"sv);
        EXPECT_EQ(Utf16FlyString::number_of_utf16_fly_strings(), initial_fly_string_count + 1);

        Web::CSS::StyleEngine engine;
        engine.intern_atom(name);
    }
    EXPECT_EQ(Utf16FlyString::number_of_utf16_fly_strings(), initial_fly_string_count);
}

TEST_CASE(unowned_atoms_are_released_in_one_transaction_batch)
{
    intern_the_names_of_the_user_agent_style_sheets();
    auto initial_fly_string_count = Utf16FlyString::number_of_utf16_fly_strings();
    Web::CSS::StyleEngine engine;
    auto root = engine.mint_style_node();
    Web::Layout::ForcedReadScope read { engine.render_document() };
    for (size_t index = 0; index < 256; ++index) {
        auto name = MUST(String::formatted("style-engine-atom-churn-{}", index));
        engine.intern_atom(Utf16FlyString::from_utf8_without_validation(name));
    }
    EXPECT_EQ(Utf16FlyString::number_of_utf16_fly_strings(), initial_fly_string_count + 256);
    run_style_update(engine, read, root);
    EXPECT_EQ(Utf16FlyString::number_of_utf16_fly_strings(), initial_fly_string_count);
}

TEST_CASE(flush_does_not_recycle_atoms_before_the_bridge_can_forget_them)
{
    Web::CSS::StyleEngine engine;
    Vector<Utf16FlyString> names;
    Vector<Web::CSS::StyleAtomID> atoms;
    names.ensure_capacity(256);
    atoms.ensure_capacity(256);
    for (size_t index = 0; index < 256; ++index) {
        auto name = Utf16FlyString::from_utf8_without_validation(MUST(String::formatted("style-engine-flush-atom-{}", index)));
        atoms.unchecked_append(engine.intern_atom(name));
        names.unchecked_append(move(name));
    }

    submit_recorded_input(engine);
    Web::CSS::StyleEngineFFI::style_engine_flush(engine.host());
    auto new_atom = engine.intern_atom(Utf16FlyString::from_utf8_without_validation("style-engine-after-flush"sv));
    EXPECT(!atoms.contains_slow(new_atom));
    for (size_t index = 0; index < names.size(); ++index)
        EXPECT_EQ(engine.intern_atom(names[index]), atoms[index]);
}

#if !defined(AK_OS_WINDOWS)
// NB: Destroying the ParsingParams calls a Rust function, which the lagom-web DLL does not export.
TEST_CASE(inline_custom_declaration_names_survive_without_computed_environments)
{
    Web::CSS::StyleEngine engine;
    auto root = engine.mint_style_node();
    Web::Layout::ForcedReadScope read { engine.render_document() };
    auto name = Utf16FlyString::from_utf8_without_validation("--retained-inline-property"sv);
    auto atom = engine.intern_atom(name);
    {
        OrderedHashMap<Utf16FlyString, Web::CSS::StyleProperty> custom_properties;
        custom_properties.set(name, { Web::CSS::Important::No, Web::CSS::PropertyID::Custom, Web::parse_css_value(Web::CSS::Parser::ParsingParams {}, "auto"sv, Web::CSS::PropertyID::Width) });
        Web::CSS::RustDeclarationBlock declarations { {}, move(custom_properties) };
        engine.set_element_inline_style_properties(root, declarations.handle());
    }

    for (u32 index = 0; index < 256; ++index) {
        auto churn = MUST(String::formatted("inline-custom-declaration-churn-{}", index));
        engine.intern_atom(Utf16FlyString::from_utf8_without_validation(churn));
    }
    auto fly_string_count = Utf16FlyString::number_of_utf16_fly_strings();
    run_style_update(engine, read, root);
    EXPECT(Utf16FlyString::number_of_utf16_fly_strings() < fly_string_count);
    engine.intern_atom(Utf16FlyString::from_utf8_without_validation("--replacement-property"sv));
    EXPECT_EQ(engine.intern_atom(name), atom);
}
#endif
