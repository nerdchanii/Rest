use proc_macro2::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Attribute, Data, DeriveInput, Error, Fields, LitStr, Result, Type};

pub fn expand(input: TokenStream) -> Result<TokenStream> {
    let input: DeriveInput = syn::parse2(input)?;
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let rename_all = serde_options(&input.attrs)?.rename_all;
    let description = docs(&input.attrs);

    let body = match &input.data {
        Data::Struct(data) => {
            let Fields::Named(fields) = &data.fields else {
                return Err(unsupported(&input));
            };
            let mut inserts = Vec::new();
            for field in &fields.named {
                let options = serde_options(&field.attrs)?;
                if options.skip {
                    continue;
                }
                let ident = field.ident.as_ref().expect("named field");
                let key = options.rename.unwrap_or_else(|| {
                    rename(
                        ident.to_string().trim_start_matches("r#"),
                        rename_all.as_deref(),
                        false,
                    )
                });
                let ty = &field.ty;
                let required = !is_option(ty) && !options.has_default;
                let describe = match docs(&field.attrs) {
                    Some(text) => quote! {
                        if let ::rest_rs::__private::serde_json::Value::Object(map) = &mut schema {
                            map.insert("description".to_owned(), #text.into());
                        }
                    },
                    None => quote!(),
                };
                inserts.push(quote! {
                    #[allow(unused_mut)]
                    let mut schema = <#ty as ::rest_rs::openapi::Schema>::schema();
                    #describe
                    properties.insert(#key.to_owned(), schema);
                    if #required {
                        required.push(::rest_rs::__private::serde_json::Value::from(#key));
                    }
                });
            }
            quote! {
                let mut properties = ::rest_rs::__private::serde_json::Map::new();
                let mut required: ::std::vec::Vec<::rest_rs::__private::serde_json::Value> = ::std::vec::Vec::new();
                #(#inserts)*
                let mut schema = ::rest_rs::__private::serde_json::Map::new();
                schema.insert("type".to_owned(), "object".into());
                schema.insert("properties".to_owned(), properties.into());
                if !required.is_empty() {
                    schema.insert("required".to_owned(), required.into());
                }
                schema
            }
        }
        Data::Enum(data) => {
            let mut names = Vec::new();
            for variant in &data.variants {
                if !matches!(variant.fields, Fields::Unit) {
                    return Err(unsupported(&input));
                }
                let options = serde_options(&variant.attrs)?;
                names.push(options.rename.unwrap_or_else(|| {
                    rename(&variant.ident.to_string(), rename_all.as_deref(), true)
                }));
            }
            quote! {
                let mut schema = ::rest_rs::__private::serde_json::Map::new();
                schema.insert("type".to_owned(), "string".into());
                schema.insert("enum".to_owned(), ::rest_rs::__private::serde_json::json!([#(#names),*]));
                schema
            }
        }
        Data::Union(_) => return Err(unsupported(&input)),
    };

    let describe = match description {
        Some(text) => quote!(schema.insert("description".to_owned(), #text.into());),
        None => quote!(),
    };
    Ok(quote! {
        impl #impl_generics ::rest_rs::openapi::Schema for #name #ty_generics #where_clause {
            fn schema() -> ::rest_rs::__private::serde_json::Value {
                let mut schema = { #body };
                #describe
                ::rest_rs::__private::serde_json::Value::Object(schema)
            }
        }
    })
}

fn unsupported(input: &DeriveInput) -> Error {
    Error::new(
        input.span(),
        "`#[derive(Schema)]` supports structs with named fields and enums whose variants carry no data; \
         implement `rest_rs::openapi::Schema` by hand for this type",
    )
}

/// The doc comment, as one string.
pub fn docs(attrs: &[Attribute]) -> Option<String> {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .filter_map(|attr| match &attr.meta {
            syn::Meta::NameValue(pair) => match &pair.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(text),
                    ..
                }) => Some(text.value().trim().to_owned()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let text = lines.join("\n").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[derive(Default)]
struct SerdeOptions {
    rename: Option<String>,
    rename_all: Option<String>,
    skip: bool,
    has_default: bool,
}

/// The `#[serde(...)]` options that change the JSON shape.
fn serde_options(attrs: &[Attribute]) -> Result<SerdeOptions> {
    let mut options = SerdeOptions::default();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
                options.rename = Some(meta.value()?.parse::<LitStr>()?.value());
            } else if meta.path.is_ident("rename_all") {
                options.rename_all = Some(meta.value()?.parse::<LitStr>()?.value());
            } else if meta.path.is_ident("skip") || meta.path.is_ident("skip_serializing") {
                options.skip = true;
            } else if meta.path.is_ident("default") {
                options.has_default = true;
                // `default = "path"` carries a value we do not need.
                if meta.input.peek(syn::Token![=]) {
                    meta.value()?.parse::<LitStr>()?;
                }
            } else if meta.input.peek(syn::Token![=]) {
                // An option we do not interpret: consume its value.
                meta.value()?.parse::<syn::Expr>()?;
            } else if meta.input.peek(syn::token::Paren) {
                meta.parse_nested_meta(|_| Ok(()))?;
            }
            Ok(())
        })?;
    }
    Ok(options)
}

/// Apply a serde `rename_all` rule to a field (`snake_case`) or variant
/// (`PascalCase`) name.
fn rename(name: &str, rule: Option<&str>, is_variant: bool) -> String {
    let Some(rule) = rule else {
        return name.to_owned();
    };
    // Split into lowercase words.
    let mut words: Vec<String> = Vec::new();
    if is_variant {
        for character in name.chars() {
            if character.is_uppercase() || words.is_empty() {
                words.push(String::new());
            }
            words
                .last_mut()
                .expect("just pushed")
                .extend(character.to_lowercase());
        }
    } else {
        words = name
            .split('_')
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect();
    }
    let capitalize = |word: &String| {
        let mut characters = word.chars();
        match characters.next() {
            Some(first) => first.to_uppercase().chain(characters).collect::<String>(),
            None => String::new(),
        }
    };
    match rule {
        "lowercase" => words.concat(),
        "UPPERCASE" => words.concat().to_uppercase(),
        "snake_case" => words.join("_"),
        "SCREAMING_SNAKE_CASE" => words.join("_").to_uppercase(),
        "kebab-case" => words.join("-"),
        "SCREAMING-KEBAB-CASE" => words.join("-").to_uppercase(),
        "PascalCase" => words.iter().map(capitalize).collect(),
        "camelCase" => words
            .iter()
            .enumerate()
            .map(|(index, word)| {
                if index == 0 {
                    word.clone()
                } else {
                    capitalize(word)
                }
            })
            .collect(),
        _ => name.to_owned(),
    }
}

fn is_option(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Option"))
}

#[cfg(test)]
mod tests {
    use super::rename;

    #[test]
    fn rename_all_rules() {
        assert_eq!(rename("created_at", Some("camelCase"), false), "createdAt");
        assert_eq!(rename("created_at", Some("PascalCase"), false), "CreatedAt");
        assert_eq!(
            rename("created_at", Some("kebab-case"), false),
            "created-at"
        );
        assert_eq!(
            rename("InProgress", Some("snake_case"), true),
            "in_progress"
        );
        assert_eq!(
            rename("InProgress", Some("SCREAMING_SNAKE_CASE"), true),
            "IN_PROGRESS"
        );
        assert_eq!(rename("InProgress", Some("lowercase"), true), "inprogress");
        assert_eq!(rename("InProgress", Some("camelCase"), true), "inProgress");
        assert_eq!(rename("created_at", None, false), "created_at");
    }
}
