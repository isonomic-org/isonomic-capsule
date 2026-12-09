// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Calls to one provider share its connections: connecting it and listing
//! its models twice more goes over one connection to a provider on
//! loopback that keeps connections open between answers.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use gateway::providers::Providers;
use isonomic_proto::connections::ConnectionSecret;
use isonomic_proto::providers::{AddProvider, ProviderFormat};
use vault::MemoryVault;

const MODELS: &str = r#"{"object":"list","data":[{"id":"small"}]}"#;

/// A provider that answers every request with the model list and keeps
/// the connection for the next one; it counts the connections it accepts.
fn provider() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&accepted);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            counted.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut chunk) {
                            Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                            _ => return,
                        }
                    }
                    // Requests here are GETs: no body follows the head.
                    let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                    request.drain(..end + 4);
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{MODELS}",
                        MODELS.len()
                    );
                    if stream.write_all(answer.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, accepted)
}

#[tokio::test]
async fn calls_to_one_provider_share_a_connection() {
    let (port, accepted) = provider();
    let dir = tempfile::tempdir().unwrap();
    let providers = Providers::open(dir.path(), Arc::new(MemoryVault::default())).unwrap();
    providers
        .add(AddProvider {
            name: "Example Models".into(),
            key: Some("example".into()),
            format: ProviderFormat::Chat,
            url: format!("http://127.0.0.1:{port}/v1"),
            secret: ConnectionSecret::new("test-key"),
        })
        .await
        .unwrap();
    providers.refresh().await;
    providers.refresh().await;
    assert!(
        providers.list()[0].error.is_none(),
        "{:?}",
        providers.list()
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
}
