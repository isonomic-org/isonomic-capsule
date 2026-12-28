// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Vault's format, byte for byte: what this client makes from fixed keys is
//! compared with what Vault's own encoder made from the same (by SHA-256 of
//! the bytes, or the value itself). A change here is a change of format.

use cloud_vault::codec::{Put as _, Take as _};
use cloud_vault::keys::{sha256, Digest, Finder, Fingerprint, SignKey};
use cloud_vault::log::{Change, Commitment, Device, Entry, EntryBody, Role, Tip};
use cloud_vault::wire::{
    body_digest, Checkpoint, FetchReply, HeadPutArgs, HeadRow, Header, Link, Op, PackFetchArgs,
    PackLinkArgs, PackSentArgs, RequestFields, Row, SignedRequest,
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

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn a_pack_sent_and_read_by_link() {
    let (id, len, until) = ([12; 32], 33_554_432, 1_800_000_900);
    assert_eq!(
        hex(&sha256(&PackLinkArgs { id, len }.to_bytes())),
        "e295d65757900e4c9f1755b19dc9d422d14a6b9fa5a034648ea94c68a42d66ea"
    );
    assert_eq!(
        hex(&sha256(&PackSentArgs { id, len, until }.to_bytes())),
        "0aad1756864018fab651f318a64d06cec0f73e298a5bd204e4cc2b8f55226b8f"
    );
    assert_eq!(
        hex(&sha256(&PackFetchArgs { id }.to_bytes())),
        "308c1cf897a05c3584d7186e30bb80ba686ce171f54cb380b20fab93799f7341"
    );

    let link = Link {
        method: "PUT".into(),
        url: "https://s.example/p?sig=1".into(),
        headers: vec![("content-length".into(), "5".into())],
        until,
    };
    // Bytes from Vault's own encoder.
    let reply = "000000035055540000001968747470733a2f2f732e6578616d706c652f703f7369673d31\
                 000000010000000e636f6e74656e742d6c656e6774680000000135000000006b49d584";
    let reply = reply.replace(' ', "");
    assert_eq!(Link::from_bytes(&unhex(&reply)), Ok(link.clone()));
    let fetched = FetchReply::from_bytes(&unhex(&format!("0000000001{reply}")));
    assert_eq!(
        fetched,
        Ok(FetchReply {
            bytes: Vec::new(),
            link: Some(link),
        })
    );
    let inline = FetchReply::from_bytes(&unhex("0000000361626300"));
    assert_eq!(
        inline,
        Ok(FetchReply {
            bytes: b"abc".to_vec(),
            link: None,
        })
    );
}
