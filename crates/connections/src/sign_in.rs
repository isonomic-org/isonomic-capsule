// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Starting a browser sign-in: which client id the engine signs in as,
//! and where the browser comes back.
//!
//! - A catalogue entry with a registered client (`registered`) signs in as
//!   that client, and only at the sign-in server the client is registered
//!   with. The entry applies only at its own address (see
//!   [`crate::catalogue`]), so the client is never used for another host.
//!   The browser comes back to the engine's page at a port the system
//!   picks, or at the port the engine is configured with.
//! - An entry with a client id metadata document (`metadata_document`)
//!   signs in with the document's address as its client id when the
//!   sign-in server takes those, with no registration.
//! - Anything else, and a metadata-document entry whose server does not
//!   take them, registers the engine with the sign-in server.

use reqwest::Url;

use crate::catalogue::{same_place, Auth, Entry};
use crate::clients::Redirect;
use crate::loopback::Loopback;
use crate::{oauth, Options};

/// The page the browser comes back to, for `redirect`.
async fn page(options: &Options, redirect: Redirect, service: &str) -> Result<Loopback, String> {
    match redirect {
        Redirect::LoopbackAnyPort => Loopback::bind(0).await,
        Redirect::LoopbackFixed => match (&options.sign_in_listener, options.sign_in_port) {
            (Some(handed), _) => Loopback::on(handed),
            (None, Some(port)) => Loopback::bind(port).await,
            (None, None) => Err(format!(
                "{service} needs the sign-in page at a fixed port, and none is set."
            )),
        },
        Redirect::HttpsRelay => Err(format!(
            "{service} needs a sign-in this version of Isonomic cannot do yet."
        )),
    }
}

/// Discover, choose the client and open the return page: everything up to
/// the page to send the person's browser to.
pub(crate) async fn start(
    options: &Options,
    entry: Option<&Entry>,
    url: &str,
    hint: Option<&str>,
) -> Result<(Loopback, oauth::Pending), String> {
    let registered = entry.and_then(|e| options.catalogue.client_of(e));
    if let (Some(entry), Some(client)) = (entry, registered) {
        client.usable(&entry.name)?;
    }
    let http = &options.client;
    let mut endpoints = oauth::discover(http, url, hint).await?;
    if let Some(entry) = entry {
        entry.scope(&mut endpoints, registered);
    }
    if let (Some(entry), Some(client)) = (entry, registered) {
        let own = match (Url::parse(&client.issuer), Url::parse(&endpoints.issuer)) {
            (Ok(known), Ok(found)) => same_place(&known, &found),
            _ => false,
        };
        if !own {
            return Err(format!(
                "The sign-in server {} names is not the one its app is registered with, so \
                 the sign-in was not started.",
                entry.name
            ));
        }
        let page = page(options, client.redirect, &entry.name).await?;
        let redirect = page.redirect();
        let (id, secret) = (client.client_id.clone(), client.secret());
        let pending = oauth::Pending::new(endpoints, id, secret, redirect)?;
        return Ok((page, pending));
    }
    let page = Loopback::bind(0).await?;
    let redirect = page.redirect();
    let document = match entry.map(|e| &e.auth) {
        Some(Auth::MetadataDocument { url }) if endpoints.metadata_documents => Some(url.clone()),
        _ => None,
    };
    let (id, secret) = match document {
        Some(url) => (url, None),
        None => oauth::register(http, &endpoints, &redirect).await?,
    };
    let pending = oauth::Pending::new(endpoints, id, secret, redirect)?;
    Ok((page, pending))
}
