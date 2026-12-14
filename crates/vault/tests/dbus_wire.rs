// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The bus wire: addresses, the values' wire form and alignment, and
//! whole messages with their size limit.

#![cfg(unix)]

use std::io::Cursor;
use std::path::PathBuf;

use vault::dbus::message::{Message, ERROR, MAX_MESSAGE, METHOD_CALL, METHOD_RETURN, SIGNAL};
use vault::dbus::value::{decode, encode, signature, split};
use vault::dbus::{address, Address, Error, Value};

/// `values` in wire form, checked to read back as themselves.
fn wire(values: &[Value]) -> Vec<u8> {
    let bytes = encode(values).unwrap();
    assert_eq!(decode(&signature(values), &bytes).unwrap(), values);
    bytes.to_vec()
}

#[test]
fn an_address_is_a_socket_path_or_an_abstract_name() {
    assert_eq!(
        address::parse("unix:path=/run/user/1000/bus").unwrap(),
        [Address::Path(PathBuf::from("/run/user/1000/bus"))]
    );
    assert_eq!(
        address::parse("unix:abstract=/tmp/bus-Ab12,guid=00ff").unwrap(),
        [Address::Abstract(b"/tmp/bus-Ab12".to_vec())]
    );
    assert_eq!(
        address::parse("unix:guid=00ff,path=/tmp/a%20b%2Cc").unwrap(),
        [Address::Path(PathBuf::from("/tmp/a b,c"))]
    );
}

#[test]
fn several_addresses_are_kept_in_order() {
    let both = address::parse("unix:path=/a;unix:abstract=b;").unwrap();
    assert_eq!(
        both,
        [
            Address::Path(PathBuf::from("/a")),
            Address::Abstract(b"b".to_vec())
        ]
    );
    // One that cannot be used is passed over when another can.
    let one = address::parse("tcp:host=localhost,port=1;unix:path=/a").unwrap();
    assert_eq!(one, [Address::Path(PathBuf::from("/a"))]);
}

#[test]
fn an_address_that_cannot_be_used_is_refused() {
    let refused = address::parse("tcp:host=localhost,port=1").unwrap_err();
    assert!(refused.contains("transport tcp"), "{refused}");
    assert!(address::parse("unix:tmpdir=/tmp").is_err());
    assert!(address::parse("unix:path=/tmp/%zz").is_err());
    assert!(address::parse("nonsense").is_err());
    assert!(address::parse("").is_err());
    assert!(address::parse(" ; ").is_err());
}

#[test]
fn each_basic_type_has_its_wire_form() {
    assert_eq!(wire(&[Value::Byte(7)]), [7]);
    assert_eq!(wire(&[Value::Bool(true)]), [1, 0, 0, 0]);
    assert_eq!(wire(&[Value::Bool(false)]), [0, 0, 0, 0]);
    assert_eq!(wire(&[Value::U32(0x0102_0304)]), [4, 3, 2, 1]);
    assert_eq!(wire(&[Value::str("hi")]), [2, 0, 0, 0, b'h', b'i', 0]);
    assert_eq!(wire(&[Value::path("/a")]), [2, 0, 0, 0, b'/', b'a', 0]);
    assert_eq!(wire(&[Value::Sig("ay".into())]), [2, b'a', b'y', 0]);
    assert_eq!(
        wire(&[Value::variant(Value::U32(5))]),
        [1, b'u', 0, 0, 5, 0, 0, 0]
    );
    assert_eq!(wire(&[Value::bytes(&[9, 0, 255])]), [3, 0, 0, 0, 9, 0, 255]);
    assert_eq!(wire(&[Value::str("")]), [0, 0, 0, 0, 0]);
}

#[test]
fn each_type_starts_at_its_alignment() {
    let byte = Value::Byte(1);
    // Four for a boolean, a number, a string, a path and an array.
    for four in [
        Value::Bool(true),
        Value::U32(1),
        Value::str(""),
        Value::path("/"),
        Value::bytes(&[]),
        Value::paths(&["/"]),
    ] {
        let bytes = wire(&[byte.clone(), four.clone()]);
        assert_eq!(&bytes[..4], [1, 0, 0, 0], "{four:?}");
        assert_eq!(bytes[4..], wire(&[four])[..]);
    }
    // One for a byte, a signature and a variant.
    for one in [
        Value::Byte(2),
        Value::Sig("s".into()),
        Value::variant(Value::Byte(3)),
    ] {
        let bytes = wire(&[byte.clone(), one.clone()]);
        assert_eq!(bytes[1..], wire(&[one])[..]);
    }
    // Eight for a struct.
    let pair = Value::Struct(vec![Value::Byte(2), Value::U32(3)]);
    assert_eq!(
        wire(&[byte.clone(), pair]),
        [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]
    );
    // The value in a variant is aligned in the message, not in the variant.
    assert_eq!(
        wire(&[byte, Value::variant(Value::str("a"))]),
        [1, 1, b's', 0, 1, 0, 0, 0, b'a', 0]
    );
}

