/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::error::Error;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use ladybird_build_support::{generate_ffi_header, generate_ffi_header_strict, rerun_if_changed_recursively};

fn expose_css_pixel_types_as_web_types(config: &mut cbindgen::Config) {
    for (rust_name, cpp_name) in [
        ("CssPixels", "Web::CSSPixels"),
        ("FfiCssPixelPoint", "Web::CSSPixelPoint"),
        ("FfiCssPixelSize", "Web::CSSPixelSize"),
        ("FfiCssPixelRect", "Web::CSSPixelRect"),
    ] {
        config.export.exclude.push(rust_name.to_string());
        config.export.rename.insert(rust_name.to_string(), cpp_name.to_string());
    }
    config.includes.push("LibWebCommon/PixelUnits.h".to_string());
}

/// C++ knows a connection to the compositor as a class of its own, by pointer.
fn expose_compositor_connection_as_cpp_type(config: &mut cbindgen::Config) {
    config.export.exclude.push("CompositorConnection".to_string());
    config.export.rename.insert(
        "CompositorConnection".to_string(),
        "Web::Compositor::CompositorConnection".to_string(),
    );
}

fn expose_shared_abi_types_as_cpp_types(config: &mut cbindgen::Config) {
    config.export.exclude.extend(
        [
            "OptionalFloatRect",
            "OptionalColor",
            "OptionalU32",
            "OptionalAffineTransform",
            "OptionalCssPixels",
            "OptionalCssPixelRect",
            "OptionalIntRect",
            "ClipMode",
            "FfiChromeMetrics",
            "SpatialNodeIndex",
            "ClipNodeIndex",
            "EffectNodeIndex",
            "ContextRef",
            "ReplayClip",
            "ReplayLayer",
        ]
        .map(String::from),
    );
    for (rust_name, cpp_name) in [
        ("IntPoint", "Gfx::IntPoint"),
        ("FloatPoint", "Gfx::FloatPoint"),
        ("IntSize", "Gfx::IntSize"),
        ("RawSharedMemoryHandle", "Core::Handle::NativeType"),
        ("FloatSize", "Gfx::FloatSize"),
        ("FloatVector3", "Gfx::FloatVector3"),
        ("IntRect", "Gfx::IntRect"),
        ("FloatRect", "Gfx::FloatRect"),
        ("Color", "Gfx::Color"),
        ("AffineTransform", "Gfx::AffineTransform"),
        ("FloatMatrix4x4", "Gfx::FloatMatrix4x4"),
        ("CornerRadius", "Gfx::CornerRadius"),
        ("CornerRadii", "Gfx::CornerRadii"),
        ("GradientInterpolationMethod", "Gfx::GradientInterpolationMethod"),
        ("WindingRule", "Gfx::WindingRule"),
        ("MaskKind", "Gfx::MaskKind"),
        ("CompositingAndBlendingOperator", "Gfx::CompositingAndBlendingOperator"),
        ("ColorFilterType", "Gfx::ColorFilterType"),
        ("ScalingMode", "Gfx::ScalingMode"),
        ("InterpolationColorSpace", "Gfx::InterpolationColorSpace"),
        ("OptionalFloatRect", "Optional<Gfx::FloatRect>"),
        ("OptionalColor", "Optional<Gfx::Color>"),
        ("OptionalU32", "Optional<u32>"),
        ("OptionalAffineTransform", "Optional<Gfx::AffineTransform>"),
        ("OptionalCssPixels", "Optional<Web::CSSPixels>"),
        ("OptionalCssPixelRect", "Optional<Web::CSSPixelRect>"),
        ("OptionalIntRect", "Optional<Gfx::IntRect>"),
        ("ClipMode", "Compositing::ClipMode"),
        ("FfiChromeMetrics", "Web::ChromeMetrics"),
        ("SpatialNodeIndex", "Compositing::SpatialNodeIndex"),
        ("ClipNodeIndex", "Compositing::ClipNodeIndex"),
        ("EffectNodeIndex", "Compositing::EffectNodeIndex"),
        ("ContextRef", "Compositing::ContextRef"),
        ("ReplayClip", "Compositing::ReplayClip"),
        ("ReplayLayer", "Compositing::ReplayLayer"),
    ] {
        config.export.rename.insert(rust_name.to_string(), cpp_name.to_string());
    }

    config.includes.extend(
        [
            "AK/Optional.h",
            "LibGfx/AffineTransform.h",
            "LibGfx/Color.h",
            "LibGfx/ColorFilterType.h",
            "LibGfx/CompositingAndBlendingOperator.h",
            "LibGfx/CornerRadii.h",
            "LibGfx/GradientInterpolation.h",
            "LibGfx/InterpolationColorSpace.h",
            "LibGfx/Matrix4x4.h",
            "LibGfx/Point.h",
            "LibGfx/Rect.h",
            "LibGfx/ScalingMode.h",
            "LibGfx/Size.h",
            "LibGfx/Vector3.h",
            "LibGfx/WindingRule.h",
            "LibWeb/Forward.h",
            "LibCompositing/DisplayList/ContextRef.h",
            "LibWeb/Painting/ChromeMetrics.h",
            "LibCompositing/DisplayList/DisplayListCommandsGenerated.h",
        ]
        .map(String::from),
    );
}

// The types the compositing crate defines, which its own header declares.
fn expose_compositing_types_as_cpp_types(config: &mut cbindgen::Config) {
    for name in [
        "NodeSlotId",
        "FfiFilterFunction",
        "FfiFilterFunctionKind",
        "FfiVisualContextTreeInputs",
        "FfiVisualAnimationTargetKind",
        "FfiVisualAnimationTransformOperationKind",
        "FfiCompositorAnimationPublishOutcome",
        "FfiDisplayListReplayCallbacks",
        "FfiEasingDescriptor",
        "FfiEasingKind",
        "FfiLinearEasingPoint",
    ] {
        config.export.exclude.push(name.to_string());
        config
            .export
            .rename
            .insert(name.to_string(), format!("Compositing::RustFFI::{name}"));
    }
    config.includes.push("LibCompositing/RustFFI.h".to_string());
    config
        .includes
        .push("LibCompositing/Scrolling/ScrollSnapSelection.h".to_string());
}

/// Names an animation effect's identity as the animations header does, which declares it the same way.
fn declare_animation_effect_id_of_animations_header(config: &mut cbindgen::Config) {
    config.export.exclude.push("AnimationEffectId".to_string());
    config.export.rename.insert(
        "AnimationEffectId".to_string(),
        "Web::Animations::RustFFI::AnimationEffectId".to_string(),
    );
    config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Animations::RustFFI { using AnimationEffectId = uint64_t; }");
}

/// Names the groups of a style record, which are opaque to C++, in the namespace of the computed values that C++ reads
/// from them, for a header whose entries take them.
fn declare_style_record_groups_of_computed_values_header(config: &mut cbindgen::Config) {
    config.export.rename.insert(
        "StyleRecordGroups".to_string(),
        "Web::CSS::ComputedValuesFFI::StyleRecordGroups".to_string(),
    );
    config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::ComputedValuesFFI { struct StyleRecordGroups; }");
}

/// Names the document host and the begun read as the layout header declares them, for a header whose entries take them.
fn declare_document_host_of_layout_header(config: &mut cbindgen::Config) {
    for name in ["DocumentHost", "BegunRead"] {
        config
            .export
            .rename
            .insert(name.to_string(), format!("Web::Layout::RustFFI::{name}"));
    }
    config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { struct DocumentHost; struct BegunRead; }");
}

/// A class of DOM nodes, as DOM/NodeClasses.json lists it.
struct NodeClass {
    /// The class's namespace in Web, such as "HTML".
    namespace: String,
    /// The class's name, which no other class of nodes has.
    name: String,
    /// The index of the class's parent class in the list, which only DOM::Node has none of.
    parent: Option<usize>,
    /// The index of the last class in the list that descends from this one, or this one's if none does.
    last_descendant: usize,
    /// Whether the class is a class of elements, whose objects libweb_rust defines (see src/dom/element_objects.rs).
    rust_owned: bool,
    /// Whether the class adds nothing to the class it derives from, and has the header-only C++ class that
    /// generate_node_shells() writes. DOM/NodeClasses.json lists the subclasses of an abstract one after "shell", as in
    /// ["shell", { "SVG::SVGSetElement": "shell" }].
    is_shell: bool,
    /// The steps that Rust has for the class, which its shell forwards to.
    forwarded_steps: Vec<ForwardedStep>,
    /// Whether the shell of the class ends by including the handwritten {name}Inlines.h next to it, which holds the
    /// inline functions that need the class to be complete, which DOM/NodeClasses.json says with "inlines".
    has_inlines: bool,
}

/// A step of a class of elements that Rust has, which its shell forwards to from its override of the C++ virtual
/// function that runs the step, after that of its base class. DOM/NodeClasses.json names those of a shell after its
/// kind, as in ["shell", "adopting steps"].
#[derive(Clone, Copy, PartialEq)]
enum ForwardedStep {
    Adopting,
}

impl ForwardedStep {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "adopting steps" => Some(Self::Adopting),
            _ => None,
        }
    }

    /// The name of the step's NODE_CLASS_HAS_* bit in libweb_rust.
    fn bit(self) -> &'static str {
        match self {
            Self::Adopting => "NODE_CLASS_HAS_ADOPTING_STEPS",
        }
    }

    /// The override of the step's C++ virtual function in a shell, which forwards to the step in Rust.
    fn forwarder(self) -> &'static str {
        match self {
            Self::Adopting => {
                "    virtual void adopted_from(DOM::Document& old_document) override\n    \
                 {\n        \
                 Base::adopted_from(old_document);\n        \
                 DOM::RustFFI::rust_dom_run_class_adopting_steps(this, &old_document);\n    \
                 }\n"
            }
        }
    }
}

/// The classes whose prefixes lay out the elements whose objects libweb_rust defines.
const ELEMENT_LAYOUT_CLASSES: [&str; 4] = ["Element", "HTMLElement", "MathMLElement", "SVGElement"];

/// Whether an element of the class at `index` in `classes` is the object of its layout class: where the class is a
/// layout class, or adds no member to one, as a shell does whose base class adds none.
fn is_memberless_element_class(classes: &[NodeClass], index: usize) -> bool {
    let class = &classes[index];
    ELEMENT_LAYOUT_CLASSES.contains(&class.name.as_str())
        || (class.is_shell
            && class
                .parent
                .is_some_and(|parent| is_memberless_element_class(classes, parent)))
}

fn collect_node_classes(
    classes: &serde_json::Map<String, serde_json::Value>,
    parent: Option<usize>,
    list: &mut Vec<NodeClass>,
) -> Result<(), Box<dyn Error>> {
    for (qualified_name, subclasses) in classes {
        let (namespace, name) = qualified_name
            .split_once("::")
            .ok_or_else(|| format!("{qualified_name} in DOM/NodeClasses.json has no namespace"))?;
        if !["DOM", "HTML", "SVG", "MathML"].contains(&namespace) || name.contains(':') {
            return Err(format!("{qualified_name} in DOM/NodeClasses.json is not Namespace::Class").into());
        }
        if list.iter().any(|class| class.name == name) {
            return Err(format!("DOM/NodeClasses.json lists {name} twice").into());
        }
        let empty = serde_json::Map::new();
        let mut has_inlines = false;
        let (subclasses, is_shell, forwarded_steps) = match subclasses {
            serde_json::Value::Object(subclasses) => (subclasses, false, Vec::new()),
            serde_json::Value::String(kind) if kind == "shell" => (&empty, true, Vec::new()),
            serde_json::Value::Array(entries) if entries.first().and_then(|kind| kind.as_str()) == Some("shell") => {
                has_inlines = entries[1..].iter().any(|entry| entry.as_str() == Some("inlines"));
                let subclasses = entries[1..]
                    .iter()
                    .find_map(|entry| entry.as_object())
                    .unwrap_or(&empty);
                let steps = entries[1..]
                    .iter()
                    .filter(|entry| !entry.is_object())
                    .filter(|entry| !matches!(entry.as_str(), Some("inlines")))
                    .map(|step| step.as_str().and_then(ForwardedStep::from_name))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| {
                        format!("{qualified_name} in DOM/NodeClasses.json names a step that a shell cannot forward to")
                    })?;
                (subclasses, true, steps)
            }
            _ => {
                return Err(format!(
                    "{qualified_name} in DOM/NodeClasses.json lists neither its subclasses nor \"shell\""
                )
                .into());
            }
        };
        let rust_owned = name == "Element" || parent.is_some_and(|parent: usize| list[parent].rust_owned);
        let index = list.len();
        list.push(NodeClass {
            namespace: namespace.to_string(),
            name: name.to_string(),
            parent,
            last_descendant: index,
            rust_owned,
            is_shell,
            forwarded_steps,
            has_inlines,
        });
        collect_node_classes(subclasses, Some(index), list)?;
        list[index].last_descendant = list.len() - 1;
    }
    Ok(())
}

