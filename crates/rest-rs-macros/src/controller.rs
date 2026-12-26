use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    parenthesized, Attribute, Error, FnArg, Ident, ImplItem, ImplItemFn, ItemImpl, LitStr, Meta,
    Pat, Result, Token, Type,
};

const METHODS: [(&str, &str); 5] = [
    ("get", "GET"),
    ("post", "POST"),
    ("put", "PUT"),
    ("patch", "PATCH"),
    ("delete", "DELETE"),
];
const SOURCES: [&str; 8] = [
    "param", "query", "body", "header", "cookie", "ext", "extract", "from",
];

struct Args {
    /// The controller's type name: part of each operation id.
    controller: String,
    /// The group its routes are documented under: `tag = ".."`, or the
    /// type name without its `Controller` suffix.
    tag: Option<String>,
    prefix: LitStr,
    guards: Vec<Hook>,
    interceptors: Vec<Hook>,
}

/// A guard or interceptor: a provider the module supplies (`AuthGuard`),
/// or a value written in place (`Roles::any(["admin"])`).
#[derive(Clone)]
enum Hook {
    Provider(Type),
    Value(syn::Expr),
}

impl Parse for Hook {
    fn parse(input: ParseStream) -> Result<Self> {
        let fork = input.fork();
        if let Ok(ty) = fork.parse::<Type>() {
            // `Roles::of(Admin)` reads as a type (like `Fn(A)`), but is a call.
            let is_call = matches!(&ty, Type::Path(path) if path.path.segments.last().is_some_and(
                |segment| matches!(segment.arguments, syn::PathArguments::Parenthesized(_))
            ));
            if !is_call && (fork.is_empty() || fork.peek(Token![,])) {
                return Ok(Self::Provider(input.parse()?));
            }
        }
        Ok(Self::Value(input.parse()?))
    }
}

impl Hook {
    fn provider(&self) -> Option<&Type> {
        match self {
            Self::Provider(ty) => Some(ty),
            Self::Value(_) => None,
        }
    }

    /// The expression that yields the `Arc` of this hook at mount time.
    fn resolve(&self) -> TokenStream {
        match self {
            Self::Provider(ty) => quote_spanned! {ty.span()=>
                <__M as ::rest_rs::Has<#ty>>::resolve(__container).await?
            },
            Self::Value(value) => quote_spanned!(value.span()=> ::std::sync::Arc::new(#value)),
        }
    }
}

impl Parse for Args {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.is_empty() {
            return Err(input.error("expected a path prefix: `#[controller(\"/todos\")]`"));
        }
        let prefix: LitStr = input.parse()?;
        let mut guards = Vec::new();
        let mut interceptors = Vec::new();
        let mut tag = None;
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            if key == "tag" {
                input.parse::<Token![=]>()?;
                tag = Some(input.parse::<LitStr>()?.value());
                continue;
            }
            let content;
            parenthesized!(content in input);
            let types = Punctuated::<Hook, Token![,]>::parse_terminated(&content)?;
            if key == "guard" {
                guards.extend(types);
            } else if key == "intercept" {
                interceptors.extend(types);
            } else {
                return Err(Error::new(
                    key.span(),
                    "unknown controller option; expected `guard(...)`, `intercept(...)` or `tag = \"..\"`",
                ));
            }
        }
        Ok(Self {
            controller: String::new(),
            tag,
            prefix,
            guards,
            interceptors,
        })
    }
}

enum Source {
    Param(String),
    Query {
        validate: bool,
    },
    Body {
        validate: bool,
    },
    Header(LitStr),
    Cookie(LitStr),
    /// Built from the request alone: `FromRequest`.
    Extract,
    /// Built by an injected provider: `#[from(self.field)]`.
    From(Vec<Ident>),
    Ext,
    Request,
}

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let args: Args = syn::parse2(attr)?;
    let item: ItemImpl = syn::parse2(item)?;
    let self_ty = item.self_ty.clone();
    let generic = item.trait_.is_some() || !item.generics.params.is_empty();
    match expand_impl(args, item) {
        Ok(tokens) => Ok(tokens),
        // Report the mistake once: without this stub the module would add
        // "`X` is not a controller", which sends the reader the wrong way.
        Err(error) if !generic => {
            let error = error.to_compile_error();
            Ok(quote! {
                #error
                impl<__M: 'static> ::rest_rs::Controller<__M> for #self_ty {
                    async fn mount(
                        _: ::std::sync::Arc<Self>,
                        _: &mut ::rest_rs::Container,
                        _: &mut ::rest_rs::Router,
                    ) -> ::rest_rs::Result<()> {
                        ::rest_rs::Result::Ok(())
                    }
                }
            })
        }
        Err(error) => Err(error),
    }
}

