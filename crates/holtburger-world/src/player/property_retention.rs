//! Provenance of private player properties, without a second copy of their values.

use std::collections::HashSet;

use holtburger_common::properties::{
    PropertyUpdate, WorldObjectProperties, insert_bounded_unknown_if_absent,
};

/// Keys received through the private player feed survive public object recreation.
/// Values remain authoritative on the player's Entity; public-only keys are not retained.
#[derive(Debug, Clone, Default)]
pub(crate) struct PlayerPropertyRetention {
    /// Distinguishes omitted login properties from a character baseline not yet received.
    pub(crate) description_received: bool,
    ints: HashSet<u32>,
    int64s: HashSet<u32>,
    bools: HashSet<u32>,
    floats: HashSet<u32>,
    strings: HashSet<u32>,
    dids: HashSet<u32>,
    iids: HashSet<u32>,
}

impl PlayerPropertyRetention {
    /// A new PlayerDescription starts a fresh character baseline and retires prior provenance.
    pub(crate) fn from_description(properties: &WorldObjectProperties) -> Self {
        let mut ints: HashSet<u32> = properties.ints.0.keys().map(|key| *key as u32).collect();
        ints.extend(properties.unknown.ints.keys().copied());
        let mut int64s: HashSet<u32> = properties.int64s.0.keys().map(|key| *key as u32).collect();
        int64s.extend(properties.unknown.int64s.keys().copied());
        let mut bools: HashSet<u32> = properties.bools.0.keys().map(|key| *key as u32).collect();
        bools.extend(properties.unknown.bools.keys().copied());
        let mut floats: HashSet<u32> = properties.floats.0.keys().map(|key| *key as u32).collect();
        floats.extend(properties.unknown.floats.keys().copied());
        let mut strings: HashSet<u32> =
            properties.strings.0.keys().map(|key| *key as u32).collect();
        strings.extend(properties.unknown.strings.keys().copied());
        let mut dids: HashSet<u32> = properties.dids.0.keys().map(|key| *key as u32).collect();
        dids.extend(properties.unknown.dids.keys().copied());
        let mut iids: HashSet<u32> = properties.iids.0.keys().map(|key| *key as u32).collect();
        iids.extend(properties.unknown.iids.keys().copied());
        Self {
            description_received: true,
            ints,
            int64s,
            bools,
            floats,
            strings,
            dids,
            iids,
        }
    }

    /// Updates may introduce private keys that were absent from the login baseline.
    pub(crate) fn observe(&mut self, update: &PropertyUpdate) {
        let (keys, key) = match update {
            PropertyUpdate::Int(key, _) => (&mut self.ints, *key as u32),
            PropertyUpdate::Int64(key, _) => (&mut self.int64s, *key as u32),
            PropertyUpdate::Bool(key, _) => (&mut self.bools, *key as u32),
            PropertyUpdate::Float(key, _) => (&mut self.floats, *key as u32),
            PropertyUpdate::String(key, _) => (&mut self.strings, *key as u32),
            PropertyUpdate::DataId(key, _) => (&mut self.dids, *key as u32),
            PropertyUpdate::InstanceId(key, _) => (&mut self.iids, *key as u32),
            PropertyUpdate::UnknownInt(key, _) => (&mut self.ints, *key),
            PropertyUpdate::UnknownInt64(key, _) => (&mut self.int64s, *key),
            PropertyUpdate::UnknownBool(key, _) => (&mut self.bools, *key),
            PropertyUpdate::UnknownFloat(key, _) => (&mut self.floats, *key),
            PropertyUpdate::UnknownString(key, _) => (&mut self.strings, *key),
            PropertyUpdate::UnknownDataId(key, _) => (&mut self.dids, *key),
            PropertyUpdate::UnknownInstanceId(key, _) => (&mut self.iids, *key),
        };
        keys.insert(key);
    }

    /// Keep currently present private values omitted by the public description. Explicit
    /// removals stay removed; values actually supplied by the newer public description win.
    pub(crate) fn retain_into(
        &self,
        current: &WorldObjectProperties,
        incoming: &mut WorldObjectProperties,
    ) {
        macro_rules! retain {
            ($($field:ident),+ $(,)?) => { $(
                for (key, value) in &current.$field.0 {
                    if self.$field.contains(&(*key as u32)) {
                        incoming.$field.0.entry(*key).or_insert_with(|| value.clone());
                    }
                }
                for (&key, value) in &current.unknown.$field {
                    if self.$field.contains(&key) {
                        insert_bounded_unknown_if_absent(
                            &mut incoming.unknown.$field,
                            key,
                            || value.clone(),
                        );
                    }
                }
            )+ };
        }
        retain!(ints, int64s, bools, floats, strings, dids, iids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_private_unknown_properties_across_public_recreation() {
        let mut baseline = WorldObjectProperties::default();
        baseline.apply(PropertyUpdate::UnknownInt(900_001, 42));
        baseline.apply(PropertyUpdate::UnknownString(900_002, "custom".into()));

        let mut retention = PlayerPropertyRetention::from_description(&baseline);

        // Public-only unknown property observed without private feed should not be retained.
        let mut current = baseline;
        current.apply(PropertyUpdate::UnknownInt(900_003, 99));
        // Dynamically observed private unknown property should be retained.
        let dyn_update = PropertyUpdate::UnknownInt64(900_004, 1_234_567);
        retention.observe(&dyn_update);
        current.apply(dyn_update);

        let mut incoming = WorldObjectProperties::default();
        // Public update overriding 900_001 should win over retained value.
        incoming.apply(PropertyUpdate::UnknownInt(900_001, 77));

        retention.retain_into(&current, &mut incoming);

        assert_eq!(incoming.unknown.ints.get(&900_001), Some(&77));
        assert_eq!(
            incoming.unknown.strings.get(&900_002).map(String::as_str),
            Some("custom")
        );
        assert_eq!(incoming.unknown.ints.get(&900_003), None);
        assert_eq!(incoming.unknown.int64s.get(&900_004), Some(&1_234_567));
    }
}
