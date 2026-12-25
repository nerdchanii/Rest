use rest_rs::prelude::*;

/// Who is making the request. Inserted by [`AuthGuard`], read with `#[ext]`.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub name: String,
}

/// Accepts `authorization: Bearer <name>`. A stand-in for real token checks.
#[injectable]
pub struct AuthGuard;

impl Guard for AuthGuard {
    async fn check(&self, req: &mut Request) -> Result<()> {
        let name = req
            .header("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|name| !name.is_empty())
            .ok_or_else(|| Error::unauthorized("missing bearer token"))?
            .to_owned();
        req.insert(CurrentUser { name });
        Ok(())
    }
}

#[module(providers(AuthGuard), exports(AuthGuard))]
pub struct AuthModule;
