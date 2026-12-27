// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The model gateway for the conformance run: a catalogue with one chat
//! and one default embeddings model, no remote providers, a stand-in
//! worker program, and a
//! model server on a loopback port that answers the health probe and
//! embeddings. Its vectors are [`WIDTH`] wide, so a single
//! `models.embed` call can ask for a reply larger than one frame.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use capsule_core::{RamDenial, RamGate};
use gateway::providers::Providers;
use gateway::Gateway;
use isonomic_inference_testkit::write_script;
use isonomic_model_library::Manifest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use vault::MemoryVault;

/// The length of every vector the server answers.
pub const WIDTH: usize = 64;

struct Open;

impl RamGate for Open {
    fn admit(&self, _: u64) -> Result<(), RamDenial> {
        Ok(())
    }
}

fn catalogue() -> Manifest {
    let model = |id: &str, capability: &str| {
        let hash = test_support::fake_sha256(id);
        format!(
            r#"{{"id":"{id}","name":"{id}","file_name":"{id}.gguf","source_url":"https://example.invalid/{id}.gguf","sha256":"{hash}","size_bytes":16,"context_length":4096,"capabilities":["{capability}"],"license":{{"name":"Apache-2.0","commercial_use":true,"url":"https://example.invalid"}}}}"#
        )
    };
    Manifest::from_json(&format!(
        r#"{{"default_chat":"chat-small","default_embeddings":"embed-small","models":[{},{}]}}"#,
        model("chat-small", "chat"),
        model("embed-small", "embeddings"),
    ))
    .unwrap()
}

/// The gateway, its models in `dir`, served by a server started here.
pub async fn gateway(dir: &Path) -> Arc<Gateway> {
    let models = dir.join("models");
    std::fs::create_dir_all(&models).unwrap();
    for id in ["chat-small", "embed-small"] {
        std::fs::write(models.join(format!("{id}.gguf")), [0u8; 16]).unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(serve(sock));
        }
    });
    let program = write_script(dir, "stand-in", "#!/bin/sh\nexec /bin/sleep 3600\n");
    // Providers as the engine keeps them, keys in memory; none is added.
    let providers = Providers::open(dir, Arc::new(MemoryVault::default())).unwrap();
    let gateway = Gateway::new(catalogue(), models, Some(program), Arc::new(Open), false)
        .with_providers(Arc::new(providers));
    Arc::new(gateway.with_configure(Box::new(move |config| {
        config.port = Some(port);
        // The stand-in logs no listening line; the fake server answers for it.
        config.wait_for_listening_line = false;
        config.idle_unload = None;
        config.probe_interval = Duration::from_millis(20);
    })))
}

async fn serve(mut sock: TcpStream) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let end = loop {
        match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let length = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())?
        })
        .unwrap_or(0usize);
    while buf.len() - end < length {
        match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let line = head.lines().next().unwrap_or_default();
    let body = if line.starts_with("GET /health") {
        "ok".to_owned()
    } else if line.starts_with("POST /v1/embeddings") {
        let request: serde_json::Value = serde_json::from_slice(&buf[end..]).unwrap_or_default();
        let inputs = request["input"].as_array().cloned().unwrap_or_default();
        let data: Vec<_> = inputs
            .iter()
            .enumerate()
            .map(|(index, input)| {
                let len = input.as_str().map_or(0, str::len) as f32;
                let mut vector = vec![0.25f32; WIDTH];
                vector[0] = len / 10.0;
                serde_json::json!({ "object": "embedding", "index": index, "embedding": vector })
            })
            .collect();
        serde_json::json!({ "object": "list", "data": data }).to_string()
    } else {
        let _ = sock
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(reply.as_bytes()).await;
}
