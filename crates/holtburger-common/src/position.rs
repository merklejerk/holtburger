use crate::guid::Guid;
use crate::math::{Quaternion, Vector3};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const METERS_PER_LANDBLOCK: f32 = 192.0;
pub const METERS_PER_MAP_DEGREE: f32 = 240.0;
/// Map-degree offset of the world origin: Dereth spans 204 degrees, -102 to +102.
///
/// ACE `PositionExtensions.GetMapCoords` subtracts this after scaling the global position.
pub const MAP_DEGREE_ORIGIN: f32 = 102.0;
/// Magnitude AC shaves off a coordinate before printing it to one decimal.
///
/// ACE `GetMapCoordStr` prints `abs(degrees) - 0.05`, and its inverse `Position(Vector2)` adds
/// 101.95 rather than 102. The bias is exactly half a terrain cell (24 m against 240 m per
/// degree), but the geometric interpretation of retail behavior remains a hypothesis; only the
/// arithmetic is reproduced here.
pub const MAP_DEGREE_DISPLAY_BIAS: f32 = 0.05;
/// Highest authored outdoor landblock coordinate on either axis (2,040 terrain cells / 8).
pub const MAX_OUTDOOR_LANDBLOCK_AXIS: u8 = 0xfe;

/// Returns the authored outdoor owner containing one anchor-local point.
///
/// Non-finite points and points beyond AC's finite landscape have no canonical owner. The
/// saturating intermediate arithmetic keeps this primitive total even for extreme finite inputs.
pub fn outdoor_landblock_owner_at(anchor: Guid, local_point: Vector3) -> Option<Guid> {
    if !local_point.x.is_finite() || !local_point.y.is_finite() {
        return None;
    }
    let anchor_x = i64::from((anchor.0 >> 24) & 0xff);
    let anchor_y = i64::from((anchor.0 >> 16) & 0xff);
    let x = anchor_x.saturating_add((local_point.x / METERS_PER_LANDBLOCK).floor() as i64);
    let y = anchor_y.saturating_add((local_point.y / METERS_PER_LANDBLOCK).floor() as i64);
    let range = 0..=i64::from(MAX_OUTDOOR_LANDBLOCK_AXIS);
    (range.contains(&x) && range.contains(&y))
        .then_some(Guid(((x as u32) << 24) | ((y as u32) << 16) | 0xffff))
}

/// Derives the local outdoor cell selector from coordinates alone (ACE `Position.SetLandCell`).
/// Keeping this independent of position validity lets reanchoring assemble a complete ID even
/// when the target region is zero, without constructing an intermediate null position.
fn outdoor_cell_id_at(coords: Vector3) -> u32 {
    let max_local = METERS_PER_LANDBLOCK - 1e-4;
    let local_x = coords.x.clamp(0.0, max_local);
    let local_y = coords.y.clamp(0.0, max_local);
    let cell_length = METERS_PER_LANDBLOCK / 8.0;
    let cell_x = (local_x / cell_length) as u32;
    let cell_y = (local_y / cell_length) as u32;

    (cell_x * 8) + cell_y + 1
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorldPosition {
    pub landblock_id: Guid,
    pub coords: Vector3,
    #[serde(default = "Quaternion::identity")]
    pub rotation: Quaternion,
}

/// Invalid target supplied to exact landblock reanchoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldPositionReanchorError {
    /// A null source has no meaningful outdoor landblock frame.
    NullSource,
    /// Outdoor normalization was requested while the position still names an EnvCell.
    IndoorSource(Guid),
    /// The target must identify a normalized `0xFFFF` landblock owner.
    InvalidTargetOwner(Guid),
}

impl fmt::Display for WorldPositionReanchorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NullSource => formatter.write_str("cannot reanchor a null world position"),
            Self::IndoorSource(cell) => write!(
                formatter,
                "cannot normalize indoor world position 0x{:08X} as an outdoor landblock",
                cell.0
            ),
            Self::InvalidTargetOwner(owner) => write!(
                formatter,
                "world-position reanchor target 0x{:08X} is not a normalized landblock owner",
                owner.0
            ),
        }
    }
}

impl std::error::Error for WorldPositionReanchorError {}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum WorldCoordinates {
    Indoor {
        landblock: u16,
    },
    Outdoor {
        lat: f32, // North is positive, South is negative
        lon: f32, // East is positive, West is negative
        alt: f32,
    },
}

