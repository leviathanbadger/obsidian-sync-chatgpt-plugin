//! Limit expanded YAML while decoding, before allocating each collection.
//! Accept the JSON data model only. Never execute tags or merge directives.
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::fmt;

pub(crate) fn parse(yaml: &str) -> Option<Map<String, Value>> {
    let mut budget = Budget {
        nodes: 512,
        bytes: 32 * 1024,
    };
    let root = Node {
        budget: &mut budget,
        depth: 0,
    };
    let Value::Object(map) = root
        .deserialize(yaml_serde::Deserializer::from_str(yaml))
        .ok()?
    else {
        return None;
    };
    Some(map)
}

struct Budget {
    nodes: usize,
    bytes: usize,
}
struct Node<'a> {
    budget: &'a mut Budget,
    depth: u8,
}

impl Node<'_> {
    fn child(&mut self) -> Node<'_> {
        Node {
            budget: self.budget,
            depth: self.depth + 1,
        }
    }
    fn charge<E: Error>(&mut self, bytes: usize) -> Result<(), E> {
        self.budget.bytes = self
            .budget
            .bytes
            .checked_sub(bytes)
            .ok_or_else(|| E::custom("metadata byte limit"))?;
        Ok(())
    }
}
impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<Value, D::Error> {
        if self.depth > 8 || self.budget.nodes == 0 {
            return Err(D::Error::custom("metadata complexity limit"));
        }
        self.budget.nodes -= 1;
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a bounded YAML value")
    }
    fn visit_unit<E: Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E: Error>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_i64<E: Error>(self, v: i64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E: Error>(self, v: u64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E: Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E: Error>(mut self, v: &str) -> Result<Value, E> {
        self.charge(v.len())?;
        Ok(v.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Value, A::Error> {
        let mut list = Vec::new();
        while let Some(item) = seq.next_element_seed(self.child())? {
            list.push(item)
        }
        Ok(Value::Array(list))
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Value, A::Error> {
        let mut values = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            self.charge(key.len())?;
            if key.trim().is_empty() || key.len() > 256 || key == "<<" || values.contains_key(&key)
            {
                return Err(A::Error::custom("invalid or duplicate property"));
            }
            values.insert(key, map.next_value_seed(self.child())?);
        }
        Ok(Value::Object(values))
    }
}
