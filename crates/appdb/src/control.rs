// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Statements that begin, end or change a transaction.
//!
//! Every call runs in a transaction of its own, which the engine begins
//! and commits. A statement that commits it, rolls it back or starts
//! another part of the way through would leave the statements after it
//! outside the call's transaction and outside its search path, so a batch
//! would no longer be all or nothing. Such statements are refused before
//! they reach the database.
//!
//! Each statement is prepared on its own, and the database refuses to
//! prepare more than one command at once, so the statement's first words
//! say what it is, once the blanks, comments and empty commands before
//! them are passed over.

/// First words that always begin, end or mark a transaction.
const ALWAYS: &[&str] = &[
    "abort",
    "begin",
    "commit",
    "end",
    "release",
    "rollback",
    "savepoint",
    "start",
];

/// Whether `sql` begins, ends or changes the transaction it runs in,
/// however it is written: in any case, after comments or empty commands.
pub(crate) fn controls_transaction(sql: &str) -> bool {
    let mut words = Words(sql);
    let Some(first) = words.next() else {
        return false;
    };
    if ALWAYS.contains(&first.as_str()) {
        return true;
    }
    match first.as_str() {
        "prepare" => words.next().as_deref() == Some("transaction"),
        "set" => match words.next().as_deref() {
            Some("session") => words
                .next()
                .is_some_and(|w| w == "characteristics" || is_transaction_setting(&w)),
            Some("local") => words.next().is_some_and(|w| is_transaction_setting(&w)),
            Some(word) => is_transaction_setting(word),
            None => false,
        },
        "reset" => words.next().is_some_and(|w| is_transaction_setting(&w)),
        _ => false,
    }
}

/// `SET TRANSACTION ...`, or one of the settings it stands for.
fn is_transaction_setting(word: &str) -> bool {
    word == "transaction" || word.starts_with("transaction_")
}

/// A statement's words, in lower case, with what the database passes over
/// between them left out.
struct Words<'a>(&'a str);

impl Words<'_> {
    /// Pass over blanks, comments and the `;` of empty commands.
    fn skip(&mut self) {
        loop {
            let rest = self.0.trim_start_matches(|c: char| {
                matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | ';')
            });
            if let Some(after) = rest.strip_prefix("--") {
                let end = after.find(['\n', '\r']).unwrap_or(after.len());
                self.0 = &after[end..];
            } else if rest.starts_with("/*") {
                self.0 = past_block_comment(rest);
            } else {
                self.0 = rest;
                return;
            }
        }
    }
}

impl Iterator for Words<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        self.skip();
        let end = self
            .0
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(self.0.len());
        if end == 0 {
            return None;
        }
        let word = self.0[..end].to_lowercase();
        self.0 = &self.0[end..];
        Some(word)
    }
}

/// What follows the block comment `text` starts with; block comments nest.
/// An unclosed one runs to the end.
fn past_block_comment(text: &str) -> &str {
    let mut depth = 0usize;
    let mut i = 0;
    let bytes = text.as_bytes();
    while i + 1 < bytes.len() {
        match (bytes[i], bytes[i + 1]) {
            (b'/', b'*') => {
                depth += 1;
                i += 2;
            }
            (b'*', b'/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return &text[i..];
                }
            }
            _ => i += 1,
        }
    }
    ""
}

#[cfg(test)]
mod tests {
    use super::controls_transaction as controls;

    #[test]
    fn every_way_to_end_or_start_a_transaction_is_found() {
        for sql in [
            "COMMIT",
            "commit",
            "  Commit;",
            "END",
            "end transaction",
            "ABORT",
            "rollback",
            "ROLLBACK TO SAVEPOINT a",
            "rollback prepared 'x'",
            "commit prepared 'x'",
            "BEGIN",
            "begin isolation level serializable",
            "START TRANSACTION",
            "SAVEPOINT a",
            "RELEASE SAVEPOINT a",
            "release a",
            "PREPARE TRANSACTION 'x'",
            "prepare /* c */ transaction 'x'",
            "SET TRANSACTION READ WRITE",
            "set local transaction isolation level read committed",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
            "set session transaction read write",
            "set transaction_read_only = off",
            "SET LOCAL transaction_isolation TO 'serializable'",
            "set session transaction_read_only = off",
            "SET transaction_read_only TO DEFAULT",
            "set local transaction_isolation = default",
            "RESET transaction_read_only",
            "reset /* x */ TRANSACTION_ISOLATION",
        ] {
            assert!(controls(sql), "{sql:?} was let through");
        }
    }

    #[test]
    fn comments_and_empty_commands_do_not_hide_one() {
        for sql in [
            "-- a note\ncommit",
            "/* a */ commit",
            "/* outer /* inner */ still */ COMMIT",
            ";commit",
            " ; ;\t\n-- x\r/**/ end",
            "\x0bcommit",
        ] {
            assert!(controls(sql), "{sql:?} was let through");
        }
    }

    #[test]
    fn ordinary_statements_are_let_through() {
        for sql in [
            "",
            "-- only a note",
            "/* unclosed commit",
            "select 1",
            "insert into commits values (1)",
            "select * from savepoints",
            "commitments",
            "ending",
            "\"commit\"",
            "update t set begin = 1",
            "prepare q as select 1",
            "set search_path to x",
            "set local statement_timeout = 0",
            "set transactional = 1",
            "set session authorization default",
            "reset all",
            "reset statement_timeout",
            "create table begin_end (id int8)",
            "/* commit */ select 1",
            "-- commit\nselect 1",
        ] {
            assert!(!controls(sql), "{sql:?} was refused");
        }
    }
}