fn format_outdoor_lat_lon(lat: f32, lon: f32, precision: usize) -> String {
    let ns = if lat >= 0.0 { "N" } else { "S" };
    let ew = if lon >= 0.0 { "E" } else { "W" };

    // The bias is authored against one-decimal output, so wider precision prints
    // the raw magnitude rather than shifting a digit the bias was never sized for.
    let bias = if precision == 1 {
        MAP_DEGREE_DISPLAY_BIAS
    } else {
        0.0
    };
    let display_lat = (lat.abs() - bias).max(0.0);
    let display_lon = (lon.abs() - bias).max(0.0);

    format!("{display_lat:.precision$}{ns}, {display_lon:.precision$}{ew}")
}

impl WorldCoordinates {
    /// Formats outdoor coordinates in standard AC map notation (`42.3N, 15.8E`), or `None` indoors.
    pub fn outdoor_label(&self) -> Option<String> {
        match self {
            WorldCoordinates::Indoor { .. } => None,
            WorldCoordinates::Outdoor { lat, lon, .. } => {
                Some(format_outdoor_lat_lon(*lat, *lon, 1))
            }
        }
    }

    pub fn to_string_with_precision(&self, precision: usize) -> String {
        match self {
            WorldCoordinates::Indoor { landblock } => format!("Indoors [{:04X}]", landblock),
            WorldCoordinates::Outdoor { lat, lon, alt } => {
                format!(
                    "{}, {:.1}Z",
                    format_outdoor_lat_lon(*lat, *lon, precision),
                    alt
                )
            }
        }
    }
}

impl std::fmt::Display for WorldCoordinates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_string_with_precision(1))
    }
}

impl WorldPosition {
    /// Constructs an outdoor position from a coordinate frame and already-local coordinates.
    /// Only the frame's upper 16 bits select the region; region zero is valid. The complete cell
    /// ID is derived before construction. This neither translates coordinates nor proves residency;
    /// noncanonical coordinates retain their values and use the nearest edge cell selector.
    pub fn from_outdoor_frame(frame: Guid, coords: Vector3, rotation: Quaternion) -> Self {
        Self {
            landblock_id: Guid((frame.0 & 0xffff_0000) | outdoor_cell_id_at(coords)),
            coords,
            rotation,
        }
    }

    /// Expresses the exact same world point in one normalized outdoor landblock frame.
    ///
    /// This is coordinate representation only: it neither reads collision content nor selects an
    /// EnvCell. Callers retain and validate interior placement as separate topology state.
    pub fn reanchor_to_landblock_owner(
        self,
        target_owner: Guid,
    ) -> Result<Self, WorldPositionReanchorError> {
        if self.landblock_id == Guid::NULL {
            return Err(WorldPositionReanchorError::NullSource);
        }
        if target_owner.0 & 0xffff != 0xffff {
            return Err(WorldPositionReanchorError::InvalidTargetOwner(target_owner));
        }

        let (source_x, source_y) = self.landblock_coords();
        let target_x = ((target_owner.0 >> 24) & 0xff) as u8;
        let target_y = ((target_owner.0 >> 16) & 0xff) as u8;
        let coords = Vector3::new(
            self.coords.x
                + (i32::from(source_x) - i32::from(target_x)) as f32 * METERS_PER_LANDBLOCK,
            self.coords.y
                + (i32::from(source_y) - i32::from(target_y)) as f32 * METERS_PER_LANDBLOCK,
            self.coords.z,
        );
        Ok(Self::from_outdoor_frame(
            target_owner,
            coords,
            self.rotation,
        ))
    }

    /// Reanchors into the authored outdoor owner containing this point when one exists.
    ///
    /// Outside AC's finite landscape the last valid owner remains the coordinate anchor and local
    /// X/Y are intentionally noncanonical. Calling this again after motion returns to the authored
    /// lattice recanonicalizes the same world point without a snap.
    pub fn normalize_outdoor_landblock_frame(self) -> Result<Self, WorldPositionReanchorError> {
        if self.landblock_id == Guid::NULL {
            return Err(WorldPositionReanchorError::NullSource);
        }
        if self.is_indoors() {
            return Err(WorldPositionReanchorError::IndoorSource(self.landblock_id));
        }
        let Some(target) = outdoor_landblock_owner_at(self.landblock_id, self.coords) else {
            return Ok(self);
        };
        self.reanchor_to_landblock_owner(target)
    }

    pub fn global_coords(&self) -> Vector3 {
        let (landblock_x, landblock_y) = self.landblock_coords();

        Vector3::new(
            (landblock_x as f32 * METERS_PER_LANDBLOCK) + self.coords.x,
            (landblock_y as f32 * METERS_PER_LANDBLOCK) + self.coords.y,
            self.coords.z,
        )
    }

