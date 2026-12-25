use proc_macro2::TokenStream;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Error, Expr, ImplItemFn, Result, ReturnType, Type};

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
    let returns_result = matches!(
        &function.sig.output,
        ReturnType::Type(_, ty) if matches!(&**ty, Type::Path(path)
            if path.path.segments.last().is_some_and(|segment| segment.ident == "Result"))
    );
    if !returns_result {
        return Err(Error::new(
            function.sig.output.span(),
            "`#[transactional]` needs a method that returns `Result`: `Err` is what rolls the transaction back",
        ));
    }

    let block = &function.block;
    function.block = syn::parse2(quote! {
        {
            (#db).transaction(async move #block).await
        }
    })?;
    Ok(quote!(#function))
}
