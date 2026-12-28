// SPDX-License-Identifier: GPL-3.0-or-later

//! CHD (MAME "Compressed Hunks of Data") CD image backend.
//!
//! A CD-ROM CHD stores the disc as compressed hunks of 2448-byte frames
//! (2352 bytes of sector data followed by 96 bytes of subcode), with each
//! track's frames padded to a multiple of 4 in the hunk stream, and one
//! `CHT2` (or older `CHTR`) metadata entry per track describing its type,
//! length, and pregap/postgap. A pregap whose PGTYPE carries chdman's `V`
//! prefix is stored in the frame stream and counted in FRAMES; other
//! pregaps and all postgaps are not stored and read back as zero fill,
//! but still occupy logical disc addresses, exactly as MAME lays the
//! disc out. CD-DA frames are stored with big-endian samples and are
//! swapped back to the little-endian disc byte order on read.

use super::media::{MediaFile, Pager};
use super::{overlap, CdTrack, TrackKind, DATA_SECTOR_BYTES, MODE2_SECTOR_BYTES, RAW_SECTOR_BYTES};
use anyhow::{anyhow, bail, Context, Result};
use chd::metadata::KnownMetadata;
use chd::Chd;
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// One CD frame slot in a CHD: sector data plus subcode.
const FRAME_BYTES: usize = RAW_SECTOR_BYTES + 96;
/// chdman pads each track's frames to this boundary in the hunk stream.
const TRACK_PADDING: u32 = 4;
/// The largest hunk MAME's own header validation accepts (`chd.cpp`:
/// `hunkbytes >= 65536 * 256` is rejected). The `chd` crate applies the
/// same bound to v1-v4 headers but skips v5 validation entirely.
const MAX_HUNK_BYTES: u32 = 65536 * 256;
/// The most frames a CD-ROM CHD can describe: a 100-minute disc at 75
/// frames per second, comfortably past the 99:59:74 Red Book limit and
/// the overburned 99-minute media that exist. The header's logical size
/// is what the hunk map is allocated from, so it is bounded by what a
/// disc can physically hold before the map is touched.
const MAX_DISC_FRAMES: u64 = 100 * 60 * 75;

pub(super) struct ChdImage {
    chd: Chd<BufReader<MediaFile>>,
    /// For an image in paged media, what its blocks are asked for by.
    pager: Option<Pager>,
    path: PathBuf,
    regions: Vec<Region>,
    frames_per_hunk: u32,
    /// Decompressed contents of hunk `cached_hunk`.
    hunk_buf: Vec<u8>,
    /// Scratch buffer for compressed hunk bytes, kept between reads.
    comp_buf: Vec<u8>,
    cached_hunk: Option<u32>,
}

impl std::fmt::Debug for ChdImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChdImage")
            .field("path", &self.path)
            .field("regions", &self.regions)
            .finish_non_exhaustive()
    }
}

/// A contiguous run of same-kind sectors on the logical disc: a track's
/// stored frames, or an unstored pregap/postgap.
#[derive(Debug)]
struct Region {
    disc_start: u32,
    sector_count: u32,
    kind: TrackKind,
    /// CHD frame holding the region's first sector; `None` for unstored
    /// gap sectors, which read as zero fill.
    chd_frame: Option<u32>,
    /// The frames' 96 subcode bytes hold the track's raw subcode
    /// (`SUBTYPE:RW_RAW`), one symbol per byte as the drive reads it.
    raw_subcode: bool,
}

/// One track's `CHT2`/`CHTR` metadata, as written by chdman.
#[derive(Debug)]
struct RawTrack {
    number: u8,
    kind: TrackKind,
    /// Frames stored in the CHD (includes the pregap only when stored).
    frames: u32,
    pregap: u32,
    /// PGTYPE carried chdman's `V` prefix: the pregap frames are in the
    /// file and counted in `frames`.
    pregap_stored: bool,
    postgap: u32,
    /// `SUBTYPE:RW_RAW`: the frames carry the drive's raw subcode.
    raw_subcode: bool,
}