// Numbers the classes of DOM nodes that DOM/NodeClasses.json lists, in depth-first order of the class hierarchy, from
// 1 for DOM::Node: the classes that descend from a class have the ids right after its own, so whether a node is of a
// class is whether its class id is in the class's range. Writes the ids for libweb_rust and, with each class's parent and
// last descendant, for C++, whose DOM/NodeClassId.h says how they are used.
fn generate_node_classes(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let node_classes_path = manifest_dir.parent().unwrap().join("DOM/NodeClasses.json");
    println!("cargo:rerun-if-changed={}", node_classes_path.display());

    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&node_classes_path)?)?;
    let root = value
        .as_object()
        .ok_or("DOM/NodeClasses.json does not contain a JSON object")?;
    if root.len() != 1 || !root.contains_key("DOM::Node") {
        return Err("DOM/NodeClasses.json lists DOM::Node and nothing else at its top".into());
    }
    let mut classes = Vec::new();
    collect_node_classes(root, None, &mut classes)?;
    // NB: Id 0 is no class, which every event target that is no node has.
    let id = |index: usize| index + 1;
    let count = classes.len() + 1;

    let mut rust = String::from(
        "// Generated by build.rs from DOM/NodeClasses.json.\n\n\
         #[allow(non_upper_case_globals, reason = \"the ids are named as the C++ classes are\")]\n\
         impl NodeClassId {\n",
    );
    for (index, class) in classes.iter().enumerate() {
        writeln!(rust, "    /// {}::{}", class.namespace, class.name)?;
        writeln!(rust, "    pub const {}: Self = Self({});", class.name, id(index))?;
    }
    rust.push_str("}\n\n");
    rust.push_str("pub mod node_classes {\n    use super::{NodeClass, NodeClassId, NodeSubclass};\n\n");
    for class in &classes {
        writeln!(rust, "    /// {}::{}", class.namespace, class.name)?;
        writeln!(rust, "    pub enum {} {{}}", class.name)?;
        writeln!(rust, "    impl NodeClass for {} {{", class.name)?;
        writeln!(
            rust,
            "        const ID: NodeClassId = NodeClassId::{};\n    }}",
            class.name
        )?;
        if let Some(parent) = class.parent {
            writeln!(rust, "    impl NodeSubclass for {} {{", class.name)?;
            writeln!(rust, "        type Parent = {};\n    }}", classes[parent].name)?;
        }
    }
    rust.push_str("}\n\n");
    writeln!(rust, "/// The number of class ids, the id of no class included.")?;
    writeln!(rust, "pub const NODE_CLASS_ID_COUNT: usize = {count};\n")?;
    rust.push_str(
        "/// The id of the last class that descends from each class, or the class's own, by the class's id.\n",
    );
    rust.push_str("const LAST_DESCENDANT_IDS: [u16; NODE_CLASS_ID_COUNT] = [0");
    for class in &classes {
        write!(rust, ", {}", id(class.last_descendant))?;
    }
    rust.push_str("];\n\n");

    // NB: The layout class of a class whose objects libweb_rust defines is the nearest of the layout classes it is.
    let layout_of = |mut index: usize| loop {
        if ELEMENT_LAYOUT_CLASSES.contains(&classes[index].name.as_str()) {
            return classes[index].name.as_str();
        }
        index = classes[index]
            .parent
            .expect("a class whose objects Rust defines is an element");
    };
    let rust_owned: Vec<usize> = (0..classes.len()).filter(|&index| classes[index].rust_owned).collect();
    if rust_owned.len() >= usize::from(u8::MAX) {
        return Err("DOM/NodeClasses.json lists too many classes of elements".into());
    }
    writeln!(
        rust,
        "/// The classes of elements whose objects Rust defines (see element_objects.rs), in the order of their ids, each\n\
         /// with its layout class, the nearest of DOM::Element, HTML::HTMLElement, MathML::MathMLElement and\n\
         /// SVG::SVGElement it is, and its name.\n\
         pub const RUST_OWNED_ELEMENT_CLASSES: [(NodeClassId, NodeClassId, &str); {}] = [",
        rust_owned.len()
    )?;
    for &index in &rust_owned {
        writeln!(
            rust,
            "    (NodeClassId::{}, NodeClassId::{}, \"{}\"),",
            classes[index].name,
            layout_of(index),
            classes[index].name
        )?;
    }
    rust.push_str("];\n\n");
    rust.push_str(
        "/// The index of each class in RUST_OWNED_ELEMENT_CLASSES by the class's id, or u8::MAX for a class whose objects\n\
         /// Rust does not define.\n\
         pub const RUST_OWNED_ELEMENT_CLASS_INDICES: [u8; NODE_CLASS_ID_COUNT] = [u8::MAX",
    );
    for index in 0..classes.len() {
        match rust_owned.iter().position(|&owned| owned == index) {
            Some(position) => write!(rust, ", {position}")?,
            None => rust.push_str(", u8::MAX"),
        }
    }
    rust.push_str("];\n\n");
    rust.push_str(
        "/// The NODE_CLASS_HAS_* bits of the steps that the shell of each class forwards to in Rust, by the class's id.\n\
         pub const SHELL_FORWARDED_STEPS: [u16; NODE_CLASS_ID_COUNT] = [0",
    );
    for class in &classes {
        let bits: Vec<&str> = class.forwarded_steps.iter().map(|step| step.bit()).collect();
        if bits.is_empty() {
            rust.push_str(", 0");
        } else {
            write!(rust, ", {}", bits.join(" | "))?;
        }
    }
    rust.push_str("];\n");
    std::fs::write(out_dir.join("node_classes_generated.rs"), rust)?;

    let mut cpp = String::from(
        "// Generated by Rust/build.rs from DOM/NodeClasses.json. See LibWeb/DOM/NodeClassId.h.\n\n\
         #pragma once\n\n\
         #include <AK/Types.h>\n\n",
    );
    for namespace in ["DOM", "HTML", "SVG", "MathML"] {
        writeln!(cpp, "namespace Web::{namespace} {{")?;
        for class in classes.iter().filter(|class| class.namespace == namespace) {
            writeln!(cpp, "class {};", class.name)?;
        }
        cpp.push_str("}\n\n");
    }
    cpp.push_str("namespace Web::DOM {\n\nenum class NodeClassId : u16 {\n    NotANode = 0,\n");
    for (index, class) in classes.iter().enumerate() {
        writeln!(cpp, "    {} = {},", class.name, id(index))?;
    }
    cpp.push_str("};\n\n");
    writeln!(cpp, "inline constexpr size_t node_class_id_count = {count};\n")?;
    cpp.push_str("template<typename T>\nstruct NodeClassTraits;\n\n");
    for class in &classes {
        let parent = class.parent.map_or("NotANode", |parent| classes[parent].name.as_str());
        writeln!(
            cpp,
            "template<>\nstruct NodeClassTraits<Web::{}::{}> {{\n    \
             static constexpr NodeClassId id = NodeClassId::{};\n    \
             static constexpr NodeClassId parent = NodeClassId::{parent};\n    \
             static constexpr NodeClassId last_descendant = NodeClassId::{};\n}};\n",
            class.namespace, class.name, class.name, classes[class.last_descendant].name
        )?;
    }
    cpp.push_str("// Calls X with each class, in the order of the ids.\n#define ENUMERATE_NODE_CLASSES(X)");
    for class in &classes {
        write!(cpp, " \\\n    X(Web::{}::{})", class.namespace, class.name)?;
    }
    cpp.push_str(
        "\n\n// Calls X with each class of elements whose objects libweb_rust defines, in the order of the ids, which is that of\n\
         // RUST_OWNED_ELEMENT_CLASSES in libweb_rust.\n#define ENUMERATE_RUST_OWNED_ELEMENT_CLASSES(X)",
    );
    for class in classes.iter().filter(|class| class.rust_owned) {
        write!(cpp, " \\\n    X(Web::{}::{})", class.namespace, class.name)?;
    }
    cpp.push_str("\n\n}\n");
    std::fs::create_dir_all(out_dir.join("DOM"))?;
    std::fs::write(out_dir.join("DOM/NodeClassesGenerated.h"), cpp)?;

    let mut headers = String::from(
        "// Generated by Rust/build.rs from DOM/NodeClasses.json. See LibWeb/DOM/NodeClassSteps.cpp.\n\n\
         #pragma once\n\n",
    );
    for class in &classes {
        writeln!(headers, "#include <LibWeb/{}/{}.h>", class.namespace, class.name)?;
    }
    std::fs::write(out_dir.join("DOM/NodeClassHeadersGenerated.h"), headers)?;
    generate_node_shells(&classes, out_dir)
}

