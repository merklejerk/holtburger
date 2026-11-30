use crate::traits::{ProtocolPack, ProtocolUnpack};
use byteorder::{ByteOrder, LittleEndian, WriteBytesExt};
use holtburger_common::Guid;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaySoundData {
    pub target: Guid,
    pub sound_id: u32,
    pub volume: f32,
}

impl ProtocolUnpack for PlaySoundData {
    fn unpack(data: &[u8], offset: &mut usize) -> Option<Self> {
        let target = Guid::unpack(data, offset)?;
        if *offset + 8 > data.len() {
            return None;
        }
        let sound_id = LittleEndian::read_u32(&data[*offset..*offset + 4]);
        let volume = LittleEndian::read_f32(&data[*offset + 4..*offset + 8]);
        *offset += 8;
        Some(PlaySoundData {
            target,
            sound_id,
            volume,
        })
    }
}

impl ProtocolPack for PlaySoundData {
    fn pack(&self, buf: &mut Vec<u8>) {
        self.target.pack(buf);
        buf.write_u32::<LittleEndian>(self.sound_id).unwrap();
        buf.write_f32::<LittleEndian>(self.volume).unwrap();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayScriptIdData {
    pub target: Guid,
    /// Direct `0x33` PhysicsScript DataID played without PhysicsScriptTable resolution.
    pub script_id: u32,
}

impl ProtocolUnpack for PlayScriptIdData {
    fn unpack(data: &[u8], offset: &mut usize) -> Option<Self> {
        let target = Guid::unpack(data, offset)?;
        if *offset + 4 > data.len() {
            return None;
        }
        let script_id = LittleEndian::read_u32(&data[*offset..*offset + 4]);
        *offset += 4;
        Some(PlayScriptIdData { target, script_id })
    }
}

impl ProtocolPack for PlayScriptIdData {
    fn pack(&self, buf: &mut Vec<u8>) {
        self.target.pack(buf);
        buf.write_u32::<LittleEndian>(self.script_id).unwrap();
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayScriptData {
    pub target: Guid,
    /// Raw retail `PlayScript` cue resolved through the target's PhysicsScriptTable.
    pub script_cue: u32,
    /// Modifier used to select the first authored table threshold at or above this value.
    pub intensity: f32,
}

impl ProtocolUnpack for PlayScriptData {
    fn unpack(data: &[u8], offset: &mut usize) -> Option<Self> {
        let target = Guid::unpack(data, offset)?;
        if *offset + 8 > data.len() {
            return None;
        }
        let script_cue = LittleEndian::read_u32(&data[*offset..*offset + 4]);
        let intensity = LittleEndian::read_f32(&data[*offset + 4..*offset + 8]);
        *offset += 8;
        Some(PlayScriptData {
            target,
            script_cue,
            intensity,
        })
    }
}

impl ProtocolPack for PlayScriptData {
    fn pack(&self, buf: &mut Vec<u8>) {
        self.target.pack(buf);
        buf.write_u32::<LittleEndian>(self.script_cue).unwrap();
        buf.write_f32::<LittleEndian>(self.intensity).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::game_message::GameMessage;
    use crate::test_fixtures;
    use crate::test_helpers::assert_pack_unpack_parity;
    use crate::traits::ProtocolUnpack;

    #[test]
    fn test_play_sound_fixture() {
        let expected = PlaySoundData {
            target: Guid(0x50000001),
            sound_id: 100,
            volume: 0.8,
        };

        // Opcode (4) + Data (12)
        let data = &test_fixtures::SOUND[4..];
        assert_pack_unpack_parity::<PlaySoundData>(data, &expected);

        // Verify top-level dispatch
        let mut offset = 0;
        let GameMessage::PlaySound(msg) =
            GameMessage::unpack(test_fixtures::SOUND, &mut offset).unwrap()
        else {
            panic!("Expected PlaySound");
        };
        assert_eq!(*msg, expected);
    }

    #[test]
    fn test_play_script_fixture() {
        let expected = PlayScriptData {
            target: Guid(0x50000001),
            script_cue: 200,
            intensity: 1.5,
        };

        // Opcode (4) + Data (12)
        let data = &test_fixtures::PLAY_SCRIPT[4..];
        assert_pack_unpack_parity::<PlayScriptData>(data, &expected);

        // Verify top-level dispatch
        let mut offset = 0;
        let GameMessage::PlayScript(msg) =
            GameMessage::unpack(test_fixtures::PLAY_SCRIPT, &mut offset).unwrap()
        else {
            panic!("Expected PlayScript");
        };
        assert_eq!(*msg, expected);
    }

    #[test]
    fn test_play_script_id_roundtrip() {
        let expected = PlayScriptIdData {
            target: Guid(0x80146D3B),
            script_id: 0x33000F23,
        };
        let wire = test_fixtures::PLAY_SCRIPT_ID;

        assert_pack_unpack_parity::<PlayScriptIdData>(&wire[4..], &expected);

        let mut offset = 0;
        let GameMessage::PlayScriptId(msg) = GameMessage::unpack(wire, &mut offset).unwrap() else {
            panic!("Expected PlayScriptId");
        };
        assert_eq!(offset, wire.len());
        assert_eq!(*msg, expected);

        let mut repacked = Vec::new();
        GameMessage::PlayScriptId(Box::new(expected)).pack(&mut repacked);
        assert_eq!(repacked, wire);

        // Truncated payloads (fewer than 8 bytes after the opcode) must fail cleanly.
        let mut truncated_offset = 0;
        assert!(PlayScriptIdData::unpack(&wire[4..11], &mut truncated_offset).is_none());
    }
}
