use proc_macro2::TokenStream;
use quote::{quote, quote_spanned, ToTokens};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    braced, parenthesized, token, Error, Fields, Ident, ItemStruct, Path, PathSegment, Result,
    Token, Type,
};

/// One entry of `imports(...)`: a module and the providers taken from it.
struct Import {
    module: Path,
    types: Vec<Type>,
}

/// One entry of `binds(...)`: `dyn Trait => Implementation`.
struct Bind {
    interface: Type,
    implementation: Type,
}

impl Parse for Bind {
    fn parse(input: ParseStream) -> Result<Self> {
        let interface: Type = input.parse()?;
        if !matches!(interface, Type::TraitObject(_)) {
            return Err(Error::new(
                interface.span(),
                "expected a trait object: `binds(dyn Trait => Implementation)`",
            ));
        }
        input.parse::<Token![=>]>()?;
        Ok(Self {
            interface,
            implementation: input.parse()?,
        })
    }
}

#[derive(Default)]
struct Args {
    imports: Vec<Import>,
    providers: Vec<Type>,
    binds: Vec<Bind>,
    controllers: Vec<Type>,
    exports: Vec<Type>,
    lifecycle: Vec<Type>,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut args = Args::default();
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            let content;
            parenthesized!(content in input);
            match key.to_string().as_str() {
                "imports" => {
                    args.imports
                        .extend(Punctuated::<Import, Token![,]>::parse_terminated(&content)?);
                }
                "providers" => args
                    .providers
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                "binds" => args
                    .binds
                    .extend(Punctuated::<Bind, Token![,]>::parse_terminated(&content)?),
                "controllers" => args
                    .controllers
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                "exports" => args
                    .exports
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                "lifecycle" => args
                    .lifecycle
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                _ => {
                    return Err(Error::new(
                        key.span(),
                        "unknown module option; expected `imports`, `providers`, `binds`, `controllers`, `exports` or `lifecycle`",
                    ));
                }
            }
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(args)
    }
}

