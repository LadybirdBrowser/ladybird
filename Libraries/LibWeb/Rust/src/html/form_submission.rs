/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Constructing the entry list of a form, picking an encoding for it, and the steps of form submission that follow
//! working out the action, https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm
//!
//! The entries of an entry list hold Files, which the Rust bindings own along with FormData, so an entry list here is
//! a handle to one that lives there, see Bindings/Rust/src/html/form_submission.rs, which the operations that it
//! registers create, append to, clone, serialize and destroy. The values that C++ keeps for input and textarea elements and for
//! form-associated custom elements are read through hooks, as are the target navigable and the navigation itself.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;

use crate::dom::element_core::FORM_CONSTRUCTING_ENTRY_LIST;
use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_FILE_UPLOAD;
use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::element_steps;
use crate::dom::hooks;
use crate::dom::hooks::FaceSubmissionValueKind;
use crate::dom::hooks::FormNavigation;
use crate::dom::hooks::FormPostResource;
use crate::dom::hooks::FormStep;
use crate::dom::hooks::FormString;
use crate::dom::hooks::REQUEST_CONTENT_TYPE_MULTIPART_FORM_DATA;
use crate::dom::hooks::REQUEST_CONTENT_TYPE_TEXT_PLAIN;
use crate::dom::hooks::REQUEST_CONTENT_TYPE_URLENCODED;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::strings::StringField;
use crate::html::button::is_button;
use crate::html::form::FORM_ENCTYPE_FORM_DATA;
use crate::html::form::FORM_ENCTYPE_TEXT_PLAIN;
use crate::html::form::FORM_ENCTYPE_URLENCODED;
use crate::html::form::FORM_METHOD_GET;
use crate::html::form::as_element;
use crate::html::form::collect_submittable_elements;
use crate::html::form::has_flag;
use crate::html::form::name_attribute;
use crate::html::form::set_flag;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_controls::is_submit_button;
use crate::html::form_owner::form_owner;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::option;
use crate::html::option::first_ancestor_of_class;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::html::select::for_each_option;
use crate::stage::MainThread;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

/// How the Rust bindings serialize an entry list, see EntryListOps::serialize.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryListSerialization {
    /// The result of running the application/x-www-form-urlencoded serializer with the list of name-value pairs that
    /// the entry list converts to and the encoding.
    UrlEncoded,
    /// The result of running the multipart/form-data encoding algorithm with the entry list and the encoding, with the
    /// multipart/form-data boundary string that it generates.
    MultipartFormData,
    /// The result of encoding with the encoding the result of running the text/plain encoding algorithm with the list
    /// of name-value pairs that the entry list converts to.
    TextPlain,
    /// The result of running UTF-8 percent-encode with the default encode set on the result of running the text/plain
    /// encoding algorithm with the list of name-value pairs that the entry list converts to.
    TextPlainPercentEncoded,
}

/// See [`EntryListOps::serialize`].
pub type SerializeEntryList = unsafe fn(
    list: NonNull<c_void>,
    form: &NodeCell,
    serialization: EntryListSerialization,
    encoding: &Utf16String,
) -> Option<(Vec<u8>, String)>;

/// What the Rust bindings do with the entry lists they keep, see the module documentation. Each list is the handle
/// that `create` or `clone` returns, which `destroy` destroys, unless the caller hands it over.
pub struct EntryListOps {
    /// A new empty entry list, for the construction of an entry list for the form.
    pub create: fn(form: &NodeCell) -> NonNull<c_void>,
    /// Destroys the list.
    pub destroy: unsafe fn(list: NonNull<c_void>),
    /// Creates an entry with the name and the string value, and appends it to the list.
    pub append_string: unsafe fn(list: NonNull<c_void>, name: &Utf16String, value: &Utf16String),
    /// Creates an entry with the name and the File whose cell starts at `file`, and appends it to the list.
    pub append_file: unsafe fn(list: NonNull<c_void>, name: &Utf16String, file: NonNull<c_void>),
    /// Creates an entry with the name and a new File object with an empty name, application/octet-stream as type, and
    /// an empty body, and appends it to the list.
    pub append_empty_file: unsafe fn(list: NonNull<c_void>, name: &Utf16String),
    /// The cell of the FormData object that the list is associated with.
    pub form_data: unsafe fn(list: NonNull<c_void>) -> NonNull<c_void>,
    /// A clone of the list.
    pub clone: unsafe fn(list: NonNull<c_void>) -> NonNull<c_void>,
    /// The list serialized as the serialization says, with the encoding, and the multipart/form-data boundary string,
    /// which is empty for any other serialization. None if a file that the list holds, which only multipart/form-data
    /// reads, cannot be read for the form's document.
    pub serialize: SerializeEntryList,
    /// The name of the encoding that the label gets, or of its output encoding where `output` is true, or none where
    /// it gets no encoding.
    /// https://encoding.spec.whatwg.org/#concept-encoding-get
    /// https://encoding.spec.whatwg.org/#get-an-output-encoding
    pub get_an_encoding: fn(label: &Utf16String, output: bool) -> Option<Utf16String>,
}