    /// Whether `landblock_id` selects an indoor/dungeon EnvCell (`0x0100..=0xFFFE`), excluding
    /// outdoor cells (`0x0000..=0x00FF`) and the outdoor landblock-owner sentinel (`0xFFFF`).
    pub fn is_indoor_cell_id(landblock_id: Guid) -> bool {
        let cell = landblock_id.0 & 0xFFFF;
        cell >= 0x0100 && cell != 0xFFFF
    }

    pub fn is_indoors(&self) -> bool {
        Self::is_indoor_cell_id(self.landblock_id)
    }

    /// Whether this position uses an outdoor cell (`0x0000..=0x00FF`) or block-owner (`0xFFFF`)
    /// frame rather than an indoor EnvCell or null landblock.
    pub fn is_outdoor_frame(&self) -> bool {
        !self.landblock_id.is_null() && !self.is_indoors()
    }

    pub fn landblock_coords(&self) -> (u8, u8) {
        // X = Longitude byte, Y = Latitude byte (high word of Landblock ID)
        let x = ((self.landblock_id >> 24) & 0xFF) as u8;
        let y = ((self.landblock_id >> 16) & 0xFF) as u8;
        (x, y)
    }

    pub fn derived_outdoor_cell_id(&self) -> Option<u32> {
        if self.landblock_id == Guid::NULL || self.is_indoors() {
            return None;
        }

        Some(outdoor_cell_id_at(self.coords))
    }

    pub fn normalize_outdoor_cell(mut self) -> Self {
        let Some(cell_id) = self.derived_outdoor_cell_id() else {
            return self;
        };

        self.landblock_id = Guid((self.landblock_id.0 & 0xFFFF_0000) | cell_id);
        self
    }

    /// Maximum landblock Chebyshev distance (`<= 2` blocks) within which two world positions
    /// share a meaningful local Euclidean neighborhood.
    pub const MAX_LOCAL_EUCLIDEAN_LANDBLOCKS: u8 = 2;

    pub fn landblock_chebyshev_distance_to(&self, other: &Self) -> Option<u8> {
        if self.landblock_id == Guid::NULL || other.landblock_id == Guid::NULL {
            return None;
        }

        let (self_x, self_y) = self.landblock_coords();
        let (other_x, other_y) = other.landblock_coords();

        Some(self_x.abs_diff(other_x).max(self_y.abs_diff(other_y)))
    }

    /// Returns `true` when both positions have non-null landblocks within
    /// [`Self::MAX_LOCAL_EUCLIDEAN_LANDBLOCKS`] landblocks of each other.
    pub fn in_local_neighborhood(&self, other: &Self) -> bool {
        self.landblock_chebyshev_distance_to(other)
            .is_some_and(|dist| dist <= Self::MAX_LOCAL_EUCLIDEAN_LANDBLOCKS)
    }

    pub fn cell_coords(&self) -> (u8, u8) {
        if self.is_indoors() {
            return (0, 0); // Indoor cells don't have a 2d grid layout in the same way
        }
        let cell_id = (self.landblock_id & 0xFFFF) as i32;
        let cell_index = cell_id - 1;
        if !(0..64).contains(&cell_index) {
            // For block-only landblocks (low word 0xFFFF), x/y is 0
            return (0, 0);
        }
        let cx = ((cell_index >> 3) & 0x7) as u8;
        let cy = (cell_index & 0x7) as u8;
        (cx, cy)
    }

    /// Constructs an outdoor `WorldPosition` from signed unbiased AC map degrees (`lat` N+/S-,
    /// `lon` E+/W-) and elevation `z`, returning `None` for non-finite or out-of-bounds points.
    ///
    /// Exact inverse of `WorldPosition::to_world_coords()` over the authored outdoor grid.
    pub fn from_outdoor_degrees(lat: f32, lon: f32, z: f32) -> Option<Self> {
        if !lat.is_finite() || !lon.is_finite() || !z.is_finite() {
            return None;
        }
        let total_x =
            (f64::from(lon) + f64::from(MAP_DEGREE_ORIGIN)) * f64::from(METERS_PER_MAP_DEGREE);
        let total_y =
            (f64::from(lat) + f64::from(MAP_DEGREE_ORIGIN)) * f64::from(METERS_PER_MAP_DEGREE);
        let block_size = f64::from(METERS_PER_LANDBLOCK);
        let mut lb_x = (total_x / block_size).floor() as i64;
        let mut lb_y = (total_y / block_size).floor() as i64;
        let mut local_x = (total_x - lb_x as f64 * block_size) as f32;
        let mut local_y = (total_y - lb_y as f64 * block_size) as f32;
        // Guard against f64 -> f32 rounding onto the upper seam (192.0) at 0.8-degree boundaries.
        if local_x >= METERS_PER_LANDBLOCK {
            lb_x += 1;
            local_x = 0.0;
        }
        if local_y >= METERS_PER_LANDBLOCK {
            lb_y += 1;
            local_y = 0.0;
        }
        let range = 0..=i64::from(MAX_OUTDOOR_LANDBLOCK_AXIS);
        if !range.contains(&lb_x) || !range.contains(&lb_y) {
            return None;
        }
        let frame = Guid(((lb_x as u32) << 24) | ((lb_y as u32) << 16));
        Some(Self::from_outdoor_frame(
            frame,
            Vector3::new(local_x, local_y, z),
            Quaternion::identity(),
        ))
    }