/// `a::Other` -> module only; `a::Other::{X, dyn Y}` -> module plus imported providers.
impl Parse for Import {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut module = Path {
            leading_colon: input.parse()?,
            segments: Punctuated::new(),
        };
        let mut types = Vec::new();
        loop {
            module
                .segments
                .push(PathSegment::from(input.call(Ident::parse_any)?));
            if !input.peek(Token![::]) {
                break;
            }
            input.parse::<Token![::]>()?;
            if input.peek(token::Brace) {
                let content;
                braced!(content in input);
                types.extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?);
                break;
            }
        }
        Ok(Self { module, types })
    }
}

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let args: Args = syn::parse2(attr)?;
    let item: ItemStruct = syn::parse2(item)?;
    if !matches!(item.fields, Fields::Unit) || !item.generics.params.is_empty() {
        return Err(Error::new(
            item.span(),
            "a module must be a unit struct: `pub struct AppModule;`",
        ));
    }
    let name = &item.ident;

    // The same type listed twice would otherwise surface as a confusing
    // "conflicting implementations" error from generated code.
    let mut seen = std::collections::HashSet::new();
    let supplied = args
        .providers
        .iter()
        .chain(&args.controllers)
        .chain(args.binds.iter().map(|bind| &bind.interface))
        .chain(args.imports.iter().flat_map(|import| &import.types));
    for ty in supplied {
        if !seen.insert(ty.to_token_stream().to_string()) {
            return Err(Error::new(
                ty.span(),
                "this type is supplied more than once in this module; list it in only one of `providers`, `binds`, `controllers` or `imports`",
            ));
        }
    }

    for bind in &args.binds {
        let implementation = bind.implementation.to_token_stream().to_string();
        if args
            .providers
            .iter()
            .any(|provider| provider.to_token_stream().to_string() == implementation)
        {
            return Err(Error::new(
                bind.implementation.span(),
                "this type is already bound here; remove it from `providers(...)` so it is only reachable through the trait",
            ));
        }
    }

    // Providers and controllers are owned (and built) by this module. The span
    // of each entry is kept so that "X is not available" points at the entry.
    let owned = args.providers.iter().chain(&args.controllers).map(|ty| {
        quote_spanned! {ty.span()=>
            impl ::rest_rs::Has<#ty> for #name {
                fn resolve(
                    container: &mut ::rest_rs::Container,
                ) -> ::rest_rs::BootFuture<'_, ::rest_rs::Result<::std::sync::Arc<#ty>>> {
                    ::std::boxed::Box::pin(container.get_or_build::<#name, #ty>())
                }
            }
        }
    });

    // A binding hands the implementation out as the trait object. An
    // implementation this module imports is the imported instance (the one
    // every other module sees); otherwise this module builds its own.
    let imported_types: Vec<String> = args
        .imports
        .iter()
        .flat_map(|import| &import.types)
        .map(|ty| ty.to_token_stream().to_string())
        .collect();
    let bound = args.binds.iter().map(|bind| {
        let interface = &bind.interface;
        let implementation = &bind.implementation;
        let instance = if imported_types.contains(&implementation.to_token_stream().to_string()) {
            quote!(<#name as ::rest_rs::Has<#implementation>>::resolve(container))
        } else {
            quote!(container.get_or_build::<#name, #implementation>())
        };
        quote_spanned! {implementation.span()=>
            impl ::rest_rs::Has<#interface> for #name {
                fn resolve(
                    container: &mut ::rest_rs::Container,
                ) -> ::rest_rs::BootFuture<'_, ::rest_rs::Result<::std::sync::Arc<#interface>>> {
                    ::std::boxed::Box::pin(async move {
                        if let ::std::option::Option::Some(replacement) = container.overridden::<#interface>() {
                            return ::rest_rs::Result::Ok(replacement);
                        }
                        let implementation: ::std::sync::Arc<#implementation> = #instance.await?;
                        ::rest_rs::Result::Ok(implementation as ::std::sync::Arc<#interface>)
                    })
                }
            }
        }
    });

    let imported = args.imports.iter().flat_map(|import| {
        let module = &import.module;
        import.types.iter().map(move |ty| {
            quote_spanned! {ty.span()=>
                impl ::rest_rs::Has<#ty> for #name {
                    fn resolve(
                        container: &mut ::rest_rs::Container,
                    ) -> ::rest_rs::BootFuture<'_, ::rest_rs::Result<::std::sync::Arc<#ty>>> {
                        ::rest_rs::__private::resolve_export::<#module, #ty>(container)
                    }
                }
            }
        })
    });

    let exported = args.exports.iter().map(|ty| {
        quote_spanned! {ty.span()=>
            impl ::rest_rs::Exports<#ty> for #name {}
        }
    });

    let import_modules = args.imports.iter().map(|import| &import.module);
    let providers = &args.providers;
    let interfaces = args.binds.iter().map(|bind| &bind.interface);
    let register_lifecycle = args.lifecycle.iter().map(|ty| {
        let spelled = ty.to_token_stream().to_string();
        let binding = args
            .binds
            .iter()
            .find(|bind| bind.implementation.to_token_stream().to_string() == spelled);
        match binding {
            // The implementation behind a trait binding: the same instance
            // the binding hands out. When a test replaces the trait, the
            // real implementation is never built, so it has no hooks to run.
            Some(bind) if !imported_types.contains(&spelled) => {
                let interface = &bind.interface;
                quote_spanned! {ty.span()=>
                    if container.overridden::<#interface>().is_none() {
                        let provider = container.get_or_build::<Self, #ty>().await?;
                        container.add_lifecycle(provider);
                    }
                }
            }
            _ => quote_spanned! {ty.span()=>
                let provider = <Self as ::rest_rs::Has<#ty>>::resolve(container).await?;
                container.add_lifecycle(provider);
            },
        }
    });
    let register_controllers = args.controllers.iter().map(|ty| {
        quote_spanned! {ty.span()=>
            let controller = <Self as ::rest_rs::Has<#ty>>::resolve(container).await?;
            <#ty as ::rest_rs::Controller<Self>>::mount(controller, container, router).await?;
        }
    });

    Ok(quote! {
        #item

        #(#owned)*
        #(#bound)*
        #(#imported)*
        #(#exported)*

        impl ::rest_rs::Module for #name {
            fn register<'a>(
                container: &'a mut ::rest_rs::Container,
                router: &'a mut ::rest_rs::Router,
            ) -> ::rest_rs::BootFuture<'a, ::rest_rs::Result<()>> {
                ::std::boxed::Box::pin(async move {
                    if !container.enter_module::<Self>() {
                        return ::rest_rs::Result::Ok(());
                    }
                    #(<#import_modules as ::rest_rs::Module>::register(container, router).await?;)*
                    #(<Self as ::rest_rs::Has<#providers>>::resolve(container).await?;)*
                    #(<Self as ::rest_rs::Has<#interfaces>>::resolve(container).await?;)*
                    #(#register_lifecycle)*
                    #(#register_controllers)*
                    ::rest_rs::Result::Ok(())
                })
            }
        }
    })
}
