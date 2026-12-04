//! Versioned, independently compressed prepared-navigation blocks.
//!
//! The 24-byte little-endian header is `magic[8]`, `version:u32`, `entry_count:u32`,
//! `directory_offset:u64`. A zstd-compressed terminal directory at `directory_offset..EOF`
//! decodes to `entry_count` sorted 28-byte entries (`kind:u32`, `id:u32`, `offset:u64`,
//! `decoded_length:u32`, `stored_length:u32`, `encoding:u32`: 0 raw, 1 zstd, 2 zstd+dict).
//! Typed payloads use the explicit MessagePack schema in `payload`, retaining f32 geometry and
//! source identities. Schema field/variant order is part of the version.
//! Runtime reads are positioned, so existing content workers can share an opened archive.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom, Write},
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
};

use binrw::{BinRead, BinWrite};
use holtburger_dat::utils::FileExtPolyfill;
use lru::LruCache;
use thiserror::Error;

mod payload;
pub use payload::{
    NavigationBuilding, NavigationBuildingPortal, NavigationCell, NavigationPortalConnection,
    NavigationPortalGeometry, NavigationRoomGeometry, NavigationSceneryCatalog,
    NavigationScenerySource, NavigationStaticObjectPlacement, NavigationTerrain,
};

const MAGIC: [u8; 8] = *b"HLTBNAV\0";
/// Prepared navigation format version, independent of the application's version.
pub const NAVIGATION_FORMAT_VERSION: u32 = 6;
/// Bootstrap companion filename in a generated content directory.
pub const BOOTSTRAP_FILE: &str = "bootstrap.hba";
/// Prepared scene companion filename in a generated content directory.
pub const NAVIGATION_FILE: &str = "navigation.hnav";
/// Width and height (in landblocks) of one grouped `Terrain` superblock.
pub const TERRAIN_SUPERBLOCK_SPAN: u32 = 4;

const HEADER_BYTES: u64 = 24;
const DIRECTORY_ENTRY_BYTES: u64 = 28;
const ZSTD_COMPRESSION_LEVEL: i32 = 19;
const DICT_MIN_BLOCKS: usize = 64;
const DICT_MIN_TOTAL_BYTES: usize = 16 * 1024;
const DICT_MAX_SAMPLES: usize = 4_000;
const DICT_SIZE_BYTES: usize = 112 * 1024;
const TERRAIN_SUPERBLOCK_CACHE_CAPACITY: usize = 16;

/// Maps a normalized landblock owner (`0xXXYY_FFFF`) to its 4x4 `Terrain` superblock key.
pub const fn terrain_superblock_id(owner: u32) -> u32 {
    let bx = (owner >> 24) & 0xff;
    let by = (owner >> 16) & 0xff;
    ((bx / TERRAIN_SUPERBLOCK_SPAN) << 8) | (by / TERRAIN_SUPERBLOCK_SPAN)
}

/// An independently loadable family of prepared navigation data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u32)]
pub enum NavigationBlockKind {
    /// Parsed cells (and embedded indoor static object placements) indexed by normalized owner.
    Cells = 1,
    /// Shared room structures indexed by their source Environment identity.
    SharedGeometry = 2,
    /// Resolved outdoor facts grouped into 4x4 landblock superblocks.
    Terrain = 3,
    /// Shared static object collision parts indexed by source `GfxObj`/`SetupModel` DID.
    SharedObjectGeometry = 4,
    /// Trained zstd compression dictionary keyed by target `NavigationBlockKind as u32`.
    CompressionDictionary = 5,
    /// Prepared runtime generated-scenery catalog (singleton block, `id = 0`).
    SceneryCatalog = 6,
}

impl NavigationBlockKind {
    fn from_wire(raw: u32) -> Result<Self> {
        match raw {
            1 => Ok(Self::Cells),
            2 => Ok(Self::SharedGeometry),
            3 => Ok(Self::Terrain),
            4 => Ok(Self::SharedObjectGeometry),
            5 => Ok(Self::CompressionDictionary),
            6 => Ok(Self::SceneryCatalog),
            other => Err(NavigationArchiveError::BlockKind(other)),
        }
    }

