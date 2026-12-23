// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A ready connection acting on what its server says on its own: a tool
//! list that changed is listed again and published, an update to a
//! subscribed resource is published on [`Connections::resource_updates`].
//! A changed resource list needs nothing kept: resources are listed when
//! asked. Each notice is taken only while the session that sent it is the
//! connection's current one. A session that ended is handed to
//! [`crate::recover`].

use std::sync::Weak;

use tokio::sync::{broadcast, mpsc};

use crate::inbox::ServerEvent;
use crate::{lock, Connections, ResourceUpdate, State};

impl Connections {
    /// Each update to a resource subscribed with
    /// [`Connections::subscribe_resource`], as it arrives.
    pub fn resource_updates(&self) -> broadcast::Receiver<ResourceUpdate> {
        self.updates.subscribe()
    }

    /// Whether connection `id` is still ready on attempt `attempt`.
    fn current(&self, id: &str, attempt: u64) -> bool {
        lock(&self.live)
            .iter()
            .any(|l| l.record.id == id && l.attempt == attempt && l.state == State::Ready)
    }

    /// List connection `id`'s tools again and publish the change.
    async fn relist(&self, id: &str, attempt: u64) {
        let Ok((_, session)) = self.ready_session(id) else {
            return;
        };
        let listed = session.tools().await;
        let view = {
            let mut live = lock(&self.live);
            let Some(l) = live
                .iter_mut()
                .find(|l| l.record.id == id && l.attempt == attempt && l.state == State::Ready)
            else {
                return;
            };
            match listed {
                Ok(mut tools) => {
                    if let Some(entry) = self.entry(&l.record) {
                        entry.mark(&mut tools);
                    }
                    l.tools = tools;
                }
                Err(e) => {
                    // The tools it had may be gone: offer none until the
                    // server answers again.
                    capsule_core::log::line(&format!(
                        "connections: {id} could not list its changed tools: {e:?}"
                    ));
                    l.tools.clear();
                }
            }
            l.view()
        };
        let _ = self.events.send(view);
    }
}

/// Act on connection `id`'s notices while attempt `attempt` stands. Ends
/// when its session is gone.
pub(crate) async fn notices(
    list: Weak<Connections>,
    id: String,
    attempt: u64,
    mut notices: mpsc::UnboundedReceiver<ServerEvent>,
) {
    while let Some(event) = notices.recv().await {
        let Some(list) = list.upgrade() else {
            return;
        };
        if !list.current(&id, attempt) {
            return;
        }
        match event {
            ServerEvent::ToolsChanged => list.relist(&id, attempt).await,
            ServerEvent::ResourcesChanged => {}
            ServerEvent::Ended(why) => return list.lost(&id, attempt, why),
            ServerEvent::ResourceUpdated { uri } => {
                let _ = list.updates.send(ResourceUpdate {
                    connection: id.clone(),
                    uri,
                });
            }
        }
    }
}
