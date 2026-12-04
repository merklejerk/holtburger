//! Client-side `/loc` / `@loc` formatting matching `holtburger-3d`.

use holtburger_common::position::WorldPosition;

const POSITION_DECIMAL_PLACES: usize = 3;
const ORIENTATION_DECIMAL_PLACES: usize = 4;

/// Matches only the exact client-side `/loc` or `@loc` command (case-insensitive).
pub(super) fn is_location_command(text: &str) -> bool {
    text.trim()
        .strip_prefix(['/', '@'])
        .is_some_and(|body| body.eq_ignore_ascii_case("loc"))
}

/// Formats the player's AC pose in the same compact format used by `holtburger-3d`.
pub(super) fn format_player_location(position: WorldPosition) -> String {
    format!(
        "Player(AC) cell=0x{:08x} pos={} quat(wxyz)={}",
        position.landblock_id.0,
        format_components(
            &[position.coords.x, position.coords.y, position.coords.z],
            POSITION_DECIMAL_PLACES,
        ),
        format_components(
            &[
                position.rotation.w,
                position.rotation.x,
                position.rotation.y,
                position.rotation.z,
            ],
            ORIENTATION_DECIMAL_PLACES,
        ),
    )
}

fn format_components(values: &[f32], decimal_places: usize) -> String {
    let formatted: Vec<String> = values
        .iter()
        .map(|&value| format_component(value, decimal_places))
        .collect();
    format!("({})", formatted.join(", "))
}

/// Rounds to `decimal_places`, trims trailing fractional zeros, and normalizes `-0` to `0`.
fn format_component(value: f32, decimal_places: usize) -> String {
    let factor = 10_f64.powi(decimal_places as i32);
    let rounded = (f64::from(value) * factor).round() / factor;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    let formatted = format!("{normalized:.decimal_places$}");
    if formatted.contains('.') {
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        formatted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::{Guid, Quaternion, Vector3};

    #[test]
    fn formats_player_pose_matching_h3d() {
        let report = format_player_location(WorldPosition {
            landblock_id: Guid(0xda55_0123),
            coords: Vector3::new(1.234_567_9, -2.0, 3.0),
            rotation: Quaternion {
                w: 0.123_456_78,
                x: -0.000_001,
                y: 0.5,
                z: -0.5,
            },
        });

        assert_eq!(
            report,
            "Player(AC) cell=0xda550123 pos=(1.235, -2, 3) quat(wxyz)=(0.1235, 0, 0.5, -0.5)"
        );
    }

    #[test]
    fn matches_exact_loc_with_either_prefix_and_case() {
        for command in ["@loc", "/loc", "@LOC", "/LOC", " @loc ", " /LOC "] {
            assert!(
                is_location_command(command),
                "expected match for {command:?}"
            );
        }
    }

    #[test]
    fn ignores_non_matching_commands_and_extra_arguments() {
        for command in [
            "hello",
            "loc",
            "@location",
            "/location",
            "@loc extra",
            "/loc extra",
        ] {
            assert!(
                !is_location_command(command),
                "expected no match for {command:?}"
            );
        }
    }
}