fn expand_impl(mut args: Args, mut item: ItemImpl) -> Result<TokenStream> {
    if let Type::Path(path) = &*item.self_ty {
        if let Some(segment) = path.path.segments.last() {
            args.controller = segment.ident.to_string();
        }
    }
    if item.trait_.is_some() || !item.generics.params.is_empty() {
        return Err(Error::new(
            item.span(),
            "`#[controller]` needs a plain `impl Type { .. }` block",
        ));
    }

    let mut routes = Vec::new();
    // Every guard and interceptor type used anywhere in this controller: the
    // module must be able to supply each of them.
    let mut needed: Vec<Type> = args
        .guards
        .iter()
        .chain(&args.interceptors)
        .filter_map(Hook::provider)
        .cloned()
        .collect();
    for member in &mut item.items {
        if let ImplItem::Fn(function) = member {
            if let Some(route) = expand_route(function, &args, &mut needed)? {
                routes.push(route);
            }
        }
    }

    let self_ty = &item.self_ty;
    Ok(quote! {
        #item

        impl<__M> ::rest_rs::Controller<__M> for #self_ty
        where
            __M: 'static #(+ ::rest_rs::Has<#needed>)*,
        {
            async fn mount(
                __this: ::std::sync::Arc<Self>,
                __container: &mut ::rest_rs::Container,
                __router: &mut ::rest_rs::Router,
            ) -> ::rest_rs::Result<()> {
                #(#routes)*
                ::rest_rs::Result::Ok(())
            }
        }
    })
}

