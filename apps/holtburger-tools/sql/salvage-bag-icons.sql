-- Default-world salvage bag artwork; read-only template reference data.
-- ACE Player.MaterialSalvage maps each concrete MaterialType (1..77, excluding category headers
-- 3/9/56/65/72) to its tinkering material template in WCID 20980..21089.
-- Int ItemType=1 (TINKERING_MATERIAL=0x40000000), UiEffects=18, MaterialType=131;
-- DID Icon=8, IconOverlay=50, IconUnderlay=52. NULL effects mean ACE's default mask of zero.
SELECT w.class_Id, mat.value AS material_type, n.value AS name, icon.value AS icon,
    item_type.value AS item_type, COALESCE(effects.value, 0) AS ui_effects,
    overlay.value AS overlay, underlay.value AS underlay
FROM weenie w
JOIN weenie_properties_int item_type
    ON item_type.object_Id = w.class_Id AND item_type.type = 1 AND item_type.value = 1073741824
JOIN weenie_properties_int mat
    ON mat.object_Id = w.class_Id AND mat.type = 131
LEFT JOIN weenie_properties_string n ON n.object_Id = w.class_Id AND n.type = 1
LEFT JOIN weenie_properties_d_i_d icon ON icon.object_Id = w.class_Id AND icon.type = 8
LEFT JOIN weenie_properties_int effects ON effects.object_Id = w.class_Id AND effects.type = 18
LEFT JOIN weenie_properties_d_i_d overlay ON overlay.object_Id = w.class_Id AND overlay.type = 50
LEFT JOIN weenie_properties_d_i_d underlay ON underlay.object_Id = w.class_Id AND underlay.type = 52
WHERE w.class_Id BETWEEN 20980 AND 21089
ORDER BY mat.value, w.class_Id;
