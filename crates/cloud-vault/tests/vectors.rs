// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Vault's format, byte for byte: what this client makes from fixed keys is
//! compared with what Vault's own encoder made from the same (by SHA-256 of
//! the bytes, or the value itself). A change here is a change of format.

use cloud_vault::codec::Put as _;
use cloud_vault::keys::{sha256, Digest, Finder, Fingerprint, SignKey};
use cloud_vault::log::{Change, Commitment, Device, Entry, EntryBody, Role, Tip};
use cloud_vault::wire::{
    body_digest, Checkpoint, HeadPutArgs, HeadRow, Header, Op, RequestFields, Row, SignedRequest,
};
use cloud_vault::Opening;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn entry(opening: &Opening, sign: &SignKey) -> Entry {
    let device = Device {
        key: sign.public(),
        seal: [2; 32],
        phone: false,
    };
    let body = EntryBody {
        seq: 0,
        prev: Digest::default(),
        at: 0,
        nonce: [3; 16],
        changes: vec![Change::Add(device)],
        next: vec![
            Commitment {
                key: Fingerprint([4; 32]),
                role: Role::Device(sign.public().fingerprint()),
            },
            Commitment {
                key: opening.recovery(0).public().fingerprint(),
                role: Role::Recovery,
            },
        ],
    };
    Entry::sign(body, sign)
}

#[test]
fn the_opening_key_is_derived_as_vault_expects() {
    let opening = Opening::from_secret(&[5; 32]);
    assert_eq!(
        hex(&opening.lookup_name()),
        "ba3e29dce5d4e15a6a5138310fc2920c29a498a983e83d26d24723776797019a"
    );
    assert_eq!(
        hex(&opening.authority().public().0),
        "f2a6a5820117bb245fe8e244c28841851d8561bf509d0e9e67796d6fee016e07"
    );
    assert_eq!(
        hex(&opening.sealing().public()),
        "b2e21219aa96c48ac056eee5932a5abe97d8f3e0e8f9f6db5f859cb15b2be547"
    );
}

#[test]
fn a_key_log_entry_and_a_person() {
    let (opening, sign) = (Opening::from_secret(&[5; 32]), SignKey::from_seed(&[1; 32]));
    let entry = entry(&opening, &sign);
    assert_eq!(
        hex(&sha256(&entry.to_bytes())),
        "42997590b380bafcc2185b222ee5c64da5eb81880b42dfeaa5cf0557ff47446a"
    );
    assert_eq!(
        hex(&entry.digest().0),
        "14c16a8c59a2799f0a67e04a1c52fa80e47f9ddbe2755f98b8e15f9e882de0fb"
    );
}

#[test]
fn a_signed_request_header_and_a_head() {
    let (opening, sign) = (Opening::from_secret(&[5; 32]), SignKey::from_seed(&[1; 32]));
    let entry = entry(&opening, &sign);
    let person = cloud_vault::keys::PersonId(entry.digest().0);
    let finder = Finder::new([6; 32]);
    assert_eq!(
        hex(&finder.leaf().0),
        "499bfc3e596e50d56a218590ef56a22f0e15bf5b59cb1f6266e393e51b67f886"
    );

    let fields = RequestFields {
        op: Op::HeadPut,
        person,
        key: sign.public().fingerprint(),
        leaf: finder.leaf(),
        machine: Fingerprint([7; 32]),
        counter: 9,
        body: body_digest(b"args", &[8; 32], 5),
        at: 1_800_000_000,
    };
    let sig = sign.sign(cloud_vault::keys::domain::OP, &fields.message());
    let header = Header {
        op: Op::HeadPut,
        finder: Some(&finder),
        signed: Some(SignedRequest { fields, sig }),
        args_len: 4,
        payload_len: 5,
    };
    assert_eq!(
        hex(&sha256(&header.to_bytes())),
        "0bf9770966eaed48364f6b3f4a03f5c248ef6904ab527c71bf8ed3c7590fbf87"
    );

    let capsule = [10; 32];
    let row = HeadRow {
        head: b"{}".to_vec(),
        root: [11; 32],
        tip: Tip {
            seq: 0,
            digest: entry.digest(),
        },
        wraps: cloud_vault::keys::digest(cloud_vault::keys::domain::WRAPS, b"w"),
    };
    let row = Row {
        seq: 1,
        prev: Digest::default(),
        payload: row.to_bytes(),
    };
    let at = (1, row.digest(&capsule));
    let checkpoint = Checkpoint::sign(person, capsule, at, 1_800_000_000, &sign);
    let args = HeadPutArgs {
        capsule,
        rows: vec![row],
        checkpoint,
        label: b"l".to_vec(),
    };
    assert_eq!(
        hex(&sha256(&args.to_bytes())),
        "18d97f923d27fac2d010ef391318719f9a44e2f6692a59c48d0ec2edf92610b4"
    );
}
