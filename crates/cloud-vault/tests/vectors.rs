// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Vault's format, byte for byte: what this client makes from fixed keys is
//! compared with what Vault's own encoder made from the same (by SHA-256 of
//! the bytes, or the bytes themselves). A change here is a change of format.

use cloud_vault::codec::{Put as _, Take as _};
use cloud_vault::keys::{digest, domain, sha256, Digest, Finder};
use cloud_vault::log::Tip;
use cloud_vault::wire::{
    body_digest, Checkpoint, FetchReply, HeadPutArgs, HeadRow, Header, Link, LogReply, Op,
    OpenArgs, PackFetchArgs, PackLinkArgs, PackSentArgs, Row,
};
use id_core::backup::Request;
use id_core::log::{self, Commitment, Entry, Genesis, Kind, Log, Op as LogOp, Outcome};
use id_core::{to_cbor, Error, KeyAlg, PublicKey, Signed, Signer};
use ring::signature::{Ed25519KeyPair, KeyPair as _};

const AT: u64 = 1_800_000_000;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// An Ed25519 key from a seed, as Vault's tests make one.
struct Key(Ed25519KeyPair);

impl Key {
    fn new(n: u8) -> Self {
        Key(Ed25519KeyPair::from_seed_unchecked(&[n; 32]).unwrap())
    }
}

impl Signer for Key {
    fn public_key(&self) -> PublicKey {
        PublicKey::new(KeyAlg::Ed25519, self.0.public_key().as_ref().to_vec()).unwrap()
    }
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        Ok(self.0.sign(message).as_ref().to_vec())
    }
}

/// A person's key log of one computer, key 1, whose next entry key 4
/// signs. Its random part is fixed here.
fn log() -> Log {
    let (key, next) = (Key::new(1), Key::new(4));
    let entry = Entry {
        version: log::VERSION,
        seq: 0,
        prev: None,
        genesis: Some(Genesis {
            kind: Kind::Person,
            controller: None,
            nonce: [3; 16],
        }),
        ops: vec![LogOp::add(key.public_key())],
        next: vec![Commitment::device(&next.public_key())],
        at: AT,
        vouch: None,
    };
    let first = Signed::seal(log::DOMAIN, to_cbor(&entry).unwrap(), &key).unwrap();
    Log::open(vec![first], &[]).unwrap()
}

#[test]
fn a_key_log_and_its_person() {
    let log = log();
    assert_eq!(
        hex(&sha256(&log.entries()[0].to_bytes().unwrap())),
        "12e25397fdc5da6f2d38697549294fd3d885ad18bbd0db40f0f4a25b0719058d"
    );
    assert_eq!(
        log.state().id.as_str(),
        "did:iso:b74a87d30052c8d10bf026b032d65491ae2a4f1d01b7d637e115c7862b3aa798"
    );
    let reply =
        "010000000000000000b74a87d30052c8d10bf026b032d65491ae2a4f1d01b7d637e115c7862b3aa798";
    let tip = Tip::of(log.state());
    let read = LogReply::from_bytes(&unhex(reply));
    assert_eq!(
        read,
        Ok(LogReply {
            outcome: Outcome::Advanced,
            tip
        })
    );
}

#[test]
fn a_signed_request_header_and_a_head() {
    let (log, key) = (log(), Key::new(1));
    let person = log.state().id.clone();
    let finder = Finder::new([6; 32]);
    assert_eq!(
        hex(&finder.leaf().0),
        "499bfc3e596e50d56a218590ef56a22f0e15bf5b59cb1f6266e393e51b67f886"
    );

    let request = Request {
        version: 1,
        op: Op::HeadPut.signed_name(),
        person: person.clone(),
        leaf: finder.leaf().into(),
        to: Digest([7; 32]).into(),
        counter: 9,
        body: body_digest(b"args", &sha256(&[8; 32]), 5),
        at: AT,
    };
    let header = Header {
        op: Op::HeadPut,
        finder: Some(&finder),
        signed: Some(request.seal(&key).unwrap()),
        args_len: 4,
        payload_len: 5,
    };
    assert_eq!(
        hex(&sha256(&header.to_bytes())),
        "7d10f729407f255a742e6eafba7c6d85964be047036c2e7921a8d34b2719a63a"
    );

    let capsule = [10; 32];
    let row = HeadRow {
        head: b"{}".to_vec(),
        root: [11; 32],
        tip: Tip::of(log.state()),
        wraps: digest(domain::WRAPS, b"w"),
    };
    let row = Row {
        seq: 1,
        prev: Digest::default(),
        payload: row.to_bytes(),
    };
    let at = (1, row.digest(&capsule));
    let checkpoint = Checkpoint::sign(person, capsule, at, AT, &key).unwrap();
    let args = HeadPutArgs {
        capsule,
        rows: vec![row],
        checkpoint,
        label: b"l".to_vec(),
    };
    assert_eq!(
        hex(&sha256(&args.to_bytes())),
        "56e8e4232f15ccc6522f308a3eea79fe6edc4822eac985c407d058507643b68f"
    );
}

#[test]
fn an_account_opened() {
    let args = OpenArgs {
        log: log().entries().to_vec(),
        wraps: Vec::new(),
        auth: Key::new(9).public_key(),
        lookup_name: [13; 32],
        pointer: b"p".to_vec(),
    };
    assert_eq!(
        hex(&sha256(&args.to_bytes())),
        "2d193125bcb61b2c8c2fdbb51c404849629349d9e49bbfb2b66d8f55300b0cde"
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

#[test]
fn opening_keeps_each_capsules_wraps_before_the_auth_key() {
    use cloud_vault::wire::{limits, CapsuleWraps};

    let mut args = OpenArgs {
        log: vec![],
        wraps: vec![
            CapsuleWraps {
                capsule: [3; 32],
                blob: vec![5],
            },
            CapsuleWraps {
                capsule: [6; 32],
                blob: vec![7, 8],
            },
        ],
        auth: Key::new(10).public_key(),
        lookup_name: [12; 32],
        pointer: vec![13, 14],
    };
    let bytes = args.checked_bytes().unwrap();
    assert_eq!(&bytes[..8], &[0, 0, 0, 0, 0, 0, 0, 2]);
    let read = OpenArgs::from_bytes(&bytes).unwrap();
    assert_eq!(read.wraps, args.wraps);
    assert_eq!(read.auth, args.auth);
    assert_eq!(read.lookup_name, args.lookup_name);
    assert_eq!(read.pointer, args.pointer);
    args.wraps.reverse();
    assert!(args.checked_bytes().is_err());
    assert!(OpenArgs::from_bytes(&args.to_bytes()).is_err());
    args.wraps[1].capsule = [6; 32];
    assert!(args.checked_bytes().is_err());
    args.wraps[1].capsule = [7; 32];
    args.wraps[0].blob.resize(limits::WRAPS_BYTES + 1, 0);
    assert!(args.checked_bytes().is_err());
    assert!(OpenArgs::from_bytes(&args.to_bytes()).is_err());
}
