use crate::Guid;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::{
    PropertyBool, PropertyDataId, PropertyFloat, PropertyInstanceId, PropertyInt, PropertyInt64,
    PropertyString,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PropertyValue {
    Int(i32),
    Int64(i64),
    Bool(bool),
    Float(f64),
    String(String),
    DID(Guid),
    IID(Guid),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PropertyUpdate {
    Int(PropertyInt, i32),
    Int64(PropertyInt64, i64),
    Bool(PropertyBool, bool),
    Float(PropertyFloat, f64),
    String(PropertyString, String),
    DataId(PropertyDataId, Guid),
    InstanceId(PropertyInstanceId, Guid),

    UnknownInt(u32, i32),
    UnknownInt64(u32, i64),
    UnknownBool(u32, bool),
    UnknownFloat(u32, f64),
    UnknownString(u32, String),
    UnknownDataId(u32, Guid),
    UnknownInstanceId(u32, Guid),
}

impl PropertyUpdate {
    pub fn try_from_raw_int(id: u32, value: i32) -> Self {
        match PropertyInt::from_repr(id) {
            Some(property) => Self::Int(property, value),
            None => Self::UnknownInt(id, value),
        }
    }

    pub fn try_from_raw_int64(id: u32, value: i64) -> Self {
        match PropertyInt64::from_repr(id) {
            Some(property) => Self::Int64(property, value),
            None => Self::UnknownInt64(id, value),
        }
    }

    pub fn try_from_raw_bool(id: u32, value: bool) -> Self {
        match PropertyBool::from_repr(id) {
            Some(property) => Self::Bool(property, value),
            None => Self::UnknownBool(id, value),
        }
    }

    pub fn try_from_raw_float(id: u32, value: f64) -> Self {
        match PropertyFloat::from_repr(id) {
            Some(property) => Self::Float(property, value),
            None => Self::UnknownFloat(id, value),
        }
    }

    pub fn try_from_raw_string(id: u32, value: String) -> Self {
        match PropertyString::from_repr(id) {
            Some(property) => Self::String(property, value),
            None => Self::UnknownString(id, value),
        }
    }

    pub fn try_from_raw_did(id: u32, value: Guid) -> Self {
        match PropertyDataId::from_repr(id) {
            Some(property) => Self::DataId(property, value),
            None => Self::UnknownDataId(id, value),
        }
    }

    pub fn try_from_raw_iid(id: u32, value: Guid) -> Self {
        match PropertyInstanceId::from_repr(id) {
            Some(property) => Self::InstanceId(property, value),
            None => Self::UnknownInstanceId(id, value),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyMap<K, V>(pub BTreeMap<K, V>)
where
    K: Ord;

impl<K: Ord, V> Default for PropertyMap<K, V> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord, V> PropertyMap<K, V> {
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn insert(&mut self, key: K, value: V) {
        self.0.insert(key, value);
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.0.get(key)
    }

    pub fn iter(&self) -> std::collections::btree_map::Iter<'_, K, V> {
        self.0.iter()
    }

    pub fn raw(&self) -> &BTreeMap<K, V> {
        &self.0
    }

    pub fn extend(&mut self, other: BTreeMap<K, V>) {
        self.0.extend(other);
    }
}

/// Maximum number of unknown custom-server properties retained per property kind on one entity.
pub const MAX_UNKNOWN_PROPERTIES_PER_KIND: usize = 128;

/// Lossless storage for non-retail / custom-server property IDs keyed by raw numeric `u32` ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct UnknownWorldObjectProperties {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ints: BTreeMap<u32, i32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub int64s: BTreeMap<u32, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub floats: BTreeMap<u32, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bools: BTreeMap<u32, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub strings: BTreeMap<u32, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dids: BTreeMap<u32, Guid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub iids: BTreeMap<u32, Guid>,
}

fn insert_bounded_unknown<V>(map: &mut BTreeMap<u32, V>, id: u32, value: V) {
    if map.contains_key(&id) || map.len() < MAX_UNKNOWN_PROPERTIES_PER_KIND {
        map.insert(id, value);
    }
}

/// Inserts an unknown property entry only if `id` is absent and the map is below
/// `MAX_UNKNOWN_PROPERTIES_PER_KIND`.
pub fn insert_bounded_unknown_if_absent<V>(
    map: &mut BTreeMap<u32, V>,
    id: u32,
    value: impl FnOnce() -> V,
) {
    if !map.contains_key(&id) && map.len() < MAX_UNKNOWN_PROPERTIES_PER_KIND {
        map.insert(id, value());
    }
}

fn merge_bounded_unknown<V>(dst: &mut BTreeMap<u32, V>, src: BTreeMap<u32, V>) {
    for (id, value) in src {
        insert_bounded_unknown(dst, id, value);
    }
}

impl UnknownWorldObjectProperties {
    pub fn is_empty(&self) -> bool {
        self.ints.is_empty()
            && self.int64s.is_empty()
            && self.floats.is_empty()
            && self.bools.is_empty()
            && self.strings.is_empty()
            && self.dids.is_empty()
            && self.iids.is_empty()
    }

    pub fn merge(&mut self, other: Self) {
        merge_bounded_unknown(&mut self.ints, other.ints);
        merge_bounded_unknown(&mut self.int64s, other.int64s);
        merge_bounded_unknown(&mut self.floats, other.floats);
        merge_bounded_unknown(&mut self.bools, other.bools);
        merge_bounded_unknown(&mut self.strings, other.strings);
        merge_bounded_unknown(&mut self.dids, other.dids);
        merge_bounded_unknown(&mut self.iids, other.iids);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WorldObjectProperties {
    pub ints: PropertyMap<PropertyInt, i32>,
    pub floats: PropertyMap<PropertyFloat, f64>,
    pub strings: PropertyMap<PropertyString, String>,
    pub dids: PropertyMap<PropertyDataId, Guid>,
    pub iids: PropertyMap<PropertyInstanceId, Guid>,
    pub bools: PropertyMap<PropertyBool, bool>,
    pub int64s: PropertyMap<PropertyInt64, i64>,
    /// Non-retail / custom-server property IDs retained losslessly by numeric ID.
    #[serde(
        default,
        skip_serializing_if = "UnknownWorldObjectProperties::is_empty"
    )]
    pub unknown: UnknownWorldObjectProperties,
}

impl WorldObjectProperties {
    pub fn apply(&mut self, update: PropertyUpdate) {
        match update {
            PropertyUpdate::Int(property, value) => self.ints.insert(property, value),
            PropertyUpdate::Int64(property, value) => self.int64s.insert(property, value),
            PropertyUpdate::Bool(property, value) => self.bools.insert(property, value),
            PropertyUpdate::Float(property, value) => self.floats.insert(property, value),
            PropertyUpdate::String(property, value) => {
                if value.is_empty() {
                    self.strings.0.remove(&property);
                } else {
                    self.strings.insert(property, value);
                }
            }
            PropertyUpdate::DataId(property, value) => {
                if value.is_null() {
                    self.dids.0.remove(&property);
                } else {
                    self.dids.insert(property, value);
                }
            }
            PropertyUpdate::InstanceId(property, value) => {
                if value.is_null() {
                    self.iids.0.remove(&property);
                } else {
                    self.iids.insert(property, value);
                }
            }
            PropertyUpdate::UnknownInt(id, value) => {
                if let Some(property) = PropertyInt::from_repr(id) {
                    self.ints.insert(property, value);
                } else {
                    insert_bounded_unknown(&mut self.unknown.ints, id, value);
                }
            }
            PropertyUpdate::UnknownInt64(id, value) => {
                if let Some(property) = PropertyInt64::from_repr(id) {
                    self.int64s.insert(property, value);
                } else {
                    insert_bounded_unknown(&mut self.unknown.int64s, id, value);
                }
            }
            PropertyUpdate::UnknownBool(id, value) => {
                if let Some(property) = PropertyBool::from_repr(id) {
                    self.bools.insert(property, value);
                } else {
                    insert_bounded_unknown(&mut self.unknown.bools, id, value);
                }
            }
            PropertyUpdate::UnknownFloat(id, value) => {
                if let Some(property) = PropertyFloat::from_repr(id) {
                    self.floats.insert(property, value);
                } else {
                    insert_bounded_unknown(&mut self.unknown.floats, id, value);
                }
            }
            PropertyUpdate::UnknownString(id, value) => {
                if let Some(property) = PropertyString::from_repr(id) {
                    self.apply(PropertyUpdate::String(property, value));
                } else if value.is_empty() {
                    self.unknown.strings.remove(&id);
                } else {
                    insert_bounded_unknown(&mut self.unknown.strings, id, value);
                }
            }
            PropertyUpdate::UnknownDataId(id, value) => {
                if let Some(property) = PropertyDataId::from_repr(id) {
                    self.apply(PropertyUpdate::DataId(property, value));
                } else if value.is_null() {
                    self.unknown.dids.remove(&id);
                } else {
                    insert_bounded_unknown(&mut self.unknown.dids, id, value);
                }
            }
            PropertyUpdate::UnknownInstanceId(id, value) => {
                if let Some(property) = PropertyInstanceId::from_repr(id) {
                    self.apply(PropertyUpdate::InstanceId(property, value));
                } else if value.is_null() {
                    self.unknown.iids.remove(&id);
                } else {
                    insert_bounded_unknown(&mut self.unknown.iids, id, value);
                }
            }
        }
    }

    pub fn merge(&mut self, other: WorldObjectProperties) {
        self.ints.0.extend(other.ints.0);
        self.int64s.0.extend(other.int64s.0);
        self.bools.0.extend(other.bools.0);
        self.floats.0.extend(other.floats.0);
        self.strings.0.extend(other.strings.0);
        self.dids.0.extend(other.dids.0);
        self.iids.0.extend(other.iids.0);
        self.unknown.merge(other.unknown);
    }

    pub fn apply_raw_int(&mut self, id: u32, value: i32) {
        self.apply(PropertyUpdate::try_from_raw_int(id, value));
    }

    pub fn apply_raw_int64(&mut self, id: u32, value: i64) {
        self.apply(PropertyUpdate::try_from_raw_int64(id, value));
    }

    pub fn apply_raw_bool(&mut self, id: u32, value: bool) {
        self.apply(PropertyUpdate::try_from_raw_bool(id, value));
    }

    pub fn apply_raw_float(&mut self, id: u32, value: f64) {
        self.apply(PropertyUpdate::try_from_raw_float(id, value));
    }

    pub fn apply_raw_string(&mut self, id: u32, value: String) {
        self.apply(PropertyUpdate::try_from_raw_string(id, value));
    }

    pub fn apply_raw_did(&mut self, id: u32, value: Guid) {
        self.apply(PropertyUpdate::try_from_raw_did(id, value));
    }

    pub fn apply_raw_iid(&mut self, id: u32, value: Guid) {
        self.apply(PropertyUpdate::try_from_raw_iid(id, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_unknown_custom_properties_and_clears_sentinels() {
        let mut props = WorldObjectProperties::default();
        props.apply_raw_int(99_001, 42);
        props.apply_raw_int64(99_002, 9_000_000_000);
        props.apply_raw_float(99_003, 1.5);
        props.apply_raw_bool(99_004, true);
        props.apply_raw_string(99_005, "Paragon Tier 3".to_string());
        props.apply_raw_did(99_006, Guid(0x0600_1234));
        props.apply_raw_iid(99_007, Guid(0x8000_0001));

        assert_eq!(props.unknown.ints.get(&99_001), Some(&42));
        assert_eq!(props.unknown.int64s.get(&99_002), Some(&9_000_000_000));
        assert_eq!(props.unknown.floats.get(&99_003), Some(&1.5));
        assert_eq!(props.unknown.bools.get(&99_004), Some(&true));
        assert_eq!(
            props.unknown.strings.get(&99_005).map(String::as_str),
            Some("Paragon Tier 3")
        );
        assert_eq!(props.unknown.dids.get(&99_006), Some(&Guid(0x0600_1234)));
        assert_eq!(props.unknown.iids.get(&99_007), Some(&Guid(0x8000_0001)));

        // Clearing sentinels mirror known property behavior.
        props.apply_raw_string(99_005, String::new());
        props.apply_raw_did(99_006, Guid::NULL);
        props.apply_raw_iid(99_007, Guid::NULL);
        assert!(!props.unknown.strings.contains_key(&99_005));
        assert!(!props.unknown.dids.contains_key(&99_006));
        assert!(!props.unknown.iids.contains_key(&99_007));
    }

    #[test]
    fn enforces_unknown_property_cap_while_allowing_updates() {
        let mut props = WorldObjectProperties::default();
        let base = 100_000u32;
        for offset in 0..(MAX_UNKNOWN_PROPERTIES_PER_KIND as u32 + 10) {
            props.apply_raw_int(base + offset, offset as i32);
        }
        assert_eq!(props.unknown.ints.len(), MAX_UNKNOWN_PROPERTIES_PER_KIND);
        assert!(
            !props
                .unknown
                .ints
                .contains_key(&(base + MAX_UNKNOWN_PROPERTIES_PER_KIND as u32))
        );

        // Existing unknown keys still accept updates at capacity.
        props.apply_raw_int(base, 777);
        assert_eq!(props.unknown.ints.get(&base), Some(&777));
    }
}
