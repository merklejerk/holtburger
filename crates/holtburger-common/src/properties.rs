mod access;
mod combat;
mod inventory;
mod object;
mod property_keys;
mod radar;
mod storage;
mod world_object;

pub use access::{
    HasProperties, HasPropertiesMut, WorldObjectPropertyAccessors, WorldObjectPropertyAccessorsMut,
};
pub use combat::{
    AttackType, CombatUse, DamageType, EnchantmentTypeFlags, ImbuedEffectType, WeaponType,
};
pub use inventory::{
    AttunedStatus, EquipMask, InventoryEntryKind, ItemType, MaterialType, PseudoEquipMask, Usable,
};
pub use object::{
    GfxObjFlags, IdentifyResponseFlags, ObjectDescriptionFlag, PhysicsDescriptionFlag,
    PhysicsState, WeenieHeaderFlag, WeenieHeaderFlag2, WeenieType,
};
pub use property_keys::{
    PropertyBool, PropertyDataId, PropertyFloat, PropertyInstanceId, PropertyInt, PropertyInt64,
    PropertyString,
};
pub use radar::{RadarBehavior, RadarColor};
pub use storage::{
    PropertyMap, PropertyUpdate, PropertyValue, UnknownWorldObjectProperties,
    WorldObjectProperties, insert_bounded_unknown_if_absent,
};
pub use world_object::WorldObjectExt;
