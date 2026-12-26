//! Macros of the mod SDK. Use them through `mod-sdk`, which a mod depends on
//! under the name `engine_mod_sdk`: the generated code refers to it by that
//! name.

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::quote;
use syn::{Data, DeriveInput, Error, Fields, Ident, Index, ItemFn, Member, parse_macro_input};

/// Derives the fixed little-endian encoding of a struct and makes it a mod
/// component. `#[replicate]` sends it to clients; `[[component]]` in
/// `mod.toml` must then declare it with `replicate = true`.
#[proc_macro_derive(Component, attributes(replicate))]
pub fn component(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let replicate = input.attrs.iter().any(|a| a.path().is_ident("replicate"));
    let Data::Struct(data) = &input.data else {
        return Error::new_spanned(name, "a component is a struct")
            .to_compile_error()
            .into();
    };
    if !input.generics.params.is_empty() {
        return Error::new_spanned(&input.generics, "a component has no generics")
            .to_compile_error()
            .into();
    }
    let members: Vec<Member> = match &data.fields {
        Fields::Named(f) => f
            .named
            .iter()
            .filter_map(|f| f.ident.clone().map(Member::Named))
            .collect(),
        Fields::Unnamed(f) => (0..f.unnamed.len())
            .map(|i| Member::Unnamed(Index::from(i)))
            .collect(),
        Fields::Unit => Vec::new(),
    };
    let locals: Vec<Ident> = (0..members.len())
        .map(|i| Ident::new(&format!("field{i}"), Span::call_site()))
        .collect();
    quote! {
        impl ::engine_mod_sdk::data::Data for #name {
            fn encode(&self, out: &mut ::engine_mod_sdk::__rt::Vec<u8>) {
                let _ = &out;
                #( ::engine_mod_sdk::data::Data::encode(&self.#members, out); )*
            }

            fn decode(input: &mut &[u8]) -> ::core::option::Option<Self> {
                let _ = &input;
                #( let #locals = ::engine_mod_sdk::data::Data::decode(input)?; )*
                ::core::option::Option::Some(Self { #( #members: #locals ),* })
            }
        }

        impl ::engine_mod_sdk::app::Component for #name {
            const REPLICATE: bool = #replicate;
        }
    }
    .into()
}

/// Marks the function `fn(&mut ModApp)` that sets the mod up, and makes it the
/// component's exports. `#[mod_init(grids)]` also exports grid events, which
/// needs the `moving_grids` capability.
#[proc_macro_attribute]
pub fn mod_init(attr: TokenStream, item: TokenStream) -> TokenStream {
    let function = parse_macro_input!(item as ItemFn);
    let name = &function.sig.ident;
    let attr = proc_macro2::TokenStream::from(attr);
    let grids = match attr.to_string().as_str() {
        "" => false,
        "grids" => true,
        _ => {
            return Error::new_spanned(attr, "expected `mod_init` or `mod_init(grids)`")
                .to_compile_error()
                .into();
        }
    };
    let export = if grids {
        quote! { ::engine_mod_sdk::__export_mod!(#name, grids); }
    } else {
        quote! { ::engine_mod_sdk::__export_mod!(#name); }
    };
    quote! {
        #function
        #export
    }
    .into()
}