#[test]
fn an_array_counts_its_items_and_not_the_padding_before_them() {
    let pairs = Value::Array(
        "(yu)".into(),
        vec![
            Value::Struct(vec![Value::Byte(1), Value::U32(2)]),
            Value::Struct(vec![Value::Byte(3), Value::U32(4)]),
        ],
    );
    assert_eq!(
        wire(&[pairs]),
        [16, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0]
    );
    // An empty one still pads to where its first item would be.
    let empty = Value::Array("(yu)".into(), Vec::new());
    assert_eq!(wire(&[empty, Value::Byte(9)]), [0, 0, 0, 0, 0, 0, 0, 0, 9]);
    let texts = Value::Array("s".into(), vec![Value::str("a"), Value::str("bc")]);
    assert_eq!(
        wire(&[texts]),
        [15, 0, 0, 0, 1, 0, 0, 0, b'a', 0, 0, 0, 2, 0, 0, 0, b'b', b'c', 0]
    );
}

#[test]
fn dict_entries_are_aligned_to_eight() {
    let entry = |k: &str, v: &str| Value::entry(Value::str(k), Value::str(v));
    let dict = Value::Array("{ss}".into(), vec![entry("a", "b"), entry("c", "d")]);
    assert_eq!(dict.signature(), "a{ss}");
    #[rustfmt::skip]
    let expected = [
        30, 0, 0, 0, 0, 0, 0, 0,
        1, 0, 0, 0, b'a', 0, 0, 0, 1, 0, 0, 0, b'b', 0, 0, 0,
        1, 0, 0, 0, b'c', 0, 0, 0, 1, 0, 0, 0, b'd', 0,
    ];
    assert_eq!(wire(&[dict]), expected);
}

#[test]
fn nested_values_round_trip() {
    let secret = Value::Struct(vec![
        Value::path("/s/1"),
        Value::bytes(&[]),
        Value::bytes(&[0, 1, 0xff]),
        Value::str("application/octet-stream"),
    ]);
    let values = [
        Value::Array(
            "{sv}".into(),
            vec![
                Value::entry(Value::str("label"), Value::variant(Value::str("x"))),
                Value::entry(
                    Value::str("more"),
                    Value::variant(Value::Array("{ss}".into(), Vec::new())),
                ),
            ],
        ),
        secret.clone(),
        Value::Bool(true),
        Value::Array(
            "{o(oayays)}".into(),
            vec![Value::entry(Value::path("/i/1"), secret)],
        ),
        Value::Array("ay".into(), Vec::new()),
    ];
    assert_eq!(signature(&values), "a{sv}(oayays)ba{o(oayays)}aay");
    wire(&values);
    assert_eq!(
        split("a{sv}(oayays)ba{o(oayays)}aay").unwrap(),
        ["a{sv}", "(oayays)", "b", "a{o(oayays)}", "aay"]
    );
}

#[test]
fn what_cannot_be_written_or_read_is_refused() {
    assert!(encode(&[Value::str("a\0b")]).is_err());
    let mixed = Value::Array("s".into(), vec![Value::U32(1)]);
    assert!(encode(&[mixed]).is_err());
    assert!(encode(&[Value::Array("ss".into(), Vec::new())]).is_err());
    for bad in ["(", "()", "a", "{ss", "{vs}", "a{s}", "x", "!"] {
        assert!(split(bad).is_err(), "{bad}");
    }
    // A string longer than what is there, one with no end, a boolean of 2,
    // an array longer than the message, text that is not text.
    assert!(decode("s", &[9, 0, 0, 0, b'a', 0]).is_err());
    assert!(decode("s", &[1, 0, 0, 0, b'a', b'b']).is_err());
    assert!(decode("b", &[2, 0, 0, 0]).is_err());
    assert!(decode("as", &[200, 0, 0, 0, 0, 0, 0, 0]).is_err());
    assert!(decode("s", &[1, 0, 0, 0, 0xff, 0]).is_err());
    assert!(decode("u", &[1, 0]).is_err());
    // A variant inside a variant, deeper than any real message.
    let mut deep = Vec::new();
    for _ in 0..64 {
        deep.extend_from_slice(&[1, b'v', 0]);
    }
    assert!(decode("v", &deep).is_err());
}

