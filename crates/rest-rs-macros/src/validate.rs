use proc_macro2::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Data, DeriveInput, Error, Expr, Fields, Path, Result, Token, Type};

pub fn expand(input: TokenStream) -> Result<TokenStream> {
    let input: DeriveInput = syn::parse2(input)?;
    let Data::Struct(data) = &input.data else {
        return Err(Error::new(
            input.span(),
            "`Validate` can only be derived for structs with named fields",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new(
            input.span(),
            "`Validate` can only be derived for structs with named fields",
        ));
    };

    let rename_all = crate::schema::serde_options(&input.attrs)?.rename_all;
    let mut checks = Vec::new();
    for field in &fields.named {
        let ident = field.ident.as_ref().expect("named field");
        // The name the client sent: serde's renames apply.
        let name = crate::schema::serde_options(&field.attrs)?
            .rename
            .unwrap_or_else(|| {
                crate::schema::rename(
                    ident.to_string().trim_start_matches("r#"),
                    rename_all.as_deref(),
                    false,
                )
            });
        let mut rules = Vec::new();
        for attr in field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("validate"))
        {
            attr.parse_nested_meta(|meta| {
                rules.push(rule(&meta, &quote!(#name), true)?);
                Ok(())
            })?;
        }
        if rules.is_empty() {
            continue;
        }
        // Rules on an `Option<T>` field apply only when a value is present.
        checks.push(if is_option(&field.ty) {
            quote! {
                if let ::std::option::Option::Some(value) = &self.#ident {
                    #(#rules)*
                }
            }
        } else {
            quote! {
                {
                    let value = &self.#ident;
                    #(#rules)*
                }
            }
        });
    }

    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics ::rest_rs::Validate for #name #ty_generics #where_clause {
            fn validate(&self) -> ::std::result::Result<(), ::rest_rs::ValidationErrors> {
                let mut errors = ::rest_rs::ValidationErrors::new();
                #(#checks)*
                errors.into_result()
            }
        }
    })
}

/// The check for one rule, applied to the variable `value` and reported
/// under `field`.
fn rule(
    meta: &syn::meta::ParseNestedMeta,
    field: &proc_macro2::TokenStream,
    top_level: bool,
) -> Result<proc_macro2::TokenStream> {
    let rule = meta
        .path
        .get_ident()
        .map(ToString::to_string)
        .unwrap_or_default();
    match rule.as_str() {
        "length" | "range" => {
            let (mut min, mut max) = (
                quote!(::std::option::Option::None),
                quote!(::std::option::Option::None),
            );
            meta.parse_nested_meta(|bound| {
                let value: Expr = bound.value()?.parse()?;
                if bound.path.is_ident("min") {
                    min = quote!(::std::option::Option::Some(#value));
                } else if bound.path.is_ident("max") {
                    max = quote!(::std::option::Option::Some(#value));
                } else {
                    return Err(bound.error("expected `min` or `max`"));
                }
                Ok(())
            })?;
            let function = syn::Ident::new(&rule, meta.path.span());
            Ok(quote! {
                errors.check(#field, ::rest_rs::validation::rules::#function(value, #min, #max));
            })
        }
        "not_blank" | "email" | "url" => {
            let function = syn::Ident::new(&rule, meta.path.span());
            Ok(quote!(errors.check(#field, ::rest_rs::validation::rules::#function(value));))
        }
        "nested" => Ok(quote!(errors.nest(#field, ::rest_rs::Validate::validate(value));)),
        "custom" => {
            meta.input.parse::<Token![=]>()?;
            let function: Path = meta.input.parse()?;
            Ok(quote!(errors.check(#field, #function(value).err());))
        }
        // `each(rule, ..)`: the rules apply to every element of a list,
        // reported as `field.2`, like nested lists.
        "each" if top_level => {
            let item_field = quote!(&::std::format!("{}.{}", #field, __index));
            let mut item_rules = Vec::new();
            meta.parse_nested_meta(|inner| {
                item_rules.push(self::rule(&inner, &item_field, false)?);
                Ok(())
            })?;
            Ok(quote! {
                for (__index, value) in ::std::iter::IntoIterator::into_iter(value).enumerate() {
                    #(#item_rules)*
                }
            })
        }
        _ => Err(meta.error(
            "unknown rule; expected `length(..)`, `range(..)`, `not_blank`, `email`, `url`, `nested`, `each(..)` or `custom = path`",
        )),
    }
}

fn is_option(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Option"))
}