/// The registered operations, which the Rust bindings set once, before any form exists, and never change after that.
#[repr(transparent)]
struct RegisteredOps(UnsafeCell<Option<&'static EntryListOps>>);

// SAFETY: The table is set once, before any form exists, and only the main thread, which constructs every entry list,
//         reads it.
unsafe impl Sync for RegisteredOps {}

static OPS: RegisteredOps = RegisteredOps(UnsafeCell::new(None));

fn ops() -> &'static EntryListOps {
    // SAFETY: Nothing writes the table after the first form exists, see RegisteredOps.
    unsafe { *OPS.0.get() }.expect("the entry list operations are registered before any form exists")
}

/// Registers what the Rust bindings do with the entry lists they keep.
///
/// # Safety
///
/// No form may exist yet, and the call must be made on the main thread, before any other thread starts.
pub unsafe fn register_entry_list_ops(table: &'static EntryListOps) {
    // SAFETY: Guaranteed by the caller.
    unsafe { *OPS.0.get() = Some(table) };
}

/// An entry list, which the Rust bindings keep, see the module documentation.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#entry-list
pub(crate) struct EntryList(NonNull<c_void>);

impl EntryList {
    fn new(form: NodeRef) -> Self {
        Self((ops().create)(form.cell()))
    }

    /// Creates an entry with `name` and `value`, and appends it to the list.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#create-an-entry
    fn append_string(&self, name: &Utf16String, value: &Utf16String) {
        // SAFETY: The list is live.
        unsafe { (ops().append_string)(self.0, name, value) }
    }

    /// Creates an entry with `name` and the File whose cell is `file`, and appends it to the list.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#create-an-entry
    fn append_file(&self, name: &Utf16String, file: NonNull<c_void>) {
        // SAFETY: The list is live, and the caller passes a live File.
        unsafe { (ops().append_file)(self.0, name, file) }
    }

    /// Creates an entry with `name` and a new File object with an empty name, application/octet-stream as type, and an
    /// empty body, and appends it to the list.
    fn append_empty_file(&self, name: &Utf16String) {
        // SAFETY: The list is live.
        unsafe { (ops().append_empty_file)(self.0, name) }
    }

    /// The cell of the FormData object that the list is associated with.
    fn form_data(&self) -> NonNull<c_void> {
        // SAFETY: The list is live.
        unsafe { (ops().form_data)(self.0) }
    }

    /// A clone of the list.
    fn clone_list(&self) -> Self {
        // SAFETY: The list is live.
        Self(unsafe { (ops().clone)(self.0) })
    }

    /// The list serialized as `serialization` says, with `encoding`, and the multipart/form-data boundary string, which
    /// is empty for any other serialization. None if a file that the list holds cannot be read for `form`'s document.
    fn serialize(
        &self,
        form: &NodeRef,
        serialization: EntryListSerialization,
        encoding: &Utf16String,
    ) -> Option<(Vec<u8>, String)> {
        // SAFETY: The list is live.
        unsafe { (ops().serialize)(self.0, form.cell(), serialization, encoding) }
    }

    /// The list serialized as `serialization` says, which reads no file, with `encoding`.
    fn serialize_without_files(
        &self,
        form: &NodeRef,
        serialization: EntryListSerialization,
        encoding: &Utf16String,
    ) -> Vec<u8> {
        let (bytes, _) = self
            .serialize(form, serialization, encoding)
            .expect("only multipart/form-data reads the files of a list");
        bytes
    }

    /// The list, as a pointer that the caller hands over to C++ or to the Rust bindings.
    pub(crate) fn into_raw(self) -> NonNull<c_void> {
        let list = self.0;
        core::mem::forget(self);
        list
    }
}

impl Drop for EntryList {
    fn drop(&mut self) {
        // SAFETY: The list owns the handle.
        unsafe { (ops().destroy)(self.0) }
    }
}

/// The type attribute state of `element`, if it is an input element.
fn input_type_state(element: NodeRef) -> Option<u8> {
    (element.class_id() == NodeClassId::HTMLInputElement).then(|| {
        element
            .element_core()
            .expect("an input element is an element")
            .class_state()
    })
}

/// The string of the code units of `prefix` followed by `suffix`.
fn concatenate(prefix: &Utf16String, suffix: &str) -> Utf16String {
    let mut code_units = prefix.to_utf16().into_owned();
    code_units.extend(suffix.encode_utf16());
    Utf16String::from_utf16(&code_units)
}

