use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{Error, Fields, FnArg, ImplItem, Item, ItemImpl, ItemStruct, Result, ReturnType, Type};

use crate::arc_inner;

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    if !attr.is_empty() {
        return Err(Error::new(
            attr.span(),
            "`#[injectable]` takes no arguments",
        ));
    }
    match syn::parse2::<Item>(item)? {
        Item::Struct(item) => for_struct(item),
        Item::Impl(item) => for_impl(item),
        other => Err(Error::new(
            other.span(),
            "`#[injectable]` goes on a struct, or on an `impl` block that has a `new` constructor",
        )),
    }
}

fn for_struct(item: ItemStruct) -> Result<TokenStream> {
    if !item.generics.params.is_empty() {
        return Err(Error::new(
            item.generics.span(),
            "an `#[injectable]` struct cannot be generic",
        ));
    }

    let mut names = Vec::new();
    let mut deps = Vec::new();
    match &item.fields {
        Fields::Unit => {}
        Fields::Named(fields) => {
            for field in &fields.named {
                if let Some(attr) = field
                    .attrs
                    .iter()
                    .find(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr"))
                {
                    return Err(Error::new(
                        attr.span(),
                        "a field of an `#[injectable]` struct cannot be conditional; \
                         put `#[injectable]` on an `impl` block with a `new` constructor instead",
                    ));
                }
                let dep = arc_inner(&field.ty).ok_or_else(|| {
                    Error::new(
                        field.ty.span(),
                        "every field of an `#[injectable]` struct must be `Arc<T>` of another provider; \
                         for other state, put `#[injectable]` on an `impl` block with a `new` constructor instead",
                    )
                })?;
                names.push(field.ident.clone());
                deps.push(dep.clone());
            }
        }
        Fields::Unnamed(fields) => {
            return Err(Error::new(
                fields.span(),
                "an `#[injectable]` struct must use named fields",
            ));
        }
    }

    let name = &item.ident;
    Ok(quote! {
        #item

        impl<__M> ::rest_rs::Injectable<__M> for #name
        where
            __M: 'static #(+ ::rest_rs::Has<#deps>)*,
        {
            async fn build(__container: &mut ::rest_rs::Container) -> ::rest_rs::Result<Self> {
                ::rest_rs::Result::Ok(Self {
                    #(#names: <__M as ::rest_rs::Has<#deps>>::resolve(__container).await?,)*
                })
            }
        }
    })
}

fn for_impl(item: ItemImpl) -> Result<TokenStream> {
    if item.trait_.is_some() || !item.generics.params.is_empty() {
        return Err(Error::new(
            item.span(),
            "`#[injectable]` needs a plain `impl Type { fn new(..) }` block",
        ));
    }

    let constructor = item
        .items
        .iter()
        .find_map(|member| match member {
            ImplItem::Fn(function) if function.sig.ident == "new" => Some(function),
            _ => None,
        })
        .ok_or_else(|| {
            Error::new(
                item.self_ty.span(),
                "`#[injectable]` impl block needs a `fn new(..)` constructor",
            )
        })?;

    let mut deps: Vec<Type> = Vec::new();
    for arg in &constructor.sig.inputs {
        let FnArg::Typed(arg) = arg else {
            return Err(Error::new(
                arg.span(),
                "the `new` constructor cannot take `self`",
            ));
        };
        let dep = arc_inner(&arg.ty).ok_or_else(|| {
            Error::new(
                arg.ty.span(),
                "every argument of an injectable `new` must be `Arc<T>` of another provider",
            )
        })?;
        deps.push(dep.clone());
    }

    let vars: Vec<_> = (0..deps.len())
        .map(|i| format_ident!("__dep_{i}"))
        .collect();
    let dot_await = constructor.sig.asyncness.map(|_| quote!(.await));
    if matches!(&constructor.sig.output, ReturnType::Default) {
        return Err(Error::new(
            constructor.sig.span(),
            "`new` must return `Self` or `Result<Self>`",
        ));
    }
    // `Self` or any `Result<Self, E>`, whatever the alias is called: the
    // type decides, not its name.
    let built = quote! {
        ::rest_rs::__private::Built::<Self>::built(Self::new(#(#vars),*) #dot_await)
    };

    let self_ty = &item.self_ty;
    Ok(quote! {
        #item

        impl<__M> ::rest_rs::Injectable<__M> for #self_ty
        where
            __M: 'static #(+ ::rest_rs::Has<#deps>)*,
        {
            async fn build(__container: &mut ::rest_rs::Container) -> ::rest_rs::Result<Self> {
                #(let #vars = <__M as ::rest_rs::Has<#deps>>::resolve(__container).await?;)*
                #built
            }
        }
    })
}
