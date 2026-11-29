//! The std-only building blocks: SHA-256, JSON and tar headers.

use sdk_tool::archive;
use sdk_tool::json::{self, Value};
use sdk_tool::sha256::{self, Sha256};

#[test]
fn sha256_known_answers() {
    assert_eq!(
        sha256::hex_digest(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256::hex_digest(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256::hex_digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let million = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256::hex_digest(&million),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn sha256_streaming_matches_one_shot() {
    let data: Vec<u8> = (0..5000u32).map(|index| (index * 31 % 251) as u8).collect();
    let whole = sha256::hex_digest(&data);
    for chunk in [1, 3, 55, 56, 63, 64, 65, 127, 1000] {
        let mut hasher = Sha256::new();
        for piece in data.chunks(chunk) {
            hasher.update(piece);
        }
        assert_eq!(sha256::hex(&hasher.finish()), whole, "chunk {chunk}");
    }
}

#[test]
fn json_prints_like_python_with_indent() {
    let value = json::parse(
        r#"{"b": [1, -2.5e3, true, null, [], {}], "a": {"nested": "x"}, "s": "q\"\\/\n\t\u0001é😀"}"#,
    )
    .unwrap();
    assert_eq!(
        json::to_string_indent(&value, 2),
        "{\n  \"b\": [\n    1,\n    -2.5e3,\n    true,\n    null,\n    [],\n    {}\n  ],\n  \"a\": {\n    \"nested\": \"x\"\n  },\n  \"s\": \"q\\\"\\\\/\\n\\t\\u0001\\u00e9\\ud83d\\ude00\"\n}"
    );
}

#[test]
fn json_edits_keep_key_order() {
    let mut value = json::parse(r#"{"name": "busbar", "version": "${VERSION}"}"#).unwrap();
    value.set("version", Value::str("0.2.0")).unwrap();
    value.set("server", Value::str("s")).unwrap();
    assert_eq!(
        json::to_string_indent(&value, 2),
        "{\n  \"name\": \"busbar\",\n  \"version\": \"0.2.0\",\n  \"server\": \"s\"\n}"
    );
    assert!(Value::str("x").set("k", Value::Null).is_err());
}

#[test]
fn json_decodes_escapes_and_rejects_malformed_documents() {
    assert_eq!(
        json::parse(r#""\u003c!--\u0026 \ud83d\ude00""#).unwrap(),
        Value::str("<!--& 😀")
    );
    assert_eq!(
        json::parse(r#"{"a": 1, "a": 2}"#).unwrap(),
        Value::Object(vec![("a".to_string(), Value::Number("2".to_string()))])
    );
    for bad in [
        "",
        "{",
        "[1,]",
        "{\"a\" 1}",
        "01",
        "1.",
        "tru",
        "\"\u{1}\"",
        "{} x",
        "\"\\x\"",
    ] {
        let error = json::parse(bad).unwrap_err();
        assert!(error.contains("invalid JSON"), "{bad:?}: {error}");
    }
}

#[test]
fn tar_header_layout() {
    let header = archive::header("LICENSE", 0o644, 7).unwrap();
    assert_eq!(&header[..8], b"LICENSE\0");
    assert_eq!(&header[100..108], b"0000644\0");
    assert_eq!(&header[108..124], b"0000000\00000000\0");
    assert_eq!(&header[124..136], b"00000000007\0");
    assert_eq!(&header[136..148], b"00000000000\0");
    assert_eq!(header[156], b'0');
    assert_eq!(&header[257..265], b"ustar\x0000");
    assert!(header[265..329].iter().all(|&byte| byte == 0));
    let sum: u32 = header
        .iter()
        .enumerate()
        .map(|(index, &byte)| {
            if (148..156).contains(&index) {
                32
            } else {
                u32::from(byte)
            }
        })
        .sum();
    assert_eq!(&header[148..156], format!("{sum:06o}\0 ").as_bytes());
    assert!(archive::header(&"x".repeat(100), 0o644, 0).is_err());
}
