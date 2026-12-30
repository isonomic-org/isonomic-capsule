// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Why Vault refused: a code, never text, with the stored head on a
//! conflict and a wait on a rate limit.

use crate::codec::{In, Malformed};
use crate::wire::Head;

macro_rules! codes {
    ($($variant:ident = $n:literal => $words:literal,)*) => {
        /// Vault's failure codes.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Code { $($variant,)* }

        impl Code {
            fn from_number(n: u16) -> Option<Self> {
                match n { $($n => Some(Self::$variant),)* _ => None }
            }

            /// What it means, in a few plain words.
            pub fn words(self) -> &'static str {
                match self { $(Self::$variant => $words,)* }
            }
        }
    };
}

codes! {
    Malformed = 1 => "it couldn't read the request",
    UnknownOp = 2 => "it doesn't know the request",
    TooLarge = 3 => "the request is too large",
    TooMany = 4 => "the request asks for too much at once",
    Unauthorised = 5 => "it didn't accept this computer's signature",
    StaleCounter = 6 => "it saw this request before",
    WrongTime = 7 => "this computer's clock is too far off",
    WrongMachine = 8 => "the request was for another of its machines",
    BodyMismatch = 9 => "the request changed on the way",
    NotFound = 10 => "it holds nothing for this account",
    Moved = 11 => "the account moved",
    AlreadyOpen = 12 => "the account is open already",
    NameTaken = 13 => "another account is found by the same wallet",
    BadLog = 14 => "it refused the key log",
    LogForked = 15 => "the key log forked",
    RekeyWithoutRemoval = 16 => "it refused a new key",
    HashMismatch = 17 => "a pack changed on the way",
    PackMissing = 18 => "a pack is missing",
    HeadConflict = 19 => "another snapshot came first",
    BadHead = 20 => "it refused the snapshot's head",
    LogBehind = 21 => "this computer's key log is behind",
    CapsuleLimit = 22 => "the account holds as many Capsules as it may",
    RecordFull = 23 => "the account is full",
    StateForbids = 24 => "the account doesn't allow this now",
    WindowPassed = 25 => "it is too late to undo",
    RateLimited = 26 => "too many requests; it asked to wait",
    Busy = 27 => "it is busy",
    Unpaid = 28 => "the plan isn't paid",
    Contended = 29 => "another write came at the same moment",
    Unavailable = 30 => "it isn't available",
    NoStatement = 31 => "it has no statement yet",
    BadWraps = 32 => "the account's key log doesn't stand behind who can open its backups",
    UndoMismatch = 33 => "the restore positions have changed",
}

/// A refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: Code,
    /// The stored head, with [`Code::HeadConflict`].
    pub head: Option<Box<Head>>,
    /// Seconds to wait, with [`Code::RateLimited`].
    pub retry_after: Option<u64>,
}

impl From<Code> for Failure {
    fn from(code: Code) -> Self {
        Self {
            code,
            head: None,
            retry_after: None,
        }
    }
}

impl Failure {
    pub fn read(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut from = In::new(bytes);
        let code = Code::from_number(from.u16()?).ok_or(Malformed::BadValue)?;
        let head = from.maybe::<Head>()?.map(Box::new);
        let retry_after = from.maybe::<u64>()?;
        from.end()?;
        Ok(Self {
            code,
            head,
            retry_after,
        })
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code.words())
    }
}