/// The value of the attribute of `element` whose qualified name is `name`, where it is present and not the empty
/// string.
fn non_empty_attribute(main_thread: &MainThread<'_>, element: NodeRef, name: &str) -> Option<Utf16String> {
    attribute(as_element(main_thread, element), name)
        .filter(|value| !value.is_empty())
        .map(StringField::to_utf16_string)
}

/// Whether `element` is an auto-directionality form-associated element.
/// https://html.spec.whatwg.org/multipage/dom.html#auto-directionality-form-associated-elements
fn is_auto_directionality_form_associated_element(element: NodeRef) -> bool {
    // The auto-directionality form-associated elements are:
    // - input elements whose type attribute is in the Hidden, Text, Search, Telephone, URL, Email, Password, Submit
    //   Button, Reset Button, or Button state, and
    // - textarea elements.
    element.class_id() == NodeClassId::HTMLTextAreaElement
        || matches!(
            input_type_state(element),
            Some(
                INPUT_TYPE_STATE_HIDDEN
                    | INPUT_TYPE_STATE_TEXT
                    | INPUT_TYPE_STATE_SEARCH
                    | INPUT_TYPE_STATE_TELEPHONE
                    | INPUT_TYPE_STATE_URL
                    | INPUT_TYPE_STATE_EMAIL
                    | INPUT_TYPE_STATE_PASSWORD
                    | INPUT_TYPE_STATE_SUBMIT_BUTTON
                    | INPUT_TYPE_STATE_RESET_BUTTON
                    | INPUT_TYPE_STATE_BUTTON
            )
        )
}

/// The value of `element`, a form control.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
fn value_of(main_thread: &mut MainThread<'_>, element: NodeRef) -> Utf16String {
    if let Some(form_value) = element_steps::form_value(element.class_id()) {
        return form_value(main_thread, element).unwrap_or_default();
    }
    hooks::form_string(main_thread, element, FormString::Value).unwrap_or_default()
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-the-form-data-set
pub(crate) fn construct_entry_list(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    submitter: Option<NodeRef>,
    encoding: Option<&Utf16String>,
) -> Option<EntryList> {
    // 1. If form's constructing entry list is true, then return null.
    if has_flag(form, FORM_CONSTRUCTING_ENTRY_LIST) {
        return None;
    }

    // 2. Set form's constructing entry list to true.
    set_flag(form, FORM_CONSTRUCTING_ENTRY_LIST, true);

    // 4. Let entry list be a new empty entry list.
    // NB: Step 3 is taken below, with the list that keeps the controls alive.
    let entry_list = EntryList::new(form);

    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|controls| {
            // 3. Let controls be a list of all the submittable elements whose form owner is form, in tree order.
            collect_submittable_elements(form, controls);

            // 5. For each element field in controls, in tree order:
            for index in 0..controls.len() {
                append_entries_of_field(main_thread, controls.get(index), submitter, encoding, &entry_list);
            }
        });
    }

    // 6. Let form data be a new FormData object associated with entry list.
    // NB: The entry list is the one it is associated with, see the module documentation.
    let form_data = entry_list.form_data();

    // 7. Fire an event named formdata at form using FormDataEvent, with the formData attribute initialized to form data
    //    and the bubbles attribute initialized to true.
    hooks::fire_formdata_event(main_thread, form, form_data);

    // 8. Set form's constructing entry list to false.
    set_flag(form, FORM_CONSTRUCTING_ENTRY_LIST, false);

    // 9. Return a clone of entry list.
    Some(entry_list.clone_list())
}

