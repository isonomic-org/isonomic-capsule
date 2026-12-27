// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The key logs of wallet accounts, as the stand-in sign-in service keeps
//! them. Test builds only.

use email_login_test::{HostedService, LocalService, WalletLogError, TEST_CHAIN};
use id_core::log::Log;
use identity::{WalletAddress, WalletLogs, WalletLogsError};

/// The stand-in at this port on 127.0.0.1, or a hosted test service.
pub(crate) enum TestLogs {
    Local(u16),
    Hosted(HostedService),
}

fn error(e: WalletLogError) -> WalletLogsError {
    match e {
        WalletLogError::Unreachable => WalletLogsError::Unreachable,
        WalletLogError::NotOwnerNow => WalletLogsError::NotOwnerNow,
        // The wallet's account was made on another computer meanwhile, or
        // that computer was faster: looking again finds it.
        WalletLogError::NotAContinuation | WalletLogError::HasAccount => WalletLogsError::MovedOn,
        e => WalletLogsError::Refused(e.to_string()),
    }
}

impl WalletLogs for TestLogs {
    fn log(&self, wallet: &WalletAddress) -> Result<Option<Log>, WalletLogsError> {
        match self {
            TestLogs::Local(port) => LocalService::new(*port).wallet_log(wallet),
            TestLogs::Hosted(at) => at.clone().wallet_log(wallet),
        }
        .map_err(error)
    }

    fn keep(&self, log: &Log) -> Result<(), WalletLogsError> {
        match self {
            TestLogs::Local(port) => LocalService::new(*port).keep_wallet_log(log),
            TestLogs::Hosted(at) => at.clone().keep_wallet_log(log),
        }
        .map_err(error)
    }

    fn chain(&self) -> u64 {
        TEST_CHAIN
    }
}
