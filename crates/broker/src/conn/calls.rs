// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Calls a connection answers in one step: the person's ID and recovery
//! kit, a maker, and blob calls, which run on the blocking pool a few at a
//! time.

use std::sync::Arc;

use isonomic_proto::{Call, ErrorCode, Outcome, Reply, WireError};

use crate::limits::Shared;
use crate::models::ModelsAnswer;
use crate::Services;

/// An `identity.*` call (shell only: `authorize` has run). The recovery
/// kit's words travel in these replies and are never logged here.
pub(super) async fn identity(services: &Services, call: Call) -> Outcome {
    let identity = &services.identity;
    let answered = match call {
        Call::IdentityGet(_) => identity.get().await.map(Reply::Identity),
        Call::IdentityKitExport(params) => identity
            .kit_export(params.person_asked)
            .await
            .map(Reply::RecoveryKit),
        Call::IdentityKitRestore(restore) => {
            identity.kit_restore(restore).await.map(Reply::KitRestored)
        }
        Call::IdentityKitSaved(_) => identity.kit_saved().await.map(|()| Reply::Done {}),
        Call::IdentityKitStatus(_) => identity.kit_status().await.map(Reply::KitStatus),
        other => Err(WireError::new(
            ErrorCode::UnknownMethod,
            format!("this engine does not serve {} yet", other.method()),
        )),
    };
    answered.map_or_else(Outcome::Error, Outcome::Result)
}

/// `makers.get` (shell only: `authorize` has run): one maker list across
/// both catalogues. The connector catalogue's record first, then the model
/// catalogue's, which `models.maker` also answers.
pub(super) async fn makers(services: &Services, call: Call) -> Outcome {
    let Call::MakersGet(get) = call else {
        return Outcome::Error(WireError::new(
            ErrorCode::UnknownMethod,
            format!("this engine does not serve {} yet", call.method()),
        ));
    };
    match services
        .connections
        .call(Call::MakersGet(get.clone()))
        .await
    {
        // Not a connector's maker, or no connections service.
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Unsupported) => {}
        answered => return answered.map_or_else(Outcome::Error, Outcome::Result),
    }
    match services.models.answer(None, Call::ModelsMaker(get)).await {
        Ok(ModelsAnswer::Reply(reply)) => Outcome::Result(reply),
        Ok(_) => Outcome::Error(WireError::new(
            ErrorCode::Internal,
            "the model catalogue answered a maker with a stream",
        )),
        Err(error) => Outcome::Error(error),
    }
}

/// A `blobs.*` call for `app`. At most `Limits::blob_calls` run at once,
/// across every connection; the rest wait here, holding no thread.
pub(super) async fn blobs(
    services: &Arc<Services>,
    shared: &Shared,
    app: Option<String>,
    call: Call,
) -> Outcome {
    let Ok(_turn) = shared.blob_calls.acquire().await else {
        return Outcome::Error(WireError::new(ErrorCode::Internal, "the blob store closed"));
    };
    let services = Arc::clone(services);
    let work = move || services.blobs.answer(app.as_deref(), call);
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(reply)) => Outcome::Result(reply),
        Ok(Err(error)) => Outcome::Error(error),
        Err(_) => Outcome::Error(WireError::new(
            ErrorCode::Internal,
            "the blob store stopped answering",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::BoxFuture;
    use crate::limits::Limits;
    use isonomic_proto::makers::{GetMaker, Maker};
    use isonomic_proto::{Bytes, Manifest};

    fn services(dir: &std::path::Path) -> Arc<Services> {
        Arc::new(Services {
            apps: Arc::new(crate::Apps::new(
                registry::GrantStore::in_memory().unwrap(),
                crate::TokenKey::fixed([1; 32]),
            )),
            blobs: crate::Blobs::open(&dir.join("blobs"), &dir.join("registry.db")).unwrap(),
            events: crate::Events::default(),
            sql: crate::Sql::new(Arc::new(appdb::StandIn::default())),
            agents: Arc::new(crate::NoAgents),
            models: Arc::new(crate::NoModels),
            identity: Arc::new(crate::NoIdentity),
            connections: Arc::new(crate::NoConnections),
            account: Arc::new(crate::NoAccount),
            backup: Arc::new(crate::NoBackup),
        })
    }

    /// Makers by id, named after where they were found.
    struct Named(&'static str, &'static str);

    fn named(found: &str, id: &str, held: &str) -> Result<Reply, WireError> {
        match id == held {
            true => Ok(Reply::Maker(Maker::new(id, found))),
            false => Err(WireError::new(
                ErrorCode::NotFound,
                format!("no maker {id}"),
            )),
        }
    }

    impl crate::connections::Connections for Named {
        fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, WireError>> {
            let Call::MakersGet(get) = call else {
                panic!("not a maker call: {call:?}");
            };
            Box::pin(async move { named("connectors", &get.id, self.0) })
        }
    }

    impl crate::Models for Named {
        fn answer<'a>(
            &'a self,
            _: Option<&'a Manifest>,
            call: Call,
        ) -> BoxFuture<'a, Result<ModelsAnswer, WireError>> {
            let Call::ModelsMaker(get) = call else {
                panic!("not models.maker: {call:?}");
            };
            Box::pin(async move { named("models", &get.id, self.1).map(ModelsAnswer::Reply) })
        }
    }

    #[tokio::test]
    async fn a_maker_is_the_connectors_then_the_models() {
        let dir = tempfile::tempdir().unwrap();
        let mut both = Arc::into_inner(services(dir.path())).unwrap();
        both.connections = Arc::new(Named("lab", "-"));
        both.models = Arc::new(Named("-", "lab"));
        let get = |id: &str| Call::MakersGet(GetMaker { id: id.into() });
        let found = |outcome: Outcome| match outcome {
            Outcome::Result(Reply::Maker(maker)) => maker.name,
            other => panic!("{other:?}"),
        };
        // Held by both: the connectors' record.
        assert_eq!(found(makers(&both, get("lab")).await), "connectors");
        both.connections = Arc::new(Named("-", "-"));
        assert_eq!(found(makers(&both, get("lab")).await), "models");
        // With no connections service at all, still the models'.
        both.connections = Arc::new(crate::NoConnections);
        assert_eq!(found(makers(&both, get("lab")).await), "models");
        let Outcome::Error(error) = makers(&both, get("nobody")).await else {
            panic!("an unknown maker was found");
        };
        assert_eq!(error.code, ErrorCode::NotFound);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blob_calls_past_the_limit_wait_their_turn_and_all_finish() {
        let dir = tempfile::tempdir().unwrap();
        let services = services(dir.path());
        let shared = Shared::new(Limits {
            blob_calls: 1,
            ..Limits::default()
        });
        // The one turn is taken: every call waits, none reaches the pool.
        let held = shared.blob_calls.acquire().await.unwrap();
        let mut calls = Vec::new();
        for n in 0..64u8 {
            let services = Arc::clone(&services);
            let shared = Arc::clone(&shared);
            calls.push(tokio::spawn(async move {
                let put = Call::BlobsPut {
                    content_type: "text/plain".into(),
                    data: Bytes(vec![n; 16]),
                };
                blobs(&services, &shared, Some("com.isonomic.many".into()), put).await
            }));
        }
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(calls.iter().all(|call| !call.is_finished()));
        assert_eq!(shared.blob_calls.available_permits(), 0);

        drop(held);
        for call in calls {
            let outcome = call.await.unwrap();
            assert!(
                matches!(outcome, Outcome::Result(Reply::Blob(_))),
                "{outcome:?}"
            );
        }
        assert_eq!(shared.blob_calls.available_permits(), 1);
    }
}
