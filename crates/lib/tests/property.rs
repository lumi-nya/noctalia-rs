//! Property tests for the byte transport and the JSON model.

use std::str;

use noctalia_rs::bytes::{ByteBuf, Bytes, Utf8Text, decode_hex, encode_hex};
use noctalia_rs::json::Object;
use proptest::prelude::*;
use serde_json::{Value, json};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn hex_round_trips_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        let encoded = encode_hex(&bytes);
        prop_assert_eq!(encoded.len(), bytes.len().saturating_mul(2));
        prop_assert!(encoded.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        prop_assert_eq!(decode_hex(&encoded), bytes);
    }

    #[test]
    fn byte_buf_marker_round_trips_arbitrary_bytes(
        bytes in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        let value = serde_json::to_value(ByteBuf::new(bytes.clone())).expect("serialize");
        assert_eq!(value, json!({ "__noctalia_rs_bytes": encode_hex(&bytes) }));
        let back: ByteBuf = serde_json::from_value(value).expect("deserialize");
        prop_assert_eq!(back.as_bytes(), bytes.as_slice());
    }

    #[test]
    fn utf8_text_accepts_exactly_valid_utf8(bytes in prop::collection::vec(any::<u8>(), 0..32)) {
        let valid = str::from_utf8(&bytes).is_ok();
        let result = Utf8Text::from_bytes(Bytes::new(bytes));
        prop_assert_eq!(result.is_ok(), valid);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn json_object_none_omits_and_keeps_order(
        entries in prop::collection::vec(
            (prop::string::string_regex("[a-z]{1,4}").unwrap(), prop::option::of(any::<i64>())),
            0..8,
        ),
    ) {
        let mut object = Object::new();
        let mut model = serde_json::Map::new();
        for (key, value) in &entries {
            match value {
                Some(n) => {
                    object.insert(key.clone(), Some(*n));
                    model.insert(key.clone(), json!(n));
                }
                None => {
                    object.insert(key.clone(), Option::<i64>::None);
                }
            }
        }
        prop_assert_eq!(object.into_value(), Value::Object(model));
    }
}
