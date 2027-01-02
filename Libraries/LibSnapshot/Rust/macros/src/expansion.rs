/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the derive makes of a type. Nothing here needs a compiler, so the tests of libsnapshot_rust have this file as
//! well.

use std::collections::HashSet;

use proc_macro2::{Span, TokenStream, TokenTree};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::spanned::Spanned;
use syn::{
    Attribute, Data, DataEnum, DeriveInput, Error, Expr, Field, Fields, Ident, Index, LitStr, Member, Meta, Path,
};
use syn::{Token, Type, Variant};

#[path = "in_parts.rs"]
pub mod in_parts;

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let info = type_info(input)?;
    if input.attrs.iter().any(is_packed) {
        return Err(Error::new_spanned(
            &input.ident,
            "the fields of a packed type can't be written one by one",
        ));
    }
    match (&input.data, info) {
        (
            Data::Struct(data),
            TypeInfo {
                kind: Some(kind),
                after,
            },
        ) => state_of_kind(input, &kind, after.as_ref(), &data.fields),
        (_, TypeInfo { after: Some(after), .. }) => Err(Error::new_spanned(
            after,
            "only a kind has something to do after loading",
        )),
        (Data::Struct(data), _) => record(input, &data.fields),
        (Data::Enum(data), TypeInfo { kind: None, .. }) => choice(input, data),
        (Data::Union(_), _) => Err(Error::new_spanned(
            &input.ident,
            "nobody can say which field of a union is set",
        )),
        _ => Err(Error::new_spanned(&input.ident, "the state of a kind is a struct")),
    }
}

fn is_packed(attribute: &Attribute) -> bool {
    let is_packed = |token| matches!(token, TokenTree::Ident(word) if word == "packed");
    match &attribute.meta {
        Meta::List(list) if list.path.is_ident("repr") => list.tokens.clone().into_iter().any(is_packed),
        _ => false,
    }
}

/// What becomes of a field.
enum Answer {
    /// The file has it, under a name unless it is all that a variant has.
    Written { name: Option<String> },
    /// The file doesn't have it, and nobody has to look at it.
    LeftOut,
    /// The file doesn't have it, and it refuses a page in which it is set.
    Refused { name: String, is_soon_over: bool },
    /// The file doesn't have it, and a new cell of the kind has its value already.
    MadeWithCell,
}

struct FieldInfo {
    member: Member,
    ty: Type,
    answer: Answer,
    /// What files have in place of a value of the field's type.
    stand_in: Option<Type>,
    /// What a field that files don't have starts out as, unless that is the default of its type.
    initial: Option<Expr>,
}

