use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    parenthesized, Error, Fields, Ident, ItemStruct, Path, PathSegment, Result, Token, Type,
    UseTree,
};

/// One entry of `imports(...)`: a module and the providers taken from it.
struct Import {
    module: Path,
    types: Vec<Ident>,
}

#[derive(Default)]
struct Args {
    imports: Vec<Import>,
    providers: Vec<Type>,
    controllers: Vec<Type>,
    exports: Vec<Type>,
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
                    for tree in Punctuated::<UseTree, Token![,]>::parse_terminated(&content)? {
                        args.imports.push(import(
                            tree,
                            Path {
                                leading_colon: None,
                                segments: Punctuated::new(),
                            },
                        )?);
                    }
                }
                "providers" => args
                    .providers
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                "controllers" => args
                    .controllers
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                "exports" => args
                    .exports
                    .extend(Punctuated::<Type, Token![,]>::parse_terminated(&content)?),
                _ => {
                    return Err(Error::new(
                        key.span(),
                        "unknown module option; expected `imports`, `providers`, `controllers` or `exports`",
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

/// `a::Other` -> module only; `a::Other::{X, Y}` -> module plus imported providers.
fn import(tree: UseTree, mut module: Path) -> Result<Import> {
    match tree {
        UseTree::Path(path) => {
            module.segments.push(PathSegment::from(path.ident));
            import(*path.tree, module)
        }
        UseTree::Name(name) => {
            module.segments.push(PathSegment::from(name.ident));
            Ok(Import {
                module,
                types: Vec::new(),
            })
        }
        UseTree::Group(group) => {
            if module.segments.is_empty() {
                return Err(Error::new(
                    group.span(),
                    "expected `Module::{Provider, ..}`",
                ));
            }
            let mut types = Vec::new();
            for item in group.items {
                match item {
                    UseTree::Name(name) => types.push(name.ident),
                    other => return Err(Error::new(other.span(), "expected a provider name")),
                }
            }
            Ok(Import { module, types })
        }
        other => Err(Error::new(
            other.span(),
            "expected `Module` or `Module::{Provider, ..}`",
        )),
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
    let register_controllers = args.controllers.iter().map(|ty| {
        quote_spanned! {ty.span()=>
            let controller = <Self as ::rest_rs::Has<#ty>>::resolve(container).await?;
            <#ty as ::rest_rs::Controller<Self>>::mount(controller, container, router).await?;
        }
    });

    Ok(quote! {
        #item

        #(#owned)*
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
                    #(#register_controllers)*
                    ::rest_rs::Result::Ok(())
                })
            }
        }
    })
}
