// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Identifier decoding: the security component gets its own test file.

use core::num::NonZeroU32;

use iiif_core::ident::{Identifier, IdentifierError, decode_segment};
use proptest::{collection::vec, prelude::*};

/// The path a raw identifier decodes to.
///
/// # Errors
///
/// The identifier is refused.
fn decoded(raw: &str) -> Result<String, IdentifierError> {
    Ok(Identifier::decode(raw)?.as_path().to_owned())
}

#[track_caller]
fn rejects(raw: &str, why: IdentifierError) {
    assert_eq!(decoded(raw), Err(why), "input {raw:?}");
}

#[test]
fn plain_identifiers() {
    assert_eq!(decoded("abcd1234").as_deref(), Ok("abcd1234"));
    assert_eq!(decoded("a-b_c.tif").as_deref(), Ok("a-b_c.tif"));
    // Encoded slash means a subdirectory path.
    assert_eq!(decoded("dir%2Fimage.tif").as_deref(), Ok("dir/image.tif"));
    assert_eq!(decoded("a%2Fb%2Fc").as_deref(), Ok("a/b/c"));
    // Unencoded non-special characters survive.
    assert_eq!(
        decoded("M%C3%BCnchen.jp2").as_deref(),
        Ok("M\u{fc}nchen.jp2")
    );
    // A space is not a control character.
    assert_eq!(decoded("a%20b").as_deref(), Ok("a b"));
}

#[test]
fn a_segment_is_the_bytes_it_spells() {
    for (raw, bytes) in [
        ("", Some(&b""[..])),
        ("^max", Some(b"^max")),
        ("%5Emax%2f0", Some(b"^max/0")),
        // Once.
        ("%255E", Some(b"%5E")),
        // Of text or not is for its reader to say.
        ("%FF%00", Some(b"\xFF\x00")),
        ("%", None),
        ("max%5", None),
        ("%G0", None),
        ("%0G", None),
        ("%+1", None),
    ] {
        assert_eq!(decode_segment(raw).as_deref(), bytes, "input {raw:?}");
    }
}

#[test]
fn the_first_segment_is_split_from_the_rest() {
    for (raw, split) in [
        ("sheet1.tif", None),
        // Decoded once: this slash is part of the segment.
        ("maps%252Fsheet1.tif", None),
        ("maps%2Fsheet1.tif", Some(("maps", "sheet1.tif"))),
        ("a%2Fb%2Fc", Some(("a", "b%2Fc"))),
        ("a%20b%2F%C3%BC", Some(("a b", "%C3%BC"))),
    ] {
        let id = Identifier::decode(raw).expect("a valid identifier");
        let expected =
            split.map(|(first, rest)| (first, Identifier::decode(rest).expect("a valid rest")));
        assert_eq!(id.split_first(), expected, "input {raw:?}");
    }
}

#[test]
fn a_page_is_a_last_segment_that_is_a_number_from_one() {
    for (raw, split) in [
        ("scan.tif%2F2", Some(("scan.tif", 2))),
        ("a%2Fscan.tif%2F10", Some(("a%2Fscan.tif", 10))),
        ("a%2F2%2F3", Some(("a%2F2", 3))),
        ("a%2F4294967295", Some(("a", u32::MAX))),
        ("a%2F4294967296", None),
        ("2", None),
        ("a%2F0", None),
        ("a%2F02", None),
        ("a%2F+2", None),
        ("a%2F-2", None),
        ("a%2F2%20", None),
        ("a%2F2.tif", None),
        // Digits, and not the decimal ones of ASCII.
        ("a%2F%D9%A2", None),
        // Decoded once: this slash is part of the segment.
        ("a%252F2", None),
    ] {
        let id = Identifier::decode(raw).expect("a valid identifier");
        let expected = split.map(|(file, page)| {
            let named = Identifier::decode(file).expect("a valid file");
            (named, NonZeroU32::new(page).expect("not zero"))
        });
        assert_eq!(id.split_page(), expected, "input {raw:?}");
    }
}

#[test]
fn encoding_escapes_what_the_spec_lists_and_nothing_else() {
    for (raw, encoded) in [
        ("a%2Fb", "a%2Fb"),
        ("a?#[]@%25b", "a%3F%23%5B%5D%40%25b"),
        ("a%20b%C3%BC", "a%20b%C3%BC"),
        // Printable and outside the list, escaped or not in the request.
        ("%21a-b_c.t~", "!a-b_c.t~"),
    ] {
        assert_eq!(
            Identifier::decode(raw).map(|id| id.encoded()).as_deref(),
            Ok(encoded),
            "input {raw:?}"
        );
    }
}

#[test]
fn each_refusal_says_what_was_wrong() {
    for (refusal, message) in [
        (IdentifierError::Empty, "empty identifier"),
        (IdentifierError::BadEscape, "invalid percent-encoding"),
        (IdentifierError::NotUtf8, "identifier is not valid UTF-8"),
        (
            IdentifierError::ControlCharacter,
            "identifier contains control characters",
        ),
        (
            IdentifierError::Backslash,
            "identifier contains a backslash",
        ),
        (
            IdentifierError::Traversal,
            "identifier contains path traversal",
        ),
    ] {
        assert_eq!(refusal.to_string(), message);
    }
}

