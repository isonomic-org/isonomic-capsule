// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Remote models in the gateway: the provider calls (`models.providers`,
//! `provider_add`, `provider_remove`), and a chat on a connected
//! provider's model. Connecting a provider is the person's opt-in; an app
//! still needs `remote` in its `models` capability.

use std::sync::Arc;

use isonomic_proto::auth::{authorize_model, Caller};
use isonomic_proto::models::{ModelDetail, ModelInfo, ModelState, StreamRequest};
use isonomic_proto::{Call, ErrorCode, Manifest, Reply, WireError};
use isonomic_provider::ChatStream;

use crate::providers::{ProviderEdit, Providers};
use crate::remote_switch::turned_off;
use crate::remote_usage::{metered, UsageBook, UsageKey, UsageTap};
use crate::Gateway;

/// What a remote model's conversation can hold when its provider does not
/// say: compaction works from this number.
pub const REMOTE_CONTEXT: u32 = 128_000;

impl Gateway {
    /// Serve the person's remote model providers, with remote models off
    /// if the person turned them off.
    pub fn with_providers(mut self, providers: Arc<Providers>) -> Self {
        if providers.kept_remote() == Some(false) {
            self.remote_on.send_replace(false);
        }
        self.providers = Some(providers);
        self
    }

    /// The providers, if this engine serves any.
    pub fn providers(&self) -> Option<&Arc<Providers>> {
        self.providers.as_ref()
    }

    /// What remote models used, per app, project and model; `None` when
    /// this engine serves no providers.
    pub fn remote_usage(&self) -> Option<&Arc<UsageBook>> {
        self.providers.as_ref().map(|p| p.usage())
    }

    /// A connected provider's model, by its id; `None` for any other id.
    pub fn remote_info(&self, model: &str) -> Option<ModelInfo> {
        self.providers.as_ref()?.info(model)
    }

    /// Whether `model` is, or may come to be, a connected provider's
    /// model: one listed now, or a name of a provider model's shape
    /// (`<provider>/<id>`, never `local:`) that no local model has. A
    /// provider can be connected, or list its models again, between a
    /// check and the call it guards, so the shape counts as much as the
    /// listing.
    pub fn may_be_remote(&self, model: &str) -> bool {
        if self.providers.is_none() {
            return false;
        }
        self.remote_info(model).is_some()
            || (!model.starts_with("local:")
                && model.contains('/')
                && self.catalogue().get(model).is_none())
    }

    /// Whether the app with `manifest` (the window, for `None`) may use
    /// remote models, asked for `model` whether or not a provider lists
    /// it now. Refused as for a model that does not exist.
    pub fn check_remote_model(
        &self,
        manifest: Option<&Manifest>,
        model: &str,
    ) -> Result<(), WireError> {
        self.remote_allowed(crate::service::caller(manifest), model)
    }

    /// Every remote model `allowed` lets through.
    pub(crate) fn remote_models(&self, allowed: impl Fn(&str) -> bool) -> Vec<ModelInfo> {
        let Some(providers) = &self.providers else {
            return Vec::new();
        };
        let mut models = providers.models();
        models.retain(|m| allowed(&m.id));
        models
    }

    /// Let `caller` use the remote model `id`, or answer as for a model
    /// that does not exist: an app without remote models does not learn
    /// which ones the person connected.
    pub(crate) fn remote_allowed(&self, caller: Caller<'_>, id: &str) -> Result<(), WireError> {
        authorize_model(caller, id, true)
            .map_err(|_| WireError::new(ErrorCode::UnknownModel, format!("no model {id}")))
    }

    /// `models.info` for a remote model: always ready, with no file.
    pub(crate) fn remote_detail(
        &self,
        caller: Caller<'_>,
        info: ModelInfo,
    ) -> Result<ModelDetail, WireError> {
        self.remote_allowed(caller, &info.id)?;
        Ok(ModelDetail {
            info,
            size_bytes: None,
            license: None,
            state: ModelState::Ready,
        })
    }

    /// A call that only local models answer, named for a remote one.
    pub(crate) fn local_only(
        &self,
        caller: Caller<'_>,
        model: &str,
        what: &str,
    ) -> Result<(), WireError> {
        match self.remote_info(model) {
            None => Ok(()),
            Some(info) => {
                self.remote_allowed(caller, &info.id)?;
                Err(WireError::new(
                    ErrorCode::Unsupported,
                    format!("{model} is a remote model; {what}"),
                ))
            }
        }
    }

