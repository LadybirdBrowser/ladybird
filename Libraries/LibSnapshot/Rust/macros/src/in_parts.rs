/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the derives make of a type whose state no record has as a whole, and of the flags of a word.

use quote::quote_spanned;

use super::*;

/// What becomes of a field or of a flag.
enum Answer {
    /// The file has the flag, under this name.
    Written {
        name: String,
    },
    InPart {
        record: Path,
        field: Ident,
    },
    MadeAgain,
    WaitedFor {
        name: String,
    },
    Refused {
        name: String,
    },
    /// The variants of this enum say it for the flags in the field.
    FlagsSayIt(Box<Type>),
    /// The type of the field says it for its own fields.
    InParts,
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    Field,
    Flag,
}

impl Asked {
    /// What somebody reads who adds a field or a flag and has never heard of saved pages.
    fn all_answers(self) -> String {
        let (what, starts_unset, is_set, own_answers) = match self {
            Self::Field => (
                "field",
                "starts out as zero, false or empty",
                "is anything else",
                "#[snapshot(in_parts)]: the fields of its type say it, which derives SnapshotInParts\n\
                 #[snapshot(flags = Flags)]: the variants of Flags say it, which derives SnapshotFlags",
            ),
            Self::Flag => (
                "flag",
                "does not start out set",
                "is set",
                "#[snapshot(\"name\")]: the file has it, under this name",
            ),
        };
        format!(
            "say what becomes of this {what} when a page is saved to a file and loaded in another process. \
             If you don't know, the first answer is safe, as long as the {what} {starts_unset}:\n\
             #[snapshot(refused = \"what it is\")]: a page in which the {what} {is_set} is not saved\n\
             #[snapshot(waits_for = \"what it is\")]: the same, but it is soon over, and then the page is saved\n\
             #[snapshot(in_part = Record::field)]: the file has it in this field of a struct that derives Snapshot\n\
             #[snapshot(made_again = \"by what\")]: a loaded page gets it back without the file, which nothing checks\n\
             {own_answers}"
        )
    }

    fn answer(self, attributes: &[Attribute], span: Span) -> syn::Result<Answer> {
        let mut answers = Vec::new();
        for_each_item(attributes, |item| {
            answers.push(match item {
                Item::Name(name) if self == Self::Flag => Answer::Written {
                    name: non_empty(&name, "say how files call it")?,
                },
                Item::Name(name) => {
                    let error = "no record has the whole type, so say which one has the field: in_part = Record::field";
                    return Err(Error::new_spanned(name, error));
                }
                Item::Word(word, input) => match (word.to_string().as_str(), self) {
                    ("refused", _) => Answer::Refused { name: text(input)? },
                    ("waits_for", _) => Answer::WaitedFor { name: text(input)? },
                    ("in_part", _) => field_of_record(&word, value(input)?)?,
                    ("made_again", _) => text(input).map(|_| Answer::MadeAgain)?,
                    ("in_parts", Self::Field) => Answer::InParts,
                    ("flags", Self::Field) => Answer::FlagsSayIt(value(input)?),
                    _ => return Err(Error::new_spanned(word, self.all_answers())),
                },
            });
            Ok(())
        })?;
        match (answers.pop(), answers.is_empty()) {
            (Some(answer), true) => Ok(answer),
            (Some(_), false) => Err(Error::new(span, "only one answer can be true")),
            (None, _) => Err(Error::new(span, self.all_answers())),
        }
    }
}

fn field_of_record(word: &Ident, mut record: Path) -> syn::Result<Answer> {
    let field = record.segments.pop();
    record.segments.pop_punct();
    match field {
        Some(field) if !record.segments.is_empty() => Ok(Answer::InPart {
            record,
            field: field.ident,
        }),
        _ => Err(Error::new_spanned(
            word,
            "say which field of which struct has it, as in `in_part = Record::field`",
        )),
    }
}

