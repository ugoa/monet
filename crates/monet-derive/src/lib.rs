//! Derive macros for `monet`.

use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{Data, DeriveInput, Fields, Ident, Index, Type, parse_macro_input};

/// Derive `monet::Has<T>` for every field of an application state struct.
///
/// ```ignore
/// #[derive(monet::State)]
/// struct AppState {
///     auth: AuthState,            // gives `Has<AuthState>`
///     visits: VisitState,         // gives `Has<VisitState>`
///     #[state(skip)]              // no `Has` impl for this field
///     cache: Cache,
/// }
/// ```
///
/// A handler or middleware that is written for one part of the state (`async fn(&AuthState)`)
/// then works in a router whose state is `AppState`, with no projection closure.
///
/// `Has<T>` is looked up by type, so each type may appear in only one field. Give a second field
/// of the same type its own wrapper type, or skip it with `#[state(skip)]`.
#[proc_macro_derive(State, attributes(state))]
pub fn derive_state(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

fn expand(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "`#[derive(State)]` supports structs only",
        ));
    };

    let monet = monet_path();
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let fields: Vec<_> = match &data.fields {
        Fields::Named(named) => named.named.iter().collect(),
        Fields::Unnamed(unnamed) => unnamed.unnamed.iter().collect(),
        Fields::Unit => Vec::new(),
    };

    let mut seen: Vec<(String, String)> = Vec::new(); // (type as text, field name)
    let mut impls = TokenStream2::new();

    for (index, field) in fields.iter().enumerate() {
        if has_skip(field)? {
            continue;
        }

        let (label, member) = match &field.ident {
            Some(ident) => (ident.to_string(), quote!(#ident)),
            None => {
                let i = Index::from(index);
                (index.to_string(), quote!(#i))
            }
        };

        let ty: &Type = &field.ty;
        let ty_text = quote!(#ty).to_string();
        if let Some((_, first)) = seen.iter().find(|(seen_ty, _)| *seen_ty == ty_text) {
            return Err(syn::Error::new_spanned(
                ty,
                format!(
                    "the fields `{first}` and `{label}` have the same type, but `Has<T>` is looked up \
                     by type: give one of them its own wrapper type, or skip it with `#[state(skip)]`"
                ),
            ));
        }
        seen.push((ty_text, label));

        impls.extend(quote! {
            impl #impl_generics #monet::Has<#ty> for #name #ty_generics #where_clause {
                #[inline]
                fn get(&self) -> &#ty {
                    &self.#member
                }
            }
        });
    }

    Ok(impls)
}

/// `true` if the field has `#[state(skip)]`.
fn has_skip(field: &syn::Field) -> syn::Result<bool> {
    let mut skip = false;
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("state")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") {
                skip = true;
                Ok(())
            } else {
                Err(meta.error("expected `skip`"))
            }
        })?;
    }
    Ok(skip)
}

/// The path to the `monet` crate, also when the user renamed it in `Cargo.toml`.
fn monet_path() -> TokenStream2 {
    match crate_name("monet") {
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            quote!(::#ident)
        }
        // `Itself` is the `monet` package: its own examples and tests use `::monet`, and its
        // library gets the same name from `extern crate self as monet;`.
        _ => quote!(::monet),
    }
}