/// Refuse a CHD whose header describes more than a CD can hold, before the
/// `chd` crate acts on it. `Chd::open` sizes the whole hunk map
/// (`hunk_count * 12` bytes, then walks it) and the codecs' hunk-sized
/// buffers straight from the header's words, computes the hunk count with
/// unchecked arithmetic, and performs no bounds checks at all on a v5
/// header -- the only kind chdman has written since 2012 -- so a 124-byte
/// file claiming a terabyte disc would otherwise take the process down in
/// the allocator (or an overflow panic) instead of being refused. Both were
/// found by the `cd_image` fuzz target.
///
/// The layout read here is MAME's: magic and version, then per version the
/// logical size and hunk size, which together fix the hunk count. Only the
/// fields needed for the bounds are decoded; everything else is left to the
/// crate, which re-reads the header from offset 0.
fn bound_raw_header(reader: &mut BufReader<MediaFile>, path: &Path) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};

    const MAGIC: &[u8; 8] = b"MComprHD";
    const HEADER_BYTES: usize = 124;
    let be32 = |raw: &[u8], at: usize| u32::from_be_bytes(raw[at..at + 4].try_into().unwrap());
    let be64 = |raw: &[u8], at: usize| u64::from_be_bytes(raw[at..at + 8].try_into().unwrap());

    let mut raw = [0u8; HEADER_BYTES];
    reader.read_exact(&mut raw).map_err(|_| {
        anyhow!(
            "{}: not a readable CHD image: header truncated",
            path.display()
        )
    })?;
    if &raw[..8] != MAGIC {
        bail!("{}: not a readable CHD image: bad magic", path.display());
    }
    let length = be32(&raw, 8) as usize;
    let version = be32(&raw, 12);
    // (logical bytes, hunk bytes, hunk count) as the header states them.
    let (logical_bytes, hunk_bytes, hunk_count) = match (version, length) {
        // v3 and v4 carry an explicit hunk count; the hunk size sits after
        // the MD5s in v3 and directly after the metadata offset in v4.
        (3, 120) => (be64(&raw, 28), be32(&raw, 76), Some(be32(&raw, 24))),
        (4, 108) => (be64(&raw, 28), be32(&raw, 44), Some(be32(&raw, 24))),
        // v5 derives the hunk count from the logical size.
        (5, 124) => (be64(&raw, 32), be32(&raw, 56), None),
        // v1/v2 are hard-disk-only formats with no CD track metadata.
        (1 | 2, _) => bail!("{}: not a CD-ROM CHD (v{version} image)", path.display()),
        _ => bail!(
            "{}: not a readable CHD image: unknown version {version} (header {length} bytes)",
            path.display()
        ),
    };
    if hunk_bytes == 0
        || hunk_bytes >= MAX_HUNK_BYTES
        || !(hunk_bytes as usize).is_multiple_of(FRAME_BYTES)
    {
        bail!(
            "{}: not a CD-ROM CHD (hunk {hunk_bytes} bytes; expected hunks of whole \
             {FRAME_BYTES}-byte CD frames)",
            path.display()
        );
    }
    if version == 5 && be32(&raw, 60) as usize != FRAME_BYTES {
        bail!(
            "{}: not a CD-ROM CHD (unit {} bytes; expected {FRAME_BYTES}-byte CD frames)",
            path.display(),
            be32(&raw, 60)
        );
    }
    let max_bytes = MAX_DISC_FRAMES * FRAME_BYTES as u64;
    if logical_bytes > max_bytes {
        bail!(
            "{}: CHD describes {logical_bytes} bytes, more than any CD holds \
             ({MAX_DISC_FRAMES} frames of {FRAME_BYTES} bytes)",
            path.display()
        );
    }
    // Every hunk of a CD image holds at least one frame, so the stated
    // hunk count is bounded by the frame count too.
    if let Some(count) = hunk_count {
        if u64::from(count) * u64::from(hunk_bytes) > max_bytes + u64::from(hunk_bytes) {
            bail!(
                "{}: CHD describes {count} hunks of {hunk_bytes} bytes, more than any CD \
                 holds",
                path.display()
            );
        }
    }
    // A v5 compressed hunk map carries its own byte count as a u32 at the
    // map offset, and the chd crate allocates that many bytes before
    // reading them -- up to 4 GiB from one word of a hostile file. The map
    // is stored verbatim, so it must fit inside the file; refuse one that
    // does not before the crate sizes a buffer from it.
    if version == 5 && be32(&raw, 16) != 0 {
        let map_offset = be64(&raw, 40);
        let file_len = reader
            .seek(SeekFrom::End(0))
            .map_err(|e| anyhow!("{}: reading CHD map header: {e}", path.display()))?;
        let mut map_head = [0u8; 4];
        let map_bytes = map_offset
            .checked_add(16)
            .filter(|&end| end <= file_len)
            .and_then(|_| {
                reader.seek(SeekFrom::Start(map_offset)).ok()?;
                reader.read_exact(&mut map_head).ok()?;
                Some(u64::from(u32::from_be_bytes(map_head)))
            })
            .ok_or_else(|| {
                anyhow!(
                    "{}: CHD map offset {map_offset} lies past the end of the file",
                    path.display()
                )
            })?;
        if map_offset + 16 + map_bytes > file_len {
            bail!(
                "{}: CHD compressed map claims {map_bytes} bytes, past the end of the file",
                path.display()
            );
        }
    }
    Ok(())
}

