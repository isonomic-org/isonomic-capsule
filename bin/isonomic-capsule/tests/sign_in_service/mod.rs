// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stand-in sign-in service, for the tests of the whole engine.

use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use email_login_test::{serve, TestLogin};

/// Start the stand-in sign-in service on `folder`; its port.
pub fn sign_in_service(folder: &Path) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut login = TestLogin::open(folder, now.as_secs()).unwrap();
    std::thread::spawn(move || serve(listener, &mut login, &mut std::io::sink()));
    port.to_string()
}