    /// Block families whose per-block payloads benefit from a shared zstd dictionary.
    const fn supports_dictionary(self) -> bool {
        matches!(
            self,
            Self::Cells | Self::SharedGeometry | Self::SharedObjectGeometry
        )
    }
}

/// Stable directory identity; source cell and Environment identities remain authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NavigationBlockKey {
    /// Selects the decoder for this prepared product.
    pub kind: NavigationBlockKind,
    /// Normalized owner, Environment ID, superblock ID, or target kind as defined by `kind`.
    pub id: u32,
}

/// Stored block sizes reported by generator/inspection tooling, including raw-block cases.
#[derive(Debug, Clone, Copy)]
pub struct NavigationBlockInfo {
    /// Product identity in the directory.
    pub key: NavigationBlockKey,
    /// Byte length of the typed payload before compression.
    pub decoded_bytes: u32,
    /// Payload bytes on disk, excluding the directory entry.
    pub stored_bytes: u32,
}

/// Structural or I/O failure while opening, producing, or reading a navigation bundle.
#[derive(Debug, Error)]
pub enum NavigationArchiveError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Wire(#[from] binrw::Error),
    #[error("not a Holtburger navigation file")]
    Magic,
    #[error("unsupported navigation format {0}")]
    Version(u32),
    #[error("navigation directory does not occupy the end of the file")]
    DirectoryRange,
    #[error("unsupported navigation block kind {0}")]
    BlockKind(u32),
    #[error("unsupported navigation block encoding {0}")]
    Encoding(u32),
    #[error("navigation directory keys must be strictly increasing")]
    DirectoryOrder,
    #[error("navigation block {0:?} is outside the payload range")]
    BlockRange(NavigationBlockKey),
    #[error("raw navigation block {0:?} has inconsistent lengths")]
    RawLength(NavigationBlockKey),
    #[error("navigation block {0:?} does not decode to its declared length")]
    DecodedLength(NavigationBlockKey),
    #[error("navigation block {0:?} requires a missing compression dictionary")]
    MissingDictionary(NavigationBlockKey),
    #[error("duplicate navigation block {0:?}")]
    Duplicate(NavigationBlockKey),
    #[error("navigation data exceeds the wire representation")]
    Size,
    #[error(transparent)]
    Encode(#[from] rmp_serde::encode::Error),
    #[error(transparent)]
    Decode(#[from] rmp_serde::decode::Error),
    #[error("invalid navigation product: {0}")]
    Product(String),
}

type Result<T> = std::result::Result<T, NavigationArchiveError>;
type CachedTerrainSuperblock = Arc<BTreeMap<u32, NavigationTerrain>>;

#[derive(BinRead, BinWrite)]
#[brw(little)]
struct Header {
    magic: [u8; 8],
    version: u32,
    entry_count: u32,
    directory_offset: u64,
}

#[derive(Clone, Copy, BinRead, BinWrite)]
#[brw(little)]
struct WireEntry {
    kind: u32,
    id: u32,
    offset: u64,
    decoded_length: u32,
    stored_length: u32,
    encoding: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Raw,
    Zstd,
    ZstdDict,
}

struct Entry {
    key: NavigationBlockKey,
    offset: u64,
    decoded_length: u32,
    stored_length: u32,
    encoding: Encoding,
}

impl Entry {
    fn from_wire(wire: WireEntry, directory_offset: u64) -> Result<Self> {
        let kind = NavigationBlockKind::from_wire(wire.kind)?;
        let key = NavigationBlockKey { kind, id: wire.id };
        let encoding = match wire.encoding {
            0 => Encoding::Raw,
            1 => Encoding::Zstd,
            2 => Encoding::ZstdDict,
            other => return Err(NavigationArchiveError::Encoding(other)),
        };
        if wire.offset < HEADER_BYTES
            || wire
                .offset
                .checked_add(u64::from(wire.stored_length))
                .is_none_or(|end| end > directory_offset)
        {
            return Err(NavigationArchiveError::BlockRange(key));
        }
        if matches!(encoding, Encoding::Raw) && wire.decoded_length != wire.stored_length {
            return Err(NavigationArchiveError::RawLength(key));
        }
        if kind == NavigationBlockKind::CompressionDictionary
            && matches!(encoding, Encoding::ZstdDict)
        {
            return Err(NavigationArchiveError::Encoding(wire.encoding));
        }
        Ok(Self {
            key,
            offset: wire.offset,
            decoded_length: wire.decoded_length,
            stored_length: wire.stored_length,
            encoding,
        })
    }
}

/// Opened immutable navigation directory, safe to share across content workers.
pub struct NavigationArchive {
    file: File,
    entries: Vec<Entry>,
    dictionaries: BTreeMap<NavigationBlockKind, zstd::dict::DecoderDictionary<'static>>,
    terrain_superblocks: Mutex<LruCache<u32, CachedTerrainSuperblock>>,
}

impl NavigationArchive {
    /// Validates the header, compressed directory, and dictionaries without decoding world data.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut reader = BufReader::new(&file);
        let header = Header::read(&mut reader)?;
        if header.magic != MAGIC {
            return Err(NavigationArchiveError::Magic);
        }
        if header.version != NAVIGATION_FORMAT_VERSION {
            return Err(NavigationArchiveError::Version(header.version));
        }
        let expected_directory_bytes = u64::from(header.entry_count)
            .checked_mul(DIRECTORY_ENTRY_BYTES)
            .ok_or(NavigationArchiveError::DirectoryRange)?;
        if header.directory_offset < HEADER_BYTES || header.directory_offset >= file_len {
            return Err(NavigationArchiveError::DirectoryRange);
        }
        let stored_directory_len = usize::try_from(file_len - header.directory_offset)
            .map_err(|_| NavigationArchiveError::DirectoryRange)?;
        let mut stored_directory = vec![0u8; stored_directory_len];
        file.read_exact_at_compat(&mut stored_directory, header.directory_offset)?;
        let decoded_directory =
            decompress_bounded(&stored_directory, expected_directory_bytes, None)
                .map_err(|_| NavigationArchiveError::DirectoryRange)?;
        if decoded_directory.len() as u64 != expected_directory_bytes {
            return Err(NavigationArchiveError::DirectoryRange);
        }

        let mut dir_cursor = Cursor::new(decoded_directory);
        let mut entries = Vec::with_capacity(header.entry_count as usize);
        for _ in 0..header.entry_count {
            let entry =
                Entry::from_wire(WireEntry::read(&mut dir_cursor)?, header.directory_offset)?;
            if entries
                .last()
                .is_some_and(|previous: &Entry| previous.key >= entry.key)
            {
                return Err(NavigationArchiveError::DirectoryOrder);
            }
            entries.push(entry);
        }

        let mut dictionaries = BTreeMap::new();
        for entry in &entries {
            if entry.key.kind != NavigationBlockKind::CompressionDictionary {
                continue;
            }
            let target_kind = NavigationBlockKind::from_wire(entry.key.id)?;
            if !target_kind.supports_dictionary() {
                return Err(NavigationArchiveError::BlockKind(entry.key.id));
            }
            let raw_dict = read_entry_bytes(&file, entry, None)?;
            dictionaries.insert(target_kind, zstd::dict::DecoderDictionary::copy(&raw_dict));
        }

        for entry in &entries {
            if matches!(entry.encoding, Encoding::ZstdDict)
                && !dictionaries.contains_key(&entry.key.kind)
            {
                return Err(NavigationArchiveError::MissingDictionary(entry.key));
            }
        }

        let cache_cap = NonZeroUsize::new(TERRAIN_SUPERBLOCK_CACHE_CAPACITY)
            .expect("terrain superblock cache capacity must be non-zero");
        Ok(Self {
            file,
            entries,
            dictionaries,
            terrain_superblocks: Mutex::new(LruCache::new(cache_cap)),
        })
    }

    /// Directory identities used for content inspection and archived-cell owner discovery.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = NavigationBlockKey> + '_ {
        self.entries.iter().map(|entry| entry.key)
    }

    /// Describes stored payloads without decompressing or parsing world data.
    pub fn blocks(&self) -> impl ExactSizeIterator<Item = NavigationBlockInfo> + '_ {
        self.entries.iter().map(|entry| NavigationBlockInfo {
            key: entry.key,
            decoded_bytes: entry.decoded_length,
            stored_bytes: entry.stored_length,
        })
    }

    /// Reads one block, returning `None` only when the identity is not in this directory.
    pub fn read_block(&self, key: NavigationBlockKey) -> Result<Option<Vec<u8>>> {
        let Ok(index) = self.entries.binary_search_by_key(&key, |entry| entry.key) else {
            return Ok(None);
        };
        let entry = &self.entries[index];
        let dict = match entry.encoding {
            Encoding::ZstdDict => Some(
                self.dictionaries
                    .get(&entry.key.kind)
                    .ok_or(NavigationArchiveError::MissingDictionary(key))?,
            ),
            Encoding::Raw | Encoding::Zstd => None,
        };
        read_entry_bytes(&self.file, entry, dict).map(Some)
    }

    pub(crate) fn cached_terrain_superblock(
        &self,
        superblock_id: u32,
    ) -> Option<CachedTerrainSuperblock> {
        self.terrain_superblocks
            .lock()
            .expect("navigation terrain superblock cache lock should not be poisoned")
            .get(&superblock_id)
            .map(Arc::clone)
    }

    pub(crate) fn insert_terrain_superblock(
        &self,
        superblock_id: u32,
        superblock: CachedTerrainSuperblock,
    ) -> CachedTerrainSuperblock {
        let mut cache = self
            .terrain_superblocks
            .lock()
            .expect("navigation terrain superblock cache lock should not be poisoned");
        if let Some(existing) = cache.get(&superblock_id) {
            return Arc::clone(existing);
        }
        cache.put(superblock_id, Arc::clone(&superblock));
        superblock
    }
}

