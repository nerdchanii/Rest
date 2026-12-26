use proc_macro2::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Attribute, Data, DeriveInput, Error, Fields, LitStr, Result, Type};

pub fn expand(input: TokenStream) -> Result<TokenStream> {
    let input: DeriveInput = syn::parse2(input)?;
    let name = &input.ident;
    // A generic type has a schema when its parameters do.
    let mut generics = input.generics.clone();
    for parameter in generics.type_params_mut() {
        parameter
            .bounds
            .push(syn::parse_quote!(::rest_rs::openapi::Schema));
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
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
                let mut extras = validation_keywords(&field.attrs, ty)?;
                if let Some(text) = docs(&field.attrs) {
                    extras.push(quote!(map.insert("description".to_owned(), #text.into());));
                }
                let annotate = if extras.is_empty() {
                    quote!()
                } else {
                    quote! {
                        if let ::rest_rs::__private::serde_json::Value::Object(map) = &mut schema {
                            #(#extras)*
                        }
                    }
                };
                inserts.push(quote! {
                    #[allow(unused_mut)]
                    let mut schema = <#ty as ::rest_rs::openapi::Schema>::schema(components);
                    #annotate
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
    let component = name.to_string();
    Ok(quote! {
        impl #impl_generics ::rest_rs::openapi::Schema for #name #ty_generics #where_clause {
            fn schema(
                components: &mut ::rest_rs::openapi::Components,
            ) -> ::rest_rs::__private::serde_json::Value {
                components.named::<Self>(#component, |components| {
                    let _ = &components;
                    let mut schema = { #body };
                    #describe
                    ::rest_rs::__private::serde_json::Value::Object(schema)
                })
            }
        }
    })
}

/// JSON Schema keywords for the `#[validate(..)]` rules of a field, so the
/// document states what the server enforces.
fn validation_keywords(attrs: &[Attribute], ty: &Type) -> Result<Vec<TokenStream>> {
    let kind = kind_of(ty);
    let mut keywords = Vec::new();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("validate")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("length") || meta.path.is_ident("range") {
                let (min_key, max_key) = match (meta.path.is_ident("range"), kind) {
                    (true, _) => (Some("minimum"), Some("maximum")),
                    (false, Kind::String) => (Some("minLength"), Some("maxLength")),
                    (false, Kind::Array) => (Some("minItems"), Some("maxItems")),
                    (false, Kind::Other) => (None, None),
                };
                meta.parse_nested_meta(|bound| {
                    let value: syn::Expr = bound.value()?.parse()?;
                    let key = if bound.path.is_ident("min") { min_key } else { max_key };
                    if let Some(key) = key {
                        keywords.push(quote! {
                            map.insert(#key.to_owned(), ::rest_rs::__private::serde_json::json!(#value));
                        });
                    }
                    Ok(())
                })?;
            } else if meta.path.is_ident("not_blank") {
                keywords.push(quote! {
                    map.entry("minLength".to_owned()).or_insert_with(|| 1.into());
                });
            } else if meta.path.is_ident("email") {
                keywords.push(quote!(map.insert("format".to_owned(), "email".into());));
            } else if meta.path.is_ident("url") {
                keywords.push(quote!(map.insert("format".to_owned(), "uri".into());));
            } else if meta.path.is_ident("each") {
                // Rules for the elements: not expressed in the schema.
                let content;
                syn::parenthesized!(content in meta.input);
                content.parse::<proc_macro2::TokenStream>()?;
            } else if meta.input.peek(syn::Token![=]) {
                // `custom = path`: nothing to say in a schema.
                meta.value()?.parse::<syn::Expr>()?;
            }
            Ok(())
        })?;
    }
    Ok(keywords)
}

#[derive(Clone, Copy)]
enum Kind {
    String,
    Array,
    Other,
}

/// Whether a field is text or a list, looking through `Option`.
fn kind_of(ty: &Type) -> Kind {
    let Type::Path(path) = ty else {
        return Kind::Other;
    };
    let Some(segment) = path.path.segments.last() else {
        return Kind::Other;
    };
    match segment.ident.to_string().as_str() {
        "String" | "str" => Kind::String,
        "Vec" => Kind::Array,
        "Option" => match &segment.arguments {
            syn::PathArguments::AngleBracketed(arguments) => arguments
                .args
                .iter()
                .find_map(|argument| match argument {
                    syn::GenericArgument::Type(inner) => Some(kind_of(inner)),
                    _ => None,
                })
                .unwrap_or(Kind::Other),
            _ => Kind::Other,
        },
        _ => Kind::Other,
    }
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
pub(crate) struct SerdeOptions {
    pub(crate) rename: Option<String>,
    pub(crate) rename_all: Option<String>,
    skip: bool,
    has_default: bool,
}

/// The `#[serde(...)]` options that change the JSON shape.
pub(crate) fn serde_options(attrs: &[Attribute]) -> Result<SerdeOptions> {
    let mut options = SerdeOptions::default();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            // `rename = "a"` or `rename(serialize = "a", deserialize = "b")`.
            let name = |meta: &syn::meta::ParseNestedMeta| -> Result<Option<String>> {
                if meta.input.peek(syn::Token![=]) {
                    return Ok(Some(meta.value()?.parse::<LitStr>()?.value()));
                }
                let (mut serialize, mut deserialize) = (None, None);
                meta.parse_nested_meta(|direction| {
                    let value = direction.value()?.parse::<LitStr>()?.value();
                    if direction.path.is_ident("deserialize") {
                        deserialize = Some(value);
                    } else {
                        serialize = Some(value);
                    }
                    Ok(())
                })?;
                // One schema describes both directions: prefer what the
                // server accepts.
                Ok(deserialize.or(serialize))
            };
            if meta.path.is_ident("rename") {
                options.rename = name(&meta)?;
            } else if meta.path.is_ident("rename_all") {
                options.rename_all = name(&meta)?;
            } else if meta.path.is_ident("flatten") {
                return Err(meta.error(
                    "`#[derive(Schema)]` cannot describe `#[serde(flatten)]`; implement `rest_rs::openapi::Schema` by hand for this type",
                ));
            } else if meta.path.is_ident("skip") || meta.path.is_ident("skip_serializing") {
                options.skip = true;
            } else if meta.path.is_ident("skip_deserializing") {
                // Present in responses only: never required of a client.
                options.has_default = true;
            } else if meta.path.is_ident("skip_serializing_if") {
                // May be left out of a response.
                options.has_default = true;
                meta.value()?.parse::<LitStr>()?;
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
                meta.parse_nested_meta(|inner| {
                    if inner.input.peek(syn::Token![=]) {
                        inner.value()?.parse::<syn::Expr>()?;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })?;
    }
    Ok(options)
}

/// Apply a serde `rename_all` rule to a field (`snake_case`) or variant
/// (`PascalCase`) name.
pub(crate) fn rename(name: &str, rule: Option<&str>, is_variant: bool) -> String {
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
