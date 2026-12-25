//! Reject duplicate keys recursively, including in untrusted tool and model outputs.
use super::*;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
struct Strict(V);
struct Json;
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Json)
    }
}
impl<'de> Visitor<'de> for Json {
    type Value = Strict;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, x: bool) -> Result<Strict, E> {
        Ok(Strict(x.into()))
    }
    fn visit_i64<E>(self, x: i64) -> Result<Strict, E> {
        Ok(Strict(x.into()))
    }
    fn visit_u64<E>(self, x: u64) -> Result<Strict, E> {
        Ok(Strict(x.into()))
    }
    fn visit_f64<E>(self, x: f64) -> Result<Strict, E> {
        Ok(Strict(x.into()))
    }
    fn visit_str<E>(self, x: &str) -> Result<Strict, E> {
        Ok(Strict(x.into()))
    }
    fn visit_unit<E>(self) -> Result<Strict, E> {
        Ok(Strict(V::Null))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
        let mut items = Vec::new();
        while let Some(Strict(v)) = seq.next_element()? {
            items.push(v)
        }
        Ok(Strict(V::Array(items)))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Strict, A::Error> {
        let mut obj = serde_json::Map::new();
        while let Some((key, Strict(value))) = map.next_entry::<String, Strict>()? {
            if obj.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate key"));
            }
        }
        Ok(Strict(V::Object(obj)))
    }
}
pub fn parse(input: &str) -> Result<V> {
    serde_json::from_str::<Strict>(input.trim_start_matches('\u{feff}'))
        .map(|v| v.0)
        .map_err(|_| anyhow!("Некорректный JSON или повтор поля"))
}