fn read_entry_bytes(
    file: &File,
    entry: &Entry,
    dict: Option<&zstd::dict::DecoderDictionary<'static>>,
) -> Result<Vec<u8>> {
    let mut stored = vec![0; entry.stored_length as usize];
    file.read_exact_at_compat(&mut stored, entry.offset)?;
    let decoded = match entry.encoding {
        Encoding::Raw => stored,
        Encoding::Zstd => decompress_bounded(&stored, u64::from(entry.decoded_length), None)?,
        Encoding::ZstdDict => decompress_bounded(&stored, u64::from(entry.decoded_length), dict)?,
    };
    if decoded.len() != entry.decoded_length as usize {
        return Err(NavigationArchiveError::DecodedLength(entry.key));
    }
    Ok(decoded)
}

fn decompress_bounded(
    stored: &[u8],
    expected_len: u64,
    dict: Option<&zstd::dict::DecoderDictionary<'static>>,
) -> std::io::Result<Vec<u8>> {
    let mut decoded = Vec::new();
    // Refuse a frame that expands past its declared size, not just a short frame.
    let limit = expected_len.saturating_add(1);
    match dict {
        Some(dict) => {
            let decoder = zstd::Decoder::with_prepared_dictionary(Cursor::new(stored), dict)?;
            decoder.take(limit).read_to_end(&mut decoded)?;
        }
        None => {
            let decoder = zstd::Decoder::new(Cursor::new(stored))?;
            decoder.take(limit).read_to_end(&mut decoded)?;
        }
    }
    Ok(decoded)
}