    pub fn to_world_coords(&self) -> WorldCoordinates {
        if self.is_indoors() {
            return WorldCoordinates::Indoor {
                landblock: (self.landblock_id & 0xFFFF) as u16,
            };
        }

        let (lb_x, lb_y) = self.landblock_coords();

        // 1 landblock = 192 meters = 0.8 degrees.
        // 1 degree = 240 meters.
        // The local coords (self.coords.x/y) in an outdoor WorldPosition are 0-192.
        // They are relative to the landblock origin, NOT the cell origin.

        let total_x_meters = (lb_x as f32 * METERS_PER_LANDBLOCK) + self.coords.x;
        let total_y_meters = (lb_y as f32 * METERS_PER_LANDBLOCK) + self.coords.y;

        // Formula from ACE (PositionExtensions.GetMapCoords).
        let lon = (total_x_meters / METERS_PER_MAP_DEGREE) - MAP_DEGREE_ORIGIN;
        let lat = (total_y_meters / METERS_PER_MAP_DEGREE) - MAP_DEGREE_ORIGIN;

        WorldCoordinates::Outdoor {
            lat,
            lon,
            alt: self.coords.z,
        }
    }

    /// Displacement vector from `self` to `other` in meters, using direct local subtraction when
    /// both positions share a landblock and global coordinates otherwise.
    pub fn delta_to(&self, other: &Self) -> Vector3 {
        if self.landblock_id == other.landblock_id {
            other.coords - self.coords
        } else {
            other.global_coords() - self.global_coords()
        }
    }

    pub fn distance_to(&self, other: &Self) -> f32 {
        self.delta_to(other).length()
    }

    /// Planar XY distance in meters, ignoring elevation (`z`).
    pub fn horizontal_distance_to(&self, other: &Self) -> f32 {
        let delta = self.delta_to(other);
        delta.x.hypot(delta.y)
    }

    pub fn heading_to(&self, other: &Self) -> f32 {
        if self.landblock_id == other.landblock_id {
            return self.coords.heading_to(&other.coords);
        }

        self.global_coords().heading_to(&other.global_coords())
    }
}

/// Parses printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"`, `"12.5s 8.2w"`, or
/// `"61.8919S, 82.1655E"`) into signed unbiased `(lat, lon)` degrees (`lat` N+/S-, `lon` E+/W-).
///
/// Matching `format_outdoor_lat_lon`, `MAP_DEGREE_DISPLAY_BIAS` (`0.05`) is applied per axis only
/// when the numeric token has at most one fractional digit (standard 1-decimal AC radar labels).
/// Multi-decimal inputs (`>= 2` fractional digits) are parsed as exact unbiased degrees so precise
/// coordinates round-trip without shifting.
pub fn parse_printed_outdoor_coords(input: &str) -> Option<(f32, f32)> {
    let trimmed = input.trim();
    let (lat_part, lon_part) = if let Some((a, b)) = trimmed.split_once(',') {
        (a.trim(), b.trim())
    } else {
        let mut parts = trimmed.split_whitespace();
        let a = parts.next()?;
        let b = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        (a, b)
    };
    let lat = parse_hemisphere_degree(lat_part, ('N', 1.0), ('S', -1.0))?;
    let lon = parse_hemisphere_degree(lon_part, ('E', 1.0), ('W', -1.0))?;
    Some((lat, lon))
}

