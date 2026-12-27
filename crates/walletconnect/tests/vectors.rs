// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! WalletConnect's own test vectors, copied here so no test reads the
//! network. Taken on 25 December 2026 from
//! <https://raw.githubusercontent.com/WalletConnect/walletconnect-monorepo/v2.0/packages/utils/test/shared/values.ts>
//! and
//! <https://raw.githubusercontent.com/WalletConnect/walletconnect-monorepo/v2.0/packages/utils/test/crypto.spec.ts>
//! (Apache-2.0); the `did:key` of the seed of sevens from the same file's
//! delivery-signature test (`GOLDEN_KID`).

use walletconnect::auth::{did_key, did_key_public, ClientKey};
use walletconnect::crypto::{self, hex, open, seal, unhex32, Envelope, KeyPair};

const A_PRIVATE: &str = "1fb63fca5c6ac731246f2f069d3bc2454345d5208254aa8ea7bffc6d110c8862";
const A_PUBLIC: &str = "ff7a7d5767c362b0a17ad92299ebdb7831dcbd9a56959c01368c7404543b3342";
const B_PRIVATE: &str = "36bf507903537de91f5e573666eaa69b1fa313974f23b2b59645f20fea505854";
const B_PUBLIC: &str = "590c2c627be7af08597091ff80dd41f7fa28acd10ef7191d7e830e116d3a186a";
const SHARED_KEY: &str = "9c87e48e69b33a613907515bcd5b1b4cc10bbaf15167b19804b00f0a9217e607";
const HASHED_KEY: &str = "a492906ccc809a411bb53a84572b57329375378c6ad7566f3e1c688200123e77";
const SYM_KEY: &str = "0653ca620c7b4990392e1c53c4a51c14a2840cd20f0f1524cf435b17b6fe988c";
const MESSAGE: &str = r#"{"id":1,"jsonrpc":"2.0","method":"test_method","params":{}}"#;
const IV: &str = "717765636661617364616473";
const SEALED: &str = "7a5a1e843debf98b01d6a75718b5ee27115eafa3caba9703ca1c5601a6af2419045320faec2073cc8b6b8dc439e63e21612ff3883c867e0bdcd72c833eb7f7bb2034a9ec35c2fb03d93732";
const TYPE_0: &str = "AHF3ZWNmYWFzZGFkc3paHoQ96/mLAdanVxi17icRXq+jyrqXA8ocVgGmryQZBFMg+uwgc8yLa43EOeY+IWEv84g8hn4L3Ncsgz6397sgNKnsNcL7A9k3Mg==";
const TYPE_1: &str = "Af96fVdnw2KwoXrZIpnr23gx3L2aVpWcATaMdARUOzNCcXdlY2ZhYXNkYWRzeloehD3r+YsB1qdXGLXuJxFer6PKupcDyhxWAaavJBkEUyD67CBzzItrjcQ55j4hYS/ziDyGfgvc1yyDPrf3uyA0qew1wvsD2Tcy";
const SEVENS_DID: &str = "did:key:z6MkvDqGT54cXesYGvABpF1UapVNwjCqRcafi4Px6Thv5T3Z";

fn key(text: &str) -> [u8; 32] {
    unhex32(text).unwrap()
}

fn iv() -> [u8; 12] {
    crypto::unhex(IV).unwrap().try_into().unwrap()
}

#[test]
fn the_key_pairs_and_the_derived_key_are_walletconnects() {
    let (a, b) = (
        KeyPair::from_private(key(A_PRIVATE)),
        KeyPair::from_private(key(B_PRIVATE)),
    );
    assert_eq!(hex(&a.public()), A_PUBLIC);
    assert_eq!(hex(&b.public()), B_PUBLIC);
    assert_eq!(hex(&a.derive(&key(B_PUBLIC)).unwrap()), SYM_KEY);
    assert_eq!(hex(&b.derive(&key(A_PUBLIC)).unwrap()), SYM_KEY);
}

#[test]
fn a_topic_is_the_sha256_of_its_key() {
    assert_eq!(crypto::topic(&key(SHARED_KEY)), HASHED_KEY);
}

#[test]
fn a_type_0_envelope_is_walletconnects() {
    let sealed = seal(&key(SYM_KEY), MESSAGE.as_bytes(), None, Some(iv())).unwrap();
    assert_eq!(sealed, TYPE_0);
    let envelope = Envelope::read(TYPE_0).unwrap();
    assert_eq!(envelope.sender, None);
    assert_eq!(envelope.open(&key(SYM_KEY)).unwrap(), MESSAGE.as_bytes());
    let opened = open(&key(SYM_KEY), TYPE_0).unwrap();
    assert!(hex(&base64_body(TYPE_0)[13..]) == SEALED && opened == MESSAGE.as_bytes());
}

#[test]
fn a_type_1_envelope_is_walletconnects_and_opens_with_the_derived_key() {
    let sender = key(A_PUBLIC);
    let sealed = seal(&key(SYM_KEY), MESSAGE.as_bytes(), Some(&sender), Some(iv())).unwrap();
    assert_eq!(sealed, TYPE_1);
    let envelope = Envelope::read(TYPE_1).unwrap();
    assert_eq!(envelope.sender, Some(sender));
    // The receiver derives the key from the sender's public key.
    let derived = KeyPair::from_private(key(B_PRIVATE))
        .derive(&sender)
        .unwrap();
    assert_eq!(envelope.open(&derived).unwrap(), MESSAGE.as_bytes());
}

#[test]
fn a_damaged_envelope_or_the_wrong_key_does_not_open() {
    assert!(open(&[9; 32], TYPE_0).is_err());
    let mut bytes = base64_body(TYPE_0);
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    use base64::Engine as _;
    let damaged = base64::engine::general_purpose::STANDARD.encode(&bytes);
    assert!(open(&key(SYM_KEY), &damaged).is_err());
    for wrong in ["", "AA==", "Ag==", "not base64"] {
        assert!(Envelope::read(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn the_client_id_is_a_did_key_as_walletconnect_writes_it() {
    let did = ClientKey::from_seed(&[7; 32]).did();
    assert_eq!(did, SEVENS_DID);
    assert_eq!(did_key(&did_key_public(&did).unwrap()), did);
}

fn base64_body(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}