fn expand_route(
    function: &mut ImplItemFn,
    args: &Args,
    needed: &mut Vec<Type>,
) -> Result<Option<TokenStream>> {
    // Pull our attributes off the method; everything else stays.
    let mut route: Option<(&str, LitStr)> = None;
    let mut guards = args.guards.clone();
    let mut interceptors = args.interceptors.clone();
    let mut kept = Vec::new();
    let mut status: Option<u16> = None;
    let mut hidden = false;
    for attr in std::mem::take(&mut function.attrs) {
        if let Some((_, method)) = METHODS.iter().find(|(name, _)| attr.path().is_ident(name)) {
            if route.is_some() {
                return Err(Error::new(
                    attr.span(),
                    "a handler can only have one route attribute",
                ));
            }
            let path = match &attr.meta {
                Meta::Path(_) => LitStr::new("", attr.span()),
                _ => attr.parse_args::<LitStr>()?,
            };
            route = Some((method, path));
        } else if attr.path().is_ident("guard") {
            let extra = attr.parse_args_with(Punctuated::<Hook, Token![,]>::parse_terminated)?;
            needed.extend(extra.iter().filter_map(Hook::provider).cloned());
            guards.extend(extra);
        } else if attr.path().is_ident("status") {
            let literal = attr.parse_args::<syn::LitInt>()?;
            let code: u16 = literal.base10_parse()?;
            if !(200..400).contains(&code) {
                return Err(Error::new(
                    literal.span(),
                    "`#[status(..)]` is the status of a successful response: 200-399. Return an `Error` for failures",
                ));
            }
            status = Some(code);
        } else if attr.path().is_ident("hidden") {
            hidden = true;
        } else if attr.path().is_ident("intercept") {
            let extra = attr.parse_args_with(Punctuated::<Hook, Token![,]>::parse_terminated)?;
            needed.extend(extra.iter().filter_map(Hook::provider).cloned());
            interceptors.extend(extra);
        } else {
            kept.push(attr);
        }
    }
    // A handler compiled only under some `#[cfg]` is only mounted under it.
    let conditions: Vec<Attribute> = kept
        .iter()
        .filter(|attr: &&Attribute| attr.path().is_ident("cfg"))
        .cloned()
        .collect();
    function.attrs = kept;

    let Some((method, path_lit)) = route else {
        return Ok(None); // a plain helper method
    };
    let signature = &function.sig;
    if signature.asyncness.is_none() {
        return Err(Error::new(
            signature.span(),
            "route handlers must be `async fn`",
        ));
    }
    if !matches!(signature.inputs.first(), Some(FnArg::Receiver(receiver)) if receiver.reference.is_some() && receiver.mutability.is_none())
    {
        return Err(Error::new(
            signature.span(),
            "route handlers must take `&self` as the first argument",
        ));
    }

    let path = join_paths(&args.prefix.value(), &path_lit.value());
    let path_params = path_params(&path);

    // What the OpenAPI document says about this route.
    let docs = crate::schema::docs(&function.attrs).unwrap_or_default();
    let mut doc_parameters = Vec::new();
    let mut doc_query = quote!(::std::option::Option::None);
    let mut doc_body = quote!(::std::option::Option::None);
    let probe = |ty: &Type| {
        quote! {{
            #[allow(unused_imports)]
            use ::rest_rs::openapi::__private::NoSchema as _;
            ::rest_rs::openapi::__private::Probe::<#ty>::new().schema()
        }}
    };

    let mut extract = Vec::new();
    let mut call_args = Vec::new();
    let mut bound_params = Vec::new();
    let mut has_body = false;
    let mut validated = false;
    let mut has_request = false;

    for (index, arg) in function.sig.inputs.iter_mut().enumerate().skip(1) {
        let FnArg::Typed(arg) = arg else {
            unreachable!("only the first argument can be a receiver")
        };
        let source = take_source(&mut arg.attrs, &arg.pat, &arg.ty)?;
        let ty = &arg.ty;
        let var = format_ident!("__arg_{index}");
        let validate =
            |enabled: bool| enabled.then(|| quote!(::rest_rs::Validate::validate(&#var)?;));
        match source {
            Source::Param(name) => {
                if !path_params.contains(&name) {
                    return Err(Error::new(
                        arg.pat.span(),
                        format!("route `{path}` has no path parameter `{{{name}}}`"),
                    ));
                }
                extract.push(quote!(let #var: #ty = __req.param(#name)?;));
                let schema = probe(ty);
                doc_parameters.push(quote! {
                    ::rest_rs::openapi::Parameter { name: #name, location: "path", required: true, schema: #schema }
                });
                bound_params.push(name);
                call_args.push(quote!(#var));
            }
            Source::Query { validate: enabled } => {
                validated |= enabled;
                let check = validate(enabled);
                extract.push(quote!(let #var: #ty = __req.query()?; #check));
                doc_query = probe(ty);
                call_args.push(quote!(#var));
            }
            source @ (Source::Header(_) | Source::Cookie(_)) => {
                let is_cookie = matches!(source, Source::Cookie(_));
                let (Source::Header(name) | Source::Cookie(name)) = source else {
                    unreachable!()
                };
                let (kind, name, lookup) = if is_cookie {
                    let name = name.value();
                    ("cookie", name.clone(), quote!(__req.cookie(#name)))
                } else {
                    let name = name.value().to_ascii_lowercase();
                    (
                        "header",
                        name.clone(),
                        quote!(__req.header(#name).map(::std::string::ToString::to_string)),
                    )
                };
                let schema = probe(ty);
                let required = !is_option(ty);
                doc_parameters.push(quote! {
                    ::rest_rs::openapi::Parameter { name: #name, location: #kind, required: #required, schema: #schema }
                });
                let missing = format!("missing {kind} `{name}`");
                let invalid = format!("invalid {kind} `{name}`");
                if is_option(ty) {
                    extract.push(quote! {
                        let #var: #ty = match #lookup {
                            ::std::option::Option::Some(raw) => ::std::option::Option::Some(raw.parse().map_err(|_| {
                                ::rest_rs::Error::bad_request(#invalid)
                            })?),
                            ::std::option::Option::None => ::std::option::Option::None,
                        };
                    });
                } else {
                    extract.push(quote! {
                        let #var: #ty = #lookup
                            .ok_or_else(|| ::rest_rs::Error::bad_request(#missing))?
                            .parse()
                            .map_err(|_| ::rest_rs::Error::bad_request(#invalid))?;
                    });
                }
                call_args.push(quote!(#var));
            }
            Source::Extract => {
                extract.push(quote! {
                    let #var: #ty = <#ty as ::rest_rs::FromRequest>::from_request(&mut __req).await?;
                });
                call_args.push(quote!(#var));
            }
            Source::From(fields) => {
                extract.push(quote! {
                    let #var: #ty = ::rest_rs::Provide::<#ty>::provide(&*__this #(.#fields)*, &mut __req).await?;
                });
                call_args.push(quote!(#var));
            }
            Source::Ext => {
                extract.push(quote!(let #var: #ty = __req.require::<#ty>()?;));
                call_args.push(quote!(#var));
            }
            Source::Body { validate: enabled } => {
                if has_body {
                    return Err(Error::new(
                        arg.pat.span(),
                        "a handler can only have one `#[body]` argument",
                    ));
                }
                has_body = true;
                validated |= enabled;
                let check = validate(enabled);
                // Spanned to the type, so a missing `Deserialize` or
                // `Validate` is reported on the argument.
                extract
                    .push(quote_spanned!(ty.span()=> let #var: #ty = __req.json().await?; #check));
                doc_body = probe(ty);
                call_args.push(quote!(#var));
            }
            Source::Request => {
                if has_request {
                    return Err(Error::new(
                        arg.pat.span(),
                        "a handler can only take `Request` once",
                    ));
                }
                has_request = true;
                call_args.push(quote!(__req));
            }
        }
    }

    if !has_request {
        if let Some(unbound) = path_params.iter().find(|name| !bound_params.contains(name)) {
            return Err(Error::new(
                path_lit.span(),
                format!("path parameter `{{{unbound}}}` is not used; add a `#[param] {unbound}: T` argument"),
            ));
        }
    }
    // Parameters the handler reads from the `Request` itself still belong
    // in the document: every `{name}` in a path must be described.
    for name in path_params
        .iter()
        .filter(|name| !bound_params.contains(name))
    {
        doc_parameters.push(quote! {
            ::rest_rs::openapi::Parameter {
                name: #name,
                location: "path",
                required: true,
                schema: ::std::option::Option::Some(|_| ::rest_rs::__private::string_schema()),
            }
        });
    }

    let doc_response = match &function.sig.output {
        syn::ReturnType::Type(_, ty) => match find_json(ty) {
            Some(inner) => probe(inner),
            None => quote!(::std::option::Option::None),
        },
        syn::ReturnType::Default => quote!(::std::option::Option::None),
    };
    let operation_id = function.sig.ident.to_string();
    let method_name = method;
    let guarded = !guards.is_empty();
    let controller = &args.controller;
    let tag = args.tag.clone().unwrap_or_else(|| {
        let short = controller.strip_suffix("Controller").unwrap_or(controller);
        if short.is_empty() {
            controller.clone()
        } else {
            short.to_owned()
        }
    });
    let resolve_guards = guards.iter().map(Hook::resolve);
    let resolve_interceptors = interceptors.iter().map(Hook::resolve);

    let name = &function.sig.ident;
    let method = format_ident!("{method}");
    let guard_vars: Vec<_> = (0..guards.len())
        .map(|i| format_ident!("__guard_{i}"))
        .collect();
    let interceptor_vars: Vec<_> = (0..interceptors.len())
        .map(|i| format_ident!("__interceptor_{i}"))
        .collect();

    // `#[status(201)]` replaces the default `200`; a status the handler
    // chose itself, and every error, is left alone.
    // A handler that returns nothing answers `204`; `#[status]` replaces
    // that default too.
    let returns_nothing = match &function.sig.output {
        syn::ReturnType::Default => true,
        syn::ReturnType::Type(_, ty) => is_unit(ty),
    };
    let replaceable = if returns_nothing {
        quote!(
            __res.status == ::rest_rs::StatusCode::OK
                || __res.status == ::rest_rs::StatusCode::NO_CONTENT
        )
    } else {
        quote!(__res.status == ::rest_rs::StatusCode::OK)
    };
    let set_status = match status {
        Some(code) => quote! {
            if #replaceable {
                if let ::std::result::Result::Ok(__status) = ::rest_rs::StatusCode::from_u16(#code) {
                    __res.status = __status;
                }
            }
        },
        None => quote!(),
    };
    let doc_status = status.unwrap_or(if returns_nothing { 204 } else { 200 });

    // Extract the arguments, call the method, turn the output into a response.
    let invoke = quote! {
        #(#extract)*
        let __out = __this.#name(#(#call_args),*).await;
        #[allow(unused_mut)]
        let mut __res = ::rest_rs::IntoResponse::into_response(__out);
        #set_status
        ::rest_rs::Result::<::rest_rs::Response>::Ok(__res)
    };

    // Without interceptors the handler runs inline. With interceptors it
    // becomes the innermost `Next`, wrapped by each interceptor in turn.
    let run = match interceptor_vars.split_first() {
        None => invoke,
        Some((outermost, inner)) => {
            let wrap = inner.iter().rev().map(|var| {
                quote! {
                    let __next = ::rest_rs::Next::new(move |__req: ::rest_rs::Request| async move {
                        ::rest_rs::Interceptor::intercept(&*#var, __req, __next).await
                    });
                }
            });
            quote! {
                let __next = ::rest_rs::Next::new(move |mut __req: ::rest_rs::Request| async move { #invoke });
                #(#wrap)*
                ::rest_rs::Result::<::rest_rs::Response>::Ok(
                    ::rest_rs::Interceptor::intercept(&*#outermost, __req, __next).await,
                )
            }
        }
    };

    Ok(Some(quote! {
        #(#conditions)*
        {
            let __this = __this.clone();
            __container.add_operation(::rest_rs::openapi::Operation {
                method: #method_name,
                path: #path,
                id: #operation_id,
                controller: #controller,
                tag: #tag,
                validated: #validated,
                hidden: #hidden,
                docs: #docs,
                parameters: ::std::vec![#(#doc_parameters),*],
                query: #doc_query,
                body: #doc_body,
                response: #doc_response,
                status: #doc_status,
                guarded: #guarded,
            });
            #(let #guard_vars = #resolve_guards;)*
            #(let #interceptor_vars = #resolve_interceptors;)*
            __router.add(::rest_rs::Method::#method, #path, move |mut __req: ::rest_rs::Request| {
                let __this = __this.clone();
                #(let #guard_vars = #guard_vars.clone();)*
                #(let #interceptor_vars = #interceptor_vars.clone();)*
                #[allow(unused_mut, unused_variables)]
                async move {
                    #(::rest_rs::Guard::check(&*#guard_vars, &mut __req).await?;)*
                    #run
                }
            });
        }
    }))
}

/// Remove and interpret the source attribute (`#[param]`, `#[body]`, ...) of an argument.
fn take_source(attrs: &mut Vec<Attribute>, pat: &Pat, ty: &Type) -> Result<Source> {
    let mut source = None;
    let mut kept = Vec::new();
    for attr in std::mem::take(attrs) {
        let Some(kind) = SOURCES.iter().find(|kind| attr.path().is_ident(kind)) else {
            kept.push(attr);
            continue;
        };
        if source.is_some() {
            return Err(Error::new(
                attr.span(),
                "an argument can only have one source attribute",
            ));
        }
        source = Some(match *kind {
            "param" => {
                let name = match &attr.meta {
                    Meta::Path(_) => match pat {
                        Pat::Ident(ident) => ident.ident.to_string(),
                        _ => {
                            return Err(Error::new(
                                pat.span(),
                                "name the parameter: `#[param(\"id\")]`",
                            ))
                        }
                    },
                    _ => attr.parse_args::<LitStr>()?.value(),
                };
                Source::Param(name)
            }
            "query" => Source::Query {
                validate: wants_validation(&attr)?,
            },
            "body" => Source::Body {
                validate: wants_validation(&attr)?,
            },
            "header" => Source::Header(attr.parse_args::<LitStr>().map_err(|_| {
                Error::new(attr.span(), "name the header: `#[header(\"x-api-key\")]`")
            })?),
            "cookie" => Source::Cookie(attr.parse_args::<LitStr>().map_err(|_| {
                Error::new(attr.span(), "name the cookie: `#[cookie(\"session\")]`")
            })?),
            "extract" => Source::Extract,
            "from" => {
                let usage = "name the injected provider: `#[from(self.auth)]`";
                let path: syn::ExprField = attr
                    .parse_args()
                    .map_err(|_| Error::new(attr.span(), usage))?;
                let mut fields = Vec::new();
                let mut current = syn::Expr::Field(path);
                loop {
                    match current {
                        syn::Expr::Field(field) => {
                            let syn::Member::Named(name) = field.member else {
                                return Err(Error::new(attr.span(), usage));
                            };
                            fields.insert(0, name);
                            current = *field.base;
                        }
                        syn::Expr::Path(base) if base.path.is_ident("self") => break,
                        _ => return Err(Error::new(attr.span(), usage)),
                    }
                }
                Source::From(fields)
            }
            _ => Source::Ext,
        });
    }
    *attrs = kept;

    if let Some(source) = source {
        return Ok(source);
    }
    // `Request`, `rest_rs::Request`, `prelude::Request`; not `dto::Request`.
    let is_request = matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Request")
        && (path.path.segments.len() == 1
            || path.path.segments.iter().any(|segment| segment.ident == "rest_rs" || segment.ident == "rest_rs_http")));
    if is_request {
        return Ok(Source::Request);
    }
    Err(Error::new(
        pat.span(),
        "say where this argument comes from: `#[param]`, `#[query]`, `#[body]`, `#[header(\"name\")]`, `#[cookie(\"name\")]`, `#[ext]`, `#[extract]` or `#[from(self.field)]` \
         (or take `req: Request`)",
    ))
}

/// `#[body]` -> false, `#[body(validate)]` -> true
fn wants_validation(attr: &Attribute) -> Result<bool> {
    match &attr.meta {
        Meta::Path(_) => Ok(false),
        _ => {
            let option: Ident = attr.parse_args()?;
            if option == "validate" {
                Ok(true)
            } else {
                Err(Error::new(
                    option.span(),
                    "unknown option; expected `validate`",
                ))
            }
        }
    }
}

/// The `T` of the first `Json<T>` inside a return type such as
/// `Result<Json<T>>` or `(StatusCode, Json<T>)`.
fn find_json(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Path(path) => {
            let segment = path.path.segments.last()?;
            let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments else {
                return None;
            };
            let mut inner = arguments.args.iter().filter_map(|argument| match argument {
                syn::GenericArgument::Type(ty) => Some(ty),
                _ => None,
            });
            if segment.ident == "Json" {
                inner.next()
            } else {
                inner.find_map(find_json)
            }
        }
        Type::Tuple(tuple) => tuple.elems.iter().find_map(find_json),
        _ => None,
    }
}

/// `()` or `Result<(), _>` (under any name ending in `Result`).
fn is_unit(ty: &Type) -> bool {
    match ty {
        Type::Tuple(tuple) => tuple.elems.is_empty(),
        Type::Path(path) => path.path.segments.last().is_some_and(|segment| {
            segment.ident.to_string().ends_with("Result")
                && matches!(&segment.arguments, syn::PathArguments::AngleBracketed(arguments)
                    if matches!(arguments.args.first(), Some(syn::GenericArgument::Type(first)) if is_unit(first)))
        }),
        _ => false,
    }
}

fn is_option(ty: &Type) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Option"))
}

fn join_paths(prefix: &str, path: &str) -> String {
    let mut joined = String::new();
    for part in [prefix, path] {
        let part = part.trim_matches('/');
        if !part.is_empty() {
            joined.push('/');
            joined.push_str(part);
        }
    }
    if joined.is_empty() {
        joined.push('/');
    }
    joined
}

/// Names of the `{name}` and `{*name}` segments in a route path.
fn path_params(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else { break };
        names.push(after[..end].trim_start_matches('*').to_string());
        rest = &after[end + 1..];
    }
    names
}
