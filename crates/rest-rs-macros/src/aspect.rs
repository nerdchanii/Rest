use proc_macro2::TokenStream;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{parse::Parser, Error, Expr, FnArg, ImplItemFn, Result, ReturnType, Token, Type};

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let aspects = Punctuated::<Expr, Token![,]>::parse_terminated.parse2(attr)?;
    if aspects.is_empty() {
        return Err(Error::new(
            proc_macro2::Span::call_site(),
            "expected an aspect: `#[around(Traced)]`",
        ));
    }
    let mut function: ImplItemFn = syn::parse2(item)?;
    if function.sig.asyncness.is_none() {
        return Err(Error::new(
            function.sig.span(),
            "`#[around]` only works on `async fn`",
        ));
    }

    let method = function.sig.ident.to_string();
    let target = if matches!(function.sig.inputs.first(), Some(FnArg::Receiver(_))) {
        quote!(::std::any::type_name::<Self>())
    } else {
        quote!(::std::module_path!())
    };

    // A method that returns `Result` fails when it returns `Err`; anything else never fails.
    // The type decides, not its name: `ApiResult<T>` is a `Result` too.
    let failed = match &function.sig.output {
        ReturnType::Type(_, ty) if !matches!(&**ty, Type::ImplTrait(_)) => quote! {
            |__output: &#ty| -> bool {
                #[allow(unused_imports)]
                use ::rest_rs::__private::NotAResult as _;
                ::rest_rs::__private::Outcome(__output).failed()
            }
        },
        _ => quote!(::rest_rs::__private::never_failed),
    };

    // The first aspect listed is the outermost one.
    let block = &function.block;
    let mut call = quote!(async move #block);
    for aspect in aspects.iter().rev() {
        call = quote!(::rest_rs::Aspect::around(&(#aspect), __point, #call));
    }

    function.block = syn::parse2(quote! {
        {
            let __point = ::rest_rs::JoinPoint::new(#target, #method, #failed);
            #call.await
        }
    })?;
    Ok(quote!(#function))
}
