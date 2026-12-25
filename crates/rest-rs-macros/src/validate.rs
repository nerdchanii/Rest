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

    let mut checks = Vec::new();
    for field in &fields.named {
        let ident = field.ident.as_ref().expect("named field");
        let name = ident.to_string();
        let mut rules = Vec::new();
        for attr in field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("validate"))
        {
            attr.parse_nested_meta(|meta| {
                let rule = meta.path.get_ident().map(ToString::to_string).unwrap_or_default();
                match rule.as_str() {
                    "length" | "range" => {
                        let (mut min, mut max) = (quote!(::std::option::Option::None), quote!(::std::option::Option::None));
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
                        rules.push(quote! {
                            errors.check(#name, ::rest_rs::validation::rules::#function(value, #min, #max));
                        });
                    }
                    "not_blank" | "email" => {
                        let function = syn::Ident::new(&rule, meta.path.span());
                        rules.push(quote!(errors.check(#name, ::rest_rs::validation::rules::#function(value));));
                    }
                    "nested" => {
                        rules.push(quote!(errors.nest(#name, ::rest_rs::Validate::validate(value));));
                    }
                    "custom" => {
                        meta.input.parse::<Token![=]>()?;
                        let function: Path = meta.input.parse()?;
                        rules.push(quote!(errors.check(#name, #function(value).err());));
                    }
                    _ => {
                        return Err(meta.error(
                            "unknown rule; expected `length(..)`, `range(..)`, `not_blank`, `email`, `nested` or `custom = path`",
                        ));
                    }
                }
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

fn is_option(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Option"))
}
