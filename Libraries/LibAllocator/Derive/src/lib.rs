/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Data, DeriveInput, Field, Generics, Ident, parse_macro_input, parse_quote};

// Both derives must see every field, including those in enum variants.
// Neither supports skipping a field or assigning it a role by attribute.
struct Layout {
    ident: Ident,
    generics: Generics,
    fields: Vec<Field>,
}

impl Parse for Layout {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let DeriveInput {
            ident, data, generics, ..
        } = input.parse()?;
        let fields = match data {
            Data::Struct(items) => items.fields.into_iter().collect(),
            Data::Enum(items) => items.variants.into_iter().flat_map(|v| v.fields).collect(),
            Data::Union(_) => {
                return Err(syn::Error::new_spanned(
                    ident,
                    "a union requires an explicit storage audit",
                ));
            }
        };
        Ok(Self {
            ident,
            generics,
            fields,
        })
    }
}

/// Check the inline representation without opting the type into allocation
/// as a native object. A change to a nested field must pass the same check.
#[proc_macro_derive(ObjectField)]
pub fn object_field(input: TokenStream) -> TokenStream {
    let Layout {
        ident,
        mut generics,
        fields,
    } = parse_macro_input!(input as Layout);
    for field in fields {
        let ty = field.ty;
        generics
            .make_where_clause()
            .predicates
            .push(parse_quote!(#ty: ::liballocator::ObjectField));
    }
    let (params, args, constraints) = generics.split_for_impl();
    quote! {
        // SAFETY: Every inline value in every variant is an ObjectField.
        unsafe impl #params ::liballocator::ObjectField for #ident #args #constraints {}
    }
    .into()
}

/// Classify every field of every variant. A change to a type therefore also
/// changes the storage of owners that contain it by value.
#[proc_macro_derive(Element)]
pub fn element(input: TokenStream) -> TokenStream {
    let Layout {
        ident,
        generics,
        fields,
    } = parse_macro_input!(input as Layout);
    // Make the two roles mutually exclusive at the type definition. The
    // impls overlap exactly when this type is also a native object. Use
    // the original bounds so this covers every generic instantiation.
    let (params, args, constraints) = generics.split_for_impl();
    let role_check = quote! {
        const _: () = {
            trait __ElementOrNativeObject {}
            impl<T: ?Sized + ::liballocator::NativeObject> __ElementOrNativeObject for T {}
            impl #params __ElementOrNativeObject for #ident #args #constraints {}
        };
    };
    // Refer to the field types directly. A generic by-value field
    // needs an explicit bound on the type. A pointer to an opaque
    // or recursive type needs no bound on its pointee.
    let mut storage = fields.into_iter().map(|field| {
        let ty = field.ty;
        quote!(<#ty as ::liballocator::Element>::STORAGE)
    });
    let head = storage.next().unwrap_or_else(|| quote!(::liballocator::Storage::Data));
    quote! {
        #role_check

        // SAFETY: Every stored field contributes its own classification.
        unsafe impl #params ::liballocator::Element for #ident #args #constraints {
            const STORAGE: ::liballocator::Storage = #head #(.combine(#storage))*;
        }
    }
    .into()
}
