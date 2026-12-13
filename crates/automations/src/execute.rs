// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! One run, from its slot to its end: it waits for a free slot, is marked
//! running, hands its step to the runner, keeps the session it runs in,
//! and writes how it ended. Each change is written, then told.

use tokio::sync::{oneshot, watch};

use crate::plan::Cause;
use crate::runner::{fill, AgentOrder};
use crate::service::Inner;
use crate::store::{self, Automation, Ended, Status};
use crate::zoned;

/// Resolves once `stop` turns true; never if its sender goes first.
pub(crate) async fn stopped(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow_and_update() {
            return;
        }
        if stop.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn finish(inner: &Inner, automation: &Automation, n: i64, ended: Ended) {
    let (now, status) = (inner.clock.now_unix(), ended.status);
    match inner
        .store
        .write(move |c| store::finish(c, n, &ended, now))
        .await
    {
        Ok(true) => inner.publish(automation, n, status),
        // Removed meanwhile, or already ended.
        Ok(false) => {}
        Err(e) => capsule_core::log::line(&format!("automations: run {n} not written: {e}")),
    }
}

fn ended(status: Status, reason: &str) -> Ended {
    Ended {
        status,
        reason: Some(reason.into()),
        result: None,
        usage: None,
    }
}

async fn keep_session(inner: &Inner, n: i64, id: String) {
    let written = inner.store.write(move |c| store::set_session(c, n, &id));
    if let Err(e) = written.await {
        capsule_core::log::line(&format!("automations: run {n}'s session not written: {e}"));
    }
}

pub(crate) async fn carry_out(
    inner: &Inner,
    automation: &Automation,
    n: i64,
    at: i64,
    cause: Cause,
    mut stop: watch::Receiver<bool>,
) {
    let slots = inner.slots.clone();
    let permit = tokio::select! {
        biased;
        _ = stopped(&mut stop) => None,
        permit = slots.acquire_owned() => permit.ok(),
    };
    let Some(_permit) = permit else {
        let why = "stopped before it started";
        return finish(inner, automation, n, ended(Status::Cancelled, why)).await;
    };
    let started = inner.clock.now_unix();
    match inner
        .store
        .write(move |c| store::set_running(c, n, started))
        .await
    {
        Ok(true) => inner.publish(automation, n, Status::Running),
        Ok(false) => return,
        Err(e) => {
            let why = format!("the registry failed: {e}");
            return finish(inner, automation, n, ended(Status::Failed, &why)).await;
        }
    }
    let (scheduled, now) = match automation.spec.trigger.schedule() {
        Ok(schedule) => (schedule.local_text(at), schedule.local_text(started)),
        Err(_) => {
            let utc = jiff::tz::TimeZone::UTC;
            (
                zoned::local_text(&utc, at),
                zoned::local_text(&utc, started),
            )
        }
    };
    let mut step = automation.spec.step.clone();
    step.instructions = fill(&step.instructions, &scheduled, &now, cause.as_str());
    let order = AgentOrder {
        automation: automation.id.clone(),
        run: n,
        app: automation.app.clone(),
        name: automation.spec.name.clone(),
        step,
    };
    let (session, mut named) = oneshot::channel();
    let mut work = inner.runner.run(order, session, stop);
    let mut waiting = true;
    let result = loop {
        tokio::select! {
            id = &mut named, if waiting => {
                waiting = false;
                if let Ok(id) = id {
                    keep_session(inner, n, id).await;
                }
            }
            result = &mut work => break result,
        }
    };
    // A session named just as the run ended.
    if let (true, Ok(id)) = (waiting, named.try_recv()) {
        keep_session(inner, n, id).await;
    }
    let result = match result.status.ended() {
        true => result,
        false => ended(Status::Failed, "the run did not say how it ended"),
    };
    finish(inner, automation, n, result).await;
}