impl ChdImage {
    /// Open a CHD CD image and lay its tracks out on the logical disc.
    pub(super) fn load(path: &Path) -> Result<(Self, Vec<CdTrack>, u32)> {
        let file = MediaFile::open(path)
            .with_context(|| format!("opening CD image {}", path.display()))?;
        let pager = file.pager();
        let mut reader = BufReader::new(file);
        bound_raw_header(&mut reader, path)?;
        let mut chd = Chd::open(reader, None)
            .map_err(|e| anyhow!("{}: not a readable CHD image: {e}", path.display()))?;
        if chd.header().has_parent() {
            bail!(
                "{}: delta CHD with a parent is not supported; flatten it with chdman",
                path.display()
            );
        }
        let unit_bytes = chd.header().unit_bytes();
        let hunk_bytes = chd.header().hunk_size();
        // The zero-hunk check guards the frames_per_hunk divisions below;
        // `bound_raw_header` already refused such files, but the values
        // used from here on are the crate's, so check those.
        if unit_bytes as usize != FRAME_BYTES
            || hunk_bytes == 0
            || !(hunk_bytes as usize).is_multiple_of(FRAME_BYTES)
        {
            bail!(
                "{}: not a CD-ROM CHD (unit {unit_bytes} bytes, hunk {hunk_bytes} bytes; \
                 expected hunks of whole {FRAME_BYTES}-byte CD frames)",
                path.display()
            );
        }

        let entries = crate::harddrive::chd::read_metadata(&mut chd, path)?;
        let mut raw_tracks = Vec::new();
        for entry in &entries {
            if entry.metatag == KnownMetadata::CdRomTrack as u32
                || entry.metatag == KnownMetadata::CdRomTrack2 as u32
            {
                let text = std::str::from_utf8(&entry.value)
                    .map(|s| s.trim_end_matches('\0'))
                    .map_err(|_| anyhow!("{}: CHD track metadata is not text", path.display()))?;
                raw_tracks.push(
                    parse_track_metadata(text)
                        .with_context(|| format!("{}: {text:?}", path.display()))?,
                );
            } else if entry.metatag == KnownMetadata::CdRomOld as u32
                || entry.metatag == KnownMetadata::GdRomOld as u32
                || entry.metatag == KnownMetadata::GdRomTrack as u32
            {
                bail!(
                    "{}: only CHT2/CHTR CD track metadata is supported; re-create the \
                     CHD with a current chdman",
                    path.display()
                );
            }
        }
        if raw_tracks.is_empty() {
            bail!("{}: no CD tracks in CHD metadata", path.display());
        }
        raw_tracks.sort_by_key(|t| t.number);
        for (i, track) in raw_tracks.iter().enumerate() {
            if usize::from(track.number) != i + 1 {
                bail!(
                    "{}: track numbers are not contiguous from 1 (found track {})",
                    path.display(),
                    track.number
                );
            }
        }

        // Lay the tracks out. The logical disc inserts unstored pregaps
        // and postgaps as addressable zero-fill regions; the CHD frame
        // stream advances by the stored frames plus chdman's padding.
        let mut regions = Vec::new();
        let mut tracks = Vec::with_capacity(raw_tracks.len());
        let mut disc = 0u32;
        let mut chd_frame = 0u32;
        let overflow = || anyhow!("{}: CHD track table overflows", path.display());
        for track in &raw_tracks {
            let region_start = disc;
            if track.pregap_stored && track.pregap > track.frames {
                bail!(
                    "{}: track {} pregap ({}) exceeds its stored frames ({})",
                    path.display(),
                    track.number,
                    track.pregap,
                    track.frames
                );
            }
            if !track.pregap_stored && track.pregap > 0 {
                regions.push(Region {
                    disc_start: disc,
                    sector_count: track.pregap,
                    kind: track.kind,
                    chd_frame: None,
                    raw_subcode: false,
                });
                disc = disc.checked_add(track.pregap).ok_or_else(overflow)?;
            }
            if track.frames > 0 {
                regions.push(Region {
                    disc_start: disc,
                    sector_count: track.frames,
                    kind: track.kind,
                    chd_frame: Some(chd_frame),
                    raw_subcode: track.raw_subcode,
                });
                disc = disc.checked_add(track.frames).ok_or_else(overflow)?;
            }
            if track.postgap > 0 {
                regions.push(Region {
                    disc_start: disc,
                    sector_count: track.postgap,
                    kind: track.kind,
                    chd_frame: None,
                    raw_subcode: false,
                });
                disc = disc.checked_add(track.postgap).ok_or_else(overflow)?;
            }
            tracks.push(CdTrack {
                number: track.number,
                kind: track.kind,
                start_sector: region_start + track.pregap,
                sector_count: disc - (region_start + track.pregap),
            });
            let stored_end = chd_frame.checked_add(track.frames).ok_or_else(overflow)?;
            if u64::from(stored_end) > chd.header().unit_count() {
                bail!(
                    "{}: track {} claims CHD frames past the end of the image",
                    path.display(),
                    track.number
                );
            }
            let padding = (TRACK_PADDING - track.frames % TRACK_PADDING) % TRACK_PADDING;
            chd_frame = stored_end.checked_add(padding).ok_or_else(overflow)?;
        }

        let frames_per_hunk = hunk_bytes / FRAME_BYTES as u32;
        let hunk_buf = chd.get_hunksized_buffer();
        Ok((
            Self {
                chd,
                pager,
                path: path.to_path_buf(),
                regions,
                frames_per_hunk,
                hunk_buf,
                comp_buf: Vec::new(),
                cached_hunk: None,
            },
            tracks,
            disc,
        ))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn region_for_sector(&self, sector: u32) -> Option<&Region> {
        self.regions
            .iter()
            .find(|r| sector >= r.disc_start && sector < r.disc_start + r.sector_count)
    }

    pub(super) fn sector_kind(&self, sector: u32) -> Option<TrackKind> {
        self.region_for_sector(sector).map(|r| r.kind)
    }

    /// Whether any track stores raw subcode.
    pub(super) fn has_raw_subcode(&self) -> bool {
        self.regions.iter().any(|r| r.raw_subcode)
    }

    /// The stored subcode frame of `sector`: the 96 bytes after the
    /// sector data in its frame slot, for a track with raw subcode.
    pub(super) fn read_subcode(&mut self, sector: u32) -> Option<[u8; super::SUBCODE_FRAME_BYTES]> {
        let region = self.region_for_sector(sector)?;
        if !region.raw_subcode {
            return None;
        }
        let frame = region.chd_frame? + (sector - region.disc_start);
        self.load_hunk(frame / self.frames_per_hunk).ok()?;
        let offset = (frame % self.frames_per_hunk) as usize * FRAME_BYTES + RAW_SECTOR_BYTES;
        let mut out = [0u8; super::SUBCODE_FRAME_BYTES];
        out.copy_from_slice(&self.hunk_buf[offset..offset + super::SUBCODE_FRAME_BYTES]);
        Some(out)
    }

    /// Read the stored payload of `sector`: `buf` is
    /// `kind.sector_bytes()` long, and comes back in disc byte order.
    pub(super) fn read_payload(&mut self, sector: u32, buf: &mut [u8]) -> Result<()> {
        let (frame, kind) = {
            let region = self
                .region_for_sector(sector)
                .with_context(|| format!("sector {sector} beyond end of disc"))?;
            match region.chd_frame {
                // Unstored pregap/postgap: zero fill (digital silence).
                None => {
                    buf.fill(0);
                    return Ok(());
                }
                Some(first) => (first + (sector - region.disc_start), region.kind),
            }
        };
        debug_assert!(matches!(
            buf.len(),
            DATA_SECTOR_BYTES | MODE2_SECTOR_BYTES | RAW_SECTOR_BYTES
        ));
        self.load_hunk(frame / self.frames_per_hunk)?;
        let offset = (frame % self.frames_per_hunk) as usize * FRAME_BYTES;
        buf.copy_from_slice(&self.hunk_buf[offset..offset + buf.len()]);
        if kind == TrackKind::Audio {
            // CHD stores CD-DA samples big-endian; the disc byte order
            // (and every consumer here) is little-endian.
            for pair in buf.chunks_exact_mut(2) {
                pair.swap(0, 1);
            }
        }
        Ok(())
    }

    /// See [`super::CdImage::request`].
    pub(super) fn request(&self, first: u32, count: u32) -> bool {
        let Some(pager) = &self.pager else {
            return true;
        };
        let mut ready = true;
        for region in &self.regions {
            let (Some(chd_frame), Some((skip, count))) = (
                region.chd_frame,
                overlap(region.disc_start, region.sector_count, first, count),
            ) else {
                continue;
            };
            let frame = u64::from(chd_frame) + skip;
            let per_hunk = u64::from(self.frames_per_hunk);
            for hunk in frame / per_hunk..=(frame + count - 1) / per_hunk {
                ready &= self.request_hunk(pager, hunk);
            }
        }
        ready
    }

    /// Have the stored bytes of one hunk ready: its own, or those of the
    /// hunk it is a copy of.
    fn request_hunk(&self, pager: &Pager, hunk: u64) -> bool {
        use chd::map::{CompressionTypeLegacy as Legacy, CompressionTypeV5 as V5, MapEntry::*};
        /// Where a hunk's bytes are.
        enum At {
            File(u64, u32),
            Hunk(u64),
        }
        // chdman points a copy straight at the original. A chain longer
        // than this is not one it wrote, and reading will say so.
        const MAX_COPIES: usize = 16;
        let mut hunk = hunk;
        for _ in 0..MAX_COPIES {
            if self.cached_hunk.map(u64::from) == Some(hunk) {
                return true;
            }
            let entry = usize::try_from(hunk)
                .ok()
                .and_then(|hunk| self.chd.map().get_entry(hunk));
            // A hunk with no bytes in the file (all zero, a repeated
            // pattern, or one that cannot be read at all) needs none.
            let at = match entry {
                Some(V5Compressed(entry)) => match entry.hunk_type() {
                    Ok(
                        V5::CompressionType0
                        | V5::CompressionType1
                        | V5::CompressionType2
                        | V5::CompressionType3
                        | V5::CompressionNone,
                    ) => At::File(entry.block_offset(), entry.block_size()),
                    Ok(V5::CompressionSelf) => At::Hunk(entry.block_offset()),
                    _ => return true,
                },
                Some(V5Uncompressed(entry)) if entry.block_offset() != 0 => {
                    At::File(entry.block_offset(), entry.block_size())
                }
                Some(LegacyEntry(entry)) => match entry.hunk_type() {
                    Ok(Legacy::Compressed | Legacy::Uncompressed) => {
                        At::File(entry.block_offset(), entry.block_size())
                    }
                    Ok(Legacy::SelfHunk) => At::Hunk(entry.block_offset()),
                    _ => return true,
                },
                _ => return true,
            };
            match at {
                At::File(offset, len) => return pager.request(offset, u64::from(len)),
                At::Hunk(original) => hunk = original,
            }
        }
        true
    }

    fn load_hunk(&mut self, hunk: u32) -> Result<()> {
        if self.cached_hunk == Some(hunk) {
            return Ok(());
        }
        self.cached_hunk = None;
        self.chd
            .hunk(hunk)
            .and_then(|mut h| h.read_hunk_in(&mut self.comp_buf, &mut self.hunk_buf))
            .map_err(|e| anyhow!("{}: reading CHD hunk {hunk}: {e}", self.path.display()))?;
        self.cached_hunk = Some(hunk);
        Ok(())
    }
}

/// Map a chdman track TYPE string to a track kind.
fn track_kind(name: &str, number: u8) -> Result<TrackKind> {
    match name {
        "MODE1" | "MODE1/2048" => Ok(TrackKind::Mode1_2048),
        "MODE1_RAW" | "MODE1/2352" => Ok(TrackKind::Mode1_2352),
        "MODE2" | "MODE2/2336" | "MODE2_FORM_MIX" => Ok(TrackKind::Mode2_2336),
        "MODE2_RAW" | "MODE2/2352" => Ok(TrackKind::Mode2_2352),
        "MODE2_FORM1" | "MODE2_FORM2" => {
            bail!("track {number} type {name:?} uses an unsupported cooked Mode 2 sector width")
        }
        "AUDIO" => Ok(TrackKind::Audio),
        other => bail!(
            "track {number} type {other:?} is not supported \
             (MODE1, MODE1_RAW, MODE2, MODE2_RAW, AUDIO)"
        ),
    }
}

/// Parse one `CHT2`/`CHTR` text entry, e.g.
/// `TRACK:1 TYPE:MODE1_RAW SUBTYPE:NONE FRAMES:2208 PREGAP:0
/// PGTYPE:MODE1 PGSUB:NONE POSTGAP:0` (`CHTR` stops after FRAMES).
fn parse_track_metadata(text: &str) -> Result<RawTrack> {
    let mut number = None;
    let mut kind_name = None;
    let mut frames = None;
    let mut pregap = 0u32;
    let mut pgtype = "";
    let mut postgap = 0u32;
    let mut raw_subcode = false;
    for word in text.split_whitespace() {
        let Some((key, value)) = word.split_once(':') else {
            continue;
        };
        match key {
            "TRACK" => number = Some(value.parse::<u8>().context("bad TRACK number")?),
            "TYPE" => kind_name = Some(value),
            "FRAMES" => frames = Some(value.parse::<u32>().context("bad FRAMES count")?),
            "PREGAP" => pregap = value.parse().context("bad PREGAP length")?,
            "PGTYPE" => pgtype = value,
            "POSTGAP" => postgap = value.parse().context("bad POSTGAP length")?,
            // RW_RAW is the drive's own symbol-per-byte subcode and is
            // served as stored. RW ("cooked": R-W packs already
            // de-interleaved and corrected) is not what a drive delivers
            // and is left unread, like NONE; PGSUB follows SUBTYPE.
            "SUBTYPE" => raw_subcode = value == "RW_RAW",
            _ => {}
        }
    }
    let number = number.context("track metadata without TRACK field")?;
    if number == 0 {
        bail!("track number 0 is invalid");
    }
    let kind_name = kind_name.context("track metadata without TYPE field")?;
    Ok(RawTrack {
        number,
        kind: track_kind(kind_name, number)?,
        frames: frames.context("track metadata without FRAMES field")?,
        pregap,
        pregap_stored: pregap > 0 && pgtype.starts_with('V'),
        postgap,
        raw_subcode,
    })
}

#[cfg(test)]
mod tests {
    use super::super::CdImage;
    use super::*;
    use crate::cdrom::TrackKind;