#[test]
fn bytes_are_never_shown() {
    let secret = Value::Struct(vec![Value::bytes(b"hunter2"), Value::str("plain")]);
    let shown = format!("{secret:?}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(!shown.contains("104"), "{shown}");
    assert_eq!(shown, r#"Struct([Bytes(7 bytes), Str("plain")])"#);
}

#[test]
fn a_call_has_its_header_fields_and_round_trips() {
    let mut call = Message::call(
        "org.example.Service",
        "/org/example",
        "org.example.Iface",
        "Do",
        vec![Value::str("x"), Value::U32(2)],
    );
    call.serial = 7;
    call.sender = Some(":1.5".into());
    let bytes = call.encode().unwrap();
    // Little-endian, a method call, no flags, version 1, body of 12, serial 7.
    assert_eq!(
        &bytes[..12],
        [b'l', METHOD_CALL, 0, 1, 12, 0, 0, 0, 7, 0, 0, 0]
    );
    // The first field: at eight, code 1 (path), a variant of an object path.
    assert_eq!(&bytes[16..20], [1, 1, b'o', 0]);
    // The body starts at a multiple of eight.
    assert_eq!((bytes.len() - 12) % 8, 0);
    assert_eq!(Message::decode(&bytes).unwrap(), call);
    assert_eq!(Message::read(&mut Cursor::new(&bytes[..])).unwrap(), call);
}

#[test]
fn a_reply_an_error_and_a_signal_round_trip() {
    let mut call = Message::call("d", "/p", "i.f", "M", Vec::new());
    call.serial = 3;
    call.sender = Some(":1.9".into());
    let mut reply = call.reply(vec![Value::path("/")]);
    reply.serial = 1;
    assert_eq!(reply.kind, METHOD_RETURN);
    assert_eq!(reply.reply_serial, Some(3));
    assert_eq!(reply.destination.as_deref(), Some(":1.9"));
    let mut error = call.error("org.example.Error.No", "no");
    error.serial = 2;
    assert_eq!(error.kind, ERROR);
    assert_eq!(error.error_name.as_deref(), Some("org.example.Error.No"));
    let mut signal = Message::signal("/p", "i.f", "Changed", Vec::new());
    signal.serial = 3;
    assert_eq!(signal.kind, SIGNAL);
    for message in [reply, error, signal, call] {
        let bytes = message.encode().unwrap();
        assert_eq!(Message::decode(&bytes).unwrap(), message);
    }
}

#[test]
fn a_message_over_the_limit_is_not_written() {
    let large = Message::call(
        "d",
        "/p",
        "i.f",
        "M",
        vec![Value::bytes(&vec![0; MAX_MESSAGE])],
    );
    let refused = large.encode().unwrap_err();
    assert!(matches!(&refused, Error::Failed(e) if e.contains("over the limit")));
    let fits = Message::call("d", "/p", "i.f", "M", vec![Value::bytes(&vec![0; 1 << 19])]);
    assert!(fits.encode().unwrap().len() <= MAX_MESSAGE);
}

#[test]
fn a_message_over_the_limit_is_not_read() {
    // Only a header, declaring a body of two mebibytes: refused before any
    // of it is asked for.
    let mut header = vec![b'l', METHOD_RETURN, 0, 1];
    header.extend_from_slice(&(2u32 << 20).to_le_bytes());
    header.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
    let refused = Message::read(&mut Cursor::new(&header)).unwrap_err();
    assert!(matches!(&refused, Error::Failed(e) if e.contains("over the limit")));
    // The same for header fields declared that long.
    let mut header = vec![b'l', METHOD_RETURN, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0];
    header.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(Message::read(&mut Cursor::new(&header)).is_err());
}

#[test]
fn what_is_not_a_message_is_refused_and_an_ended_stream_is_lost() {
    let mut call = Message::call("d", "/p", "i.f", "M", vec![Value::str("x")]);
    call.serial = 1;
    let bytes = call.encode().unwrap();
    let mut big_endian = bytes.to_vec();
    big_endian[0] = b'B';
    assert!(matches!(
        Message::read(&mut Cursor::new(&big_endian)),
        Err(Error::Failed(_))
    ));
    let mut version = bytes.to_vec();
    version[3] = 2;
    assert!(Message::decode(&version).is_err());
    assert!(Message::decode(&bytes[..bytes.len() - 1]).is_err());
    // The other end gone mid-message, or before one: lost, not refused.
    for cut in [0, 5, 20, bytes.len() - 1] {
        let lost = Message::read(&mut Cursor::new(&bytes[..cut])).unwrap_err();
        assert!(matches!(lost, Error::Lost(_)), "{cut}: {lost:?}");
    }
}