/// The substeps of step 5 of constructing the entry list, for `field`.
fn append_entries_of_field(
    main_thread: &mut MainThread<'_>,
    field: NodeRef,
    submitter: Option<NodeRef>,
    encoding: Option<&Utf16String>,
    entry_list: &EntryList,
) {
    let input_type = input_type_state(field);

    // 1. If any of the following is true, then continue:
    //    - The field element has a datalist element ancestor.
    //    - The field element is disabled.
    //    - The field element is a button but it is not submitter.
    //    - The field element is an input element whose type attribute is in the Checkbox state and whose checkedness
    //      is false.
    //    - The field element is an input element whose type attribute is in the Radio Button state and whose
    //      checkedness is false.
    if first_ancestor_of_class(field, NodeClassId::HTMLDataListElement).is_some()
        || is_disabled_form_control(main_thread, field)
        || (is_button(field) && Some(field) != submitter)
        || (matches!(
            input_type,
            Some(INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON)
        ) && !hooks::form_step(main_thread, field, FormStep::Checkedness, None, false))
    {
        return;
    }

    // 2. If the field element is an input element whose type attribute is in the Image Button state, then:
    if input_type == Some(INPUT_TYPE_STATE_IMAGE_BUTTON) {
        // 1. If the field element is not submitter, then continue.
        if Some(field) != submitter {
            return;
        }

        // 2. If the field element has a name attribute specified and its value is not the empty string, let name be
        //    that value followed by U+002E (.). Otherwise, let name be the empty string.
        let name = non_empty_attribute(main_thread, field, "name")
            .map_or_else(Utf16String::default, |name| concatenate(&name, "."));

        // 3. Let namex be the concatenation of name and U+0078 (x).
        let name_x = concatenate(&name, "x");

        // 4. Let namey be the concatenation of name and U+0079 (y).
        let name_y = concatenate(&name, "y");

        // 5. Let (x, y) be the selected coordinate.
        let (x, y) = crate::html::input_extras::selected_coordinate(field);
        let x = Utf16String::from_ascii(x.to_string().as_bytes());
        let y = Utf16String::from_ascii(y.to_string().as_bytes());

        // 6. Create an entry with namex and x, and append it to entry list.
        entry_list.append_string(&name_x, &x);

        // 7. Create an entry with namey and y, and append it to entry list.
        entry_list.append_string(&name_y, &y);

        // 8. Continue.
        return;
    }

    // 3. If the field is a form-associated custom element, then perform the entry construction algorithm given field
    //    and entry list, then continue.
    if is_form_associated_custom_element(field) {
        construct_face_entry(main_thread, field, entry_list);
        return;
    }

    // 4. If either the field element does not have a name attribute specified, or its name attribute's value is the
    //    empty string, then continue.
    // 5. Let name be the value of the field element's name attribute.
    let Some(name) = name_attribute(main_thread, field)
        .filter(|name| !name.is_empty())
        .map(StringField::to_utf16_string)
    else {
        return;
    };

    // 6. If the field element is a select element, then for each option element in the select element's list of
    //    options whose selectedness is true and that is not disabled, create an entry with name and the value of the
    //    option element, and append it to entry list.
    if field.class_id() == NodeClassId::HTMLSelectElement {
        for_each_option(field, |option| {
            if option::selectedness(option) && !option::is_disabled(main_thread, option) {
                entry_list.append_string(&name, &option::value(main_thread, option));
            }
            true
        });
    }
    // 7. Otherwise, if the field element is an input element whose type attribute is in the Checkbox state or the Radio
    //    Button state, then:
    else if matches!(
        input_type,
        Some(INPUT_TYPE_STATE_CHECKBOX | INPUT_TYPE_STATE_RADIO_BUTTON)
    ) {
        // 1. If the field element has a value attribute specified, then let value be the value of that attribute;
        //    otherwise, let value be the string "on".
        let value = attribute(as_element(main_thread, field), "value")
            .map_or_else(|| Utf16String::from_ascii(b"on"), StringField::to_utf16_string);

        // 2. Create an entry with name and value, and append it to entry list.
        entry_list.append_string(&name, &value);
    }
    // 8. Otherwise, if the field element is an input element whose type attribute is in the File Upload state, then:
    else if input_type == Some(INPUT_TYPE_STATE_FILE_UPLOAD) {
        let selected_files = hooks::selected_files(main_thread, field);

        // 1. If there are no selected files, then create an entry with name and a new File object with an empty name,
        //    application/octet-stream as type, and an empty body, and append it to entry list.
        if selected_files.is_empty() {
            entry_list.append_empty_file(&name);
        }
        // 2. Otherwise, for each file in selected files, create an entry with name and a File object representing the
        //    file, and append it to entry list.
        else {
            for file in selected_files {
                entry_list.append_file(&name, file);
            }
        }
    }
    // 9. Otherwise, if the field element is an input element whose type attribute is in the Hidden state and name is
    //    an ASCII case-insensitive match for "_charset_":
    else if input_type == Some(INPUT_TYPE_STATE_HIDDEN) && equals_ignoring_case(name.as_units(), "_charset_") {
        // 1. Let charset be the name of encoding if encoding is given, and "UTF-8" otherwise.
        let charset = encoding.cloned().unwrap_or_else(|| Utf16String::from_ascii(b"UTF-8"));

        // 2. Create an entry with name and charset, and append it to entry list.
        entry_list.append_string(&name, &charset);
    }
    // 10. Otherwise, create an entry with name and the value of the field element, and append it to entry list.
    else {
        let value = value_of(main_thread, field);
        entry_list.append_string(&name, &value);
    }

    // 11. If the element has a dirname attribute, that attribute's value is not the empty string, and the element is an
    //     auto-directionality form-associated element:
    if is_auto_directionality_form_associated_element(field)
        && let Some(dirname) = non_empty_attribute(main_thread, field, "dirname")
    {
        // 1. Let dirname be the value of the element's dirname attribute.

        // 2. Let dir be the string "ltr" if the directionality of the element is 'ltr', and "rtl" otherwise (i.e., when
        //    the directionality of the element is 'rtl').
        let dir = if hooks::form_step(main_thread, field, FormStep::HasLtrDirectionality, None, false) {
            Utf16String::from_ascii(b"ltr")
        } else {
            Utf16String::from_ascii(b"rtl")
        };

        // 3. Create an entry with dirname and dir, and append it to entry list.
        entry_list.append_string(&dirname, &dir);
    }
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-entry-construction
fn construct_face_entry(main_thread: &mut MainThread<'_>, element: NodeRef, entry_list: &EntryList) {
    // 1. If element's submission value is a list of entries, then append each item of element's submission value to
    //    entry list, and return.
    // NOTE: In this case, user agent does not refer to the name content attribute value. An implementation of
    //       form-associated custom element is responsible to decide names of entries. They can be the name content
    //       attribute value, they can be strings based on the name content attribute value, or they can be unrelated
    //       to the name content attribute.
    // NB: C++ appends the entries of such a submission value as it reads it.
    let submission_value = hooks::face_submission_value(main_thread, element, entry_list.0);
    // SAFETY: C++ hands over the string of a string submission value.
    let string = (submission_value.kind == FaceSubmissionValueKind::String)
        .then(|| unsafe { Utf16String::from_raw_owned(submission_value.string) });
    if submission_value.kind == FaceSubmissionValueKind::Entries {
        return;
    }

    // 2. If the element does not have a name attribute specified, or its name attribute's value is the empty string,
    //    then return.
    let Some(name) = name_attribute(main_thread, element)
        .filter(|name| !name.is_empty())
        .map(StringField::to_utf16_string)
    else {
        return;
    };

    // 3. If the element's submission value is not null, create an entry with the name attribute value and the
    //    submission value, and append it to entry list.
    match submission_value.kind {
        FaceSubmissionValueKind::File => entry_list.append_file(
            &name,
            NonNull::new(submission_value.file).expect("C++ lends the File of a file submission value"),
        ),
        FaceSubmissionValueKind::String => entry_list.append_string(&name, &string.unwrap_or_default()),
        FaceSubmissionValueKind::Null | FaceSubmissionValueKind::Entries => {}
    }
}

/// The name of the encoding that `label` gets, or of its output encoding where `output` is true, or none where it gets
/// no encoding.
/// https://encoding.spec.whatwg.org/#concept-encoding-get
/// https://encoding.spec.whatwg.org/#get-an-output-encoding
fn get_an_encoding(label: &Utf16String, output: bool) -> Option<Utf16String> {
    (ops().get_an_encoding)(label, output)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#picking-an-encoding-for-the-form
pub(crate) fn pick_an_encoding(main_thread: &mut MainThread<'_>, form: NodeRef) -> Utf16String {
    let utf_8 = || Utf16String::from_ascii(b"UTF-8");

    // 1. Let encoding be the document's character encoding.
    let encoding = hooks::form_string(main_thread, form.document(), FormString::DocumentEncoding).unwrap_or_else(utf_8);

    // 2. If the form element has an accept-charset attribute, set encoding to the return value of running these
    //    substeps:
    if let Some(input) = attribute(as_element(main_thread, form), "accept-charset") {
        // 1. Let input be the value of the form element's accept-charset attribute.
        let input = input.to_utf16_string();
        let input = input.to_utf16();

        // 2. Let candidate encoding labels be the result of splitting input on ASCII whitespace.
        // 3. Let candidate encodings be an empty list of character encodings.
        // 4. For each token in candidate encoding labels in turn (in the order in which they were found in input), get
        //    an encoding for the token and, if this does not result in failure, append the encoding to candidate
        //    encodings.
        // 5. If candidate encodings is empty, return UTF-8.
        // 6. Return the first encoding in candidate encodings.
        // NB: The first encoding that a token gets is the result, so the tokens after it are left alone.
        return input
            .split(|&unit| is_ascii_whitespace(unit))
            .filter(|token| !token.is_empty())
            .find_map(|token| get_an_encoding(&Utf16String::from_utf16(token), false))
            .unwrap_or_else(utf_8);
    }

    // 3. Return the result of getting an output encoding from encoding.
    get_an_encoding(&encoding, true).unwrap_or_else(utf_8)
}

/// Whether the link types of `form` include `link_type`.
/// https://html.spec.whatwg.org/multipage/links.html#linkTypes
fn link_types_include(main_thread: &MainThread<'_>, form: NodeRef, link_type: &str) -> bool {
    let Some(rel) = attribute(as_element(main_thread, form), "rel") else {
        return false;
    };
    rel.to_utf16_string()
        .to_utf16()
        .split(|&unit| is_ascii_whitespace(unit))
        .any(|token| {
            token.len() == link_type.len()
                && token
                    .iter()
                    .zip(link_type.bytes())
                    .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
        })
}

/// The steps of the form submission algorithm that follow working out the action, and the behaviors that they jump to.
struct Submission<'a> {
    form: NodeRef,
    submitter: NodeRef,
    entry_list: EntryList,
    encoding: &'a Utf16String,
    target_navigable: NonNull<c_void>,
    replace: bool,
    user_involvement: u8,
}

/// Takes the steps of submitting `form`, whose node document was `form_document` as submission started, from
/// `submitter`, with `entry_list`, `method` and `encoding`, that follow working out `action`, with userInvolvement set
/// to `user_involvement`.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-form-submit
#[allow(clippy::too_many_arguments, reason = "the arguments are the variables of the steps")]
pub(crate) fn submit_entry_list(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    form_document: NodeRef,
    submitter: NodeRef,
    entry_list: EntryList,
    action: &Utf16String,
    method: u8,
    encoding_type: u8,
    encoding: &Utf16String,
    user_involvement: u8,
) {
    // 14. Let parsed action be the result of encoding-parsing a URL given action, relative to submitter's node
    //     document.
    // 15. If parsed action is failure, then return.
    let Some(parsed_action) = hooks::encoding_parse_url(main_thread, submitter, action) else {
        return;
    };

    // 16. Let scheme be the scheme of parsed action.
    let scheme = parsed_action.scheme().to_owned();

    // 17. Let enctype be the submitter element's enctype.
    // NB: The caller passes it as encoding_type.

    // 18. Let formTarget be null.
    // 19. If the submitter element is a submit button and it has a formtarget attribute, then set formTarget to the
    //     formtarget attribute value.
    let form_target = is_submit_button(main_thread, submitter)
        .then(|| attribute(as_element(main_thread, submitter), "formtarget").map(StringField::to_utf16_string))
        .flatten();

    // 20. Let target be the result of getting an element's target given submitter's form owner and formTarget.
    // 21. Let noopener be the result of getting an element's noopener with form, parsed action, and target.
    // 22. Let targetNavigable be the first return value of applying the rules for choosing a navigable given target,
    //     form's node navigable, and noopener.
    // 23. If targetNavigable is null, then return.
    // NB: C++ takes steps 20 to 22.
    let Some((target_navigable, active_document_is_form_document)) =
        hooks::choose_a_navigable_for_form(main_thread, form, form_document, form_target.as_ref(), &parsed_action)
    else {
        return;
    };

    // 24. Let historyHandling be "auto".
    // 25. If form document equals targetNavigable's active document, and form document has not yet completely loaded,
    //     then set historyHandling to "replace".
    let replace = active_document_is_form_document
        && !hooks::form_step(main_thread, form_document, FormStep::IsCompletelyLoaded, None, false);

    let submission = Submission {
        form,
        submitter,
        entry_list,
        encoding,
        target_navigable,
        replace,
        user_involvement,
    };

    // 26. Select the appropriate row in the table below based on scheme as given by the first cell of each row. Then,
    //     select the appropriate cell on that row based on method as given in the first cell of each column. Then,
    //     jump to the steps named in that cell and defined below the table.
    //
    //            | GET               | POST
    // ------------------------------------------------------
    // http       | Mutate action URL | Submit as entity body
    // https      | Mutate action URL | Submit as entity body
    // ftp        | Get action URL    | Get action URL
    // javascript | Get action URL    | Get action URL
    // data       | Mutate action URL | Get action URL
    // mailto     | Mail with headers | Mail as body
    //
    //     If scheme is not one of those listed in this table, then the behavior is not defined by this specification.
    //     User agents should, in the absence of another specification defining this, act in a manner analogous to
    //     that defined in this specification for similar schemes.
    // AD-HOC: In accordance with the above paragraph, we implement file:// submission URLs the same as data: URLs.
    let is_get = method == FORM_METHOD_GET;
    match scheme.as_str() {
        "http" | "https" if is_get => submission.mutate_action_url(main_thread, parsed_action),
        "http" | "https" => submission.submit_as_entity_body(main_thread, parsed_action, encoding_type),
        "ftp" | "javascript" => submission.get_action_url(main_thread, parsed_action),
        "data" | "file" if is_get => submission.mutate_action_url(main_thread, parsed_action),
        "data" | "file" => submission.get_action_url(main_thread, parsed_action),
        "mailto" if is_get => submission.mail_with_headers(main_thread, parsed_action),
        "mailto" => submission.mail_as_body(main_thread, parsed_action, encoding_type),
        _ => {}
    }
}

impl Submission<'_> {
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-mutate-action
    fn mutate_action_url(self, main_thread: &mut MainThread<'_>, mut parsed_action: liburl_rust::Url) {
        // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
        // 2. Let query be the result of running the application/x-www-form-urlencoded serializer with pairs and
        //    encoding.
        let query =
            self.entry_list
                .serialize_without_files(&self.form, EntryListSerialization::UrlEncoded, self.encoding);
        let query = String::from_utf8(query).expect("the serializer returns an ASCII string");

        // 3. Set parsed action's query component to query.
        parsed_action.set_query(Some(&query));

        // 4. Plan to navigate to parsed action.
        self.plan_to_navigate(main_thread, &parsed_action, None);
    }

    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-body
    fn submit_as_entity_body(
        self,
        main_thread: &mut MainThread<'_>,
        parsed_action: liburl_rust::Url,
        encoding_type: u8,
    ) {
        // 1. Assert: method is POST.

        // 2. Switch on enctype:
        let (serialization, request_content_type) = match encoding_type {
            // -> application/x-www-form-urlencoded
            //    1. Let pairs be the result of converting to a list of name-value pairs with entry list.
            //    2. Let body be the result of running the application/x-www-form-urlencoded serializer with pairs and
            //       encoding.
            //    3. Set body to the result of encoding body.
            //    4. Let mimeType be `application/x-www-form-urlencoded`.
            FORM_ENCTYPE_URLENCODED => (EntryListSerialization::UrlEncoded, REQUEST_CONTENT_TYPE_URLENCODED),
            // -> multipart/form-data
            //    1. Let body be the result of running the multipart/form-data encoding algorithm with entry list and
            //       encoding.
            //    2. Let mimeType be the isomorphic encoding of the concatenation of "multipart/form-data; boundary=" and
            //       the multipart/form-data boundary string generated by the multipart/form-data encoding algorithm.
            FORM_ENCTYPE_FORM_DATA => (
                EntryListSerialization::MultipartFormData,
                REQUEST_CONTENT_TYPE_MULTIPART_FORM_DATA,
            ),
            // -> text/plain
            //    1. Let pairs be the result of converting to a list of name-value pairs with entry list.
            //    2. Let body be the result of running the text/plain encoding algorithm with pairs.
            //    3. Set body to the result of encoding body using encoding.
            //    4. Let mimeType be `text/plain`.
            FORM_ENCTYPE_TEXT_PLAIN => (EntryListSerialization::TextPlain, REQUEST_CONTENT_TYPE_TEXT_PLAIN),
            _ => unreachable!("the enctype is one of its states"),
        };
        // NB: The multipart/form-data boundary string is the directive of the request content-type.
        // AD-HOC: The spec does not say what happens when a file in the entry list cannot be read, which one that the
        //         user chose can fail to be. The form is not submitted then.
        let Some((body, boundary)) = self.entry_list.serialize(&self.form, serialization, self.encoding) else {
            return;
        };
        let boundary = (!boundary.is_empty()).then(|| Utf16String::from_ascii(boundary.as_bytes()));

        // 3. Plan to navigate to parsed action given a POST resource whose request body is body and request
        //    content-type is mimeType.
        let post_resource = FormPostResource {
            request_body: body.as_ptr(),
            request_body_length: body.len(),
            request_content_type,
            boundary: boundary.as_ref().map_or(0, Utf16String::raw_identity),
        };
        self.plan_to_navigate(main_thread, &parsed_action, Some(&post_resource));
    }

    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-get-action
    fn get_action_url(self, main_thread: &mut MainThread<'_>, parsed_action: liburl_rust::Url) {
        // 1. Plan to navigate to parsed action.
        // NOTE: entry list is discarded.
        self.plan_to_navigate(main_thread, &parsed_action, None);
    }

    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-mailto-headers
    fn mail_with_headers(self, main_thread: &mut MainThread<'_>, mut parsed_action: liburl_rust::Url) {
        // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
        // 2. Let headers be the result of running the application/x-www-form-urlencoded serializer with pairs and
        //    encoding.
        let headers =
            self.entry_list
                .serialize_without_files(&self.form, EntryListSerialization::UrlEncoded, self.encoding);
        let headers = String::from_utf8(headers).expect("the serializer returns an ASCII string");

        // 3. Replace occurrences of U+002B PLUS SIGN characters (+) in headers with the string "%20".
        let headers = headers.replace('+', "%20");

        // 4. Set parsed action's query to headers.
        parsed_action.set_query(Some(&headers));

        // 5. Plan to navigate to parsed action.
        self.plan_to_navigate(main_thread, &parsed_action, None);
    }

    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#submit-mailto-body
    fn mail_as_body(self, main_thread: &mut MainThread<'_>, mut parsed_action: liburl_rust::Url, encoding_type: u8) {
        // 1. Let pairs be the result of converting to a list of name-value pairs with entry list.
        // 2. Switch on enctype:
        let serialization = match encoding_type {
            // -> text/plain
            //    1. Let body be the result of running the text/plain encoding algorithm with pairs.
            //    2. Set body to the result of running UTF-8 percent-encode on body using the default encode set. [URL]
            // NB: The default encode set is the path percent-encode set, https://url.spec.whatwg.org/#default-encode-set
            FORM_ENCTYPE_TEXT_PLAIN => EntryListSerialization::TextPlainPercentEncoded,
            // -> Otherwise
            //    Let body be the result of running the application/x-www-form-urlencoded serializer with pairs and
            //    encoding.
            _ => EntryListSerialization::UrlEncoded,
        };
        let body = self
            .entry_list
            .serialize_without_files(&self.form, serialization, self.encoding);
        let body = String::from_utf8(body).expect("the serializations are ASCII strings");

        // 3. If parsed action's query is null, then set it to the empty string.
        let mut query = parsed_action.query().unwrap_or_default().to_owned();

        // 4. If parsed action's query is not the empty string, then append a single U+0026 AMPERSAND character (&) to
        //    it.
        if !query.is_empty() {
            query.push('&');
        }

        // 5. Append "body=" to parsed action's query.
        query.push_str("body=");

        // 6. Append body to parsed action's query.
        query.push_str(&body);
        parsed_action.set_query(Some(&query));

        // 7. Plan to navigate to parsed action.
        self.plan_to_navigate(main_thread, &parsed_action, None);
    }

    /// Plans to navigate to `url` given `post_resource`.
    /// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#plan-to-navigate
    fn plan_to_navigate(
        self,
        main_thread: &mut MainThread<'_>,
        url: &liburl_rust::Url,
        post_resource: Option<&FormPostResource>,
    ) {
        let form = self.form;

        // 1. Let referrerPolicy be the empty string.
        // 2. If the form element's link types include the noreferrer keyword, then set referrerPolicy to
        //    "no-referrer".
        let no_referrer = link_types_include(main_thread, form, "noreferrer");

        // 3. If the form has a non-null planned navigation, remove it from its task queue.
        let planned_navigation = crate::html::form::planned_navigation(form);
        if planned_navigation != 0 {
            hooks::remove_task(main_thread, planned_navigation);
        }

        // 4. Queue an element task on the DOM manipulation task source given the form element and the following steps:
        //    1. Set the form's planned navigation to null.
        //    2. Navigate targetNavigable to url using the form element's node document, with historyHandling set to
        //       historyHandling, userInvolvement set to userInvolvement, sourceElement set to submitter,
        //       referrerPolicy set to referrerPolicy, documentResource set to postResource, and formDataEntryList set
        //       to entry list.
        // NB: C++ queues the task.
        let rust_url = liburl_rust::RustUrl::from_url(url);
        let navigation = FormNavigation {
            target_navigable: self.target_navigable,
            url: (&raw const rust_url).cast(),
            post_resource: post_resource.map_or(core::ptr::null(), core::ptr::from_ref),
            entry_list: self.entry_list.into_raw(),
            replace: self.replace,
            no_referrer,
            user_involvement: self.user_involvement,
        };
        let task_id = hooks::plan_form_navigation(main_thread, form, &navigation, self.submitter);

        // 5. Set the form's planned navigation to the just-queued task.
        crate::html::form::set_planned_navigation(form, task_id);
    }
}

