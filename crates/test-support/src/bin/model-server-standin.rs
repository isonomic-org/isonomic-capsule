// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stand-in model server program: see `test_support::standin_server`.

use std::process::ExitCode;

use test_support::standin_server::{self, Args, Script, API_KEY_ENV, VERSION};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (host, port) = match standin_server::parse_args(&args) {
        Ok(Args::Version) => {
            eprintln!("{VERSION}");
            return ExitCode::SUCCESS;
        }
        Ok(Args::Serve { host, port }) => (host, port),
        Err(e) => {
            eprintln!("standin: {e}");
            return ExitCode::FAILURE;
        }
    };
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.to_path_buf()));
    let script = match dir.as_deref().map(Script::read).transpose() {
        Ok(script) => script.unwrap_or_else(|| Script {
            reply: standin_server::DEFAULT_REPLY.into(),
            reasoning: None,
            hold_after: None,
        }),
        Err(e) => {
            eprintln!("standin: {e}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match std::net::TcpListener::bind((host.as_str(), port)) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("standin: cannot listen on {host}:{port}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Ok(addr) = listener.local_addr() {
        eprintln!("standin: listening on {addr}");
    }
    let key = std::env::var(API_KEY_ENV).ok();
    standin_server::serve(listener, script, key, dir);
    ExitCode::SUCCESS
}