/// Keeps a type from compiling if an answer can't be true.
fn assertion(answer: &Answer) -> Option<TokenStream> {
    match answer {
        Answer::InPart { record, field } => {
            let assertion = quote_spanned! {record.span().resolved_at(Span::call_site())=>
                ::libsnapshot_rust::in_parts::assert_that_files_have::<#record>
            };
            Some(quote!(const _: () = #assertion(::core::mem::offset_of!(#record, #field));))
        }
        Answer::FlagsSayIt(flags) => {
            let assertion = quote_spanned! {span_of(flags)=>
                ::libsnapshot_rust::flags::assert_that_no_file_has_any::<#flags>()
            };
            Some(quote!(const _: () = #assertion;))
        }
        _ => None,
    }
}

/// Where the compiler points if the type lacks something.
fn span_of(ty: &Type) -> Span {
    ty.span().resolved_at(Span::call_site())
}

fn refuse_answers_of_type(input: &DeriveInput) -> syn::Result<()> {
    let is_answer = |attribute: &&Attribute| attribute.path().is_ident("snapshot");
    input.attrs.iter().find(is_answer).map_or(Ok(()), |answer| {
        Err(Error::new_spanned(answer, "only what is in the type has answers"))
    })
}

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(&input.ident, "only a struct has parts"));
    };
    refuse_answers_of_type(input)?;
    let answers = data.fields.iter().enumerate().map(|(index, field)| {
        let member = field.ident.clone().map(Member::Named);
        let member = member.unwrap_or_else(|| Member::Unnamed(Index::from(index)));
        let answer = Asked::Field.answer(&field.attrs, field.ident.as_ref().map_or(field.ty.span(), Ident::span))?;
        Ok((assertion(&answer), check_of_field(&member, &field.ty, &answer)))
    });
    let (assertions, checks): (Vec<_>, Vec<_>) = all_or_errors(answers)?.into_iter().unzip();
    let implementation = implementation(input, &checks);
    Ok(quote!(#implementation #(#assertions)*))
}

/// What has to look at a field when a page is saved.
fn check_of_field(member: &Member, ty: &Type, answer: &Answer) -> Option<TokenStream> {
    let name = match member {
        Member::Named(ident) => ident.unraw().to_string(),
        Member::Unnamed(index) => index.index.to_string(),
    };
    let refuse_if_set = |refuse: TokenStream| {
        quote_spanned! {span_of(ty)=>
            if !::libsnapshot_rust::field::AtRest::is_at_rest(&self.#member) {
                writer.enter_field(#name);
                #refuse
            }
        }
    };
    match answer {
        Answer::WaitedFor { name } => Some(refuse_if_set(quote!(writer.refuse_for_now(#name);))),
        Answer::Refused { name } => Some(refuse_if_set(quote!(writer.refuse(#name);))),
        Answer::FlagsSayIt(flags) => Some(quote_spanned! {span_of(ty)=>
            writer.enter_field(#name);
            ::libsnapshot_rust::flags::refuse_what_files_lack::<#flags>(self.#member.get(), writer);
        }),
        Answer::InParts => Some(quote_spanned! {span_of(ty)=>
            writer.enter_field(#name);
            ::libsnapshot_rust::SnapshotInParts::refuse_what_files_lack(&self.#member, writer);
        }),
        Answer::Written { .. } | Answer::InPart { .. } | Answer::MadeAgain => None,
    }
}

/// Also for a type with errors, without checks: else the compiler would complain that the type lacks this, too.
pub fn implementation(input: &DeriveInput, checks: &[Option<TokenStream>]) -> TokenStream {
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics ::libsnapshot_rust::SnapshotInParts for #name #type_generics #where_clause {
            #[allow(unused_variables)]
            fn refuse_what_files_lack(&self, writer: &mut ::libsnapshot_rust::Writer<'_>) {
                writer.write_inner_fields(|writer| { #(#checks)* });
            }
        }
    }
}

pub fn expand_flags(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let Data::Enum(data) = &input.data else {
        return Err(Error::new_spanned(name, "the flags are the variants of an enum"));
    };
    refuse_answers_of_type(input)?;
    if type_of_word(input).is_none() {
        let error = "say how large the word with the flags is, as in #[repr(u8)]";
        return Err(Error::new_spanned(name, error));
    }
    let answers = data.variants.iter().map(|flag| {
        let answer = Asked::Flag.answer(&flag.attrs, flag.ident.span())?;
        Ok((&flag.ident, answer))
    });
    let answers = all_or_errors(answers)?;
    refuse_names_used_twice(answers.iter().filter_map(|(flag, answer)| match answer {
        Answer::Written { name } => Some((name.as_str(), flag.span())),
        _ => None,
    }))?;
    let flags: Vec<_> = answers
        .iter()
        .map(|(flag, answer)| value_of_flag(flag, answer))
        .collect();
    let assertions = answers.iter().map(|(_, answer)| assertion(answer));
    let implementation = implementation_of_flags(input, &flags);
    Ok(quote! {
        #implementation
        const _: &[::libsnapshot_rust::flags::Flag] = <#name as ::libsnapshot_rust::SnapshotFlags>::FLAGS;
        #(#assertions)*
    })
}

fn value_of_flag(flag: &Ident, answer: &Answer) -> TokenStream {
    let answer = match answer {
        Answer::Written { name } => quote!(Written(#name)),
        Answer::WaitedFor { name } => quote!(WaitedFor(#name)),
        Answer::Refused { name } => quote!(Refused(#name)),
        Answer::InPart { .. } | Answer::MadeAgain | Answer::FlagsSayIt(_) | Answer::InParts => quote!(LeftOut),
    };
    let flags = quote!(::libsnapshot_rust::flags);
    quote!(#flags::Flag::new(Self::#flag as u64, #flags::AnswerOfFlag::#answer))
}

/// Like implementation(), also for a type with errors.
pub fn implementation_of_flags(input: &DeriveInput, flags: &[TokenStream]) -> TokenStream {
    let name = &input.ident;
    let word = type_of_word(input).unwrap_or_else(|| format_ident!("u8"));
    quote! {
        impl ::libsnapshot_rust::SnapshotFlags for #name {
            type Word = #word;
            const FLAGS: &'static [::libsnapshot_rust::flags::Flag] = &[#(#flags),*];
        }
    }
}

fn type_of_word(input: &DeriveInput) -> Option<Ident> {
    let representations = input.attrs.iter().filter(|attribute| attribute.path().is_ident("repr"));
    let mut words = representations.filter_map(|attribute| attribute.parse_args::<Ident>().ok());
    words.find(|word| ["u8", "u16", "u32", "u64"].iter().any(|unsigned| word == unsigned))
}
