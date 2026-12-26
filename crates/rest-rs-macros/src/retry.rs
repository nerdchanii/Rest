use proc_macro2::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Error, Expr, FnArg, ImplItemFn, LitInt, Pat, Path, Result, ReturnType, Type};

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let mut times: Option<LitInt> = None;
    let mut delay_ms: Option<Expr> = None;
    let mut when: Option<Path> = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("times") {
            times = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("delay_ms") {
            delay_ms = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("when") {
            when = Some(meta.value()?.parse()?);
        } else {
            return Err(meta.error("unknown option; expected `times`, `delay_ms` or `when`"));
        }
        Ok(())
    });
    syn::parse::Parser::parse2(parser, attr)?;

    let times = times.ok_or_else(|| {
        Error::new(
            proc_macro2::Span::call_site(),
            "expected `times`: `#[retry(times = 3)]`",
        )
    })?;
    if times.base10_parse::<u32>()? < 2 {
        return Err(Error::new(
            times.span(),
            "`times` counts every attempt, so it must be at least 2",
        ));
    }

    let mut function: ImplItemFn = syn::parse2(item)?;
    if function.sig.asyncness.is_none() {
        return Err(Error::new(
            function.sig.span(),
            "`#[retry]` only works on `async fn`",
        ));
    }
    let returns_result = matches!(
        &function.sig.output,
        ReturnType::Type(_, ty) if matches!(&**ty, Type::Path(path)
            if path.path.segments.last().is_some_and(|segment| segment.ident == "Result"))
    );
    if !returns_result {
        return Err(Error::new(
            function.sig.output.span(),
            "`#[retry]` needs a method that returns `Result`",
        ));
    }

    // Every attempt works on its own copy of the arguments.
    let mut arguments = Vec::new();
    for input in &mut function.sig.inputs {
        let FnArg::Typed(argument) = input else {
            continue;
        };
        let Pat::Ident(name) = &mut *argument.pat else {
            return Err(Error::new(
                argument.pat.span(),
                "`#[retry]` needs plain argument names",
            ));
        };
        // `mut` moves to the per-attempt copy; the original is only cloned.
        arguments.push((name.mutability.take(), name.ident.clone()));
    }

    let (mutability, arguments): (Vec<_>, Vec<_>) = arguments.into_iter().unzip();
    let method = function.sig.ident.to_string();
    let delay_ms = delay_ms.map(|delay| quote!(#delay)).unwrap_or(quote!(0));
    let when = when
        .map(|path| quote!(#path))
        .unwrap_or(quote!(::rest_rs::__private::retry_always));
    let block = &function.block;

    function.block = syn::parse2(quote! {
        {
            let mut __attempt: u32 = 1;
            loop {
                #[allow(unused_variables)]
                let __result = async {
                    #(let #mutability #arguments = ::core::clone::Clone::clone(&#arguments);)*
                    #block
                }
                .await;
                match __result {
                    ::core::result::Result::Err(__error) if __attempt < #times && #when(&__error) => {
                        ::rest_rs::__private::before_retry(#method, __attempt, #delay_ms as u64, &__error).await;
                        __attempt += 1;
                    }
                    __outcome => break __outcome,
                }
            }
        }
    })?;
    Ok(quote!(#function))
}
