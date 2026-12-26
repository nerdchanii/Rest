use proc_macro2::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Error, Expr, ImplItemFn, Result, ReturnType};

pub fn expand(attr: TokenStream, item: TokenStream) -> Result<TokenStream> {
    let db: Expr = syn::parse2(attr).map_err(|e| {
        Error::new(
            e.span(),
            "name the database to open the transaction on: `#[transactional(self.db)]`",
        )
    })?;

    let mut function: ImplItemFn = syn::parse2(item)?;
    if function.sig.asyncness.is_none() {
        return Err(Error::new(
            function.sig.span(),
            "`#[transactional]` only works on `async fn`",
        ));
    }
    // Only the obvious mistake is caught here. Whether the type really is
    // a `Result` (it may be an alias such as `ApiResult<T>`) is checked by
    // the compiler against the generated code.
    if matches!(&function.sig.output, ReturnType::Default) {
        return Err(Error::new(
            function.sig.output.span(),
            "`#[transactional]` needs a method that returns `Result`: `Err` is what rolls the transaction back",
        ));
    }

    let block = &function.block;
    function.block = syn::parse2(quote! {
        {
            (#db).transaction(::rest_rs::__private::returns_result(async move #block)).await
        }
    })?;
    Ok(quote!(#function))
}