fn parse_hemisphere_degree(token: &str, pos: (char, f32), neg: (char, f32)) -> Option<f32> {
    let trimmed = token.trim();
    let last = trimmed.chars().next_back()?;
    let upper = last.to_ascii_uppercase();
    let sign = if upper == pos.0 {
        pos.1
    } else if upper == neg.0 {
        neg.1
    } else {
        return None;
    };
    let num_str = trimmed[..trimmed.len() - last.len_utf8()].trim();
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let mag: f32 = num_str.parse().ok()?;
    if !mag.is_finite() {
        return None;
    }
    let apply_bias = num_str
        .split_once('.')
        .is_none_or(|(_, frac)| frac.len() <= 1);
    let bias = if apply_bias {
        MAP_DEGREE_DISPLAY_BIAS
    } else {
        0.0
    };
    Some((mag + bias) * sign)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outdoor_frame_construction_accepts_region_zero_without_treating_it_as_a_position() {
        let coords = Vector3::new(66.25, 189.75, 1.35);
        let rotation = Quaternion::from_heading(1.0);
        for frame in [Guid(0), Guid(0x0000_ffff)] {
            let position = WorldPosition::from_outdoor_frame(frame, coords, rotation);
            assert_eq!(position.landblock_id, Guid(0x0000_0018));
            assert_eq!(position.coords, coords);
            assert_eq!(position.rotation, rotation);
        }
    }

    #[test]
    fn landblock_reanchoring_preserves_the_exact_world_point_without_content() {
        let original = WorldPosition {
            landblock_id: Guid(0xda55_010a),
            coords: Vector3::new(193.25, -0.5, 17.0),
            rotation: Quaternion::from_heading(1.0),
        };

        let reanchored = original
            .reanchor_to_landblock_owner(Guid(0xdb54_ffff))
            .unwrap();

        assert_eq!(reanchored.global_coords(), original.global_coords());
        assert_eq!(reanchored.coords, Vector3::new(1.25, 191.5, 17.0));
        assert_eq!(reanchored.rotation, original.rotation);
        assert!(!reanchored.is_indoors());
    }

    #[test]
    fn landblock_reanchoring_into_region_zero_produces_complete_cell_ids() {
        let far_edge = METERS_PER_LANDBLOCK - 1.0;
        for (x, y, expected_cell) in [
            (0.0, 0.0, 0x0001),
            (0.0, far_edge, 0x0008),
            (far_edge, 0.0, 0x0039),
            (far_edge, far_edge, 0x0040),
        ] {
            let original = WorldPosition {
                landblock_id: Guid(0x0000_0100),
                coords: Vector3::new(x, y, 17.0),
                rotation: Quaternion::from_heading(1.0),
            };
            let reanchored = original
                .reanchor_to_landblock_owner(Guid(0x0000_ffff))
                .unwrap();

            assert_eq!(reanchored.landblock_id, Guid(expected_cell));
            assert_eq!(reanchored.coords, original.coords);
            assert_eq!(reanchored.rotation, original.rotation);
        }
    }

    #[test]
    fn outdoor_frame_normalization_can_cross_into_region_zero_and_back() {
        // Dungeon coordinates can extend beyond their owner's nominal outdoor square.
        let original = WorldPosition {
            landblock_id: Guid(0x0001_ffff),
            coords: Vector3::new(66.25, -2.25, 1.35),
            rotation: Quaternion::identity(),
        };
        let normalized = original.normalize_outdoor_landblock_frame().unwrap();

        assert_eq!(normalized.landblock_id, Guid(0x0000_0018));
        assert_eq!(normalized.global_coords(), original.global_coords());
        let returned = normalized
            .reanchor_to_landblock_owner(original.landblock_id)
            .unwrap();
        assert_eq!(returned.coords, original.coords);
        assert_eq!(returned.rotation, original.rotation);
    }

    #[test]
    fn landblock_reanchoring_rejects_a_missing_source() {
        assert_eq!(
            WorldPosition::default().reanchor_to_landblock_owner(Guid(0x0000_ffff)),
            Err(WorldPositionReanchorError::NullSource)
        );
    }

    #[test]
    fn landblock_reanchoring_rejects_non_owner_targets() {
        let position = WorldPosition {
            landblock_id: Guid(0xda55_0020),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };

        assert_eq!(
            position.reanchor_to_landblock_owner(Guid(0xdb55_0100)),
            Err(WorldPositionReanchorError::InvalidTargetOwner(Guid(
                0xdb55_0100
            )))
        );
    }

    #[test]
    fn outdoor_frame_normalization_tracks_the_body_reference_across_a_seam() {
        let original = WorldPosition {
            landblock_id: Guid(0xda55_0020),
            coords: Vector3::new(192.25, -0.25, 4.0),
            rotation: Quaternion::identity(),
        };

        let normalized = original.normalize_outdoor_landblock_frame().unwrap();

        assert_eq!(normalized.global_coords(), original.global_coords());
        assert_eq!(normalized.landblock_coords(), (0xdb, 0x54));
        assert_eq!(normalized.coords, Vector3::new(0.25, 191.75, 4.0));
    }

    #[test]
    fn outdoor_frame_normalization_rejects_an_indoor_source() {
        let indoor = WorldPosition {
            landblock_id: Guid(0x0007_0100),
            coords: Vector3::new(944.5, -1595.0, -12.0),
            rotation: Quaternion::identity(),
        };

        assert_eq!(
            indoor.normalize_outdoor_landblock_frame(),
            Err(WorldPositionReanchorError::IndoorSource(Guid(0x0007_0100)))
        );
    }

    #[test]
    fn outdoor_frame_normalization_accepts_an_owner_sentinel_source() {
        let owner_frame = WorldPosition {
            landblock_id: Guid(0x0007_ffff),
            coords: Vector3::new(200.0, -40.0, -12.0),
            rotation: Quaternion::identity(),
        };

        let normalized = owner_frame
            .normalize_outdoor_landblock_frame()
            .expect("owner sentinel is a valid coordinate-only source");
        assert!(!normalized.is_indoors());
        assert_eq!(normalized.global_coords(), owner_frame.global_coords());
    }

    #[test]
    fn outdoor_frame_normalization_retains_each_landscape_edge_and_recanonicalizes_on_return() {
        let cases = [
            (
                Guid(0x0055_0020),
                Vector3::new(-0.25, 96.0, 4.0),
                Vector3::new(0.25, 96.0, 4.0),
            ),
            (
                Guid(0xfe55_0020),
                Vector3::new(192.25, 96.0, 4.0),
                Vector3::new(191.75, 96.0, 4.0),
            ),
            (
                Guid(0x5500_0020),
                Vector3::new(96.0, -0.25, 4.0),
                Vector3::new(96.0, 0.25, 4.0),
            ),
            (
                Guid(0x55fe_0020),
                Vector3::new(96.0, 192.25, 4.0),
                Vector3::new(96.0, 191.75, 4.0),
            ),
        ];

        for (anchor, outside_coords, returned_coords) in cases {
            let outside = WorldPosition {
                landblock_id: anchor,
                coords: outside_coords,
                rotation: Quaternion::identity(),
            };
            assert_eq!(
                outside.normalize_outdoor_landblock_frame().unwrap(),
                outside
            );

            let returned = WorldPosition {
                coords: returned_coords,
                ..outside
            };
            let normalized = returned.normalize_outdoor_landblock_frame().unwrap();
            assert_eq!(
                normalized.landblock_id.0 & 0xffff_0000,
                anchor.0 & 0xffff_0000
            );
            assert_eq!(normalized.coords, returned_coords);
            assert_eq!(normalized.global_coords(), returned.global_coords());
        }
    }

    #[test]
    fn outdoor_owner_lookup_is_total_for_invalid_and_extreme_points() {
        let anchor = Guid(0x7f7f_ffff);
        assert_eq!(
            outdoor_landblock_owner_at(anchor, Vector3::new(191.0, 0.0, 0.0)),
            Some(anchor)
        );
        assert_eq!(
            outdoor_landblock_owner_at(anchor, Vector3::new(f32::NAN, 0.0, 0.0)),
            None
        );
        assert_eq!(
            outdoor_landblock_owner_at(anchor, Vector3::new(f32::MAX, f32::MAX, 0.0)),
            None
        );
        assert_eq!(
            outdoor_landblock_owner_at(anchor, Vector3::new(f32::MIN, f32::MIN, 0.0)),
            None
        );
    }

    #[test]
    fn test_indoor_format() {
        let pos = WorldPosition {
            landblock_id: Guid(0x00000100),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        assert!(pos.is_indoors());
        assert_eq!(
            pos.to_world_coords(),
            WorldCoordinates::Indoor { landblock: 0x0100 }
        );
        assert_eq!(pos.to_world_coords().to_string(), "Indoors [0100]");
    }

    #[test]
    fn test_outdoor_format_known() {
        // Construct landblock bytes x=218 (0xDA), y=85 (0x55)
        // Global Y = 85 * 192 + 108 = 16428. Lat = 16428/240 - 102 = -33.55 (33.55S)
        // Global X = 218 * 192 + 84 = 41940. Lon = 41940/240 - 102 = 72.75 (72.75E)
        let landblock_id = (218u32 << 24) | (85u32 << 16);
        let pos = WorldPosition {
            landblock_id: Guid(landblock_id),
            coords: Vector3::new(84.0, 108.0, 0.0),
            rotation: Quaternion::identity(),
        };
        assert!(!pos.is_indoors());

        let coords = pos.to_world_coords();
        if let WorldCoordinates::Outdoor { lat, lon, alt: _ } = coords {
            assert!((lat - (-33.55)).abs() < 1e-4, "Lat was {}", lat);
            assert!((lon - 72.75).abs() < 1e-4, "Lon was {}", lon);
        } else {
            panic!("Expected outdoor coordinates");
        }
        // With precision 2, should be:
        assert_eq!(coords.to_string_with_precision(2), "33.55S, 72.75E, 0.0Z");
    }

    #[test]
    fn test_distance_between_adjacent_cells() {
        let lb = (0xDAu32 << 24) | (0x55u32 << 16);
        // Cell 0x1C (index 27): X=3, Y=3.
        let pos1 = WorldPosition {
            landblock_id: Guid(lb | 0x1C),
            coords: Vector3::new(84.0, 84.0, 0.0), // Abs X = 218*192 + 84
            rotation: Quaternion::identity(),
        };
        // Cell 0x1D (index 28): X=3, Y=4.
        let pos2 = WorldPosition {
            landblock_id: Guid(lb | 0x1D),
            coords: Vector3::new(84.0, 100.0, 0.0), // Abs X = 218*192 + 84, Y = 218*192 + 100
            rotation: Quaternion::identity(),
        };

        // Distance should be exactly 16m (difference in Y coordinates)
        let dist = pos1.distance_to(&pos2);
        assert!((dist - 16.0).abs() < 1e-4, "Distance was {}", dist);
    }

    #[test]
    fn test_distance_same_and_adjacent() {
        let lb = (1u32 << 24) | (2u32 << 16);
        let p1 = WorldPosition {
            landblock_id: Guid(lb),
            coords: Vector3::new(0.0, 0.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let p2 = WorldPosition {
            landblock_id: Guid(lb),
            coords: Vector3::new(3.0, 4.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let d = p1.distance_to(&p2);
        assert!((d - 5.0).abs() < 1e-6);

        let p3 = WorldPosition {
            landblock_id: Guid(1u32 << 24),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let p4 = WorldPosition {
            landblock_id: Guid(0u32),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let d2 = p3.distance_to(&p4);
        assert!((d2 - 192.0).abs() < 1e-6);
    }

    #[test]
    fn test_landblock_chebyshev_distance_to_adjacent_block() {
        let p1 = WorldPosition {
            landblock_id: Guid(0x01010000),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let p2 = WorldPosition {
            landblock_id: Guid(0x02020000),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };

        assert_eq!(p1.landblock_chebyshev_distance_to(&p2), Some(1));
    }

    #[test]
    fn test_landblock_chebyshev_distance_to_two_blocks_away() {
        let p1 = WorldPosition {
            landblock_id: Guid(0x01010000),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let p2 = WorldPosition {
            landblock_id: Guid(0x03010000),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };

        assert_eq!(p1.landblock_chebyshev_distance_to(&p2), Some(2));
    }

    #[test]
    fn test_landblock_chebyshev_distance_to_returns_none_for_null_landblock() {
        let p1 = WorldPosition {
            landblock_id: Guid::NULL,
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let p2 = WorldPosition {
            landblock_id: Guid(0x01010000),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };

        assert_eq!(p1.landblock_chebyshev_distance_to(&p2), None);
    }

    #[test]
    fn test_normalize_outdoor_cell_recomputes_low_word_from_local_coords() {
        let pos = WorldPosition {
            landblock_id: Guid(0x3419_0039),
            coords: Vector3::new(0.3076172, 58.299316, 13.145146),
            rotation: Quaternion::identity(),
        };

        assert_eq!(pos.derived_outdoor_cell_id(), Some(0x0003));
        assert_eq!(pos.normalize_outdoor_cell().landblock_id, Guid(0x3419_0003));
    }

    #[test]
    fn test_normalize_outdoor_cell_leaves_indoor_positions_unchanged() {
        let pos = WorldPosition {
            landblock_id: Guid(0x016C_0155),
            coords: Vector3::new(12.0, -60.0, 0.0),
            rotation: Quaternion::identity(),
        };

        assert_eq!(pos.normalize_outdoor_cell(), pos);
    }

    #[test]
    fn test_distance_indoor_uses_global_space() {
        let indoor = WorldPosition {
            landblock_id: Guid(0x01000100),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let outdoor = WorldPosition {
            landblock_id: Guid(0u32),
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        };
        let d = indoor.distance_to(&outdoor);
        assert!((d - 192.0).abs() < 1e-6, "Distance was {}", d);
    }

    #[test]
    fn test_heading_uses_global_space_across_landblocks() {
        let player = WorldPosition {
            landblock_id: Guid(0u32),
            coords: Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let target = WorldPosition {
            landblock_id: Guid(1u32 << 24),
            coords: Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };

        let heading = player.heading_to(&target);
        assert!(
            (heading - std::f32::consts::PI).abs() < 1e-6,
            "Heading was {}",
            heading
        );
    }

    #[test]
    fn world_position_json_defaults_omitted_rotation_to_identity() {
        let pos: WorldPosition = serde_json::from_str(
            r#"{"landblockId": 32834085, "coords": {"x": 50.0, "y": -140.0, "z": 0.0}}"#,
        )
        .unwrap();
        assert_eq!(pos.landblock_id, Guid(32834085));
        assert_eq!(pos.coords, Vector3::new(50.0, -140.0, 0.0));
        assert_eq!(pos.rotation, Quaternion::identity());
    }

    #[test]
    fn printed_outdoor_coords_round_trip_across_hemispheres() {
        for (input, expected) in [
            ("42.3N, 15.8E", "42.3N, 15.8E"),
            ("12.5s 8.2w", "12.5S, 8.2W"),
            ("33.5N, 56.2E", "33.5N, 56.2E"),
            ("0.0N, 0.0W", "0.0N, 0.0W"),
            ("61S, 82E", "61.0S, 82.0E"),
        ] {
            let (lat, lon) = parse_printed_outdoor_coords(input).expect(input);
            let pos = WorldPosition::from_outdoor_degrees(lat, lon, 12.5).expect(input);
            assert!(!pos.is_indoors());
            assert_eq!(
                pos.to_world_coords().outdoor_label().as_deref(),
                Some(expected)
            );
        }

        // Multi-decimal tokens (`>= 2` fractional digits) parse as exact unbiased degrees without
        // applying `MAP_DEGREE_DISPLAY_BIAS`, matching `format_outdoor_lat_lon(..., precision >= 2)`.
        let (lat_4, lon_4) =
            parse_printed_outdoor_coords("61.8919S, 82.1655E").expect("61.8919S, 82.1655E");
        assert!((lat_4 - -61.8919).abs() < 1e-4, "got lat {lat_4}");
        assert!((lon_4 - 82.1655).abs() < 1e-4, "got lon {lon_4}");
        let exact_pos =
            WorldPosition::from_outdoor_degrees(lat_4, lon_4, 28.005).expect("Mayoi point");
        assert_eq!(exact_pos.landblock_id, Guid(0xE632_000A));
        assert!((exact_pos.coords.x - 39.71).abs() < 0.02);
        assert!((exact_pos.coords.y - 25.94).abs() < 0.02);
        assert_eq!(
            exact_pos.to_world_coords().outdoor_label().as_deref(),
            Some("61.8S, 82.1E")
        );

        let (lat_2, lon_2) =
            parse_printed_outdoor_coords("61.90S, 82.15E").expect("61.90S, 82.15E");
        assert!((lat_2 - -61.90).abs() < 1e-5, "got lat {lat_2}");
        assert!((lon_2 - 82.15).abs() < 1e-5, "got lon {lon_2}");

        assert!(parse_printed_outdoor_coords("-10.0N, 5.0E").is_none());
        assert!(parse_printed_outdoor_coords("1e2N, 5.0E").is_none());
        assert!(parse_printed_outdoor_coords("42.3E, 15.8N").is_none());
        assert!(WorldPosition::from_outdoor_degrees(200.0, 0.0, 0.0).is_none());

        // Seam rounding guard: -0.4 deg sits just under a 0.8-degree landblock seam in f32.
        let seam = WorldPosition::from_outdoor_degrees(-0.4, -0.4, 0.0).expect("seam point");
        assert!(seam.coords.x >= 0.0 && seam.coords.x < METERS_PER_LANDBLOCK);
        assert!(seam.coords.y >= 0.0 && seam.coords.y < METERS_PER_LANDBLOCK);
        let (slat, slon) = parse_printed_outdoor_coords("0.40S, 0.40W").expect("0.40S, 0.40W");
        assert!((slat - -0.4).abs() < 1e-6);
        assert!((slon - -0.4).abs() < 1e-6);
        let parsed_seam =
            WorldPosition::from_outdoor_degrees(slat, slon, 0.0).expect("parsed seam");
        assert!(parsed_seam.coords.x >= 0.0 && parsed_seam.coords.x < METERS_PER_LANDBLOCK);
        assert!(parsed_seam.coords.y >= 0.0 && parsed_seam.coords.y < METERS_PER_LANDBLOCK);
    }

    #[test]
    fn owner_frame_0xffff_partitions_cleanly_as_outdoor_not_indoor() {
        let owner = WorldPosition {
            landblock_id: Guid(0x5050_FFFF),
            coords: Vector3::new(10.0, 20.0, 0.0),
            rotation: Quaternion::identity(),
        };
        assert!(!owner.is_indoors());
        assert!(owner.is_outdoor_frame());
        assert!(!WorldPosition::is_indoor_cell_id(Guid(0x5050_FFFF)));
        assert!(WorldPosition::is_indoor_cell_id(Guid(0x5050_0100)));
        assert!(!WorldPosition::is_indoor_cell_id(Guid(0x5050_0001)));
    }
}