    /// Open a chat on the remote model `model`, if it is one: refused while
    /// remote models are off, and ended when they are turned off. The
    /// provider's usage goes to `tap`, and to the usage book under `key`.
    pub(crate) async fn remote_chat(
        &self,
        caller: Caller<'_>,
        model: &str,
        request: StreamRequest,
        meter: (Option<UsageKey>, UsageTap),
    ) -> Option<Result<(String, ChatStream), WireError>> {
        let providers = self.providers.as_ref()?;
        let info = providers.info(model)?;
        let open = async {
            self.remote_allowed(caller, &info.id)?;
            self.remote_switch_on()?;
            let Some(found) = providers.find(model) else {
                let message = "This provider's key is not in the computer's key store. \
                               Connect the provider again.";
                return Err(crate::unavailable(message));
            };
            let chat = crate::chat::chat_request(found.info.id.clone(), request)?;
            let (key, tap) = meter;
            let opened = found.remote.chat(&found.upstream, &chat, tap.clone());
            let stream = self.switched(opened).await?;
            // Outside the switch: a finish already come wins over it.
            let stream = crate::remote_hold::held(stream, found.hold);
            // The book counts the reply once it is dropped, however it
            // ended: whole, stopped, failed or cut by the switch.
            let stream = match key {
                Some(key) => {
                    let book = Arc::clone(providers.usage());
                    metered(stream, tap, book, key, found.info.id.clone())
                }
                None => stream,
            };
            Ok((found.info.id, stream))
        };
        Some(open.await)
    }

    /// Answer one provider call. The broker has kept apps out.
    pub(crate) async fn providers_reply(&self, call: Call) -> Result<Reply, WireError> {
        let Some(providers) = &self.providers else {
            let message = "This engine has no remote model providers.";
            return Err(WireError::new(ErrorCode::Unsupported, message));
        };
        match call {
            Call::ModelsProviders(_) => Ok(Reply::Providers(providers.list())),
            Call::ModelsProviderAdd(add) => providers.add(add).await.map(Reply::Provider),
            Call::ModelsProviderRemove(remove) => {
                providers.remove(&remove.id)?;
                Ok(Reply::Done {})
            }
            Call::ModelsProviderTest(test) => providers.test(&test.id).await.map(Reply::Provider),
            Call::ModelsProviderEdit(edit) => {
                let edit = ProviderEdit {
                    id: edit.id,
                    name: edit.name,
                    url: edit.url,
                    secret: edit.secret,
                };
                providers.edit(edit).await.map(Reply::Provider)
            }
            Call::ModelsUsage(asked) => Ok(Reply::Usage(usage_rows(
                &providers.usage().entries(),
                asked.app.as_deref(),
            ))),
            other => Err(WireError::new(
                ErrorCode::UnknownMethod,
                format!("{} is not a provider call", other.method()),
            )),
        }
    }

    /// List every provider's models again; the engine calls it at start.
    pub async fn refresh_providers(&self) {
        if let Some(providers) = &self.providers {
            providers.refresh().await;
        }
    }

    /// List every provider's models again now, and each time remote models
    /// are turned back on. While they are off nothing is listed, and a
    /// listing under way is dropped. Ends with the gateway.
    pub fn keep_providers_listed(
        self: &Arc<Self>,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let gateway = Arc::downgrade(self);
        let mut on = self.remote_models_state();
        async move {
            loop {
                if *on.borrow_and_update() {
                    let Some(gateway) = gateway.upgrade() else {
                        return;
                    };
                    tokio::select! {
                        biased;
                        Ok(()) = turned_off(&mut on) => {}
                        () = gateway.refresh_providers() => {}
                    }
                }
                if on.changed().await.is_err() {
                    return;
                }
            }
        }
    }
}

/// `models.usage`: one row per app, project and model, the window's own
/// without an app; only `app`'s rows when one is named.
fn usage_rows(
    entries: &[crate::usage_book::UsageEntry],
    app: Option<&str>,
) -> Vec<isonomic_proto::usage::ModelUsage> {
    use crate::remote_usage::SHELL_APP;
    entries
        .iter()
        .filter(|e| app.is_none_or(|app| e.key.app == app && app != SHELL_APP))
        .map(|e| isonomic_proto::usage::ModelUsage {
            app: (e.key.app != SHELL_APP).then(|| e.key.app.clone()),
            project: e.key.project.clone(),
            model: e.model.clone(),
            replies: e.replies,
            input_tokens: e.spent.input_tokens,
            output_tokens: e.spent.output_tokens,
            reasoning_tokens: e.spent.reasoning_tokens,
            cached_input_tokens: e.spent.cached_input_tokens,
        })
        .collect()
}
