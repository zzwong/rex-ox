//! Use the portal dependency, not the desktop's separate zbus 6 connection.

use std::{collections::HashMap, fs::File};

use ashpd::zbus::{
    message::{EndianSig, Flags, Header, Type},
    zvariant::{
        Endian, Fd, ObjectPath, Value,
        serialized::{Context, Data},
        to_bytes,
    },
};

fn encode(endian: Endian, flags: u8, fields: Vec<(u8, Value<'_>)>) -> Data<'static, 'static> {
    let primary = (EndianSig::from(endian), Type::MethodCall, flags, 1u8, 0u32, 1u32);
    to_bytes(Context::new_dbus(endian, 0), &(primary, fields)).unwrap()
}

#[test]
fn extension_flags_keep_all_defined_flags() {
    for endian in [Endian::Little, Endian::Big] {
        for flags in 0..=u8::MAX {
            let data = encode(endian, flags, vec![]);
            let (header, used) = data.deserialize::<Header<'_>>().unwrap();
            assert_eq!(used, data.bytes().len());
            assert_eq!(header.primary().flags().bits(), flags & 7);
            assert_eq!(header.message_type(), Type::MethodCall);
        }
    }
}

#[test]
fn extensions_do_not_displace_known_fields_or_resolve_descriptor_indices() {
    let file = File::open("/dev/null").unwrap();
    for endian in [Endian::Little, Endian::Big] {
        let fields = vec![
            (1, Value::from(ObjectPath::try_from("/lab").unwrap())),
            (10, Value::from(42u64)),
            (11, Value::new(vec![1u8, 2, 3])),
            (12, Value::new(("lab", vec![Fd::from(&file)]))),
            (255, Value::new(HashMap::from([("entry", Value::new(Fd::from(&file)))]))),
            (3, Value::from("Inspect")),
        ];
        let encoded = encode(endian, Flags::NoAutoStart as u8, fields);
        // Header inspection must work independently of the ancillary data delivered with the body.
        let data = Data::new(encoded.bytes(), Context::new_dbus(endian, 0));
        let (header, used) = data.deserialize::<Header<'_>>().unwrap();
        assert_eq!(used, data.bytes().len());
        assert_eq!(header.path().unwrap().as_str(), "/lab");
        assert_eq!(header.member().unwrap().as_str(), "Inspect");
        assert!(header.primary().flags().contains(Flags::NoAutoStart));
        assert_eq!(header.unix_fds(), None);
    }
}

#[test]
fn invalid_code_and_wrong_known_type_are_not_extensions() {
    for code in [0, 1, 3] {
        let data = encode(Endian::Little, 0, vec![(code, Value::from(1u32))]);
        assert!(data.deserialize::<Header<'_>>().is_err());
    }
}
