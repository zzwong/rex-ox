// Modified by the rex-ox project; see patches/README.md.
//! Skip extension values using zvariant's alignment, size and nesting checks.

use serde::de::{
    Deserialize, DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use zvariant::Signature;

#[derive(Clone, Copy)]
pub(super) struct Skip<'a>(pub(super) &'a Signature);

impl<'de> DeserializeSeed<'de> for Skip<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        match self.0 {
            Signature::Unit => Err(D::Error::custom("empty extension signature")),
            // IgnoredAny in zvariant 5 resolves descriptor indices, even for nested values.
            #[cfg(unix)]
            Signature::Fd => u32::deserialize(de).map(drop),
            Signature::Variant | Signature::Structure(_) | Signature::Array(_) => {
                de.deserialize_seq(self)
            }
            Signature::Dict { .. } => de.deserialize_map(self),
            _ => IgnoredAny::deserialize(de).map(drop),
        }
    }
}

impl<'de> Visitor<'de> for Skip<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a D-Bus extension value")
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        match self.0 {
            Signature::Variant => {
                let signature: Signature =
                    seq.next_element()?.ok_or_else(|| S::Error::invalid_length(0, &self))?;
                seq.next_element_seed(Skip(&signature))?
                    .ok_or_else(|| S::Error::invalid_length(1, &self))?;
            }
            Signature::Structure(fields) => {
                for (i, field) in fields.iter().enumerate() {
                    seq.next_element_seed(Skip(field))?
                        .ok_or_else(|| S::Error::invalid_length(i, &self))?;
                }
            }
            Signature::Array(child) => {
                while seq.next_element_seed(Skip(child.signature()))?.is_some() {}
            }
            _ => return Err(S::Error::custom("expected an extension sequence")),
        }
        Ok(())
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let Signature::Dict { key, value } = self.0 else {
            return Err(M::Error::custom("expected an extension dictionary"));
        };
        while map.next_key_seed(Skip(key.signature()))?.is_some() {
            map.next_value_seed(Skip(value.signature()))?;
        }
        Ok(())
    }
}