#[test]
fn dots_that_are_not_traversal() {
    assert_eq!(decoded("..foo").as_deref(), Ok("..foo"));
    assert_eq!(decoded("foo..").as_deref(), Ok("foo.."));
    assert_eq!(decoded("f.o.o").as_deref(), Ok("f.o.o"));
    assert_eq!(decoded("a%2F..b").as_deref(), Ok("a/..b"));
}

#[test]
fn traversal_rejected() {
    rejects("..", IdentifierError::Traversal);
    rejects(".", IdentifierError::Traversal);
    rejects("%2E%2E", IdentifierError::Traversal);
    rejects("..%2Fetc%2Fpasswd", IdentifierError::Traversal);
    rejects("a%2F..%2Fb", IdentifierError::Traversal);
    rejects("a%2F.%2Fb", IdentifierError::Traversal);
    rejects("%2Fabsolute", IdentifierError::Traversal);
    rejects("a%2F%2Fb", IdentifierError::Traversal); // empty segment
    rejects("trailing%2F", IdentifierError::Traversal);
}

#[test]
fn single_decode_pass_only() {
    // %252E is "%2E" after one pass — it must stay literal "%2E", never
    // become ".". If double-decoding ever creeps in, this becomes "." and
    // the traversal check would fire — either way the test fails loudly.
    assert_eq!(decoded("%252E%252E").as_deref(), Ok("%2E%2E"));
    assert_eq!(decoded("a%252Fb").as_deref(), Ok("a%2Fb"));
}

#[test]
fn decoded_text_is_judged_as_it_is() {
    let encoded = |text: &str| Identifier::from_decoded(text.to_owned()).map(|id| id.encoded());
    // Decoded again, this would be `a/b`.
    assert_eq!(encoded("a%2Fb").as_deref(), Ok("a%252Fb"));
    assert_eq!(encoded("a/b").as_deref(), Ok("a%2Fb"));
    for (text, why) in [
        ("", IdentifierError::Empty),
        ("a\tb", IdentifierError::ControlCharacter),
        ("a\\b", IdentifierError::Backslash),
        ("a/../b", IdentifierError::Traversal),
    ] {
        assert_eq!(encoded(text), Err(why), "input {text:?}");
    }
}

#[test]
fn bad_encodings_rejected() {
    rejects("%", IdentifierError::BadEscape);
    rejects("%2", IdentifierError::BadEscape);
    rejects("%GG", IdentifierError::BadEscape);
    rejects("a%2Gb", IdentifierError::BadEscape);
    rejects("", IdentifierError::Empty);
    rejects("%FF", IdentifierError::NotUtf8);
    rejects("a%00b", IdentifierError::ControlCharacter);
    rejects("a%0Ab", IdentifierError::ControlCharacter);
    rejects("a%7Fb", IdentifierError::ControlCharacter);
    rejects("a%5Cb", IdentifierError::Backslash);
    rejects("a\\b", IdentifierError::Backslash);
}

proptest! {
    /// decode(encode(id)) is the identity for every decodable identifier.
    #[test]
    fn encode_decode_roundtrip(raw in "[a-zA-Z0-9._%/-]{1,64}") {
        // Build via decode of arbitrary raw input; only test when valid.
        if let Ok(id) = Identifier::decode(&raw) {
            prop_assert_eq!(Identifier::decode(&id.encoded()), Ok(id));
        }
    }

    /// Decoding never panics on arbitrary input.
    #[test]
    fn decode_never_panics(raw in "\\PC*") {
        drop(Identifier::decode(&raw));
    }

    /// The first segment and the rest are the whole, and the rest holds
    /// every rule the whole did.
    #[test]
    fn the_rest_of_an_identifier_is_one(segments in vec("[a-c.% ]{1,3}", 1..4)) {
        let raw = segments.join("/").replace('%', "%25");
        if let Ok(id) = Identifier::decode(&raw) {
            if let Some((first, rest)) = id.split_first() {
                prop_assert!(!first.contains('/'));
                prop_assert_eq!(format!("{first}/{}", rest.as_path()), id.as_path());
                prop_assert_eq!(Identifier::decode(&rest.encoded()), Ok(rest));
            } else {
                prop_assert!(!id.as_path().contains('/'));
            }
        }
    }

    /// Whatever decodes successfully never contains traversal segments.
    #[test]
    fn no_traversal_survives(raw in "\\PC*") {
        if let Ok(id) = Identifier::decode(&raw) {
            let path = id.as_path();
            prop_assert!(!path.starts_with('/'));
            for segment in path.split('/') {
                prop_assert!(!segment.is_empty());
                prop_assert_ne!(segment, ".");
                prop_assert_ne!(segment, "..");
            }
        }
    }
}