struct CompressedBlock {
    key: NavigationBlockKey,
    decoded_length: u32,
    stored: Vec<u8>,
    encoding: u32,
}

/// Deterministic archive writer used inside the generator's unpublished staging directory.
///
/// Buffers prepared payloads until [`NavigationArchiveWriter::finish`] so 4x4 terrain superblocks
/// can be grouped, per-kind zstd dictionaries can be trained, and blocks can be compressed in
/// parallel while emitting a byte-for-byte reproducible file.
pub struct NavigationArchiveWriter {
    file: File,
    pending_blocks: BTreeMap<NavigationBlockKey, Vec<u8>>,
    pending_terrain: BTreeMap<u32, BTreeMap<u32, payload::TerrainWire>>,
}

impl NavigationArchiveWriter {
    /// Creates a new staging file, refusing to overwrite an existing file.
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let mut file = File::create_new(path)?;
        file.write_all(&[0; HEADER_BYTES as usize])?;
        Ok(Self {
            file,
            pending_blocks: BTreeMap::new(),
            pending_terrain: BTreeMap::new(),
        })
    }

    /// Stages a prepared block; duplicate keys are rejected immediately.
    pub fn add_block(&mut self, key: NavigationBlockKey, decoded: &[u8]) -> Result<()> {
        if self.pending_blocks.contains_key(&key) {
            return Err(NavigationArchiveError::Duplicate(key));
        }
        u32::try_from(decoded.len()).map_err(|_| NavigationArchiveError::Size)?;
        self.pending_blocks.insert(key, decoded.to_vec());
        Ok(())
    }

    fn stage_terrain_wire(&mut self, owner: u32, wire: payload::TerrainWire) -> Result<()> {
        let sb_id = terrain_superblock_id(owner);
        let superblock = self.pending_terrain.entry(sb_id).or_default();
        if superblock.contains_key(&owner) {
            return Err(NavigationArchiveError::Duplicate(NavigationBlockKey {
                kind: NavigationBlockKind::Terrain,
                id: owner,
            }));
        }
        superblock.insert(owner, wire);
        Ok(())
    }

    /// Trains per-kind dictionaries, compresses all blocks, and writes the terminal directory.
    pub fn finish(mut self) -> Result<()> {
        for (sb_id, owners) in std::mem::take(&mut self.pending_terrain) {
            let entries: Vec<(u32, payload::TerrainWire)> = owners.into_iter().collect();
            self.add_block(
                NavigationBlockKey {
                    kind: NavigationBlockKind::Terrain,
                    id: sb_id,
                },
                &rmp_serde::to_vec(&entries)?,
            )?;
        }

        // Train deterministic per-kind dictionaries for large block families.
        let mut trained_dicts: BTreeMap<NavigationBlockKind, Vec<u8>> = BTreeMap::new();
        for kind in [
            NavigationBlockKind::Cells,
            NavigationBlockKind::SharedGeometry,
            NavigationBlockKind::SharedObjectGeometry,
        ] {
            let dict_key = NavigationBlockKey {
                kind: NavigationBlockKind::CompressionDictionary,
                id: kind as u32,
            };
            if self.pending_blocks.contains_key(&dict_key) {
                continue;
            }
            let candidates: Vec<&[u8]> = self
                .pending_blocks
                .iter()
                .filter(|(k, _)| k.kind == kind)
                .map(|(_, bytes)| bytes.as_slice())
                .collect();
            let total_bytes: usize = candidates.iter().map(|b| b.len()).sum();
            if candidates.len() >= DICT_MIN_BLOCKS && total_bytes >= DICT_MIN_TOTAL_BYTES {
                let step = (candidates.len() / DICT_MAX_SAMPLES).max(1);
                let samples: Vec<&[u8]> = candidates
                    .into_iter()
                    .step_by(step)
                    .take(DICT_MAX_SAMPLES)
                    .collect();
                if let Ok(dict_bytes) = zstd::dict::from_samples(&samples, DICT_SIZE_BYTES) {
                    self.add_block(dict_key, &dict_bytes)?;
                    trained_dicts.insert(kind, dict_bytes);
                }
            }
        }

        let work: Vec<(NavigationBlockKey, Vec<u8>)> = self.pending_blocks.into_iter().collect();
        let compressed_blocks = compress_blocks_parallel(work, &trained_dicts)?;

        let mut wire_entries = Vec::with_capacity(compressed_blocks.len());
        for block in compressed_blocks {
            let offset = self.file.stream_position()?;
            let stored_length =
                u32::try_from(block.stored.len()).map_err(|_| NavigationArchiveError::Size)?;
            self.file.write_all(&block.stored)?;
            wire_entries.push(WireEntry {
                kind: block.key.kind as u32,
                id: block.key.id,
                offset,
                decoded_length: block.decoded_length,
                stored_length,
                encoding: block.encoding,
            });
        }

        let directory_offset = self.file.stream_position()?;
        let mut raw_directory = Cursor::new(Vec::with_capacity(
            wire_entries.len() * DIRECTORY_ENTRY_BYTES as usize,
        ));
        for entry in &wire_entries {
            entry.write(&mut raw_directory)?;
        }
        let compressed_directory = zstd::encode_all(
            Cursor::new(raw_directory.into_inner()),
            ZSTD_COMPRESSION_LEVEL,
        )?;
        self.file.write_all(&compressed_directory)?;

        let header = Header {
            magic: MAGIC,
            version: NAVIGATION_FORMAT_VERSION,
            entry_count: u32::try_from(wire_entries.len())
                .map_err(|_| NavigationArchiveError::Size)?,
            directory_offset,
        };
        self.file.seek(SeekFrom::Start(0))?;
        header.write(&mut self.file)?;
        self.file.sync_all()?;
        Ok(())
    }
}