/// Why the FormData constructor threw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormDataError {
    /// The submitter is not a submit button, a TypeError.
    NotASubmitButton,
    /// The form owner of the submitter is another form, a "NotFoundError" DOMException.
    NotOwnedByForm,
    /// The form is constructing an entry list, an "InvalidStateError" DOMException.
    ConstructingEntryList,
}

/// The entry list that the FormData constructor sets its entry list to, given `form` and `submitter`.
/// https://xhr.spec.whatwg.org/#dom-formdata
pub(crate) fn form_data_entry_list(
    main_thread: &mut MainThread<'_>,
    form: NodeRef,
    submitter: Option<NodeRef>,
) -> Result<EntryList, FormDataError> {
    // 1. If form is given, then:
    //    1. If submitter is non-null, then:
    if let Some(submitter) = submitter {
        // 1. If submitter is not a submit button, then throw a TypeError.
        if !is_submit_button(main_thread, submitter) {
            return Err(FormDataError::NotASubmitButton);
        }

        // 2. If submitter's form owner is not form, then throw a "NotFoundError" DOMException.
        // NB: A submitter without a form owner does not throw, as it never has here.
        if form_owner(submitter).is_some_and(|owner| owner != form) {
            return Err(FormDataError::NotOwnedByForm);
        }
    }

    // 2. Let list be the result of constructing the entry list for form and submitter.
    // 3. If list is null, then throw an "InvalidStateError" DOMException.
    // 4. Set this's entry list to list.
    construct_entry_list(main_thread, form, submitter, None).ok_or(FormDataError::ConstructingEntryList)
}
