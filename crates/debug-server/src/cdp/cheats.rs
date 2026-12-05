//! Cheats: codes in the engine's formats (`nds-ar`, `nds-raw`), run at
//! the end of every frame on the ARM9's bus (see `nds_debug::cheats`). A
//! cheat's id is its name unless the client gives one; adding a cheat with
//! an id that exists replaces it.

use nds_debug::cheats::Cheat;
use tonic::{Request, Response, Status};

use super::{Cdp, Reply};
use crate::proto::{self as cdp, cheats_server::Cheats};

fn message(cheat: &Cheat) -> cdp::Cheat {
    cdp::Cheat {
        id: cheat.id.clone(),
        name: cheat.name.clone(),
        format: cheat.format.clone(),
        code: cheat.text.clone(),
        enabled: cheat.enabled,
    }
}

#[tonic::async_trait]
impl Cheats for Cdp {
    async fn list(&self, _: Request<cdp::ListCheatsRequest>) -> Reply<cdp::ListCheatsReply> {
        let cheats = self.host.call(|m| m.cheats.list().iter().map(message).collect()).await?;
        Ok(Response::new(cdp::ListCheatsReply { cheats }))
    }

    async fn add(&self, request: Request<cdp::AddCheatRequest>) -> Reply<cdp::AddCheatReply> {
        let cheat =
            request.into_inner().cheat.ok_or_else(|| Status::invalid_argument("no cheat"))?;
        if cheat.name.is_empty() && cheat.id.is_empty() {
            return Err(Status::invalid_argument("a cheat needs a name"));
        }
        let reply = self
            .host
            .call(move |m| {
                match m.cheats.add(
                    &cheat.id,
                    &cheat.name,
                    &cheat.format,
                    &cheat.code,
                    cheat.enabled,
                ) {
                    Ok(added) => cdp::AddCheatReply {
                        cheat: Some(message(added)),
                        errors: Default::default(),
                    },
                    Err(errors) => {
                        cdp::AddCheatReply { cheat: None, errors: errors.into_iter().collect() }
                    }
                }
            })
            .await?;
        Ok(Response::new(reply))
    }

    async fn remove(
        &self,
        request: Request<cdp::RemoveCheatRequest>,
    ) -> Reply<cdp::RemoveCheatReply> {
        let id = request.into_inner().id;
        let found = self.host.call(move |m| m.cheats.remove(&id)).await?;
        if !found {
            return Err(Status::not_found("no such cheat"));
        }
        Ok(Response::new(cdp::RemoveCheatReply {}))
    }

    async fn set_enabled(
        &self,
        request: Request<cdp::SetCheatEnabledRequest>,
    ) -> Reply<cdp::SetCheatEnabledReply> {
        let cdp::SetCheatEnabledRequest { id, enabled } = request.into_inner();
        let name = id.clone();
        let found = self.host.call(move |m| m.cheats.set_enabled(&id, enabled)).await?;
        if !found {
            return Err(Status::not_found(format!("no cheat {name:?}")));
        }
        Ok(Response::new(cdp::SetCheatEnabledReply {}))
    }
}