    fn temp_path(name: &str) -> PathBuf {
        static UNIQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "copperline-chd-{}-{unique}-{name}",
            std::process::id()
        ))
    }

    /// Two frames per hunk, so a handful of frames spans several hunks.
    const HUNK_BYTES: u32 = 2 * FRAME_BYTES as u32;

    /// Write a minimal uncompressed CHD v5: 124-byte header, raw hunk
    /// map (one big-endian u32 per hunk, the hunk's file offset in
    /// hunk-size units), a metadata chain, and hunk-aligned data.
    fn write_chd_v5(
        path: &Path,
        hunk_bytes: u32,
        unit_bytes: u32,
        data: &[u8],
        metas: &[([u8; 4], Vec<u8>)],
    ) {
        // hunk_bytes == 0 writes a (broken) header that loading must
        // reject; avoid dividing by it here.
        let hunk_count = match hunk_bytes {
            0 => 0,
            _ => data.len().div_ceil(hunk_bytes as usize),
        };
        let map_offset = 124u64;
        let meta_offset = map_offset + 4 * hunk_count as u64;
        let metas_len: u64 = metas.iter().map(|(_, v)| 16 + v.len() as u64).sum();
        let data_start = match hunk_bytes {
            0 => meta_offset + metas_len,
            _ => (meta_offset + metas_len).div_ceil(u64::from(hunk_bytes)) * u64::from(hunk_bytes),
        };

        let mut out = Vec::new();
        out.extend_from_slice(b"MComprHD");
        out.extend_from_slice(&124u32.to_be_bytes());
        out.extend_from_slice(&5u32.to_be_bytes());
        out.extend_from_slice(&[0u8; 16]); // four codecs: none (uncompressed)
        out.extend_from_slice(&(data.len() as u64).to_be_bytes());
        out.extend_from_slice(&map_offset.to_be_bytes());
        out.extend_from_slice(&meta_offset.to_be_bytes());
        out.extend_from_slice(&hunk_bytes.to_be_bytes());
        out.extend_from_slice(&unit_bytes.to_be_bytes());
        out.extend_from_slice(&[0u8; 60]); // raw/combined/parent SHA1s
        assert_eq!(out.len(), 124);

        for hunk in 0..hunk_count as u64 {
            let entry = data_start / u64::from(hunk_bytes) + hunk;
            out.extend_from_slice(&(entry as u32).to_be_bytes());
        }
        let mut next = meta_offset;
        for (i, (tag, value)) in metas.iter().enumerate() {
            next += 16 + value.len() as u64;
            out.extend_from_slice(tag);
            out.extend_from_slice(&(0x01u32 << 24 | value.len() as u32).to_be_bytes());
            let next_field = if i + 1 == metas.len() { 0 } else { next };
            out.extend_from_slice(&next_field.to_be_bytes());
            out.extend_from_slice(value);
        }
        out.resize(data_start as usize, 0);
        out.extend_from_slice(data);
        out.resize(data_start as usize + hunk_count * hunk_bytes as usize, 0);
        std::fs::write(path, out).unwrap();
    }

    fn cht2(text: &str) -> ([u8; 4], Vec<u8>) {
        let mut value = text.as_bytes().to_vec();
        value.push(0);
        (*b"CHT2", value)
    }

    /// A 2448-byte frame slot with `payload` at the front of the sector
    /// data area and zeroed subcode.
    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; FRAME_BYTES];
        f[..payload.len()].copy_from_slice(payload);
        f
    }

    /// Data track frames padded to chdman's 4-frame track boundary.
    fn track_frames(frames: &[Vec<u8>]) -> Vec<u8> {
        let mut out: Vec<u8> = frames.concat();
        let padding = (TRACK_PADDING as usize - frames.len() % TRACK_PADDING as usize)
            % TRACK_PADDING as usize;
        out.extend(std::iter::repeat_n(0u8, padding * FRAME_BYTES));
        out
    }

    /// Track 1: MODE1 data, 4 frames filled with the sector number.
    /// Track 2: AUDIO, 5 frames (2 of stored `VAUDIO` pregap), stored
    /// byte-swapped as chdman writes CD-DA.
    fn write_mixed_disc(path: &Path) {
        let mut data = Vec::new();
        data.extend(track_frames(
            &(0..4u8)
                .map(|s| frame(&[s; DATA_SECTOR_BYTES]))
                .collect::<Vec<_>>(),
        ));
        data.extend(track_frames(
            &(0..5u8)
                .map(|s| {
                    // Big-endian sample 0x00A0+s: LE on the wire is
                    // [0xA0+s, 0x00], stored swapped as [0x00, 0xA0+s].
                    let sample = [0x00, 0xA0 + s];
                    frame(&sample.repeat(RAW_SECTOR_BYTES / 2))
                })
                .collect::<Vec<_>>(),
        ));
        write_chd_v5(
            path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[
                cht2(
                    "TRACK:1 TYPE:MODE1 SUBTYPE:NONE FRAMES:4 PREGAP:0 PGTYPE:MODE1 \
                     PGSUB:NONE POSTGAP:0",
                ),
                cht2(
                    "TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:5 PREGAP:2 PGTYPE:VAUDIO \
                     PGSUB:NONE POSTGAP:0",
                ),
            ],
        );
    }

    #[test]
    fn raw_subcode_tracks_serve_their_stored_frames() {
        // Track 1 has no subcode; track 2 stores raw subcode: R-W hold
        // 0x15 + sector in every symbol, P and Q are blank.
        let path = temp_path("subcode.chd");
        let mut data = Vec::new();
        data.extend(track_frames(
            &(0..4u8)
                .map(|s| frame(&[s; DATA_SECTOR_BYTES]))
                .collect::<Vec<_>>(),
        ));
        data.extend(track_frames(
            &(0..3u8)
                .map(|s| {
                    let mut f = frame(&[0u8; RAW_SECTOR_BYTES]);
                    f[RAW_SECTOR_BYTES..].fill(0x15 + s);
                    f
                })
                .collect::<Vec<_>>(),
        ));
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[
                cht2(
                    "TRACK:1 TYPE:MODE1 SUBTYPE:NONE FRAMES:4 PREGAP:0 PGTYPE:MODE1 \
                     PGSUB:NONE POSTGAP:0",
                ),
                cht2(
                    "TRACK:2 TYPE:AUDIO SUBTYPE:RW_RAW FRAMES:3 PREGAP:0 PGTYPE:MODE1 \
                     PGSUB:RW_RAW POSTGAP:0",
                ),
            ],
        );
        let mut image = CdImage::load(&path).unwrap();
        assert!(image.has_stored_subcode());
        // Track 1: nothing stored, so only the regenerated Q.
        assert!(image.subcode_frame(1).iter().all(|&s| s & !0x40 == 0));
        // Track 2: the stored R-W, with the position put into the blank Q.
        for sector in 4..7u32 {
            let frame = image.subcode_frame(sector);
            let rw = 0x15 + (sector - 4) as u8;
            assert!(frame.iter().all(|&s| s & 0x3F == rw), "sector {sector}");
            assert_eq!(
                crate::cdrom::subcode::q_channel_of(&frame),
                crate::cdrom::subcode::q_channel_position(image.tracks(), sector)
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    /// The same disc read from blocks supplied on request: every sector is
    /// readable once `request` says so, and reads as it does from a file.
    #[test]
    fn a_disc_in_paged_media_reads_as_it_does_from_a_host_file() {
        let path = temp_path("paged.chd");
        write_mixed_disc(&path);
        let bytes = std::fs::read(&path).unwrap();
        let mut hosted = CdImage::load(&path).unwrap();
        let mut page = crate::cdrom::media::testing::Page::new(&[("disc.chd", &bytes)]);
        let mut paged = page.load("disc.chd").unwrap();
        assert_eq!(paged.tracks(), hosted.tracks());
        for sector in 0..hosted.total_sectors() {
            while !paged.request(sector, 1) {
                page.fetch();
            }
            let mut a = [0u8; RAW_SECTOR_BYTES];
            let mut b = [0u8; RAW_SECTOR_BYTES];
            hosted.read_raw_sector(sector, &mut a).unwrap();
            paged.read_raw_sector(sector, &mut b).unwrap();
            assert_eq!(a, b, "sector {sector}");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mixed_disc_lays_out_stored_pregap_and_swaps_audio() {
        let path = temp_path("mixed.chd");
        write_mixed_disc(&path);
        let mut image = CdImage::load(&path).unwrap();
        assert_eq!(image.total_sectors(), 9);
        let tracks = image.tracks();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].kind, TrackKind::Mode1_2048);
        assert_eq!(tracks[0].start_sector, 0);
        assert_eq!(tracks[0].sector_count, 4);
        // INDEX 01 sits past the two stored pregap sectors.
        assert_eq!(tracks[1].kind, TrackKind::Audio);
        assert_eq!(tracks[1].start_sector, 6);
        assert_eq!(tracks[1].sector_count, 3);

        let mut data = [0u8; DATA_SECTOR_BYTES];
        for sector in 0..4 {
            image.read_data_sector(sector, &mut data).unwrap();
            assert!(data.iter().all(|&b| b == sector as u8), "sector {sector}");
        }
        assert!(image.read_data_sector(5, &mut data).is_err());
        assert!(!image.is_audio_sector(3));
        assert!(image.is_audio_sector(4));

        // Audio comes back in disc (little-endian) byte order, pregap
        // sectors included.
        let mut audio = [0u8; RAW_SECTOR_BYTES];
        for sector in 4..9u32 {
            image.read_audio_sector(sector, &mut audio).unwrap();
            let sample = [0xA0 + (sector - 4) as u8, 0x00];
            assert!(
                audio.chunks_exact(2).all(|c| c == sample),
                "sector {sector}"
            );
        }
        assert!(image.read_audio_sector(9, &mut audio).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn virtual_pregap_and_postgap_read_as_zero_fill() {
        let path = temp_path("virtualpg.chd");
        let mut data = Vec::new();
        data.extend(track_frames(
            &(0..4u8)
                .map(|s| frame(&[s; DATA_SECTOR_BYTES]))
                .collect::<Vec<_>>(),
        ));
        data.extend(track_frames(
            &(0..4u8)
                .map(|s| frame(&[0x00, 0xB0 + s].repeat(RAW_SECTOR_BYTES / 2)))
                .collect::<Vec<_>>(),
        ));
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[
                cht2(
                    "TRACK:1 TYPE:MODE1 SUBTYPE:NONE FRAMES:4 PREGAP:0 PGTYPE:MODE1 \
                     PGSUB:NONE POSTGAP:0",
                ),
                // No `V` prefix: the two pregap frames are not stored,
                // and neither is the postgap frame.
                cht2(
                    "TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:4 PREGAP:2 PGTYPE:AUDIO \
                     PGSUB:NONE POSTGAP:1",
                ),
            ],
        );
        let mut image = CdImage::load(&path).unwrap();
        assert_eq!(image.total_sectors(), 11);
        assert_eq!(image.tracks()[1].start_sector, 6);
        assert_eq!(image.tracks()[1].sector_count, 5);

        let mut audio = [0u8; RAW_SECTOR_BYTES];
        for gap in [4, 5, 10] {
            assert!(image.is_audio_sector(gap), "sector {gap}");
            image.read_audio_sector(gap, &mut audio).unwrap();
            assert!(audio.iter().all(|&b| b == 0), "sector {gap}");
        }
        for sector in 6..10u32 {
            image.read_audio_sector(sector, &mut audio).unwrap();
            let sample = [0xB0 + (sector - 6) as u8, 0x00];
            assert!(
                audio.chunks_exact(2).all(|c| c == sample),
                "sector {sector}"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn chtr_metadata_and_raw_data_track_skip_sector_header() {
        let path = temp_path("raw.chd");
        let mut raw = vec![0xEEu8; 16];
        raw.extend(std::iter::repeat_n(0x42u8, RAW_SECTOR_BYTES - 16));
        let data = track_frames(&[frame(&raw), frame(&raw)]);
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[(
                *b"CHTR",
                b"TRACK:1 TYPE:MODE1_RAW SUBTYPE:NONE FRAMES:2\0".to_vec(),
            )],
        );
        let mut image = CdImage::load(&path).unwrap();
        assert_eq!(image.tracks()[0].kind, TrackKind::Mode1_2352);
        assert_eq!(image.total_sectors(), 2);
        let mut data = [0u8; DATA_SECTOR_BYTES];
        image.read_data_sector(1, &mut data).unwrap();
        assert!(data.iter().all(|&b| b == 0x42));
        let mut full = [0u8; RAW_SECTOR_BYTES];
        image.read_raw_sector(0, &mut full).unwrap();
        assert_eq!(full.as_slice(), raw.as_slice());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn serde_reopens_chd_and_serves_same_sectors() {
        let path = temp_path("serde.chd");
        write_mixed_disc(&path);
        let mut image = CdImage::load(&path).unwrap();
        let encoded = bincode::serialize(&image).unwrap();
        let mut restored: CdImage = bincode::deserialize(&encoded).unwrap();
        assert_eq!(restored.total_sectors(), image.total_sectors());
        let mut a = [0u8; RAW_SECTOR_BYTES];
        let mut b = [0u8; RAW_SECTOR_BYTES];
        for sector in 4..9 {
            image.read_audio_sector(sector, &mut a).unwrap();
            restored.read_audio_sector(sector, &mut b).unwrap();
            assert_eq!(a, b, "sector {sector}");
        }

        let _ = std::fs::remove_file(&path);
        let err = bincode::deserialize::<CdImage>(&encoded)
            .expect_err("deserializing with the CHD gone must fail");
        assert!(err.to_string().contains("reopening CD image"));
    }

    #[test]
    fn non_cd_chd_is_rejected() {
        let path = temp_path("harddisk.chd");
        // A hard-disk-shaped CHD: 512-byte units, no CD track metadata.
        write_chd_v5(&path, 4096, 512, &[0u8; 8192], &[]);
        let err = CdImage::load(&path).unwrap_err();
        assert!(err.to_string().contains("not a CD-ROM CHD"), "{err:#}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zero_hunk_size_is_rejected_not_divided_by() {
        let path = temp_path("zerohunk.chd");
        // The unit size claims CD frames but the hunk size is zero:
        // without the load-time guard, reading a sector would divide by
        // frames_per_hunk == 0.
        write_chd_v5(&path, 0, FRAME_BYTES as u32, &[], &[]);
        let err = CdImage::load(&path).unwrap_err();
        assert!(format!("{err:#}").contains("CHD"), "{err:#}");
        let _ = std::fs::remove_file(&path);
    }

    /// Rewrite one big-endian field of an on-disk CHD v5 header in place.
    fn patch_header(path: &Path, offset: usize, value: &[u8]) {
        let mut bytes = std::fs::read(path).unwrap();
        bytes[offset..offset + value.len()].copy_from_slice(value);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn header_claiming_more_than_a_disc_holds_is_rejected_before_the_map_is_allocated() {
        // A valid one-frame image whose header is then edited to describe a
        // terabyte of CD frames. The chd crate sizes the hunk map from that
        // word alone (hunk_count * 12 bytes, then walks it), so without the
        // pre-check a corrupt or hostile 124-byte header takes the process
        // down in the allocator instead of producing an error. Found by the
        // cd_image fuzz target.
        let path = temp_path("terabyte.chd");
        let data = track_frames(&[frame(&[0u8; DATA_SECTOR_BYTES])]);
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[cht2(
                "TRACK:1 TYPE:MODE1 SUBTYPE:NONE FRAMES:1 PREGAP:0 PGTYPE:MODE1 \
                 PGSUB:NONE POSTGAP:0",
            )],
        );
        // logical_bytes is the u64 at offset 32 of the v5 header.
        patch_header(&path, 32, &(1u64 << 40).to_be_bytes());
        let err = CdImage::load(&path).unwrap_err();
        assert!(
            err.to_string().contains("more than any CD holds"),
            "{err:#}"
        );
        // Near u64::MAX the crate's own hunk-count arithmetic
        // (`logical + hunk - 1`) overflows before it validates anything;
        // the raw-header bound has to come first.
        patch_header(&path, 32, &u64::MAX.to_be_bytes());
        let err = CdImage::load(&path).unwrap_err();
        assert!(
            err.to_string().contains("more than any CD holds"),
            "{err:#}"
        );

        // The hunk size (u32 at offset 56) is bounded the same way: MAME
        // refuses hunks of 16 MiB and up, and the codecs allocate
        // hunk-sized buffers before any data is read.
        patch_header(&path, 32, &(data.len() as u64).to_be_bytes());
        patch_header(
            &path,
            56,
            &(MAX_HUNK_BYTES + FRAME_BYTES as u32 - MAX_HUNK_BYTES % FRAME_BYTES as u32)
                .to_be_bytes(),
        );
        let err = CdImage::load(&path).unwrap_err();
        assert!(err.to_string().contains("not a CD-ROM CHD"), "{err:#}");

        // A compressed image's map carries its own u32 byte count at the
        // map offset, and the crate allocates it before reading it: claim
        // 2 GiB of map in a 100 KB file. The codec tag (offset 16) marks
        // the image compressed; the map offset is the u64 at offset 40
        // (124 in this builder's layout).
        patch_header(&path, 56, &(HUNK_BYTES).to_be_bytes());
        patch_header(&path, 16, b"cdlz");
        patch_header(&path, 124, &0x8000_0000u32.to_be_bytes());
        let err = CdImage::load(&path).unwrap_err();
        assert!(
            err.to_string().contains("past the end of the file"),
            "{err:#}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mode2_raw_track_is_served_as_a_raw_sector() {
        let path = temp_path("mode2.chd");
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        raw[15] = 2;
        raw[24..24 + DATA_SECTOR_BYTES].fill(0x6B);
        let data = track_frames(&[frame(&raw)]);
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[cht2(
                "TRACK:1 TYPE:MODE2_RAW SUBTYPE:NONE FRAMES:1 PREGAP:0 PGTYPE:MODE1 \
                 PGSUB:NONE POSTGAP:0",
            )],
        );
        let mut image = CdImage::load(&path).unwrap();
        assert_eq!(image.tracks()[0].kind, TrackKind::Mode2_2352);
        let mut actual = [0u8; RAW_SECTOR_BYTES];
        image.read_raw_sector(0, &mut actual).unwrap();
        assert_eq!(actual, raw);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mode2_2336_track_preserves_its_stored_geometry() {
        let path = temp_path("mode2-2336.chd");
        let mut stored = [0u8; MODE2_SECTOR_BYTES];
        stored[..8].copy_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1]);
        stored[8..8 + DATA_SECTOR_BYTES].fill(0x6B);
        let data = track_frames(&[frame(&stored)]);
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[cht2(
                "TRACK:1 TYPE:MODE2/2336 SUBTYPE:NONE FRAMES:1 PREGAP:0 PGTYPE:MODE1 \
                 PGSUB:NONE POSTGAP:0",
            )],
        );
        let mut image = CdImage::load(&path).unwrap();
        assert_eq!(image.tracks()[0].kind, TrackKind::Mode2_2336);
        let mut raw = [0u8; RAW_SECTOR_BYTES];
        image.read_raw_sector(0, &mut raw).unwrap();
        assert_eq!(raw[15], 2);
        assert_eq!(&raw[16..], &stored);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unsupported_cooked_mode2_forms_are_rejected() {
        for kind in ["MODE2_FORM1", "MODE2_FORM2"] {
            let error = track_kind(kind, 1).unwrap_err();
            assert!(error.to_string().contains("unsupported cooked Mode 2"));
        }
    }

    #[test]
    fn track_claiming_frames_past_the_image_is_rejected() {
        let path = temp_path("overrun.chd");
        let data = track_frames(&[frame(&[0u8; DATA_SECTOR_BYTES])]);
        write_chd_v5(
            &path,
            HUNK_BYTES,
            FRAME_BYTES as u32,
            &data,
            &[cht2(
                "TRACK:1 TYPE:MODE1 SUBTYPE:NONE FRAMES:500 PREGAP:0 PGTYPE:MODE1 \
                 PGSUB:NONE POSTGAP:0",
            )],
        );
        let err = CdImage::load(&path).unwrap_err();
        assert!(
            err.to_string().contains("past the end of the image"),
            "{err:#}"
        );
        let _ = std::fs::remove_file(&path);
    }
}