// Writes the C++ class of each class of nodes that DOM/NodeClasses.json lists as a shell: a header-only class that
// adds nothing to the class it derives from. The class keeps the C++ type identity of the nodes, for is<> and as<>,
// and overrides the C++ virtual functions of the steps that Rust has for the class, to forward to them (see
// ForwardedStep). CMakeLists.txt copies the headers to where <LibWeb/Namespace/Class.h> finds them.
//
// A shell that derives from a layout class, or from a class that adds no member to one, is one libweb_rust makes the
// elements of whole, with the vtable pointers DOM/ElementObjects.cpp takes from a probe of the class. One that derives
// from another class of elements has the payload of that class, which C++ constructs over the prefix libweb_rust made,
// see DOM::RustMadePrefix. DOM/ElementObjects.cpp checks that each is one or the other.
//
// A shell that is no element is made whole too, with the vtable pointers DOM/NodeObjects.cpp takes from a probe, and has
// none of the members that Rust keeps after its base class, which C++ has no use for. The exception is a shell that
// derives from DOM::Document, which has the payload of that class and inherits its constructor.
fn generate_node_shells(classes: &[NodeClass], out_dir: &Path) -> Result<(), Box<dyn Error>> {
    for (index, class) in classes.iter().enumerate() {
        if !class.is_shell {
            continue;
        }
        let is_abstract = class.last_descendant != index;
        let base = &classes[class.parent.expect("a shell derives from a class of nodes")];
        let is_element = class.rust_owned;
        let is_document = base.name == "Document";
        let base_has_no_payload = match is_element {
            true => class
                .parent
                .is_some_and(|parent| is_memberless_element_class(classes, parent)),
            false => !is_document,
        };
        let constructor_argument = if base_has_no_payload {
            "DOM::VtableProbe probe"
        } else {
            "DOM::RustMadePrefix prefix"
        };
        let constructor_argument_name = constructor_argument.rsplit(' ').next().unwrap();
        let (name, base_name) = (&class.name, &base.name);
        let base_class = if base.namespace == class.namespace {
            base_name.clone()
        } else {
            format!("{}::{base_name}", base.namespace)
        };
        let (final_specifier, constructor_access) = if is_abstract {
            ("", "protected")
        } else {
            (" final", "private")
        };
        // NB: A C++ class with members of its own is constructed over the prefix that libweb_rust makes.
        let has_derived_class_with_payload = base_has_no_payload
            && classes.iter().enumerate().any(|(derived_index, derived)| {
                derived.parent == Some(index)
                    && match is_element {
                        true => !is_memberless_element_class(classes, derived_index),
                        false => !derived.is_shell,
                    }
            });
        let payload_constructor = if has_derived_class_with_payload {
            format!(
                "    explicit {name}(DOM::RustMadePrefix prefix)\n        \
                 : {base_class}(prefix)\n    \
                 {{\n    \
                 }}\n"
            )
        } else {
            String::new()
        };
        let friend = match is_element {
            true => "    friend struct DOM::RustElementObjectHooks;\n",
            false => "    friend struct DOM::RustNodeObjectHooks;\n",
        };
        let constructor = if is_document {
            format!("    using {base_class}::{base_name};\n")
        } else {
            format!(
                "    explicit {name}({constructor_argument})\n        \
                 : {base_class}({constructor_argument_name})\n    \
                 {{\n    \
                 }}\n"
            )
        };
        let header = format!(
            "// Generated by Rust/build.rs from DOM/NodeClasses.json, which lists {name} as a shell.\n\n\
             #pragma once\n\n\
             {document_include}#include <LibWeb/{base_namespace}/{base_name}.h>\n\n\
             namespace Web::{namespace} {{\n\n\
             class {name}{final_specifier} : public {base_class} {{\n    \
             GC_CELL({name}, {base_class});\n\
             {friend}\n\
             {constructor_access}:\n\
             {constructor}\
             {payload_constructor}    \
             virtual ~{name}() override = default;\n\
             {forwarders}\
             }};\n\n\
             }}\n{inlines}",
            // NB: The forwarder to the adopting steps passes the old document as a node.
            document_include = if class
                .forwarded_steps
                .iter()
                .any(|step| matches!(step, ForwardedStep::Adopting))
            {
                "#include <LibWeb/DOM/Document.h>\n"
            } else {
                ""
            },
            base_namespace = base.namespace,
            namespace = class.namespace,
            forwarders = class
                .forwarded_steps
                .iter()
                .map(|step| format!("\n{}", step.forwarder()))
                .collect::<String>(),
            inlines = if class.has_inlines {
                format!("\n#include <LibWeb/{}/{name}Inlines.h>\n", class.namespace)
            } else {
                String::new()
            },
        );
        std::fs::create_dir_all(out_dir.join(&class.namespace))?;
        std::fs::write(out_dir.join(&class.namespace).join(format!("{name}.h")), header)?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    println!("cargo:rerun-if-changed=build.rs");
    generate_rust_sources(&manifest_dir, &out_dir)
}

fn generate_rust_sources(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    generate_node_classes(manifest_dir, out_dir)
}

/// Generates the headers that C++ includes to call the crate.
#[allow(dead_code, reason = "only the build script of ffi_headers generates the headers")]
pub fn generate_ffi_headers(manifest_dir: &Path, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    for input in ["build.rs", "cbindgen.toml", "src"] {
        rerun_if_changed_recursively(&manifest_dir.join(input));
    }

    rerun_if_changed_recursively(&manifest_dir.join("../CSS/Syntax/Rust/src"));

    let parser_dir = manifest_dir.join("../CSS/Parser/Rust");
    rerun_if_changed_recursively(&parser_dir.join("src"));

    // cbindgen reads some of the generated sources too.
    generate_rust_sources(manifest_dir, out_dir)?;

    let base_config = cbindgen::Config::from_file(manifest_dir.join("cbindgen.toml"))?;

    // CSS tokenizer header — namespace Web::CSS::Parser::FFI, CSS types only.
    let mut css_config = base_config.clone();
    css_config.namespaces = Some(vec![
        "Web".to_string(),
        "CSS".to_string(),
        "Parser".to_string(),
        "FFI".to_string(),
    ]);
    css_config.export.include = vec!["CssNumberType".to_string(), "FfiUtf16View".to_string()];

    generate_ffi_header(
        css_config,
        &[
            manifest_dir.join("../CSS/Syntax/Rust/src/css_tokenizer.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("RustFFI.h"),
    );

    // The node, element and document state that DOM::Node, DOM::Element and DOM::Document embed, and the DOM algorithms that run on it - namespace
    // Web::DOM::RustFFI. Its node fields are GC::Members to C++, which stores, compares and visits them as it does every
    // other member, and its other fields are the AK and DOM types that C++ constructs, assigns and destroys.
    let mut dom_config = base_config.clone();
    dom_config.namespaces = Some(vec!["Web".to_string(), "DOM".to_string(), "RustFFI".to_string()]);
    dom_config.includes = vec![
        "AK/Optional.h".to_string(),
        "AK/OwnPtr.h".to_string(),
        "AK/RefPtr.h".to_string(),
        "AK/Utf16FlyString.h".to_string(),
        "AK/Utf16String.h".to_string(),
        "LibCompositing/RustFFI.h".to_string(),
        "LibGC/CAPI.h".to_string(),
        "LibGC/Member.h".to_string(),
        "LibGC/Ptr.h".to_string(),
        "LibGC/Weak.h".to_string(),
        "LibHTTP/Cache/CacheMode.h".to_string(),
        "LibURL/RustFFI.h".to_string(),
        "LibWeb/CSS/StyleEngineIdentifiers.h".to_string(),
        "LibWeb/DOM/ElementData.h".to_string(),
        "LibWeb/DOM/ClassNames.h".to_string(),
        "LibWeb/CSS/InstalledStyle.h".to_string(),
        "LibWeb/DOM/CppNodeFlags.h".to_string(),
        "LibWeb/DOM/NodeClassId.h".to_string(),
        "LibWeb/DOM/OpaqueCxx.h".to_string(),
        "LibWeb/DOM/QualifiedName.h".to_string(),
        "LibWeb/HTMLTokenizerRustFFI.h".to_string(),
        "LibWeb/MediaClient/PlaybackManagerField.h".to_string(),
        "LibWebCommon/DOM/NodeType.h".to_string(),
        "LibWebCommon/Forward.h".to_string(),
        "LibWebCommon/HTML/CrossProcessId.h".to_string(),
        "LibWebCommon/HTML/WindowType.h".to_string(),
    ];
    dom_config.export.include = vec![
        "NodeCore".to_string(),
        "SheetEngineState".to_string(),
        "TreeVersions".to_string(),
        "CharacterDataCore".to_string(),
        "DocumentFragmentCore".to_string(),
        "DocumentCore".to_string(),
        "DocumentLifecycleFlag".to_string(),
        "DocumentLifecycleOperation".to_string(),
        "DocumentLifecycleQuery".to_string(),
        "DocumentLoadingFlag".to_string(),
        "ElementCore".to_string(),
        "ElementRareCore".to_string(),
        "EventTargetCore".to_string(),
        "WrappablePrefix".to_string(),
        "EventTargetPrefix".to_string(),
        "NodePrefix".to_string(),
        "ParentNodePrefix".to_string(),
        "CharacterDataPrefix".to_string(),
        "TextPrefix".to_string(),
        "DocumentFragmentPrefix".to_string(),
        "ShadowRootPrefix".to_string(),
        "DocumentPrefix".to_string(),
        "ElementPrefix".to_string(),
        "HTMLElementPrefix".to_string(),
        "MathMLElementPrefix".to_string(),
        "RustEventTargetPrefix".to_string(),
        "WindowPrefix".to_string(),
        "EnvironmentSettingsObjectPrefix".to_string(),
        "WindowProxyPrefix".to_string(),
        "BrowsingContextPrefix".to_string(),
        "NavigablePrefix".to_string(),
        "LocalNavigablePrefix".to_string(),
        "WorkerGlobalScopePrefix".to_string(),
        "DedicatedWorkerGlobalScopePrefix".to_string(),
        "ServiceWorkerGlobalScopePrefix".to_string(),
        "TextObject".to_string(),
        "DocumentFragmentObject".to_string(),
        "ShadowRootObject".to_string(),
        "DocumentObject".to_string(),
        "NodeObjectHooks".to_string(),
        "ElementObject".to_string(),
        "HTMLElementObject".to_string(),
        "MathMLElementObject".to_string(),
        "ElementClassVtables".to_string(),
        "NodeClassFacts".to_string(),
        "ElementObjectHooks".to_string(),
        "EventCore".to_string(),
        "UserInputEventType".to_string(),
        "RangeCore".to_string(),
        "RootedNodeListCore".to_string(),
        "SlotCore".to_string(),
        "OptionCore".to_string(),
        "SelectCore".to_string(),
        "TextControlCore".to_string(),
        "MediaCore".to_string(),
        "ShadowRootCore".to_string(),
        "ToggleAttributeForce".to_string(),
        "LocatedNamespace".to_string(),
        "LocatedNamespaceKind".to_string(),
        "DecodedImageKind".to_string(),
        "DecodedImageDataFacts".to_string(),
        "VectorSizing".to_string(),
        "VectorNaturalSize".to_string(),
        "VectorImagePaint".to_string(),
        "DocumentStateChange".to_string(),
        "AnimatedImageFactsForTesting".to_string(),
    ];
    for (rust_name, cpp_name) in [
        ("NodeCell", "Web::DOM::Node"),
        ("EntryNode", "Web::DOM::Node const*"),
        ("EntryEventTarget", "Web::DOM::EventTarget const*"),
        ("EntryRange", "Web::DOM::AbstractRange const*"),
        ("EntryCollection", "Web::Bindings::RustInterfaceCell const*"),
        ("EntryHost", "Web::Layout::RustFFI::DocumentHost const*"),
        ("LentNode", "Web::DOM::Node"),
        ("NodeRef", "GC::Ref<Web::DOM::Node>"),
        ("NullableNodeRef", "GC::Ptr<Web::DOM::Node>"),
        ("RustUrl", "URL::FFI::RustUrl"),
        ("FfiOrigin", "URL::FFI::FfiOrigin"),
        // NB: A function that crosses to C++ takes and returns a cell as a raw pointer, never as a GC::Ref or GC::Ptr,
        //     which MSVC returns through a hidden pointer where Rust expects a pointer back.
        ("RawNodeRef", "Web::DOM::Node*"),
        ("RawNullableNodeRef", "Web::DOM::Node*"),
        ("RawEventRef", "Web::DOM::Event*"),
        ("RawEventTargetRef", "Web::DOM::EventTarget*"),
        ("RawNullableEventTargetRef", "Web::DOM::EventTarget*"),
        ("NodeMember", "GC::Member<Web::DOM::Node>"),
        ("DocumentMember", "GC::Member<Web::DOM::Document>"),
        ("ElementMember", "GC::Member<Web::DOM::Element>"),
        ("ShadowRootMember", "GC::Member<Web::DOM::ShadowRoot>"),
        ("EventTargetMember", "GC::Member<Web::DOM::EventTarget>"),
        ("CrossOriginIsolationMode", "Web::HTML::CrossOriginIsolationMode"),
        ("WindowMember", "GC::Member<Web::HTML::Window>"),
        (
            "WindowEnvironmentSettingsObjectMember",
            "GC::Member<Web::HTML::WindowEnvironmentSettingsObject>",
        ),
        ("WindowProxyWindowMember", "GC::Member<Web::HTML::Window>"),
        ("RemoteWindowMember", "GC::Member<Web::HTML::RemoteWindow>"),
        ("WindowProxyMember", "GC::Member<Web::HTML::WindowProxy>"),
        ("BrowsingContextMember", "GC::Member<Web::HTML::BrowsingContext>"),
        ("RawBrowsingContextRef", "Web::HTML::BrowsingContext*"),
        ("RawNullableBrowsingContextRef", "Web::HTML::BrowsingContext*"),
        (
            "CrossOriginPropertyDescriptorMapMember",
            "GC::Member<Web::HTML::CrossOriginPropertyDescriptorMap>",
        ),
        // NB: Only Rust reads the fields.
        ("OtherWorldWindowProxiesField", "void const*"),
        ("OngoingNavigationField", "void const*"),
        ("PendingNavigationsField", "void const*"),
        ("LoadEventDelayerField", "void const*"),
        ("ForeignCellMember", "GC::Member<GC::ForeignCell>"),
        ("SelectionMember", "GC::Member<Web::Selection::Selection>"),
        ("DomStringListMember", "GC::Member<Web::HTML::DOMStringList>"),
        (
            "PerformanceNavigationTimingMember",
            "GC::Member<Web::NavigationTiming::PerformanceNavigationTiming>",
        ),
        ("ParserStartMember", "GC::Member<GC::Cell>"),
        ("TimerMember", "GC::Member<Web::Platform::Timer>"),
        (
            "CustomElementRegistryMember",
            "GC::Member<Web::HTML::CustomElementRegistry>",
        ),
        ("HtmlParserMember", "GC::Member<Web::HTML::HTMLParser>"),
        ("MediaErrorMember", "GC::Member<Web::HTML::MediaError>"),
        ("AudioTrackListMember", "GC::Member<Web::HTML::AudioTrackList>"),
        ("VideoTrackListMember", "GC::Member<Web::HTML::VideoTrackList>"),
        ("TextTrackListMember", "GC::Member<Web::HTML::TextTrackList>"),
        ("MediaProviderMember", "GC::Member<Web::Bindings::RustInterfaceCell>"),
        ("InterfaceCellMember", "GC::Member<Web::Bindings::RustInterfaceCell>"),
        ("CssStylePropertiesMember", "GC::Member<Web::CSS::CSSStyleProperties>"),
        (
            "MediaSourceMember",
            "GC::Member<Web::MediaSourceExtensions::MediaSource>",
        ),
        ("DocumentObserverMember", "GC::Member<Web::DOM::DocumentObserver>"),
        ("NavigableMember", "GC::Member<Web::HTML::Navigable>"),
        ("NavigableRef", "GC::Ref<Web::HTML::Navigable>"),
        ("RawNavigableRef", "Web::HTML::Navigable*"),
        ("RawNullableNavigableRef", "Web::HTML::Navigable*"),
        ("RawLocalNavigableRef", "Web::HTML::LocalNavigable*"),
        ("EventCell", "Web::DOM::Event"),
        ("EventRef", "GC::Ref<Web::DOM::Event>"),
        ("EventTargetCell", "Web::DOM::EventTarget"),
        ("EventTargetRef", "GC::Ref<Web::DOM::EventTarget>"),
        ("MutationObserverCell", "Web::DOM::MutationObserver"),
        ("MutationObserverMember", "GC::Member<Web::DOM::MutationObserver>"),
        ("NullableEventTargetRef", "GC::Ptr<Web::DOM::EventTarget>"),
        ("NodeType", "Web::DOM::NodeType"),
        ("NodeClassId", "Web::DOM::NodeClassId"),
        ("OpaqueCxx", "Web::DOM::OpaqueCxx"),
        // NB: C++ keeps the field as an OwnPtr of its EventTarget::Data, which only it names.
        ("EventTargetDataField", "void*"),
        // NB: Only Rust reads the field.
        ("EventTargetOwnerStepsField", "void const*"),
        // NB: C++ keeps the field as an OwnPtr of its Node::RareData, which only it names.
        ("RareDataField", "void*"),
        // NB: C++ only checks whether the field is null.
        ("EndStateField", "void const*"),
        ("HoverLinksField", "void const*"),
        ("WeakNavigableMember", "GC::WeakImpl const*"),
        // NB: Only Rust reads the field.
        ("SubtreeInsertionScopeField", "void const*"),
        ("OptionalUrlField", "void const*"),
        ("OptionalOriginListField", "void const*"),
        ("UrlField", "void const*"),
        ("OriginField", "void const*"),
        ("PolicyContainerField", "RefPtr<Web::HTML::PolicyContainer>"),
        // NB: Only Rust reads the fields.
        ("BytesField", "void const*"),
        ("OptionalBytesField", "void const*"),
        ("OptionalOriginField", "void const*"),
        ("RequestReferrerField", "void const*"),
        ("SessionHistoryEntryField", "RefPtr<Web::HTML::SessionHistoryEntry>"),
        ("DocumentStateField", "RefPtr<Web::HTML::DocumentState>"),
        ("DirectiveStateField", "RefPtr<Web::HTML::DirectiveState>"),
        (
            "HistoryPolicyContainerField",
            "AK::OwnPtr<Web::HTML::SerializedPolicyContainer>",
        ),
        ("DocumentResourceField", "AK::OwnPtr<Web::HTML::BoxedDocumentResource>"),
        ("OptionalStepField", "AK::Optional<int32_t>"),
        ("OptionalCssPixelPointField", "AK::Optional<Web::CSSPixelPoint>"),
        ("OptionalUniqueNodeIdField", "AK::Optional<Web::UniqueNodeID>"),
        ("OptionalCrossProcessIdField", "AK::Optional<Web::HTML::CrossProcessId>"),
        ("ReferrerPolicy", "Web::ReferrerPolicy::ReferrerPolicy"),
        ("SameSiteStatus", "HTTP::Cookie::SameSiteStatus"),
        ("ScrollRestorationMode", "Web::HTML::ScrollRestorationMode"),
        ("UserAgentInitiated", "Web::HTML::UserAgentInitiated"),
        ("SandboxingFlagSet", "Web::HTML::SandboxingFlagSet"),
        ("CrossProcessId", "Web::HTML::CrossProcessId"),
        ("WindowType", "Web::HTML::WindowType"),
        ("CacheMode", "HTTP::CacheMode"),
        ("StyleNodeField", "Web::CSS::StyleNodeID"),
        ("TreeScopeField", "Web::CSS::TreeScopeID"),
        ("StyleEngineHostField", "Web::Layout::RustFFI::DocumentHost*"),
        // NB: The document host and the begun read of a document's layout, which text directives search.
        ("DocumentHost", "Web::Layout::RustFFI::DocumentHost"),
        ("BegunRead", "Web::Layout::RustFFI::BegunRead"),
        // NB: The row of an image, onto which the areas of its image map are published.
        ("NodeSlotId", "Compositing::RustFFI::NodeSlotId"),
        // NB: The snap areas a scroll container is snapped to, as the layout header declares them.
        ("FfiSnapAreaIdentity", "Web::Layout::RustFFI::FfiSnapAreaIdentity"),
        // NB: The natural size of the document an embed or object element shows, as the layout header declares it.
        ("FfiNaturalSize", "Web::Layout::RustFFI::FfiNaturalSize"),
        ("InstalledStyleField", "Web::CSS::InstalledStyle"),
        ("CppNodeFlags", "Web::DOM::CppNodeFlags"),
        ("QualifiedNameField", "Web::DOM::QualifiedName"),
        ("QualifiedNameImpl", "Web::DOM::QualifiedName::Impl"),
        ("OptionalFlyStringField", "AK::Optional<AK::Utf16FlyString>"),
        ("OptionalStringField", "AK::Optional<AK::Utf16String>"),
        ("ClassNamesField", "Web::DOM::ClassNames"),
        ("ElementDataField", "Web::DOM::ElementData"),
        ("StringField", "AK::Utf16String"),
        ("FlyStringField", "AK::Utf16FlyString"),
        ("PlaybackManagerField", "MediaClient::PlaybackManagerField"),
        // NB: Rust hands the registry back to C++, which alone names it.
        ("RawCustomElementDefinition", "Web::HTML::CustomElementDefinition*"),
        ("RawCustomElementRegistry", "Web::HTML::CustomElementRegistry*"),
        // NB: The cell of the pointers of a navigable, which the bindings make.
        ("EventHandlerRef", "GC::ForeignCell*"),
        ("RangeCell", "Web::DOM::AbstractRange"),
        ("RangeMember", "GC::Member<Web::DOM::Range>"),
        // NB: HTMLCollection and NodeList share this base, whose start is theirs.
        ("CollectionCell", "Web::Bindings::RustInterfaceCell"),
        // NB: The visitor LibGC hands visit_edges(), which C++ passes as the GCVisitor of LibGC/CAPI.h.
        ("GCVisitor", "::GCVisitor"),
        // NB: The declarations of an element's style attribute, which its data keeps, as the value parser header
        //     declares them.
        ("DeclarationBlock", "Web::CSS::Parser::ValueParserFFI::DeclarationBlock"),
        // NB: What a sheet's rules define, which its engine state keeps, as the style engine header declares it.
        ("StyleRuleCache", "Web::CSS::StyleEngineFFI::StyleRuleCache"),
        // NB: The state of a media element that only Rust reads.
        ("MediaElementStateField", "void*"),
        // NB: The MediaPresentation of a media element, a struct of HTMLMediaElement.cpp.
        ("MediaPresentationField", "void*"),
        // NB: The style sheets of a document or shadow root, which only Rust reads.
        ("StyleScopeField", "void*"),
        // NB: What a document keeps for its style, which only Rust reads.
        ("DocumentStyleField", "void*"),
        // NB: The anchor names of a document or shadow root, which only Rust reads.
        ("AnchorNameMapField", "void*"),
    ] {
        dom_config.export.exclude.push(rust_name.to_string());
        dom_config
            .export
            .rename
            .insert(rust_name.to_string(), cpp_name.to_string());
    }
    // NB: C++ declares the table of the categories of HTML elements itself, whose length names the count of classes
    //     that cbindgen does not see.
    dom_config
        .export
        .exclude
        .push("ladybird_html_element_categories".to_string());
    // NB: C++ declares the table of what applies to the type attribute states of an input element itself, as it does
    //     the table above.
    dom_config.export.exclude.push("ladybird_input_type_facts".to_string());
    for (rust_name, cxx_name) in [
        ("ScrollIntoViewAlignment", "Web::Bindings::ScrollLogicalPosition"),
        ("ScrollIntoViewBehavior", "Web::Bindings::ScrollBehavior"),
        ("ScrollIntoViewMode", "Web::DOM::ScrollIntoViewMode"),
    ] {
        dom_config.export.exclude.push(rust_name.to_string());
        dom_config
            .export
            .rename
            .insert(rust_name.to_string(), cxx_name.to_string());
    }
    expose_css_pixel_types_as_web_types(&mut dom_config);
    declare_style_record_groups_of_computed_values_header(&mut dom_config);
    dom_config.after_includes.get_or_insert_with(String::new).push_str(
        "\nnamespace Web { class EventHandler; }\nnamespace Web::DOM { class AbstractRange; class Document; class DocumentObserver; class Element; class Event; class EventTarget; class MutationObserver; class Node; class ShadowRoot; enum class ScrollIntoViewMode : uint8_t; }\nnamespace Web::Bindings { class RustInterfaceCell; enum class ScrollBehavior : uint8_t; enum class ScrollLogicalPosition : uint8_t; }\nnamespace Web::HTML { class AudioTrackList; class CrossOriginPropertyDescriptorMap; class CustomElementDefinition; class CustomElementRegistry; class DirectiveState; struct BoxedDocumentResource; class DocumentState; class DOMStringList; class LocalNavigable; class MediaError; class Navigable; class RemoteWindow; class SessionHistoryEntry; class TextTrackList; class VideoTrackList; class Window; class WindowEnvironmentSettingsObject; class WindowProxy; struct PolicyContainer; enum class CrossOriginIsolationMode : uint8_t; enum class SandboxingFlagSet : uint32_t; enum class ScrollRestorationMode; enum class UserAgentInitiated; }\nnamespace HTTP::Cookie { enum class SameSiteStatus : uint8_t; }\nnamespace Web::MediaSourceExtensions { class MediaSource; }\nnamespace Web::NavigationTiming { class PerformanceNavigationTiming; }\nnamespace Web::Layout::RustFFI { struct DocumentHost; struct BegunRead; struct FfiNaturalSize; struct FfiSnapAreaIdentity; }\nnamespace Web::CSS::Parser::ValueParserFFI { struct DeclarationBlock; }\nnamespace Web::CSS { class CSSStyleProperties; }\nnamespace Web::CSS::StyleEngineFFI { struct StyleRuleCache; }",
    );
    generate_ffi_header_strict(
        dom_config,
        &[
            manifest_dir.join("src/dom/anchor_name_map.rs"),
            manifest_dir.join("src/dom/document.rs"),
            manifest_dir.join("src/dom/document_shadow_roots.rs"),
            manifest_dir.join("src/dom/editability.rs"),
            manifest_dir.join("src/dom/element.rs"),
            manifest_dir.join("src/dom/pseudo_element.rs"),
            manifest_dir.join("src/dom/element_core.rs"),
            manifest_dir.join("src/dom/element_factory.rs"),
            manifest_dir.join("src/dom/element_objects.rs"),
            manifest_dir.join("src/dom/element_interface.rs"),
            manifest_dir.join("src/dom/html_serialization.rs"),
            manifest_dir.join("src/dom/layout_invalidation.rs"),
            manifest_dir.join("src/dom/element_kind_facts.rs"),
            manifest_dir.join("src/dom/element_steps.rs"),
            manifest_dir.join("src/dom/element_style.rs"),
            manifest_dir.join("src/dom/element_visibility.rs"),
            manifest_dir.join("src/dom/attr.rs"),
            manifest_dir.join("src/dom/attributes.rs"),
            manifest_dir.join("src/dom/blocking_wheel_handlers.rs"),
            manifest_dir.join("src/dom/character_data.rs"),
            manifest_dir.join("src/dom/cssom_view.rs"),
            manifest_dir.join("src/css/scroll_state.rs"),
            manifest_dir.join("src/dom/queries.rs"),
            manifest_dir.join("src/dom/qualified_name.rs"),
            manifest_dir.join("src/dom/dispatch.rs"),
            manifest_dir.join("src/dom/event.rs"),
            manifest_dir.join("src/dom/event_handlers.rs"),
            manifest_dir.join("src/dom/event_listeners.rs"),
            manifest_dir.join("src/dom/event_target.rs"),
            manifest_dir.join("src/dom/fullscreen.rs"),
            manifest_dir.join("src/dom/hooks.rs"),
            manifest_dir.join("src/dom/insert.rs"),
            manifest_dir.join("src/dom/steps.rs"),
            manifest_dir.join("src/dom/subtree_insertion_scope.rs"),
            manifest_dir.join("src/dom/links.rs"),
            manifest_dir.join("src/dom/list_item_renumbering.rs"),
            manifest_dir.join("src/dom/mutation_observers.rs"),
            manifest_dir.join("src/dom/node_class.rs"),
            manifest_dir.join("src/dom/node_core.rs"),
            manifest_dir.join("src/dom/node_directory.rs"),
            manifest_dir.join("src/dom/node_interface.rs"),
            manifest_dir.join("src/dom/node_mixins.rs"),
            manifest_dir.join("src/dom/shadow_root.rs"),
            manifest_dir.join("src/dom/node_objects.rs"),
            manifest_dir.join("src/dom/node_ref.rs"),
            manifest_dir.join("src/dom/pre_insert.rs"),
            manifest_dir.join("src/dom/prefix.rs"),
            manifest_dir.join("src/dom/range.rs"),
            manifest_dir.join("src/dom/range_contents.rs"),
            manifest_dir.join("src/dom/raw_buffer.rs"),
            manifest_dir.join("src/dom/xml_serialization.rs"),
            manifest_dir.join("src/dom/rare_extras.rs"),
            manifest_dir.join("src/dom/remove.rs"),
            manifest_dir.join("src/dom/replace.rs"),
            manifest_dir.join("src/dom/clone.rs"),
            manifest_dir.join("src/dom/rooted_nodes.rs"),
            manifest_dir.join("src/dom/slots.rs"),
            manifest_dir.join("src/css/style/sheet_owners.rs"),
            manifest_dir.join("src/dom/top_layer.rs"),
            manifest_dir.join("src/dom/id_map.rs"),
            manifest_dir.join("src/dom/selectionchange_event_dispatching.rs"),
            manifest_dir.join("src/dom/selector_query.rs"),
            manifest_dir.join("src/dom/language.rs"),
            manifest_dir.join("src/dom/element_tree_positions.rs"),
            manifest_dir.join("src/dom/adopt.rs"),
            manifest_dir.join("src/dom/collection.rs"),
            manifest_dir.join("src/dom/trace.rs"),
            manifest_dir.join("src/dom/tree_version.rs"),
            manifest_dir.join("src/dom/user_select.rs"),
            manifest_dir.join("src/dom/document_highlights.rs"),
            manifest_dir.join("src/dom/highlight_styles.rs"),
            manifest_dir.join("src/dom/visual_viewport.rs"),
            manifest_dir.join("src/dom/box_description.rs"),
            manifest_dir.join("src/dom/weak_cells.rs"),
            manifest_dir.join("src/dom/xpath.rs"),
            manifest_dir.join("src/html/accessibility_data.rs"),
            manifest_dir.join("src/html/accessibility_tree.rs"),
            manifest_dir.join("src/html/document_accessibility.rs"),
            manifest_dir.join("src/html/declarative_refresh.rs"),
            manifest_dir.join("src/html/document_activation.rs"),
            manifest_dir.join("src/html/base.rs"),
            manifest_dir.join("src/html/document_lifecycle.rs"),
            manifest_dir.join("src/html/accessible_name.rs"),
            manifest_dir.join("src/html/named_properties.rs"),
            manifest_dir.join("src/dom/document_load_event_delayer.rs"),
            manifest_dir.join("src/html/navigable.rs"),
            manifest_dir.join("src/html/directive_state.rs"),
            manifest_dir.join("src/html/document_state.rs"),
            manifest_dir.join("src/html/session_history_entry.rs"),
            manifest_dir.join("src/html/navigable_container.rs"),
            manifest_dir.join("src/html/embed.rs"),
            manifest_dir.join("src/html/event_loop/task.rs"),
            manifest_dir.join("src/html/object.rs"),
            manifest_dir.join("src/html/iframe.rs"),
            manifest_dir.join("src/html/lazy_loading_element.rs"),
            manifest_dir.join("src/html/aria_role.rs"),
            manifest_dir.join("src/html/directionality.rs"),
            manifest_dir.join("src/html/pointer_input.rs"),
            manifest_dir.join("src/html/tokenized_features.rs"),
            manifest_dir.join("src/html/window.rs"),
            manifest_dir.join("src/html/window_proxy.rs"),
            manifest_dir.join("src/html/browsing_context.rs"),
            manifest_dir.join("src/html/environments.rs"),
            manifest_dir.join("src/html/worker_global_scope.rs"),
            manifest_dir.join("src/html/dedicated_worker_global_scope.rs"),
            manifest_dir.join("src/service_worker/service_worker_global_scope.rs"),
            manifest_dir.join("src/html/button.rs"),
            manifest_dir.join("src/html/close_watcher.rs"),
            manifest_dir.join("src/html/constraint_validation.rs"),
            manifest_dir.join("src/html/html_element.rs"),
            manifest_dir.join("src/html/html_or_svg_element.rs"),
            manifest_dir.join("src/html/html_track_element.rs"),
            manifest_dir.join("src/html/drag_and_drop.rs"),
            manifest_dir.join("src/html/press_targets.rs"),
            manifest_dir.join("src/html/mouse_selection.rs"),
            manifest_dir.join("src/html/key_input.rs"),
            manifest_dir.join("src/html/available_images.rs"),
            manifest_dir.join("src/html/bitmap_image.rs"),
            manifest_dir.join("src/html/decoded_image.rs"),
            manifest_dir.join("src/html/inner_text.rs"),
            manifest_dir.join("src/html/microsyntaxes.rs"),
            manifest_dir.join("src/html/text_directive.rs"),
            manifest_dir.join("src/html/custom_element_reactions.rs"),
            manifest_dir.join("src/html/custom_element_registry.rs"),
            manifest_dir.join("src/html/color_well.rs"),
            manifest_dir.join("src/html/data_list.rs"),
            manifest_dir.join("src/html/details.rs"),
            manifest_dir.join("src/html/dialog.rs"),
            manifest_dir.join("src/html/focus.rs"),
            manifest_dir.join("src/html/fragment_scrolling.rs"),
            manifest_dir.join("src/html/form_controls.rs"),
            manifest_dir.join("src/svg/focus.rs"),
            manifest_dir.join("src/svg/svg_element.rs"),
            manifest_dir.join("src/svg/svg_fe_image_element.rs"),
            manifest_dir.join("src/svg/svg_image_element.rs"),
            manifest_dir.join("src/svg/use_element.rs"),
            manifest_dir.join("src/svg/referrers.rs"),
            manifest_dir.join("src/html/form.rs"),
            manifest_dir.join("src/html/form_owner.rs"),
            manifest_dir.join("src/html/frameset.rs"),
            manifest_dir.join("src/html/gauges.rs"),
            manifest_dir.join("src/html/input.rs"),
            manifest_dir.join("src/html/input_activation.rs"),
            manifest_dir.join("src/html/input_interaction.rs"),
            manifest_dir.join("src/html/input_shadow_tree.rs"),
            manifest_dir.join("src/html/input_state.rs"),
            manifest_dir.join("src/html/hover_link.rs"),
            manifest_dir.join("src/html/hyperlink.rs"),
            manifest_dir.join("src/html/inertness.rs"),
            manifest_dir.join("src/html/label.rs"),
            manifest_dir.join("src/html/marquee.rs"),
            manifest_dir.join("src/html/html_video_element.rs"),
            manifest_dir.join("src/html/media.rs"),
            manifest_dir.join("src/html/media_data.rs"),
            manifest_dir.join("src/html/media_statistics.rs"),
            manifest_dir.join("src/html/script.rs"),
            manifest_dir.join("src/html/option.rs"),
            manifest_dir.join("src/html/options_collection.rs"),
            manifest_dir.join("src/html/popover.rs"),
            manifest_dir.join("src/html/html_canvas_element.rs"),
            manifest_dir.join("src/html/html_image_element.rs"),
            manifest_dir.join("src/html/image.rs"),
            manifest_dir.join("src/html/data_list_suggestions.rs"),
            manifest_dir.join("src/html/file_input.rs"),
            manifest_dir.join("src/html/image_button.rs"),
            manifest_dir.join("src/html/image_provider.rs"),
            manifest_dir.join("src/html/link.rs"),
            manifest_dir.join("src/html/select.rs"),
            manifest_dir.join("src/html/select_rendering.rs"),
            manifest_dir.join("src/html/selected_content.rs"),
            manifest_dir.join("src/html/source_set.rs"),
            manifest_dir.join("src/html/style_element.rs"),
            manifest_dir.join("src/html/summary.rs"),
            manifest_dir.join("src/html/table.rs"),
            manifest_dir.join("src/html/template.rs"),
            manifest_dir.join("src/html/html_text_area_element.rs"),
            manifest_dir.join("src/html/text_control.rs"),
            manifest_dir.join("src/html/text_control_editing.rs"),
            manifest_dir.join("src/html/date_time_fields.rs"),
            manifest_dir.join("src/html/body.rs"),
            manifest_dir.join("src/html/title.rs"),
            manifest_dir.join("src/translation.rs"),
            manifest_dir.join("src/mathml/mod.rs"),
            manifest_dir.join("src/selection/caret_navigation.rs"),
            manifest_dir.join("src/selection/modifier.rs"),
            manifest_dir.join("src/selection/user_selection.rs"),
            manifest_dir.join("src/editing/algorithms.rs"),
            manifest_dir.join("src/editing/command_table.rs"),
            manifest_dir.join("src/editing/commands.rs"),
            manifest_dir.join("src/editing/deletion.rs"),
            manifest_dir.join("src/editing/exec_command.rs"),
            manifest_dir.join("src/editing/formatting.rs"),
            manifest_dir.join("src/editing/history.rs"),
            manifest_dir.join("src/editing/clipboard.rs"),
            manifest_dir.join("src/editing/document_editing.rs"),
            manifest_dir.join("src/editing/composition.rs"),
            manifest_dir.join("src/editing/spelling.rs"),
            manifest_dir.join("src/editing/writing_suggestions.rs"),
        ],
        out_dir,
        Path::new("DOM/RustFFI.h"),
    );

    // Style value header - namespace Web::CSS::StyleValueFFI. The StyleValueData layout is
    // exposed so converted C++ StyleValue subclasses can read variant payloads inline without
    // an FFI call.
    let mut style_value_config = base_config.clone();
    style_value_config.namespaces = Some(vec!["Web".to_string(), "CSS".to_string(), "StyleValueFFI".to_string()]);
    // A transition step's inputs and decisions cross through the style engine's header, which names them here, and
    // the style a color resolves against crosses the layout header behind an opaque pointer.
    style_value_config.export.include = [
        "StyleValueData",
        "RetainedGridTrackEntry",
        "FfiTransitionInput",
        "FfiExistingTransition",
        "FfiTransitionAction",
        "FfiColorResolutionStyle",
        "FfiLaneTransition",
        "FfiCompositeOperation",
    ]
    .map(String::from)
    .to_vec();
    expose_compositing_types_as_cpp_types(&mut style_value_config);
    style_value_config.export.exclude.extend(
        [
            "COUNTER_FUNCTION_COUNTER",
            "FILTER_KIND_BLUR",
            "FILTER_KIND_DROP_SHADOW",
            "FILTER_KIND_HUE_ROTATE",
            "FILTER_KIND_COLOR",
            "BASE_TYPE_LENGTH",
            "BASE_TYPE_ANGLE",
            "BASE_TYPE_PERCENT",
            "PREFERRED_COLOR_SCHEME_DARK",
            "PREFERRED_COLOR_SCHEME_LIGHT",
            "RECTANGULAR_COLOR_SPACE_OKLAB",
            "ColorResolutionInput",
            "Rgba",
        ]
        .map(String::from),
    );
    // A calculation's Typed OM reification is opaque to C++, which holds it by pointer.
    style_value_config
        .export
        .rename
        .insert("CalcReificationStorage".to_string(), "void".to_string());
    style_value_config
        .export
        .exclude
        .push("CalcReificationStorage".to_string());
    // A style value list keeps its element count in the word before its first element.
    style_value_config.export.body.insert(
        "RetainedStyleValueDataList".to_string(),
        "    size_t length() const { return pointer ? reinterpret_cast<size_t const*>(pointer)[-1] : 0; }".to_string(),
    );
    // C++ reads a boxed variant payload through the box as through a pointer.
    style_value_config.export.body.insert(
        "StyleValueBox".to_string(),
        "    T const* operator->() const { return pointer; }\n    T const& operator*() const { return *pointer; }"
            .to_string(),
    );
    // A compositor keyframe value is substituted by the document's style engine, which the document host reaches.
    declare_document_host_of_layout_header(&mut style_value_config);

    style_value_config.export.exclude.push("StringHeader".to_string());
    style_value_config.export.exclude.push("StaticCssString".to_string());
    style_value_config
        .export
        .exclude
        .push("StaticRetainedStyleValueDataList".to_string());
    style_value_config
        .export
        .exclude
        .push("StaticUnresolvedLatin1".to_string());
    style_value_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { struct StringHeader; }");

    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut style_value_config);
    generate_ffi_header(
        style_value_config,
        &[
            parser_dir.join("src/css/style_value.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
            parser_dir.join("src/css/css_string.rs"),
            parser_dir.join("src/css/css_path.rs"),
            parser_dir.join("src/css/retained_fly_string.rs"),
            parser_dir.join("src/css/color_interpolation.rs"),
            manifest_dir.join("src/css/animation.rs"),
            manifest_dir.join("src/css/transition.rs"),
            parser_dir.join("src/css/calc.rs"),
            parser_dir.join("src/css/serialize.rs"),
            parser_dir.join("src/css/color_resolution.rs"),
            manifest_dir.join("src/css/computed_color.rs"),
            manifest_dir.join("src/css/resolved_value.rs"),
            manifest_dir.join("src/css/absolutize.rs"),
            parser_dir.join("src/css/ffi_stats.rs"),
        ],
        out_dir,
        Path::new("StyleValueRustFFI.h"),
    );

    // CSS value parser header - namespace Web::CSS::Parser::ValueParserFFI.
    let mut value_parser_config = base_config.clone();
    value_parser_config.namespaces = Some(vec![
        "Web".to_string(),
        "CSS".to_string(),
        "Parser".to_string(),
        "ValueParserFFI".to_string(),
    ]);
    value_parser_config.export.exclude.push("NumericRange".to_string());
    value_parser_config.export.include = vec![
        "NativeCompilationPurpose".to_string(),
        "FfiParseStatus".to_string(),
        "FontFeatureValuesRuleKind".to_string(),
        "FfiValueParsingContext".to_string(),
        "FfiValueParsingContextKind".to_string(),
        "FfiUtf16View".to_string(),
        "FfiQueryHandle".to_string(),
        "FfiMediaEnvironment".to_string(),
        "MediaFeatureEnvironment".to_string(),
        "FfiViewportSize".to_string(),
        "FfiSteadyViewport".to_string(),
        "ParseContext".to_string(),
    ];
    // A tree scope's counter styles are queued on the document host, which the layout header declares.
    declare_document_host_of_layout_header(&mut value_parser_config);
    // A parse context's random function counter is the `size_t` C++ lends.
    value_parser_config
        .export
        .rename
        .insert("RandomFunctionIndex".to_string(), "size_t".to_string());
    value_parser_config
        .export
        .exclude
        .push("RandomFunctionIndex".to_string());
    // A counter style's system is read as the style value header declares it.
    value_parser_config.export.rename.insert(
        "StyleValueData".to_string(),
        "Web::CSS::StyleValueFFI::StyleValueData".to_string(),
    );
    value_parser_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { union StyleValueData; }");
    // C++ reads only the engine state that starts a native sheet, through the DOM header.
    value_parser_config.export.exclude.push("NativeStyleSheet".to_string());
    value_parser_config
        .export
        .exclude
        .push("DeclarationBlockHeader".to_string());
    value_parser_config
        .export
        .include
        .push("NativeStyleSheetMediaEvaluation".to_string());
    value_parser_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str(
            "\nnamespace Web::CSS::Parser::ValueParserFFI { struct NativeStyleSheet; struct DeclarationBlockHeader; }",
        );

    generate_ffi_header(
        value_parser_config,
        &[
            parser_dir.join("src/css/parser/value_parser.rs"),
            parser_dir.join("src/css/parser/syntax.rs"),
            parser_dir.join("src/css/parser/syntax_parser.rs"),
            parser_dir.join("src/css/parser/descriptor_parser.rs"),
            parser_dir.join("src/css/parser/query_parser.rs"),
            parser_dir.join("src/css/declaration_block.rs"),
            parser_dir.join("src/css/descriptor_block.rs"),
            parser_dir.join("src/css/layer_names.rs"),
            parser_dir.join("src/css/container_conditions.rs"),
            parser_dir.join("src/css/font_feature_values.rs"),
            parser_dir.join("src/css/keyframes.rs"),
            parser_dir.join("src/css/style_rule.rs"),
            parser_dir.join("src/css/scope_selectors.rs"),
            parser_dir.join("src/css/media_list.rs"),
            parser_dir.join("src/css/media_features.rs"),
            manifest_dir.join("src/css/media_features.rs"),
            manifest_dir.join("src/css/inline_style_blocks.rs"),
            manifest_dir.join("src/css/counter_representation.rs"),
            parser_dir.join("src/css/counter_style.rs"),
            manifest_dir.join("src/css/counter_style.rs"),
            parser_dir.join("src/css/namespace_rule.rs"),
            parser_dir.join("src/css/property_rule.rs"),
            parser_dir.join("src/css/function_signature.rs"),
            parser_dir.join("src/css/import_rule.rs"),
            parser_dir.join("src/css/rule.rs"),
            parser_dir.join("src/css/rule/read.rs"),
            manifest_dir.join("src/css/rule/function.rs"),
            manifest_dir.join("src/css/rule/compilation.rs"),
            manifest_dir.join("src/css/rule/compilation/publication.rs"),
            manifest_dir.join("src/css/style_sheet.rs"),
            manifest_dir.join("src/css/style/shared_sheets.rs"),
            parser_dir.join("src/css/static_data.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("ValueParserRustFFI.h"),
    );

    // StyleEngine header - namespace Web::CSS::StyleEngineFFI. The flat input transaction and the
    // engine lifecycle entry points; no string or owning pointer appears in this ABI.
    let mut style_engine_config = base_config.clone();
    style_engine_config.namespaces = Some(vec!["Web".to_string(), "CSS".to_string(), "StyleEngineFFI".to_string()]);
    style_engine_config.export.include = vec![
        // Taken only by an entry of the boundary table, which cbindgen does not see.
        // Named by no exported signature: a replaced content input crosses as its raw values.
        "FfiReplacedContentInputKind".to_string(),
        "FfiReplacedContentInputPresent".to_string(),
        "FfiStyleInvalidationField".to_string(),
        "FfiNodeRecordReads".to_string(),
        "FfiStyleSheetResourceContextEntry".to_string(),
        "FfiCustomFunctionEntry".to_string(),
        // Record demands cross as their raw values, as rustc assumes a narrower parameter arrives zero-extended.
        "FfiRecordDemand".to_string(),
        "FfiDemandedPseudoElement".to_string(),
    ];
    expose_css_pixel_types_as_web_types(&mut style_engine_config);
    // A published effect's composite operation is the one the animation sampler composes with.
    style_engine_config.export.rename.insert(
        "FfiCompositeOperation".to_string(),
        "Web::CSS::StyleValueFFI::FfiCompositeOperation".to_string(),
    );
    // A published effect's default easing is described as the compositing header describes one.
    style_engine_config
        .export
        .exclude
        .push("FfiEasingDescriptor".to_string());
    style_engine_config.export.rename.insert(
        "FfiEasingDescriptor".to_string(),
        "Compositing::RustFFI::FfiEasingDescriptor".to_string(),
    );
    // A transition step's decision is asked of the engine in the style value header's terms.
    for name in ["FfiTransitionInput", "FfiTransitionAction", "FfiLaneTransition"] {
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::StyleValueFFI::{name}"));
    }
    style_engine_config.after_includes = Some(
        "namespace Web::CSS::StyleValueFFI { enum class FfiCompositeOperation : uint8_t; enum class FfiTransitionActionKind : uint8_t; struct FfiTransitionInput; struct FfiTransitionAction; struct FfiLaneTransition; }"
            .to_string(),
    );
    // The host queues the engine's changes on the document host, which the layout header declares.
    declare_document_host_of_layout_header(&mut style_engine_config);
    // A style update flies only where nothing blocks it, which the layout header names as it does for a recording.
    style_engine_config.export.rename.insert(
        "FfiFlightBlocker".to_string(),
        "Web::Layout::RustFFI::FfiFlightBlocker".to_string(),
    );
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { enum class FfiFlightBlocker : uint8_t; }");

    // The host's objects a style reaction is applied through cross as the host's own types, except an element a struct
    // holds, which crosses opaque. A box kind crosses as the byte of the host's own enum.
    for (name, cpp_name) in [
        ("ElementBoxKind", "uint8_t"),
        // A node whose state an entry reads in place crosses as the cell C++ allocates it, except in a struct, where it
        // crosses opaque, and a string the host lends as itself.
        ("NodeCell", "Web::DOM::Node"),
        ("EntryNode", "Web::DOM::Node const*"),
        ("EntryHost", "Web::Layout::RustFFI::DocumentHost const*"),
        ("LentNode", "Web::DOM::Node"),
        ("NodeRef", "GC::Ref<Web::DOM::Node>"),
        ("RawNodeRef", "Web::DOM::Node*"),
        ("RawNullableNodeRef", "Web::DOM::Node*"),
        ("FlyStringField", "AK::Utf16FlyString"),
        ("Utf16FlyString", "AK::Utf16FlyString"),
        ("StringField", "AK::Utf16String"),
        ("HostElement", "Web::DOM::Element"),
        ("HostElementPtr", "void*"),
        ("HostStyleReactionApplication", "Web::CSS::StyleReactionApplication"),
    ] {
        style_engine_config.export.exclude.push(name.to_string());
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), cpp_name.to_string());
    }
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace GC { template<class T> class Ref; }\nnamespace Web::DOM { class Element; class Node; }\nnamespace Web::CSS { struct StyleReactionApplication; }");
    // The native sheets, rules and declaration blocks the host publishes are named as the value parser header declares
    // them.
    for name in [
        "DeclarationBlock",
        "NativeRule",
        "NativeStyleSheet",
        "NativeStyleSheetMediaEvaluation",
        "FfiMediaEnvironment",
    ] {
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::Parser::ValueParserFFI::{name}"));
    }
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str(
            "\nnamespace Web::CSS::Parser::ValueParserFFI { struct DeclarationBlock; struct NativeRule; struct NativeStyleSheet; struct NativeStyleSheetMediaEvaluation; struct FfiMediaEnvironment; }",
        );

    // An element's style record and the sizer of a memory report are opaque to C++, which holds each by pointer, and so
    // is an element's animation overlay, which crosses as the computed values header declares it.
    // So are the working set an overlay is sampled in, and the environment it is sampled against.
    for name in [
        "AnimatedOverlay",
        "AnimationWorkingSet",
        "FfiStyleComputationEnvironment",
    ] {
        style_engine_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::ComputedValuesFFI::{name}"));
    }
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str(
            "\nnamespace Web::CSS::StyleEngineFFI { struct Record; struct HeapSizer; }\nnamespace Web::CSS::ComputedValuesFFI { struct AnimatedOverlay; struct AnimationWorkingSet; struct FfiStyleComputationEnvironment; }",
        );
    // A list style type is read as the style value header declares it.
    style_engine_config.export.rename.insert(
        "StyleValueData".to_string(),
        "Web::CSS::StyleValueFFI::StyleValueData".to_string(),
    );
    style_engine_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { union StyleValueData; }");
    // So are the groups of a record, which a view of one names.
    declare_style_record_groups_of_computed_values_header(&mut style_engine_config);

    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut style_engine_config);
    generate_ffi_header(
        style_engine_config,
        &[
            manifest_dir.join("src/css/style/bridge.rs"),
            manifest_dir.join("src/css/style/bridge/animations.rs"),
            manifest_dir.join("src/css/style/bridge/container_effects.rs"),
            manifest_dir.join("src/css/style/bridge/native_rules.rs"),
            manifest_dir.join("src/css/style/bridge/records.rs"),
            manifest_dir.join("src/css/style/identities.rs"),
            manifest_dir.join("src/css/style/engine_calls.rs"),
            manifest_dir.join("src/css/style/font_computer.rs"),
            manifest_dir.join("src/css/style/dom_inputs.rs"),
            manifest_dir.join("src/css/style/style_nodes.rs"),
            manifest_dir.join("src/css/style/arrivals.rs"),
            manifest_dir.join("src/css/style/arrival_walk.rs"),
            manifest_dir.join("src/css/style/departure_walk.rs"),
            manifest_dir.join("src/css/style/element_facts.rs"),
            manifest_dir.join("src/css/style/element_parts.rs"),
            manifest_dir.join("src/css/style/language_inputs.rs"),
            manifest_dir.join("src/css/style/host_atoms.rs"),
            manifest_dir.join("src/css/style/reaction_application.rs"),
            manifest_dir.join("src/css/style/pipeline/install.rs"),
            manifest_dir.join("src/css/style/pipeline/main_effects.rs"),
            manifest_dir.join("src/css/style/applied_rules.rs"),
            manifest_dir.join("src/css/style/rule_cache.rs"),
            manifest_dir.join("src/css/style/rule_writes.rs"),
            manifest_dir.join("src/css/style/non_author_sheets.rs"),
            manifest_dir.join("src/css/style/scope_sheets.rs"),
            manifest_dir.join("src/css/style/sheet_input.rs"),
            manifest_dir.join("src/css/style/computed_style_read.rs"),
            manifest_dir.join("src/css/style/style_computer.rs"),
            manifest_dir.join("src/css/style/style_job.rs"),
            manifest_dir.join("src/css/style/computation_inputs.rs"),
            manifest_dir.join("src/css/custom_property_registration.rs"),
            manifest_dir.join("src/css/style/document_style.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/css/style/hover_lane.rs"),
            manifest_dir.join("src/css/element_states.rs"),
            manifest_dir.join("src/css/state_invalidation.rs"),
            parser_dir.join("src/platform/font_plugin.rs"),
            out_dir.join("ffi_state_fact_generated.rs"),
        ],
        out_dir,
        Path::new("StyleEngineRustFFI.h"),
    );

    // Computed values header - namespace Web::CSS::ComputedValuesFFI. Exposes the style group
    // vtable and lifecycle functions; the reference count header layout is documented in
    // computed_values.rs and mirrored by StyleStructRef.
    let mut computed_values_config = base_config.clone();
    computed_values_config.namespaces = Some(vec![
        "Web".to_string(),
        "CSS".to_string(),
        "ComputedValuesFFI".to_string(),
    ]);
    computed_values_config.export.exclude.extend(
        [
            "NUMBER_OF_LONGHAND_PROPERTIES",
            "VIEWPORT_WIDTH_AXIS",
            "VIEWPORT_HEIGHT_AXIS",
            "LOGICAL_ALIAS_BIT",
            "PHYSICAL_TO_LOGICAL_BIT",
            "TRANSFORM_PARAMETER_ANGLE",
            "TRANSFORM_PARAMETER_LENGTH",
            "TRANSFORM_PARAMETER_LENGTH_NONE",
            "TRANSFORM_PARAMETER_LENGTH_PERCENTAGE",
            "TRANSFORM_PARAMETER_NUMBER",
            "TRANSFORM_PARAMETER_NUMBER_PERCENTAGE",
        ]
        .map(String::from),
    );
    computed_values_config.export.include = vec![
        "BoxValues".to_string(),
        "ComputedVerticalAlign".to_string(),
        "GridValues".to_string(),
        "GENERATED_CONTENT_DEFINES_LIST_ITEM_COUNTER".to_string(),
        "GENERATED_CONTENT_SHOWS_LIST_ITEM_COUNTER".to_string(),
        "GRID_NO_INDEX".to_string(),
        "ComputedGridTrackEntryKind".to_string(),
        "ComputedGridPlacementKind".to_string(),
        "CascadeOrigin".to_string(),
        "TransformValues".to_string(),
        "EffectsValues".to_string(),
        "ComputedColorOrAuto".to_string(),
        "ComputedCursor".to_string(),
        "RetainedComputedCursorList".to_string(),
        "ComputedScrollbarColor".to_string(),
        "InheritedUIValues".to_string(),
        "ComputedSvgPaint".to_string(),
        "ComputedSvgDash".to_string(),
        "RetainedComputedSvgDashList".to_string(),
        "InheritedSVGValues".to_string(),
        "ComputedTextIndent".to_string(),
        "ComputedTextUnderlinePosition".to_string(),
        "ComputedTextUnderlineOffset".to_string(),
        "InheritedTextValues".to_string(),
        "InheritedListTableValues".to_string(),
        "InheritedBits".to_string(),
        "ResetBits".to_string(),
        "InheritedSetValues".to_string(),
        "SizingValues".to_string(),
        "AlignmentValues".to_string(),
        "SVGResetValues".to_string(),
        "SurroundValues".to_string(),
        "BorderLayoutFacts".to_string(),
        "AnimationValues".to_string(),
        "MaskValues".to_string(),
        "BackgroundValues".to_string(),
        "BorderValues".to_string(),
        "ContentValues".to_string(),
        "ComputedOverflowClipMarginSide".to_string(),
        "ComputedOverflowClipMargin".to_string(),
        "MiscLayoutValues".to_string(),
        "MiscInteractionValues".to_string(),
        "FontValues".to_string(),
        "FrozenFontListRef".to_string(),
        "FfiFontGroupBuildInputs".to_string(),
        "TextResetValues".to_string(),
        "AnchorValues".to_string(),
        "FfiUtf16View".to_string(),
        "FfiStyleComputationEnvironment".to_string(),
    ];
    expose_css_pixel_types_as_web_types(&mut computed_values_config);
    // An effect the host samples carries its easing as the compositing crate describes one.
    expose_compositing_types_as_cpp_types(&mut computed_values_config);
    // The custom property registry and stores and a sample's animated custom properties are opaque to C++, which holds
    // each by pointer.
    for name in ["CustomPropertyRegistry", "CustomPropertyStore"] {
        computed_values_config
            .export
            .rename
            .insert(name.to_string(), "void".to_string());
        computed_values_config.export.exclude.push(name.to_string());
    }
    // The style record a computed value is read from, and the view of one a working set is created over, are the style
    // engine header's.
    for name in ["Record", "FfiStyleRecordView"] {
        computed_values_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::StyleEngineFFI::{name}"));
    }
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleEngineFFI { struct Record; struct FfiStyleRecordView; }");
    computed_values_config.export.rename.insert(
        "DeclarationBlockHeader".to_string(),
        "Web::CSS::Parser::ValueParserFFI::DeclarationBlockHeader".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::Parser::ValueParserFFI { struct DeclarationBlockHeader; }");
    // The computations C++ hands a style value take the value as the style value header declares it.
    computed_values_config.export.rename.insert(
        "StyleValueData".to_string(),
        "Web::CSS::StyleValueFFI::StyleValueData".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { union StyleValueData; }");
    // So do the names it hands out as CSS strings.
    computed_values_config.export.rename.insert(
        "CssString".to_string(),
        "Web::CSS::StyleValueFFI::CssString".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { struct CssString; }");
    // An animation sample and plan read the document's style engine, which the document host reaches.
    declare_document_host_of_layout_header(&mut computed_values_config);
    computed_values_config.export.rename.insert(
        "FfiAnimationEffectDescriptions".to_string(),
        "Web::CSS::StyleEngineFFI::FfiAnimationEffectDescriptions".to_string(),
    );
    computed_values_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleEngineFFI { struct FfiAnimationEffectDescriptions; }");

    // LibGfx describes the font cascade that a style holds.
    computed_values_config.export.rename.insert(
        "FrozenFontListRef".to_string(),
        "Gfx::FFI::FrozenFontListRef".to_string(),
    );
    computed_values_config.includes.push("LibGfx/RustFFI.h".to_string());
    computed_values_config
        .export
        .rename
        .insert("Utf16FlyString".to_string(), "AK::Utf16FlyString".to_string());

    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut computed_values_config);
    generate_ffi_header(
        computed_values_config,
        &[
            parser_dir.join("src/css/computed_values.rs"),
            manifest_dir.join("src/css/computed_values.rs"),
            parser_dir.join("src/css/property_metadata.rs"),
            parser_dir.join("src/css/style_compute.rs"),
            manifest_dir.join("src/css/style_compute.rs"),
            manifest_dir.join("src/css/style_compute/adjustments.rs"),
            manifest_dir.join("src/css/style_compute/working_set.rs"),
            parser_dir.join("src/css/display.rs"),
            parser_dir.join("src/css/computed_value_types.rs"),
            manifest_dir.join("src/css/computed_value_types.rs"),
            parser_dir.join("src/css/retained_fly_string.rs"),
            manifest_dir.join("src/css/animated_overlay.rs"),
            manifest_dir.join("src/css/cascaded_properties.rs"),
            manifest_dir.join("src/css/computed_longhand_table.rs"),
            manifest_dir.join("src/css/custom_properties.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
            parser_dir.join("src/css/table_group_builder.rs"),
            manifest_dir.join("src/css/table_group_builder.rs"),
        ],
        out_dir,
        Path::new("ComputedValuesRustFFI.h"),
    );

    // Encoding-detection header - namespace Web::HTML::Parser.
    let mut html_config = base_config.clone();
    html_config.namespaces = Some(vec!["Web".to_string(), "HTML".to_string(), "Parser".to_string()]);
    html_config.export.include = ["rust_html_run_prescan_byte_stream_algorithm"]
        .map(String::from)
        .to_vec();

    generate_ffi_header(
        html_config,
        &[manifest_dir.join("src/encoding_detection.rs")],
        out_dir,
        Path::new("HTML/Parser/RustFFI.h"),
    );

    // Layout tree-builder header - namespace Web::Layout::RustFFI. The C++ layout tree
    // wrappers drive the node arena through slot ids.
    let mut tree_builder_config = base_config.clone();
    tree_builder_config.namespaces = Some(vec!["Web".to_string(), "Layout".to_string(), "RustFFI".to_string()]);
    tree_builder_config.export.include = vec![
        "DomPaintFact".to_string(),
        "FfiGeneratedImage".to_string(),
        "FfiNodeIdentity".to_string(),
        "FfiPseudoElement".to_string(),
        "FfiStylePayloads".to_string(),
        "FfiUtf16View".to_string(),
        // Lent and handed back through the layout header, which builds on this one.
        "ArcRef".to_string(),
        "OwnedArc".to_string(),
        "OwnedBox".to_string(),
        "NodeFlag".to_string(),
        "NodeKind".to_string(),
    ];
    tree_builder_config.export.exclude = vec!["ladybird_layout_node_shell_destroy".to_string()];
    // The groups of a style record are opaque to C++, which holds them by pointer.
    declare_style_record_groups_of_computed_values_header(&mut tree_builder_config);
    expose_css_pixel_types_as_web_types(&mut tree_builder_config);
    expose_compositing_types_as_cpp_types(&mut tree_builder_config);
    generate_ffi_header(
        tree_builder_config,
        &[
            manifest_dir.join("src/layout/layout_node_arena.rs"),
            manifest_dir.join("src/layout/layout_node_arena/main_thread_entries.rs"),
            manifest_dir.join("src/layout/shell_reads.rs"),
            manifest_dir.join("src/layout/trace.rs"),
            manifest_dir.join("src/layout/memory_report.rs"),
            manifest_dir.join("src/layout/rendered_text.rs"),
            manifest_dir.join("src/layout/text_queries.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
            manifest_dir.join("src/layout/node_data.rs"),
            manifest_dir.join("src/layout/partial_relayout.rs"),
            manifest_dir.join("src/layout/tree_builder.rs"),
            manifest_dir.join("src/layout/tree_update_marks.rs"),
            manifest_dir.join("src/render_state.rs"),
            manifest_dir.join("src/render_state/devtools.rs"),
            manifest_dir.join("src/render_state/document_host.rs"),
            manifest_dir.join("src/render_state/wait.rs"),
            manifest_dir.join("src/stage_thread.rs"),
        ],
        out_dir,
        Path::new("Layout/TreeBuilderRustFFI.h"),
    );

    // The Web Animations timing model - namespace Web::Animations::RustFFI. An easing descriptor is the compositing
    // header's.
    let mut animations_config = base_config.clone();
    animations_config.namespaces = Some(vec!["Web".to_string(), "Animations".to_string(), "RustFFI".to_string()]);
    animations_config.export.exclude.push("FfiEasingDescriptor".to_string());
    animations_config.export.rename.insert(
        "FfiEasingDescriptor".to_string(),
        "Compositing::RustFFI::FfiEasingDescriptor".to_string(),
    );
    animations_config.includes.push("LibCompositing/RustFFI.h".to_string());
    animations_config.export.exclude.push("EntryNode".to_string());
    animations_config
        .export
        .rename
        .insert("EntryNode".to_string(), "Web::DOM::Node const*".to_string());
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::DOM { class Node; }");
    // A keyframe set notes the attributes its values read through the document's host, and a scroll timeline measures
    // the boxes it follows there.
    declare_document_host_of_layout_header(&mut animations_config);
    // A compositor animation update maps paint through the viewport the layout header describes.
    expose_css_pixel_types_as_web_types(&mut animations_config);
    animations_config.export.exclude.push("FfiViewportMapping".to_string());
    animations_config.export.rename.insert(
        "FfiViewportMapping".to_string(),
        "Web::Layout::RustFFI::FfiViewportMapping".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { struct FfiViewportMapping; }");
    animations_config.export.exclude.push("NodeSlotId".to_string());
    animations_config
        .export
        .rename
        .insert("NodeSlotId".to_string(), "Compositing::RustFFI::NodeSlotId".to_string());
    // An effect's composite operation is the style value header's.
    animations_config
        .export
        .exclude
        .push("FfiCompositeOperation".to_string());
    animations_config.export.rename.insert(
        "FfiCompositeOperation".to_string(),
        "Web::CSS::StyleValueFFI::FfiCompositeOperation".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::StyleValueFFI { enum class FfiCompositeOperation : uint8_t; }");
    // The definition a style computation applies to a CSS animation is the computed values header's.
    animations_config
        .export
        .exclude
        .push("FfiComputedAnimation".to_string());
    animations_config.export.rename.insert(
        "FfiComputedAnimation".to_string(),
        "Web::CSS::ComputedValuesFFI::FfiComputedAnimation".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::ComputedValuesFFI { struct FfiComputedAnimation; }");
    // A transition the hover of a clock lane leaves running, and one a style change event reads, are the style value
    // header's.
    for name in ["FfiLaneTransition", "FfiExistingTransition"] {
        animations_config.export.exclude.push(name.to_string());
        animations_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::CSS::StyleValueFFI::{name}"));
        animations_config
            .after_includes
            .get_or_insert_with(String::new)
            .push_str(&format!("\nnamespace Web::CSS::StyleValueFFI {{ struct {name}; }}"));
    }
    // What an effect built for the compositor is opaque to C++, which hands it to the layout header's functions.
    animations_config
        .export
        .exclude
        .push("CompositorAnimationEffectState".to_string());
    animations_config
        .export
        .rename
        .insert("CompositorAnimationEffectState".to_string(), "void".to_string());
    // The view of a `@keyframes` rule a keyframe set is made from is the value parser header's.
    animations_config.export.rename.insert(
        "NativeRuleView".to_string(),
        "Web::CSS::Parser::ValueParserFFI::NativeRuleView".to_string(),
    );
    animations_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::CSS::Parser::ValueParserFFI { struct NativeRuleView; }");
    // The host defines what the timeline records ask of documents, which the tests stub.
    animations_config
        .export
        .exclude
        .push("ladybird_animations_document_is_active".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_target_facts".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_note_rendering_trace_event".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_set_needs_animated_style_update".to_string());
    animations_config
        .export
        .exclude
        .push("web_animation_perform_host_effect".to_string());
    for name in [
        "web_animation_in_execution_context",
        "web_animation_keep_alive_in",
        "web_animation_with_root_vector",
        "web_dom_element_ensure_animations",
    ] {
        animations_config.export.exclude.push(name.to_string());
    }
    // The host defines what the timelines associated with a document ask of it.
    for name in [
        "web_animation_document_animations",
        "web_animation_document_clock",
        "web_animation_prepare_to_take_frame_in",
        "web_animation_find_scroll_timeline_boxes",
        "web_animation_scroll_timeline_source",
    ] {
        animations_config.export.exclude.push(name.to_string());
    }
    // The timing the host publishes of an effect it samples, an effect it samples, and the source of a scroll timeline
    // the host is asked about, which no function here takes.
    animations_config.export.include.extend(
        [
            "EffectTimingSnapshot",
            "FfiTargetFacts",
            "FfiScrollTimelineSource",
            "FfiDocumentClock",
            "FfiScrollTimelineBoxes",
        ]
        .map(String::from),
    );
    let animation_timing_dir = manifest_dir.join("../../LibCompositing/Rust/src/animation_timing");
    rerun_if_changed_recursively(&animation_timing_dir);
    generate_ffi_header(
        animations_config,
        &[
            animation_timing_dir.join("time_value.rs"),
            animation_timing_dir.join("effect_timing.rs"),
            animation_timing_dir.join("playback.rs"),
            manifest_dir.join("src/animations/animation.rs"),
            manifest_dir.join("src/animations/animation_effect.rs"),
            manifest_dir.join("src/animations/effect.rs"),
            manifest_dir.join("src/animations/compositor_update.rs"),
            manifest_dir.join("src/animations/document_animations.rs"),
            manifest_dir.join("src/animations/element_animations.rs"),
            manifest_dir.join("src/animations/ffi.rs"),
            manifest_dir.join("src/animations/host_effects.rs"),
            manifest_dir.join("src/animations/host_timing.rs"),
            manifest_dir.join("src/animations/css_events.rs"),
            manifest_dir.join("src/animations/keyframes.rs"),
            manifest_dir.join("src/animations/pending_animation_events.rs"),
            manifest_dir.join("src/animations/rendering_update.rs"),
            manifest_dir.join("src/animations/snapshot.rs"),
            manifest_dir.join("src/animations/throttling.rs"),
            manifest_dir.join("src/animations/timeline.rs"),
            manifest_dir.join("src/animations/timeline_host.rs"),
            manifest_dir.join("src/animations/transitions.rs"),
            parser_dir.join("src/css/ffi_support.rs"),
        ],
        out_dir,
        Path::new("Animations/RustFFI.h"),
    );

    // What C++ calls of the connection to the compositor and of the render clock - namespace Web::Compositor::RustFFI.
    let mut compositor_config = base_config.clone();
    compositor_config.namespaces = Some(vec!["Web".to_string(), "Compositor".to_string(), "RustFFI".to_string()]);
    expose_shared_abi_types_as_cpp_types(&mut compositor_config);
    expose_compositor_connection_as_cpp_type(&mut compositor_config);
    for (rust_name, cpp_name) in [
        ("Span", "AK::ReadonlySpan"),
        ("FfiTransportHandle", "LadybirdIPCTransportHandle"),
        ("DocumentHost", "Web::Layout::RustFFI::DocumentHost"),
    ] {
        compositor_config
            .export
            .rename
            .insert(rust_name.to_string(), cpp_name.to_string());
        compositor_config.export.exclude.push(rust_name.to_string());
    }
    compositor_config.includes.extend(
        [
            "AK/Span.h",
            "LibIPC/TransportHandleFFI.h",
            "LibWeb/Layout/LayoutRustFFI.h",
        ]
        .map(String::from),
    );
    generate_ffi_header(
        compositor_config,
        &[
            manifest_dir.join("src/compositor/active_video_sink.rs"),
            manifest_dir.join("src/compositor/ffi.rs"),
            manifest_dir.join("src/compositor/ffi_for_testing.rs"),
            manifest_dir.join("src/render_state/clock/render_clock.rs"),
        ],
        out_dir,
        Path::new("Compositor/CompositorRustFFI.h"),
    );

    // Layout engine header - namespace Web::Layout::RustFFI, layered on the tree-builder
    // header.
    let mut layout_config = base_config;
    layout_config.namespaces = Some(vec!["Web".to_string(), "Layout".to_string(), "RustFFI".to_string()]);
    layout_config.export.exclude = vec![
        "rust_calc_root_from_calculated".to_string(),
        "rust_calc_external_resolutions".to_string(),
        "rust_calc_external_resolutions_release".to_string(),
    ];
    expose_css_pixel_types_as_web_types(&mut layout_config);
    expose_shared_abi_types_as_cpp_types(&mut layout_config);
    expose_compositing_types_as_cpp_types(&mut layout_config);
    layout_config
        .includes
        .push("LibWeb/Layout/TreeBuilderRustFFI.h".to_string());
    expose_compositor_connection_as_cpp_type(&mut layout_config);
    // A compositor animation carries its effect's timing as the animations header describes it.
    layout_config.export.exclude.push("AnimationEffectTiming".to_string());
    layout_config.export.rename.insert(
        "AnimationEffectTiming".to_string(),
        "Web::Animations::RustFFI::AnimationEffectTiming".to_string(),
    );
    layout_config.includes.push("LibWeb/Animations/RustFFI.h".to_string());
    // The render clock's plan takes the scroll timelines it follows as the animations header declares them.
    layout_config.export.exclude.push("TimelineCell".to_string());
    layout_config.export.rename.insert(
        "TimelineCell".to_string(),
        "Web::Animations::RustFFI::TimelineCell".to_string(),
    );
    // A compositor animation effect state is opaque to C++, which holds it by pointer, and so is the paint server an
    // SVG paint resource callback fills.
    for name in ["CompositorAnimationEffectState", "PublishedSvgPaintServer"] {
        layout_config.export.rename.insert(name.to_string(), "void".to_string());
        layout_config.export.exclude.push(name.to_string());
    }
    // The host fills in a compositor animation request, and the host its keyframes resolve with, as the animation
    // records ask it to, which no function here takes.
    layout_config
        .export
        .include
        .extend(["FfiCompositorAnimationRequest", "FfiCompositorAnimationHost"].map(String::from));
    // The render clock's hover takes the link of its page and those of its document as the DOM header declares them.
    for name in ["PageHoverLink", "DocumentHoverLinks"] {
        layout_config
            .export
            .rename
            .insert(name.to_string(), format!("Web::DOM::RustFFI::{name}"));
    }
    layout_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::DOM::RustFFI { struct PageHoverLink; struct DocumentHoverLinks; }");
    // Resnap selection reads the focused node and the targeted element, which C++ hands over as the cells it
    // allocates.
    for (name, cpp_name) in [
        ("NodeCell", "Web::DOM::Node"),
        ("EntryNode", "Web::DOM::Node const*"),
        ("EntryHost", "Web::Layout::RustFFI::DocumentHost const*"),
        ("LentNode", "Web::DOM::Node"),
    ] {
        layout_config.export.exclude.push(name.to_string());
        layout_config
            .export
            .rename
            .insert(name.to_string(), cpp_name.to_string());
    }
    // A shape element whose geometry the DOM measures crosses as the cell C++ allocates it.
    layout_config.includes.push("LibGC/Ptr.h".to_string());
    layout_config.export.exclude.push("NodeRef".to_string());
    layout_config
        .export
        .rename
        .insert("NodeRef".to_string(), "GC::Ref<Web::DOM::Node>".to_string());
    layout_config.export.exclude.push("RawNodeRef".to_string());
    layout_config
        .export
        .rename
        .insert("RawNodeRef".to_string(), "Web::DOM::Node*".to_string());
    layout_config.export.exclude.push("NullableNodeRef".to_string());
    layout_config
        .export
        .rename
        .insert("NullableNodeRef".to_string(), "GC::Ptr<Web::DOM::Node>".to_string());
    // The line content of a text geometry source is opaque to C++, which holds it by pointer.
    layout_config
        .after_includes
        .get_or_insert_with(String::new)
        .push_str("\nnamespace Web::Layout::RustFFI { struct InlineContent; }");
    // The effects whose descriptions and samples cross here are named by their identities.
    declare_animation_effect_id_of_animations_header(&mut layout_config);
    // The style an SVG element held before its references are published is named by its groups.
    declare_style_record_groups_of_computed_values_header(&mut layout_config);
    generate_ffi_header(
        layout_config,
        &[
            manifest_dir.join("src/layout/used_values.rs"),
            manifest_dir.join("src/layout/commit.rs"),
            manifest_dir.join("src/layout/geometry.rs"),
            manifest_dir.join("src/layout/style_values.rs"),
            manifest_dir.join("src/layout/node_facts.rs"),
            parser_dir.join("src/css/computed_value_types.rs"),
            manifest_dir.join("src/css/computed_value_types.rs"),
            parser_dir.join("src/css/display.rs"),
            manifest_dir.join("src/layout/formatting_context.rs"),
            manifest_dir.join("src/layout/layout_changes.rs"),
            manifest_dir.join("src/layout/generated_image.rs"),
            manifest_dir.join("src/layout/style_images.rs"),
            manifest_dir.join("src/layout/paint_timing.rs"),
            manifest_dir.join("src/layout/viewport_propagation.rs"),
            manifest_dir.join("src/layout/update_layout.rs"),
            manifest_dir.join("src/layout/update_layout/main_thread_entries.rs"),
            manifest_dir.join("src/layout/flex_formatting_context.rs"),
            manifest_dir.join("src/layout/grid_formatting_context.rs"),
            manifest_dir.join("src/layout/svg_formatting_context.rs"),
            manifest_dir.join("src/layout/math_formatting_context.rs"),
            manifest_dir.join("src/layout/table_formatting_context.rs"),
            manifest_dir.join("src/layout/inline_formatting_context.rs"),
            manifest_dir.join("src/layout/inline_level_iterator.rs"),
            manifest_dir.join("src/layout/line_builder.rs"),
            manifest_dir.join("src/layout/line_box.rs"),
            manifest_dir.join("src/layout/line_box_fragment.rs"),
            manifest_dir.join("src/painting/paintable_data.rs"),
            manifest_dir.join("src/painting/host/mod.rs"),
            manifest_dir.join("src/painting/host/visual_context.rs"),
            manifest_dir.join("src/painting/host/hit_test.rs"),
            manifest_dir.join("src/painting/host/paint.rs"),
            manifest_dir.join("src/painting/display_list/dump.rs"),
            manifest_dir.join("src/painting/stacking_context/dump.rs"),
            manifest_dir.join("src/painting/layout_tree_dump.rs"),
            manifest_dir.join("src/painting/ffi.rs"),
            manifest_dir.join("src/painting/viewport_mapping.rs"),
            manifest_dir.join("src/render_state/clock.rs"),
            manifest_dir.join("src/render_state/clock/hover.rs"),
            manifest_dir.join("src/layout/script_entries.rs"),
            manifest_dir.join("src/layout/query/inline_cursor.rs"),
            manifest_dir.join("src/painting/paint_changes.rs"),
            manifest_dir.join("src/painting/ffi/main_thread_entries.rs"),
            manifest_dir.join("src/painting/paint_passes.rs"),
            manifest_dir.join("src/painting/presentation.rs"),
            manifest_dir.join("src/painting/vector_image_cache.rs"),
            manifest_dir.join("src/painting/recorded_scrolling.rs"),
            manifest_dir.join("src/painting/rasterize.rs"),
            manifest_dir.join("src/svg/filter.rs"),
            manifest_dir.join("src/svg/geometry.rs"),
            manifest_dir.join("src/svg/animation.rs"),
            manifest_dir.join("src/dom/svg_geometry_element.rs"),
            manifest_dir.join("src/dom/svg_graphics_element.rs"),
            manifest_dir.join("src/svg/paint_servers.rs"),
            manifest_dir.join("src/svg/resources.rs"),
            manifest_dir.join("src/svg/style_references.rs"),
            manifest_dir.join("src/svg/view_box.rs"),
            manifest_dir.join("src/svg/svg_svg_element.rs"),
        ],
        out_dir,
        Path::new("Layout/LayoutRustFFI.h"),
    );

    Ok(())
}