impl FieldInfo {
    fn wire(&self) -> TokenStream {
        let ty = self.stand_in.as_ref().unwrap_or(&self.ty);
        quote!(<#ty as ::libsnapshot_rust::SnapshotField>::wire())
    }

    fn write(&self, place: &TokenStream) -> TokenStream {
        let Self { ty, stand_in, .. } = self;
        match stand_in {
            Some(stand_in) => quote! {
                let stand_in = <#stand_in as ::libsnapshot_rust::StandsFor<#ty>>::of(#place, writer);
                ::libsnapshot_rust::SnapshotField::write(&stand_in, writer);
            },
            None => quote!(::libsnapshot_rust::SnapshotField::write(#place, writer);),
        }
    }

    /// The value of the field in a loaded page.
    fn value(&self) -> TokenStream {
        let ty = &self.ty;
        match (&self.answer, &self.stand_in, &self.initial) {
            (Answer::Written { .. }, Some(stand_in), _) => quote! {{
                let stand_in = <#stand_in as ::libsnapshot_rust::SnapshotField>::read(loader)?;
                <#stand_in as ::libsnapshot_rust::StandsFor<#ty>>::into_field(stand_in, loader)?
            }},
            (Answer::Written { .. }, None, _) => quote!(<#ty as ::libsnapshot_rust::SnapshotField>::read(loader)?),
            (_, _, Some(initial)) => quote!(#initial),
            (_, _, None) => quote!(<#ty as ::core::default::Default>::default()),
        }
    }
}

#[derive(Default)]
struct TypeInfo {
    kind: Option<String>,
    after: Option<Path>,
}

fn type_info(input: &DeriveInput) -> syn::Result<TypeInfo> {
    let mut info = TypeInfo::default();
    for_each_item(&input.attrs, |item| match item {
        Item::Name(name) => Err(Error::new_spanned(name, "say `kind = \"...\"`")),
        Item::Word(word, rest) => match word.to_string().as_str() {
            "kind" if !rest.peek(Token![=]) => set_once(&word, &mut info.kind, input.ident.to_string()),
            "kind" => set_once(&word, &mut info.kind, text(rest)?),
            "after" => set_once(&word, &mut info.after, value(rest)?),
            _ => Err(Error::new_spanned(word, "this is not one of a type's answers")),
        },
    })?;
    Ok(info)
}

/// What the attributes of a field say. `own_name` is what it goes by if they say nothing.
fn field_info(index: usize, field: &Field, own_name: Option<Answer>) -> syn::Result<FieldInfo> {
    let mut answers = Vec::new();
    let (mut stand_in, mut initial) = (None, None);
    for_each_item(&field.attrs, |item| {
        answers.push(match item {
            Item::Name(name) => Answer::Written {
                name: Some(non_empty(&name, "say how files call it")?),
            },
            Item::Word(word, input) => match word.to_string().as_str() {
                "with" => return set_once(&word, &mut stand_in, value(input)?),
                "init" => return set_once(&word, &mut initial, value(input)?),
                "made_again" | "lost" => text(input).map(|_| Answer::LeftOut)?,
                "made_with_cell" => text(input).map(|_| Answer::MadeWithCell)?,
                "refused" | "waits_for" => Answer::Refused {
                    name: text(input)?,
                    is_soon_over: word == "waits_for",
                },
                _ => return Err(Error::new_spanned(word, "this is not one of a field's answers")),
            },
        });
        Ok(())
    })?;
    let error = |what| Err(Error::new(field.span(), what));
    if answers.len() > 1 {
        return error("a field has one answer");
    }
    let Some(answer) = answers.pop().or(own_name) else {
        return error(
            "say what becomes of this field when a page is saved: #[snapshot(\"name\")] writes it, \
             #[snapshot(made_again = \"why\")], #[snapshot(made_with_cell = \"why\")] and \
             #[snapshot(lost = \"what\")] leave it out, and \
             #[snapshot(refused = \"name\")] and #[snapshot(waits_for = \"name\")] refuse a page in which it is set",
        );
    };
    if initial.is_some() {
        match answer {
            Answer::Written { .. } => return error("every file has the field, so `init` says nothing"),
            Answer::MadeWithCell => return error("the cell has the field, so `init` says nothing"),
            Answer::LeftOut | Answer::Refused { .. } => {}
        }
    }
    if stand_in.is_some() && !matches!(answer, Answer::Written { .. }) {
        return error("files don't have the field, so `with` says nothing");
    }
    let member = field.ident.clone().map(Member::Named);
    Ok(FieldInfo {
        member: member.unwrap_or_else(|| Member::Unnamed(Index::from(index))),
        ty: field.ty.clone(),
        answer,
        stand_in,
        initial,
    })
}

fn field_infos<'a>(
    fields: impl Iterator<Item = (usize, &'a Field)>,
    own_name: impl Fn(&Field) -> Option<Answer>,
) -> syn::Result<Vec<FieldInfo>> {
    let infos = all_or_errors(fields.map(|(index, field)| field_info(index, field, own_name(field))))?;
    refuse_names_used_twice(infos.iter().filter_map(|field| match &field.answer {
        Answer::Written { name: Some(name) } => Some((name.as_str(), field.ty.span())),
        _ => None,
    }))?;
    Ok(infos)
}

struct VariantInfo {
    name: String,
    fields: Vec<FieldInfo>,
}

fn variant_info(variant: &Variant) -> syn::Result<VariantInfo> {
    let mut name = None;
    for_each_item(&variant.attrs, |item| match item {
        Item::Name(text) => {
            let own = non_empty(&text, "say how files call it")?;
            match name.replace(own) {
                None => Ok(()),
                Some(_) => Err(Error::new_spanned(text, "a variant has one name")),
            }
        }
        Item::Word(word, _) => Err(Error::new_spanned(word, "a variant has a name, and nothing else")),
    })?;
    let own_name = |field: &Field| match &field.ident {
        Some(ident) => Some(Answer::Written {
            name: Some(ident.unraw().to_string()),
        }),
        None => (variant.fields.len() == 1).then_some(Answer::Written { name: None }),
    };
    let fields = field_infos(variant.fields.iter().enumerate(), own_name)?;
    refuse_made_with_cell(&fields)?;
    Ok(VariantInfo {
        name: name.unwrap_or_else(|| variant.ident.unraw().to_string()),
        fields,
    })
}

fn refuse_made_with_cell(infos: &[FieldInfo]) -> syn::Result<()> {
    match infos.iter().find(|field| matches!(field.answer, Answer::MadeWithCell)) {
        Some(field) => Err(Error::new(
            field.ty.span(),
            "only the fields of a kind are made with the cell",
        )),
        None => Ok(()),
    }
}

/// A part of a `#[snapshot(...)]`.
enum Item<'a> {
    /// A text that stands alone.
    Name(LitStr),
    /// A word and what follows it.
    Word(Ident, ParseStream<'a>),
}

fn for_each_item(attributes: &[Attribute], mut handle: impl FnMut(Item<'_>) -> syn::Result<()>) -> syn::Result<()> {
    let attributes = attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("snapshot"));
    for attribute in attributes {
        attribute.parse_args_with(|input: ParseStream<'_>| {
            while !input.is_empty() {
                handle(match input.peek(LitStr) {
                    true => Item::Name(input.parse()?),
                    false => Item::Word(input.parse()?, input),
                })?;
                if !input.is_empty() {
                    input.parse::<Token![,]>()?;
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn value<T: syn::parse::Parse>(input: ParseStream<'_>) -> syn::Result<T> {
    input.parse::<Token![=]>()?;
    input.parse()
}

fn text(input: ParseStream<'_>) -> syn::Result<String> {
    non_empty(&value(input)?, "say why")
}

fn non_empty(text: &LitStr, otherwise: &str) -> syn::Result<String> {
    match text.value().trim().is_empty() {
        true => Err(Error::new_spanned(text, otherwise)),
        false => Ok(text.value()),
    }
}

fn set_once<T>(word: &Ident, place: &mut Option<T>, value: T) -> syn::Result<()> {
    match place.replace(value) {
        None => Ok(()),
        Some(_) => Err(Error::new_spanned(word, "this is said twice")),
    }
}

/// Two fields of one name would make a description that says nothing.
fn refuse_names_used_twice<'a>(names: impl Iterator<Item = (&'a str, Span)>) -> syn::Result<()> {
    let mut known = HashSet::new();
    let results = names.map(|(name, span)| match known.insert(name) {
        true => Ok(()),
        false => Err(Error::new(span, format!("files have \"{name}\" already"))),
    });
    all_or_errors(results).map(drop)
}

/// All values, or all errors as one.
fn all_or_errors<T>(results: impl Iterator<Item = syn::Result<T>>) -> syn::Result<Vec<T>> {
    let mut values = Vec::new();
    let mut errors: Option<Error> = None;
    for result in results {
        match (result, &mut errors) {
            (Ok(value), _) => values.push(value),
            (Err(error), Some(errors)) => errors.combine(error),
            (Err(error), None) => errors = Some(error),
        }
    }
    errors.map_or(Ok(values), Err)
}

/// The names and the types of the fields that files have.
fn descriptions(infos: &[FieldInfo]) -> Vec<TokenStream> {
    let descriptions = infos.iter().filter_map(|field| match &field.answer {
        Answer::Written { name: Some(name) } => {
            let wire = field.wire();
            Some(quote!(::libsnapshot_rust::Field::new(#name, #wire)))
        }
        _ => None,
    });
    descriptions.collect()
}

/// For the fields of other types that are in part of this one.
fn fields_in_files(input: &DeriveInput, infos: &[FieldInfo]) -> TokenStream {
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    let written = infos
        .iter()
        .filter(|field| matches!(field.answer, Answer::Written { .. }));
    let members = written.map(|field| &field.member);
    quote! {
        impl #impl_generics ::libsnapshot_rust::in_parts::FieldsInFiles for #name #type_generics #where_clause {
            const OFFSETS: &'static [usize] = &[#(::core::mem::offset_of!(Self, #members)),*];
        }
    }
}

/// What writes the fields, each of which `place` gives a reference to.
fn writes(infos: &[FieldInfo], place: impl Fn(&Member) -> TokenStream) -> Vec<TokenStream> {
    let writes = infos.iter().filter_map(|field| {
        let place = place(&field.member);
        match &field.answer {
            Answer::Written { name } => {
                let enter = name.as_ref().map(|name| quote!(writer.enter_field(#name);));
                let write = field.write(&place);
                Some(quote!(#enter #write))
            }
            Answer::Refused { name, is_soon_over } => {
                let refuse = match is_soon_over {
                    true => quote!(refuse_for_now),
                    false => quote!(refuse),
                };
                let field_name = match &field.member {
                    Member::Named(ident) => ident.unraw().to_string(),
                    Member::Unnamed(index) => index.index.to_string(),
                };
                Some(quote! {
                    writer.enter_field(#field_name);
                    if !::libsnapshot_rust::field::AtRest::is_at_rest(#place) {
                        writer.#refuse(#name);
                    }
                })
            }
            Answer::LeftOut | Answer::MadeWithCell => None,
        }
    });
    writes.collect()
}

/// The same for a value within a field, whose own fields are within that one.
fn writes_of_value(infos: &[FieldInfo], place: impl Fn(&Member) -> TokenStream) -> TokenStream {
    let writes = writes(infos, place);
    let enters_fields = |field: &FieldInfo| !matches!(field.answer, Answer::Written { name: None } | Answer::LeftOut);
    match infos.iter().any(enters_fields) {
        true => quote!(writer.write_inner_fields(|writer| { #(#writes)* });),
        false => quote!(#(#writes)*),
    }
}

fn state_of_kind(input: &DeriveInput, kind: &str, after: Option<&Path>, fields: &Fields) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    // A cell starts with its header, or with the cell that it extends. No other field gets by without an answer.
    let is_named = |field: &Field, name: &str| field.ident.as_ref().is_some_and(|ident| ident == name);
    let has_answer = |field: &Field| {
        field
            .attrs
            .iter()
            .any(|attribute| attribute.path().is_ident("snapshot"))
    };
    let start = fields.iter().next().filter(|field| !has_answer(field));
    let base = start.filter(|field| is_named(field, "base"));
    let has_start = base.is_some() || start.is_some_and(|field| is_named(field, "header"));
    let own = fields.iter().enumerate().skip(usize::from(has_start));
    let infos = field_infos(own, |_| None)?;
    let (descriptions, writes) = (descriptions(&infos), writes(&infos, |member| quote!(&self.#member)));
    let read = infos
        .iter()
        .filter(|field| !matches!(field.answer, Answer::MadeWithCell));
    let reads = read.map(|field| {
        let (member, ty, value) = (&field.member, &field.ty, field.value());
        quote! {
            {
                let value: #ty = #value;
                // SAFETY: The caller passes storage of the type, in which the field owns nothing yet.
                unsafe { (&raw mut (*this).#member).write(value) };
            }
        }
    });
    let fields_in_files = fields_in_files(input, &infos);
    let of_base =
        |what: TokenStream| base.map(|Field { ty, .. }| quote!(<#ty as ::libsnapshot_rust::Snapshot>::#what;));
    let base_fields = of_base(quote!(fields(fields)));
    let write_base = of_base(quote!(write_state(&self.base, writer)));
    let read_base = of_base(quote!(read_state(&raw mut (*this).base, loader)?)).map(|read| {
        quote! {
            // SAFETY: The storage of the type has that of its base.
            unsafe { #read }
        }
    });
    let base_after = of_base(quote!(after_load(&self.base, loader)?));
    let after = after.map(|after| quote!(::libsnapshot_rust::Outcome::into_result(#after(self, loader))?;));
    Ok(quote! {
        #fields_in_files

        // SAFETY: Gives every field a value but the header and those that are made with the cell.
        #[allow(unused_variables)]
        unsafe impl #impl_generics ::libsnapshot_rust::Snapshot for #name #type_generics #where_clause {
            const KIND: &'static str = #kind;

            fn fields(fields: &mut ::std::vec::Vec<::libsnapshot_rust::Field>) {
                #base_fields
                #(fields.push(#descriptions);)*
            }

            fn write_state(&self, writer: &mut ::libsnapshot_rust::Writer<'_>) {
                #write_base
                #(#writes)*
            }

            unsafe fn read_state(
                this: *mut Self,
                loader: &mut ::libsnapshot_rust::Loader<'_>,
            ) -> ::core::result::Result<(), ::libsnapshot_rust::Refusal> {
                #read_base
                #(#reads)*
                ::core::result::Result::Ok(())
            }

            fn after_load(
                &self,
                loader: &mut ::libsnapshot_rust::Loader<'_>,
            ) -> ::core::result::Result<(), ::libsnapshot_rust::Refusal> {
                #base_after
                #after
                ::core::result::Result::Ok(())
            }
        }
    })
}

/// What a struct or a variant is in a file.
fn wire_of(infos: &[FieldInfo]) -> TokenStream {
    let only_field = infos
        .iter()
        .find(|field| matches!(field.answer, Answer::Written { name: None }));
    only_field.map_or_else(
        || {
            let descriptions = descriptions(infos);
            quote!(::libsnapshot_rust::Wire::Record(::std::vec![#(#descriptions),*]))
        },
        FieldInfo::wire,
    )
}

/// The fields of a value with what each has in a loaded page.
fn values(infos: &[FieldInfo]) -> TokenStream {
    let values = infos.iter().map(|field| {
        let (member, value) = (&field.member, field.value());
        quote!(#member: #value)
    });
    quote!({ #(#values),* })
}

fn record(input: &DeriveInput, fields: &Fields) -> syn::Result<TokenStream> {
    let infos = field_infos(fields.iter().enumerate(), |_| None)?;
    refuse_made_with_cell(&infos)?;
    let values = values(&infos);
    let field = snapshot_field(
        input,
        &wire_of(&infos),
        &writes_of_value(&infos, |member| quote!(&self.#member)),
        &quote!(::core::result::Result::Ok(Self #values)),
    );
    let fields_in_files = fields_in_files(input, &infos);
    Ok(quote!(#field #fields_in_files))
}

fn choice(input: &DeriveInput, data: &DataEnum) -> syn::Result<TokenStream> {
    if data.variants.is_empty() {
        return Err(Error::new_spanned(&input.ident, "no value of it can ever be saved"));
    }
    let variants = all_or_errors(data.variants.iter().map(variant_info))?;
    let names = variants.iter().zip(&data.variants);
    refuse_names_used_twice(names.map(|(info, variant)| (info.name.as_str(), variant.ident.span())))?;
    let (mut wires, mut writes_of_variants, mut reads) = (Vec::new(), Vec::new(), Vec::new());
    for (index, (VariantInfo { name, fields }, variant)) in (0_u32..).zip(variants.iter().zip(&data.variants)) {
        let ident = &variant.ident;
        let (wire, values) = (wire_of(fields), values(fields));
        wires.push(quote!(::libsnapshot_rust::Field::new(#name, #wire)));
        reads.push(quote!(#index => ::core::result::Result::Ok(Self::#ident #values),));
        let members: Vec<_> = fields.iter().map(|field| &field.member).collect();
        let binding = |member: &Member| match member {
            Member::Named(ident) => format_ident!("field_{}", ident),
            Member::Unnamed(index) => format_ident!("field_{}", index),
        };
        let bindings = members.iter().map(|member| binding(member));
        let writes = writes_of_value(fields, |member| {
            let binding = binding(member);
            quote!(#binding)
        });
        writes_of_variants.push(quote! {
            Self::#ident { #(#members: #bindings),* } => {
                writer.write_unsigned(#index.into());
                #writes
            }
        });
    }
    Ok(snapshot_field(
        input,
        &quote!(::libsnapshot_rust::Wire::Choice(::std::vec![#(#wires),*])),
        &quote!(match self { #(#writes_of_variants)* }),
        &quote! {
            match loader.read_index()? {
                #(#reads)*
                _ => ::core::result::Result::Err(::libsnapshot_rust::Refusal::unknown_choice()),
            }
        },
    ))
}

fn snapshot_field(input: &DeriveInput, wire: &TokenStream, write: &TokenStream, read: &TokenStream) -> TokenStream {
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        #[allow(unused_variables)]
        impl #impl_generics ::libsnapshot_rust::SnapshotField for #name #type_generics #where_clause {
            fn wire() -> ::libsnapshot_rust::Wire {
                #wire
            }

            fn write(&self, writer: &mut ::libsnapshot_rust::Writer<'_>) {
                #write
            }

            fn read(
                loader: &mut ::libsnapshot_rust::Loader<'_>,
            ) -> ::core::result::Result<Self, ::libsnapshot_rust::Refusal> {
                #read
            }
        }
    }
}