fn compress_blocks_parallel(
    work: Vec<(NavigationBlockKey, Vec<u8>)>,
    dicts: &BTreeMap<NavigationBlockKind, Vec<u8>>,
) -> Result<Vec<CompressedBlock>> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(work.len().max(1));
    if workers <= 1 || work.len() < 16 {
        return compress_chunk(&work, dicts);
    }

    let chunk_size = work.len().div_ceil(workers);
    let mut results = Vec::with_capacity(work.len());
    std::thread::scope(|scope| -> Result<()> {
        let handles: Vec<_> = work
            .chunks(chunk_size)
            .map(|chunk| scope.spawn(move || compress_chunk(chunk, dicts)))
            .collect();
        for handle in handles {
            let part = handle.join().map_err(|_| {
                NavigationArchiveError::Product("compression worker panicked".into())
            })??;
            results.extend(part);
        }
        Ok(())
    })?;
    Ok(results)
}

fn compress_chunk(
    chunk: &[(NavigationBlockKey, Vec<u8>)],
    dicts: &BTreeMap<NavigationBlockKind, Vec<u8>>,
) -> Result<Vec<CompressedBlock>> {
    let mut plain_comp = zstd::bulk::Compressor::new(ZSTD_COMPRESSION_LEVEL)?;
    let mut dict_comps: BTreeMap<NavigationBlockKind, zstd::bulk::Compressor<'_>> = BTreeMap::new();
    for (&kind, bytes) in dicts {
        dict_comps.insert(
            kind,
            zstd::bulk::Compressor::with_dictionary(ZSTD_COMPRESSION_LEVEL, bytes)?,
        );
    }

    let mut out = Vec::with_capacity(chunk.len());
    for (key, decoded) in chunk {
        let decoded_length =
            u32::try_from(decoded.len()).map_err(|_| NavigationArchiveError::Size)?;
        let (compressed, zstd_encoding) = match dict_comps.get_mut(&key.kind) {
            Some(comp) => (comp.compress(decoded)?, 2u32),
            None => (plain_comp.compress(decoded)?, 1u32),
        };
        let (stored, encoding) = if compressed.len() < decoded.len() {
            (compressed, zstd_encoding)
        } else {
            (decoded.clone(), 0u32)
        };
        out.push(CompressedBlock {
            key: *key,
            decoded_length,
            stored,
            encoding,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
