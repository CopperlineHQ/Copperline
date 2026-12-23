// SPDX-License-Identifier: GPL-3.0-or-later

//! Floppy image container and format decoders: standard and extended ADF,
//! SCP flux images, IPF delegation, and gzip/zip containers.

use super::*;
use crate::config::FloppyDriveConfig;
use crate::{dms, gzip, ipf};
use anyhow::{anyhow, bail, ensure, Context, Result};
use flate2::read::DeflateDecoder;
use flate2::CrcReader;
use log::debug;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

// Allow large multi-revolution flux captures while bounding gzip expansion.
// Network callers impose their smaller transfer limit on the expanded image.
pub(super) const GZIP_IMAGE_LIMIT: usize = 128 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct FloppyImage {
    pub(super) path: PathBuf,
    pub(super) data: FloppyImageData,
    pub(super) write_protected: bool,
    /// Whether the original file can store guest writes. Decoding an archive
    /// loses that distinction. Older states lack it, so keep them protected
    /// until the image is reloaded.
    #[serde(default)]
    pub(super) can_write_back: bool,
    /// Extended ADF decoding can discard padding and reserved bytes. Keep
    /// the file length and hash until the first whole-image rewrite.
    #[serde(default)]
    pub(super) original_extended_adf: Option<(u64, String)>,
    pub(super) legacy_extended_adf: bool,
    pub(super) backing: FloppyImageBacking,
    /// `disk.fault.*`'s policy set (`docs/debugger/disk-fault.md`). Only
    /// consulted for `FloppyImageData::StandardAdf` -- `Tracks` (extended
    /// ADF / raw MFM) has no logical sector grid for a `lba` to name, so
    /// `disk.fault.set`'s handler rejects it explicitly (checking
    /// `FloppyController::drive_has_sector_model`) rather than silently
    /// installing a policy the write/read hooks never consult. This field
    /// derives `Serialize`/`Deserialize` along with the rest of
    /// `FloppyImage` directly, unlike `HardDriveImage::fault` (kept out of
    /// `HardDriveImage`'s own derive and round-tripped through its serde
    /// shadow struct instead) -- both survive `state.save`/`state.load`,
    /// just via different mechanisms.
    #[serde(default)]
    pub(super) fault: crate::diskfault::FaultPolicySet,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum FloppyImageBacking {
    File,
    Memory,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum FloppyImageData {
    StandardAdf(Vec<u8>),
    Tracks(Vec<Option<FloppyTrackImage>>),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum FloppyTrackImage {
    AmigaDos(Vec<u8>),
    RawMfm {
        words: Vec<u16>,
        bit_len: u32,
        stored_len: usize,
        revolutions: u8,
        legacy_sync: Option<u16>,
        bitcell_ns: Option<Vec<u32>>,
        /// The cell-rate profile of a mastered protection track (IPF density
        /// models), as the runs where the rate changes; `None` is uniform.
        density: Option<Vec<DensitySpan>>,
    },
}

/// From `start_bit` until the next span (or the index), cells are written at
/// `permille` / 1000 of the nominal cell time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DensitySpan {
    pub(crate) start_bit: u32,
    pub(crate) permille: u16,
}

impl FloppyImage {
    pub(super) fn load(config: &FloppyDriveConfig) -> Result<Self> {
        let packed = std::fs::read(&config.path)
            .with_context(|| format!("reading floppy image {}", config.path.display()))?;
        Self::from_bytes_with_backing(
            packed,
            config.path.clone(),
            config.write_protected,
            FloppyImageBacking::File,
            GZIP_IMAGE_LIMIT,
        )
    }

    /// Decode an already-loaded image (the byte-for-byte file contents:
    /// ADF/extended ADF/DMS/SCP/IPF, optionally gzip- or zip-packed) without
    /// touching the filesystem. `path` is the display/write-back label.
    pub(crate) fn from_bytes(
        packed: Vec<u8>,
        path: PathBuf,
        write_protected: bool,
    ) -> Result<Self> {
        Self::from_bytes_with_backing(
            packed,
            path,
            write_protected,
            FloppyImageBacking::File,
            GZIP_IMAGE_LIMIT,
        )
    }

    pub(super) fn from_memory_bytes(
        packed: Vec<u8>,
        path: PathBuf,
        write_protected: bool,
        expanded_limit: usize,
    ) -> Result<Self> {
        Self::from_bytes_with_backing(
            packed,
            path,
            write_protected,
            FloppyImageBacking::Memory,
            expanded_limit,
        )
    }

    pub(super) fn from_netplay_bytes(
        packed: Vec<u8>,
        path: PathBuf,
        write_protected: bool,
        limit: usize,
    ) -> Result<Self> {
        ensure!(packed.len() <= limit, "floppy transfer exceeds byte limit");
        let (data, protected, legacy_extended_adf) = super::transfer::decode(&packed)?;
        Ok(Self {
            path,
            data,
            write_protected: write_protected || protected,
            can_write_back: false,
            original_extended_adf: None,
            legacy_extended_adf,
            backing: FloppyImageBacking::Memory,
            fault: crate::diskfault::FaultPolicySet::default(),
        })
    }

    fn from_bytes_with_backing(
        packed: Vec<u8>,
        path: PathBuf,
        write_protected: bool,
        backing: FloppyImageBacking,
        expanded_limit: usize,
    ) -> Result<Self> {
        let original_extended_adf = (backing == FloppyImageBacking::File
            && !matches!(packed.len(), ADF_SIZE | HD_ADF_SIZE)
            && (packed.starts_with(UAE_EXT1_SIGNATURE) || packed.starts_with(UAE_EXT2_SIGNATURE)))
        .then(|| (packed.len() as u64, crate::hash::sha256_hex(&packed)));
        let (data, read_only, legacy_extended_adf) = if packed.starts_with(GZIP_SIGNATURE) {
            let unpacked = decode_gzip_floppy_image(&packed, expanded_limit)?;
            decode_floppy_payload(unpacked, true, &path)?
        } else if packed.starts_with(ZIP_SIGNATURE) {
            let unpacked = decode_zip_floppy_image(&packed, expanded_limit)?;
            decode_floppy_payload(unpacked, true, &path)?
        } else {
            decode_floppy_payload(packed, false, &path)?
        };

        if backing == FloppyImageBacking::File {
            crate::hostbind::opened(crate::hostbind::Kind::Floppy, &path);
        }
        Ok(Self {
            path,
            data,
            write_protected: write_protected || read_only,
            can_write_back: backing == FloppyImageBacking::File && !read_only,
            original_extended_adf,
            legacy_extended_adf,
            backing,
            fault: crate::diskfault::FaultPolicySet::default(),
        })
    }

    pub(super) fn adf_bytes(&self) -> Result<std::borrow::Cow<'_, [u8]>> {
        match &self.data {
            FloppyImageData::StandardAdf(data) => Ok(data.as_slice().into()),
            FloppyImageData::Tracks(tracks) if self.legacy_extended_adf => {
                Ok(encode_uae_legacy_extended_adf(tracks)?.into())
            }
            FloppyImageData::Tracks(tracks) => Ok(encode_uae_extended_adf(tracks)?.into()),
        }
    }

    /// The path may have been rebuilt or replaced while the tab was shut.
    /// Check the same file we open for writing, without truncating it.
    #[cfg(any(feature = "frontend", test))]
    pub(super) fn check_unlock(&self) -> Result<()> {
        ensure!(self.can_write_back, "read-only image");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .context("cannot write to image file")?;
        let mut bytes = Vec::new();
        let unchanged = if let Some((len, hash)) = &self.original_extended_adf {
            file.take(len.saturating_add(1)).read_to_end(&mut bytes)?;
            bytes.len() as u64 == *len && crate::hash::sha256_hex(&bytes) == *hash
        } else {
            let expected = self.adf_bytes()?;
            file.take(expected.len() as u64 + 1)
                .read_to_end(&mut bytes)?;
            bytes == expected.as_ref()
        };
        ensure!(unchanged, "image changed on disk, reload it");
        Ok(())
    }

    /// Whether this image has a sector grid `disk.fault.*` can address --
    /// only `StandardAdf`. `Tracks` (extended ADF / raw MFM) is a cell-timed
    /// bitstream per track with no logical sector numbering outside what an
    /// `AmigaDos`-decoded track happens to carry, and `RawMfm` has none at
    /// all (mastered protection tracks, not filesystem-shaped data) -- see
    /// this struct's `fault` field doc comment.
    pub(super) fn has_sector_model(&self) -> bool {
        matches!(self.data, FloppyImageData::StandardAdf(_))
    }

    /// The density of the medium this image records, derived from its
    /// own geometry: a 1,802,240-byte ADF, an AmigaDOS track holding
    /// more than eleven sectors, or a raw revolution too long for a
    /// DD rotation at the nominal cell rate all mean the disk was
    /// high-density. The drive reads this on insert the way a real HD
    /// mechanism reads the disk's HD hole.
    pub(super) fn density(&self) -> FloppyDensity {
        match &self.data {
            FloppyImageData::StandardAdf(bytes) => FloppyDensity::from_adf_len(bytes.len()),
            FloppyImageData::Tracks(tracks) => {
                if tracks.iter().flatten().any(|track| match track {
                    FloppyTrackImage::AmigaDos(data) => {
                        FloppyDensity::from_track_sectors(data.len() / BYTES_PER_SECTOR)
                            == FloppyDensity::Hd
                    }
                    FloppyTrackImage::RawMfm { bit_len, .. } => {
                        FloppyDensity::from_revolution_bits(*bit_len) == FloppyDensity::Hd
                    }
                }) {
                    FloppyDensity::Hd
                } else {
                    FloppyDensity::Dd
                }
            }
        }
    }

    /// Faulted read: like `HardDriveImage::read_sector`, decides nothing
    /// before the real read (reading has no write-ordering hazard to
    /// prevent) -- copies the track's sectors out of `adf` first, lets
    /// `fault.on_read` corrupt/fail/serve-stale each one in turn (a `cut`/
    /// `error` mid-track fails the whole track read, matching a real drive
    /// losing the rest of its revolution when the head can't be trusted
    /// partway through), then encodes whatever survived. Only reachable
    /// for `StandardAdf` (`has_sector_model`); `Tracks` always goes through
    /// `track_stream`'s original, fault-blind path below.
    fn faulted_adf_track_words(&mut self, track: usize, adf_len: usize) -> Option<Vec<u16>> {
        let FloppyImageData::StandardAdf(adf) = &self.data else {
            return None;
        };
        let sectors_per_track = adf_sectors_per_track(adf_len);
        let off = track * sectors_per_track * BYTES_PER_SECTOR;
        if off + sectors_per_track * BYTES_PER_SECTOR > adf_len {
            return None;
        }
        let mut track_bytes = adf[off..off + sectors_per_track * BYTES_PER_SECTOR].to_vec();
        for sector in 0..sectors_per_track {
            let lba = (track * sectors_per_track + sector) as u64;
            let sec_off = sector * BYTES_PER_SECTOR;
            let buf = &mut track_bytes[sec_off..sec_off + BYTES_PER_SECTOR];
            match self.fault.on_read(lba, buf, BYTES_PER_SECTOR) {
                crate::diskfault::Outcome::Proceed | crate::diskfault::Outcome::DoneOk => {}
                crate::diskfault::Outcome::ProceedWith(data) => {
                    let n = data.len().min(buf.len());
                    buf[..n].copy_from_slice(&data[..n]);
                }
                // No hardware channel carries a per-sector read failure
                // back through this path (real trackdisk.device detects a
                // bad sector by its own checksum over data a real head
                // misread, not a status line) -- modelled the same way a
                // real bad sector would actually surface: the guest reads
                // data that fails its own checksum, not a clean I/O error.
                // `error`/`cut` therefore behave like maximal `corrupt`
                // here rather than failing the track outright; flagged in
                // the implementation report as a floppy-specific
                // simplification, not a silent gap.
                crate::diskfault::Outcome::Fail(_) => {
                    for byte in buf.iter_mut() {
                        *byte = !*byte;
                    }
                }
            }
        }
        Some(encode_amigados_track(track, &track_bytes))
    }

    pub(super) fn track_stream(&mut self, track: usize) -> Option<TrackStream> {
        let density = self.density();
        match &self.data {
            FloppyImageData::StandardAdf(adf) => {
                if self.fault.is_empty() {
                    return Some(synthetic_track_stream(
                        encode_adf_track(track, adf)?,
                        density,
                    ));
                }
                let adf_len = adf.len();
                Some(synthetic_track_stream(
                    self.faulted_adf_track_words(track, adf_len)?,
                    density,
                ))
            }
            FloppyImageData::Tracks(tracks) => {
                let image_track = tracks.get(track)?.as_ref()?;
                match image_track {
                    // Storage reserved for a track never recorded.
                    FloppyTrackImage::RawMfm { bit_len: 0, .. } => None,
                    FloppyTrackImage::AmigaDos(data) => Some(synthetic_track_stream(
                        encode_amigados_track(track, data),
                        density,
                    )),
                    FloppyTrackImage::RawMfm {
                        words,
                        bit_len,
                        revolutions,
                        legacy_sync,
                        density: spans,
                        ..
                    } => Some(raw_mfm_track_stream(
                        words,
                        *bit_len,
                        *revolutions,
                        legacy_sync.is_some(),
                        spans.as_deref().unwrap_or(&[]),
                        density,
                    )),
                }
            }
        }
    }
}

/// A synthetic (ADF / AmigaDOS) track: one perfectly-aligned revolution of
/// uniform 2 us cells. The uniform `word_cck` keeps the DMA word cadence and
/// every timing assertion identical to the old word-grid model. An HD
/// revolution carries twice the words at that same cadence, so its
/// `word_cck` is fitted to the doubled (150 RPM) revolution period.
pub(super) fn synthetic_track_stream(words: Vec<u16>, density: FloppyDensity) -> TrackStream {
    let word_cck = FloppyController::word_cck_for_revolution(words.len(), density);
    let bit_len = words.len() * 16;
    TrackStream {
        revs: vec![TrackRev::new(words, bit_len, word_cck)],
    }
}

/// A flux/raw-MFM track: split the stored stream into its captured revolutions,
/// each with its exact `bit_len`, so the looping head sees no word-rounding
/// seam at the index and weak/fuzzy bits vary per revolution.
pub(super) fn raw_mfm_track_stream(
    words: &[u16],
    bit_len: u32,
    revolutions: u8,
    legacy_sync: bool,
    density: &[DensitySpan],
    image_density: FloppyDensity,
) -> TrackStream {
    let rev_bits = (bit_len as usize).max(1);
    let words_per_rev = rev_bits.div_ceil(16).max(1);
    let rev_count = if legacy_sync {
        1
    } else {
        (revolutions.max(1) as usize)
            .min(words.len() / words_per_rev)
            .max(1)
    };

    let mut revs = Vec::with_capacity(rev_count);
    for r in 0..rev_count {
        let start = r * words_per_rev;
        let end = (start + words_per_rev).min(words.len());
        if start >= end {
            break;
        }
        let rev_words = words[start..end].to_vec();
        let this_bits = rev_bits.min(rev_words.len() * 16);
        let word_cck = FloppyController::word_cck_for_revolution(rev_words.len(), image_density);
        // The mastered cell-rate profile is a property of the track, so every
        // captured revolution of it carries the same one.
        revs.push(TrackRev::with_density(
            rev_words, this_bits, word_cck, density,
        ));
    }
    if revs.is_empty() {
        let word_cck = FloppyController::word_cck_for_revolution(words.len(), image_density);
        revs.push(TrackRev::with_density(
            words.to_vec(),
            words.len() * 16,
            word_cck,
            density,
        ));
    }
    TrackStream { revs }
}

pub(super) fn decode_floppy_payload(
    packed: Vec<u8>,
    compressed: bool,
    path: &Path,
) -> Result<(FloppyImageData, bool, bool)> {
    let legacy_extended_adf = packed.starts_with(UAE_EXT1_SIGNATURE);
    let (data, write_protected) = if packed.len() == ADF_SIZE || packed.len() == HD_ADF_SIZE {
        (FloppyImageData::StandardAdf(packed), compressed)
    } else if packed.starts_with(UAE_EXT2_SIGNATURE) {
        (decode_uae_extended_adf(&packed)?, compressed)
    } else if packed.starts_with(UAE_EXT1_SIGNATURE) {
        (decode_uae_legacy_extended_adf(&packed)?, compressed)
    } else if dms::is_dms(&packed) {
        let data = dms::decode_dms_adf(&packed)
            .with_context(|| format!("decoding DMS {}", path.display()))?;
        (FloppyImageData::StandardAdf(data), true)
    } else if ipf::is_ipf(&packed) {
        // IPF preserves the written track rather than its sectors, so there is
        // nothing to write back into: it is always read-only.
        (
            decode_ipf_image(&packed)
                .with_context(|| format!("decoding IPF {}", path.display()))?,
            true,
        )
    } else if packed.starts_with(SCP_SIGNATURE) {
        (decode_scp_flux_image(&packed)?, true)
    } else {
        bail!(
            "floppy image {} is {} bytes; expected {} bytes (DD ADF) or {} bytes (HD ADF), gzip-compressed supported image, UAE extended ADF, IPF, SCP, or DMS",
            path.display(),
            packed.len(),
            ADF_SIZE,
            HD_ADF_SIZE
        );
    };
    Ok((data, write_protected, legacy_extended_adf))
}

pub(super) fn decode_gzip_floppy_image(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    ensure!(data.starts_with(GZIP_SIGNATURE), "missing gzip signature");
    // Every member, not just the first: a concatenated ADZ would otherwise
    // decode to a fraction of the disk, which the format dispatch could only
    // report as an unknown format rather than as the half-read image it is.
    let unpacked = gzip::inflate_members(data, Some(limit as u64))
        .context("decompressing gzip-compressed floppy image")?;
    ensure!(
        unpacked.len() <= limit,
        "expanded floppy image exceeds {limit} bytes"
    );
    Ok(unpacked)
}

pub(super) fn decode_zip_floppy_image(data: &[u8], expanded_limit: usize) -> Result<Vec<u8>> {
    ensure!(data.starts_with(ZIP_SIGNATURE), "missing zip signature");
    let mut cursor = Cursor::new(data);
    let mut u16buf = [0u8; 2];
    let mut u32buf = [0u8; 4];

    // General-purpose flags (offset 6). Bit 3: the entry was written as a
    // stream, so the CRC and sizes are zero here and follow the data in a
    // data descriptor instead. macOS Finder's Compress writes this form.
    cursor.set_position(6);
    cursor.read_exact(&mut u16buf)?;
    let has_data_descriptor = u16::from_le_bytes(u16buf) & 0x0008 != 0;

    // Compression method (at offset 8 in local file header)
    cursor.read_exact(&mut u16buf)?;
    let compression = u16::from_le_bytes(u16buf);

    // Skip to CRC-32 (at offset 14 in local file header)
    cursor.set_position(14);
    cursor.read_exact(&mut u32buf)?;
    let expected_crc = u32::from_le_bytes(u32buf);

    // Skip to uncompressed size (at offset 22 in local file header)
    cursor.set_position(22);
    cursor.read_exact(&mut u32buf)?;
    let entry_size = u32::from_le_bytes(u32buf) as usize;
    // A stream-written entry has no size in its header; its data says
    // which of the two it is.
    if !has_data_descriptor {
        ensure!(
            ZIP_ADF_SIZES.contains(&entry_size),
            "invalid ADF file size in ZIP archive"
        );
        ensure!(
            entry_size <= expanded_limit,
            "expanded floppy image exceeds {expanded_limit} bytes"
        );
    }

    // Skip to file name length and extra field length
    cursor.set_position(26);
    cursor.read_exact(&mut u16buf)?;
    let file_name_length = u16::from_le_bytes(u16buf);
    cursor.read_exact(&mut u16buf)?;
    let extra_field_length = u16::from_le_bytes(u16buf);

    // Skip the file name and extra field to reach the compressed data.
    // Both lengths are 16-bit header fields, so their sum with the fixed
    // header can exceed u16; widen before adding. An offset past the end
    // leaves the reader at EOF, or a streamed entry with no data, and the
    // read below reports it.
    let data_start = 30 + u64::from(file_name_length) + u64::from(extra_field_length);
    if has_data_descriptor {
        let entry = usize::try_from(data_start)
            .ok()
            .and_then(|at| data.get(at..))
            .unwrap_or_default();
        return decode_streamed_zip_entry(entry, compression, expanded_limit);
    }
    cursor.set_position(data_start);

    let mut decompressed = vec![0; entry_size];

    let calculated_crc = match compression {
        8 => {
            // Deflate compression
            let mut decode_reader = CrcReader::new(DeflateDecoder::new(cursor));
            decode_reader
                .read_exact(&mut decompressed)
                .context("deflating zipped floppy image")?;
            decode_reader.crc().sum()
        }
        0 => {
            // No compression
            let mut reader = CrcReader::new(cursor);
            reader
                .read_exact(&mut decompressed)
                .context("unarchiving zipped floppy image")?;
            reader.crc().sum()
        }
        n => {
            bail!("Unsupported compression method in zip archive: {n}");
        }
    };
    ensure_zip_crc(expected_crc, calculated_crc)?;

    Ok(decompressed)
}

/// The sizes a zipped ADF can have: double and high density.
const ZIP_ADF_SIZES: [usize; 2] = [ADF_SIZE, HD_ADF_SIZE];

fn ensure_zip_crc(expected_crc: u32, calculated_crc: u32) -> Result<()> {
    if calculated_crc != expected_crc {
        bail!("checksum error in zip archive: expected: {expected_crc} != calculated: {calculated_crc}");
    }
    Ok(())
}

/// One ADF from a ZIP entry written as a stream (general-purpose flag
/// bit 3). `entry` starts at the entry's data and runs to the end of the
/// archive.
///
/// The local header of such an entry carries neither its sizes nor its
/// CRC, so the data has to say how long it is before the data descriptor
/// behind it can be found and checked.
fn decode_streamed_zip_entry(
    entry: &[u8],
    compression: u16,
    expanded_limit: usize,
) -> Result<Vec<u8>> {
    match compression {
        8 => {
            // A deflate stream ends itself. Inflate to that end, but no
            // further than one byte past the largest image that could be
            // accepted, which is enough to tell that it is too long.
            let bound = expanded_limit.min(HD_ADF_SIZE);
            let mut decode_reader = CrcReader::new(DeflateDecoder::new(entry));
            let mut decompressed = Vec::new();
            decode_reader
                .by_ref()
                .take(bound as u64 + 1)
                .read_to_end(&mut decompressed)
                .context("deflating zipped floppy image")?;
            ensure!(
                decompressed.len() <= expanded_limit,
                "expanded floppy image exceeds {expanded_limit} bytes"
            );
            ensure!(
                ZIP_ADF_SIZES.contains(&decompressed.len()),
                "invalid ADF file size in ZIP archive"
            );
            let calculated_crc = decode_reader.crc().sum();
            // How many archive bytes the stream took: the descriptor
            // starts right after them.
            let packed_len = decode_reader.into_inner().total_in();
            let after = usize::try_from(packed_len)
                .ok()
                .and_then(|at| entry.get(at..))
                .unwrap_or_default();
            let expected_crc =
                zip_data_descriptor_crc(after, packed_len, decompressed.len() as u64)
                    .context(ZIP_DESCRIPTOR_MISSING)?;
            ensure_zip_crc(expected_crc, calculated_crc)?;
            Ok(decompressed)
        }
        0 => {
            // Stored data has no end of its own. The entry is the ADF
            // size that has a descriptor for that size right behind it
            // and the CRC that descriptor gives. Checking the CRC before
            // settling on a size keeps a high-density image from being
            // cut short where its own bytes happen to read as the
            // descriptor of a double-density one.
            let mut mismatch = None;
            for size in ZIP_ADF_SIZES {
                let Some(expected_crc) = entry
                    .get(size..)
                    .and_then(|after| zip_data_descriptor_crc(after, size as u64, size as u64))
                else {
                    continue;
                };
                ensure!(
                    size <= expanded_limit,
                    "expanded floppy image exceeds {expanded_limit} bytes"
                );
                let mut crc = flate2::Crc::new();
                crc.update(&entry[..size]);
                match ensure_zip_crc(expected_crc, crc.sum()) {
                    Ok(()) => return Ok(entry[..size].to_vec()),
                    Err(err) => mismatch.get_or_insert(err),
                };
            }
            Err(mismatch.unwrap_or_else(|| anyhow!(ZIP_DESCRIPTOR_MISSING)))
        }
        n => {
            bail!("Unsupported compression method in zip archive: {n}");
        }
    }
}

const ZIP_DESCRIPTOR_MISSING: &str =
    "zip data descriptor is missing or does not match the entry's data";

/// The CRC-32 from the data descriptor at the start of `after`, if it
/// describes an entry of `packed_len` archive bytes that unpacks to
/// `unpacked_len` bytes.
///
/// A descriptor is a CRC-32, the compressed size and the uncompressed
/// size, behind an optional signature. The sizes are four bytes each, or
/// eight when the archiver wrote the entry as zip64, which one reading
/// from a pipe does because it cannot know the entry is small. Nothing in
/// the descriptor says which form it is, so each is tried against the
/// sizes the entry's data turned out to have.
fn zip_data_descriptor_crc(after: &[u8], packed_len: u64, unpacked_len: u64) -> Option<u32> {
    let signed = after.strip_prefix(&[0x50, 0x4b, 0x07, 0x08]);
    for descriptor in [signed, Some(after)].into_iter().flatten() {
        for width in [4usize, 8] {
            let Some(fields) = descriptor.get(..4 + 2 * width) else {
                continue;
            };
            let size = |at: usize| {
                let mut raw = [0u8; 8];
                raw[..width].copy_from_slice(&fields[at..at + width]);
                u64::from_le_bytes(raw)
            };
            if size(4) == packed_len && size(4 + width) == unpacked_len {
                return Some(u32::from_le_bytes(fields[..4].try_into().unwrap()));
            }
        }
    }
    None
}

pub(super) fn decode_uae_extended_adf(data: &[u8]) -> Result<FloppyImageData> {
    ensure!(data.len() >= 12, "UAE extended ADF header is truncated");
    ensure!(
        data.starts_with(UAE_EXT2_SIGNATURE),
        "missing UAE-1ADF signature"
    );
    let tracks = u16::from_be_bytes([data[10], data[11]]) as usize;
    ensure!(
        tracks <= MAX_EXTENDED_TRACKS,
        "UAE extended ADF has {tracks} tracks, max supported is {MAX_EXTENDED_TRACKS}"
    );
    let header_len = 12 + tracks * 12;
    ensure!(
        data.len() >= header_len,
        "UAE extended ADF track table is truncated"
    );

    let mut offset = header_len;
    let mut out = Vec::with_capacity(tracks);
    for track in 0..tracks {
        let desc = &data[12 + track * 12..12 + (track + 1) * 12];
        let revolutions = desc[2].saturating_add(1);
        let track_type = desc[3];
        let len = u32::from_be_bytes([desc[4], desc[5], desc[6], desc[7]]) as usize;
        let bit_len = u32::from_be_bytes([desc[8], desc[9], desc[10], desc[11]]);
        ensure!(
            offset + len <= data.len(),
            "UAE extended ADF track {track} data is truncated"
        );
        let payload = &data[offset..offset + len];
        offset += len;

        let image_track = match track_type {
            0 => {
                if len == 0 {
                    None
                } else {
                    decode_uae_extended_amigados_payload(track, payload, bit_len)?
                        .map(|sector_data| FloppyTrackImage::AmigaDos(sector_data.to_vec()))
                }
            }
            // A raw slot of zero bits is an unformatted track: WinUAE
            // writes new images that way, with the bytes reserved for a
            // later write, and reads it as noise. It stays zero bits here
            // too (the controller turns noise under the head) and keeps
            // its reserved bytes for a write.
            1 => Some(FloppyTrackImage::RawMfm {
                words: raw_mfm_words(track, payload, bit_len)?,
                bit_len,
                stored_len: len,
                revolutions: if bit_len == 0 { 1 } else { revolutions },
                legacy_sync: None,
                bitcell_ns: None,
                density: None,
            }),
            other => {
                ensure!(
                    len == 0,
                    "unsupported UAE extended ADF track {track} type {other}"
                );
                None
            }
        };
        if revolutions > 1 && matches!(image_track, Some(FloppyTrackImage::RawMfm { .. })) {
            debug!(
                "UAE extended ADF raw track {track} has {revolutions} stored revolutions; preserving cyclic raw stream"
            );
        }
        out.push(image_track);
    }
    Ok(FloppyImageData::Tracks(out))
}

pub(super) fn decode_uae_extended_amigados_payload(
    track: usize,
    payload: &[u8],
    bit_len: u32,
) -> Result<Option<&[u8]>> {
    let data_len = if bit_len == 0 {
        payload.len()
    } else {
        ensure!(
            bit_len.is_multiple_of(8),
            "UAE extended ADF track {track} AmigaDOS bit length is not byte-aligned"
        );
        (bit_len / 8) as usize
    };
    ensure!(
        data_len <= payload.len(),
        "UAE extended ADF track {track} AmigaDOS bit length exceeds stored data"
    );
    // UAE-1ADF exporters can store type-0 DOS tracks at raw-track byte
    // length. `bit_len` identifies the sector payload; any surplus is fill.
    // Extra blank cylinders may also appear as all-zero raw-length type-0
    // tracks, which carry no sector stream.
    if !data_len.is_multiple_of(BYTES_PER_SECTOR) && payload.iter().all(|&byte| byte == 0) {
        return Ok(None);
    }
    ensure!(
        data_len.is_multiple_of(BYTES_PER_SECTOR),
        "UAE extended ADF track {track} AmigaDOS data is not sector-aligned"
    );
    ensure!(
        payload[data_len..].iter().all(|&byte| byte == 0),
        "UAE extended ADF track {track} AmigaDOS padding after bit length is non-zero"
    );
    ensure_supported_amigados_sectors("UAE extended ADF", track, data_len)?;
    Ok(Some(&payload[..data_len]))
}

/// An AmigaDOS track holds at most [`HD_SECTORS_PER_TRACK`] sectors:
/// eleven at double density, twenty-two at high density (twice the
/// sectors at the same 2 us cells, with the drive turning at half
/// speed). More than that on one track is not a disk either Amiga
/// drive passes under the head in one revolution. Raw MFM tracks
/// carry their own timing and are not checked.
fn ensure_supported_amigados_sectors(container: &str, track: usize, data_len: usize) -> Result<()> {
    let sectors = data_len / BYTES_PER_SECTOR;
    ensure!(
        sectors <= HD_SECTORS_PER_TRACK,
        "{container} track {track} holds {sectors} AmigaDOS sectors; \
         a high-density track holds {HD_SECTORS_PER_TRACK}"
    );
    Ok(())
}

pub(super) fn decode_uae_legacy_extended_adf(data: &[u8]) -> Result<FloppyImageData> {
    ensure!(data.len() >= 8 + 160 * 4, "UAE--ADF header is truncated");
    ensure!(
        data.starts_with(UAE_EXT1_SIGNATURE),
        "missing UAE--ADF signature"
    );
    let mut offset = 8 + 160 * 4;
    let mut out = Vec::with_capacity(160);
    for track in 0..160 {
        let desc = &data[8 + track * 4..8 + (track + 1) * 4];
        let sync = u16::from_be_bytes([desc[0], desc[1]]);
        let len = u16::from_be_bytes([desc[2], desc[3]]) as usize;
        ensure!(
            offset + len <= data.len(),
            "UAE--ADF track {track} data is truncated"
        );
        let payload = &data[offset..offset + len];
        offset += len;
        if len == 0 {
            out.push(None);
        } else if sync == 0 {
            ensure!(
                len.is_multiple_of(BYTES_PER_SECTOR),
                "UAE--ADF track {track} AmigaDOS data is not sector-aligned"
            );
            ensure_supported_amigados_sectors("UAE--ADF", track, len)?;
            out.push(Some(FloppyTrackImage::AmigaDos(payload.to_vec())));
        } else {
            let mut words = Vec::with_capacity(len / 2 + 1);
            words.push(sync);
            words.extend(raw_mfm_words(track, payload, (len * 8) as u32)?);
            out.push(Some(FloppyTrackImage::RawMfm {
                words,
                bit_len: (len * 8 + 16) as u32,
                stored_len: len,
                revolutions: 1,
                legacy_sync: Some(sync),
                bitcell_ns: None,
                density: None,
            }));
        }
    }
    Ok(FloppyImageData::Tracks(out))
}

/// An IPF stores the encoded track itself, so each of its tracks arrives as a
/// finished revolution of MFM -- the same shape a flux capture takes, and read
/// back through the same path.
pub(super) fn decode_ipf_image(data: &[u8]) -> Result<FloppyImageData> {
    let tracks = ipf::decode(data)?
        .into_iter()
        .map(|track| {
            track.map(|track| FloppyTrackImage::RawMfm {
                stored_len: track.words.len() * 2,
                words: track.words,
                bit_len: track.bit_len,
                // Weak tracks carry several realizations; their nominal cell
                // rate is the nominal 2 us that `word_cck_for_track_words`
                // already paces a raw track at -- except where the track's
                // density model marks sectors mastered at another rate.
                revolutions: track.revolutions,
                legacy_sync: None,
                bitcell_ns: None,
                density: (!track.density.is_empty()).then(|| {
                    track
                        .density
                        .iter()
                        .map(|&(start_bit, permille)| DensitySpan {
                            start_bit,
                            permille,
                        })
                        .collect()
                }),
            })
        })
        .collect();
    Ok(FloppyImageData::Tracks(tracks))
}

pub(super) fn decode_scp_flux_image(data: &[u8]) -> Result<FloppyImageData> {
    ensure!(data.len() >= 0x10, "SCP image header is truncated");
    ensure!(data.starts_with(SCP_SIGNATURE), "missing SCP signature");
    let flags = data[0x08];
    verify_scp_checksum(data)?;
    ensure!(
        scp_flux_width_is_16_bit(data[0x09]),
        "SCP flux entry width {} is not supported",
        data[0x09]
    );
    let track_table_offset = scp_track_table_offset(flags);
    ensure!(
        data.len() >= track_table_offset + SCP_TRACK_TABLE_LEN,
        "SCP track header table is truncated"
    );

    let revolutions = data[0x05] as usize;
    ensure!(revolutions > 0, "SCP image has no revolutions");
    let start_track = data[0x06] as usize;
    let end_track = data[0x07] as usize;
    ensure!(
        start_track <= end_track && end_track < SCP_TRACKS,
        "SCP track range {start_track}..={end_track} is invalid"
    );
    let flux_resolution_ns = SCP_CAPTURE_BASE_NS;

    let mut tracks: Vec<Option<FloppyTrackImage>> = (0..SCP_TRACKS).map(|_| None).collect();
    for track in start_track..=end_track {
        let table_off = track_table_offset + track * 4;
        let tdh_offset = read_le_u32(&data[table_off..table_off + 4]) as usize;
        if tdh_offset == 0 {
            continue;
        }
        ensure!(
            tdh_offset < data.len(),
            "SCP track {track} header offset is outside the image"
        );
        tracks[track] = Some(
            decode_scp_track(
                data,
                track,
                tdh_offset,
                revolutions,
                flags,
                flux_resolution_ns,
            )
            .with_context(|| format!("decoding SCP track {track}"))?,
        );
    }

    Ok(FloppyImageData::Tracks(tracks))
}

pub(super) const SCP_DEFAULT_16_BIT_FLUX_WIDTH: u8 = 0;
pub(super) const SCP_EXPLICIT_16_BIT_FLUX_WIDTH: u8 = 16;
pub(super) fn scp_flux_width_is_16_bit(width: u8) -> bool {
    matches!(
        width,
        SCP_DEFAULT_16_BIT_FLUX_WIDTH | SCP_EXPLICIT_16_BIT_FLUX_WIDTH
    )
}

pub(super) fn verify_scp_checksum(data: &[u8]) -> Result<()> {
    let expected = read_le_u32(&data[SCP_CHECKSUM_OFFSET..SCP_CHECKSUM_OFFSET + 4]);
    if expected == 0 {
        return Ok(());
    }
    let actual = scp_checksum(data);
    ensure!(
        actual == expected,
        "SCP checksum mismatch: expected {expected:08X}, got {actual:08X}"
    );
    Ok(())
}

pub(super) fn scp_checksum(data: &[u8]) -> u32 {
    data.get(SCP_CHECKSUM_START..)
        .unwrap_or_default()
        .iter()
        .fold(0u32, |sum, &byte| sum.wrapping_add(u32::from(byte)))
}

pub(super) fn scp_track_table_offset(flags: u8) -> usize {
    if flags & SCP_FLAG_EXTENDED_MODE != 0 {
        SCP_EXTENDED_TRACK_TABLE_OFFSET
    } else {
        SCP_TRACK_TABLE_OFFSET
    }
}

pub(super) fn decode_scp_track(
    data: &[u8],
    track: usize,
    tdh_offset: usize,
    revolutions: usize,
    flags: u8,
    flux_resolution_ns: u64,
) -> Result<FloppyTrackImage> {
    let header_len = 4 + revolutions * 12;
    let header_end = tdh_offset
        .checked_add(header_len)
        .context("SCP track header offset overflow")?;
    ensure!(
        header_end <= data.len(),
        "SCP track {track} header is truncated"
    );
    let header = &data[tdh_offset..header_end];
    ensure!(
        &header[0..3] == b"TRK",
        "SCP track {track} is missing TRK header"
    );
    ensure!(
        header[3] as usize == track,
        "SCP track header number {} does not match table entry {track}",
        header[3]
    );

    let mut target_bit_len = None;
    let mut decoded_revolutions = 0u8;
    let mut all_words = Vec::new();
    let mut all_bitcell_ns = Vec::new();
    for rev in 0..revolutions {
        let entry = 4 + rev * 12;
        let index_time = read_le_u32(&header[entry..entry + 4]);
        let flux_entries = read_le_u32(&header[entry + 4..entry + 8]);
        let data_offset = read_le_u32(&header[entry + 8..entry + 12]) as usize;
        if flux_entries == 0 {
            continue;
        }
        ensure!(
            data_offset >= header_len,
            "SCP track {track} revolution {rev} flux data overlaps the track header"
        );

        let flux_bytes = (flux_entries as usize)
            .checked_mul(2)
            .context("SCP flux data length overflow")?;
        let flux_start = tdh_offset
            .checked_add(data_offset)
            .context("SCP flux data offset overflow")?;
        let flux_end = flux_start
            .checked_add(flux_bytes)
            .context("SCP flux data end overflow")?;
        ensure!(
            flux_end <= data.len(),
            "SCP track {track} revolution {rev} flux data is truncated"
        );

        let rev_target = match target_bit_len {
            Some(bits) => Some(bits),
            None => scp_revolution_bit_len(index_time, flags)?,
        };
        let (words, bit_len, bitcell_ns) = scp_flux_to_mfm_words(
            track,
            rev,
            &data[flux_start..flux_end],
            flux_resolution_ns,
            rev_target,
        )?;
        let target = *target_bit_len.get_or_insert(bit_len);
        ensure!(
            bit_len == target,
            "SCP track {track} revolution {rev} bit length {bit_len} does not match first revolution {target}"
        );
        all_words.extend(words);
        all_bitcell_ns.extend(bitcell_ns);
        decoded_revolutions = decoded_revolutions.saturating_add(1);
    }

    ensure!(
        decoded_revolutions > 0,
        "SCP track {track} has no flux data"
    );
    let bit_len = target_bit_len.unwrap_or(0);
    let stored_len = all_words.len() * 2;
    Ok(FloppyTrackImage::RawMfm {
        words: all_words,
        bit_len,
        stored_len,
        revolutions: decoded_revolutions,
        legacy_sync: None,
        bitcell_ns: Some(all_bitcell_ns),
        density: None,
    })
}

pub(super) fn scp_revolution_bit_len(index_time: u32, flags: u8) -> Result<Option<u32>> {
    if flags & SCP_FLAG_INDEX == 0 {
        let ns = if flags & SCP_FLAG_RPM_360 != 0 {
            SCP_360_RPM_REV_NS
        } else {
            SCP_300_RPM_REV_NS
        };
        return scp_bit_len_from_ns(ns).map(Some);
    }

    if index_time == 0 {
        Ok(None)
    } else {
        scp_bit_len_from_ns(u64::from(index_time) * SCP_CAPTURE_BASE_NS).map(Some)
    }
}

pub(super) fn scp_bit_len_from_ns(ns: u64) -> Result<u32> {
    let bits = ((ns + AMIGA_DD_BITCELL_NS / 2) / AMIGA_DD_BITCELL_NS).max(1);
    ensure!(
        bits <= u64::from(MAX_SCP_REVOLUTION_BITS),
        "SCP revolution bit length {bits} exceeds supported limit {MAX_SCP_REVOLUTION_BITS}"
    );
    Ok(bits as u32)
}

pub(super) fn scp_flux_to_mfm_words(
    track: usize,
    rev: usize,
    flux: &[u8],
    flux_resolution_ns: u64,
    target_bit_len: Option<u32>,
) -> Result<(Vec<u16>, u32, Vec<u32>)> {
    ensure!(
        flux.len().is_multiple_of(2),
        "SCP track {track} revolution {rev} has odd flux byte length"
    );
    let bit_cap = target_bit_len.unwrap_or(MAX_SCP_REVOLUTION_BITS);
    let capped_by_index = target_bit_len.is_some();
    let mut words = Vec::new();
    let mut bitcell_ns = Vec::new();
    let mut bit_len = 0u32;
    let mut overflow_ticks = 0u64;
    // PLL data separator: recover MFM cells from flux intervals, locking the
    // cell-time estimate onto the local flux rate. For each interval the cell
    // count is `round(interval / cell)`; the estimate is then nudged toward the
    // measured per-cell time. A flux transition is a "1" cell preceded by
    // (n-1) "0" cells. This avoids the cumulative drift a fixed 2 us grid
    // accumulates when the disk's true rate differs from nominal.
    let mut cell_ns = AMIGA_DD_BITCELL_NS as f64;
    for chunk in flux.chunks_exact(2) {
        let ticks = u64::from(read_be_u16(chunk));
        if ticks == 0 {
            overflow_ticks = overflow_ticks.saturating_add(65_536);
            continue;
        }
        let total_ticks = overflow_ticks.saturating_add(ticks);
        overflow_ticks = 0;
        let interval_ns = total_ticks
            .checked_mul(flux_resolution_ns)
            .context("SCP flux interval overflows nanoseconds")? as f64;
        let cells = (interval_ns / cell_ns).round().max(1.0);
        let measured = interval_ns / cells;
        cell_ns += (measured - cell_ns) * SCP_PLL_GAIN;
        cell_ns = cell_ns.clamp(SCP_PLL_MIN_CELL_NS, SCP_PLL_MAX_CELL_NS);
        let per_cell_ns = measured.round().clamp(1.0, u32::MAX as f64) as u32;
        let cells = cells as u64;
        append_scp_cells(
            &mut words,
            &mut bitcell_ns,
            &mut bit_len,
            cells.saturating_sub(1),
            false,
            bit_cap,
            capped_by_index,
            per_cell_ns,
        )
        .with_context(|| format!("SCP track {track} revolution {rev} flux interval"))?;
        append_scp_cells(
            &mut words,
            &mut bitcell_ns,
            &mut bit_len,
            1,
            true,
            bit_cap,
            capped_by_index,
            per_cell_ns,
        )
        .with_context(|| format!("SCP track {track} revolution {rev} flux interval"))?;
    }
    if overflow_ticks != 0 && !capped_by_index {
        // Trailing no-flux gap before the index hole: pad with idle cells at
        // the current recovered rate.
        let interval_ns = overflow_ticks
            .checked_mul(flux_resolution_ns)
            .context("SCP flux silence overflows nanoseconds")? as f64;
        let cells = (interval_ns / cell_ns).round().max(0.0) as u64;
        append_scp_cells(
            &mut words,
            &mut bitcell_ns,
            &mut bit_len,
            cells,
            false,
            bit_cap,
            capped_by_index,
            cell_ns.round() as u32,
        )
        .with_context(|| format!("SCP track {track} revolution {rev} trailing flux overflow"))?;
    }
    if let Some(target) = target_bit_len {
        // SCP gives no per-cell timing after the last transition; the
        // synthetic index-padding cells retain nominal DD timing.
        let padding_cells = u64::from(target.saturating_sub(bit_len));
        append_scp_cells(
            &mut words,
            &mut bitcell_ns,
            &mut bit_len,
            padding_cells,
            false,
            target,
            true,
            AMIGA_DD_BITCELL_NS as u32,
        )?;
    }
    ensure!(
        bit_len > 0,
        "SCP track {track} revolution {rev} produced an empty bit stream"
    );
    Ok((words, bit_len, bitcell_ns))
}

pub(super) fn append_scp_cells(
    words: &mut Vec<u16>,
    bitcell_ns: &mut Vec<u32>,
    bit_len: &mut u32,
    cells: u64,
    bit: bool,
    bit_cap: u32,
    capped_by_index: bool,
    cell_ns: u32,
) -> Result<()> {
    let available = u64::from(bit_cap.saturating_sub(*bit_len));
    if cells > available && !capped_by_index {
        bail!("SCP flux stream exceeds supported bit length {MAX_SCP_REVOLUTION_BITS}");
    }
    for _ in 0..cells.min(available) {
        push_mfm_bit(words, bit_len, bit);
        bitcell_ns.push(cell_ns);
    }
    Ok(())
}

pub(super) fn push_mfm_bit(words: &mut Vec<u16>, bit_len: &mut u32, bit: bool) {
    if (*bit_len).is_multiple_of(16) {
        words.push(0);
    }
    if bit {
        let bit_pos = 15 - (*bit_len % 16);
        if let Some(word) = words.last_mut() {
            *word |= 1 << bit_pos;
        }
    }
    *bit_len = bit_len.saturating_add(1);
}

pub(super) fn read_le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

pub(super) fn read_be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes(bytes.try_into().unwrap())
}

pub(super) fn raw_mfm_words(track: usize, payload: &[u8], bit_len: u32) -> Result<Vec<u16>> {
    let effective_bit_len = if bit_len == 0 {
        (payload.len() * 8) as u32
    } else {
        bit_len
    };
    ensure!(
        effective_bit_len as usize <= payload.len() * 8,
        "raw MFM track {track} bit length exceeds stored bytes"
    );
    Ok(payload
        .chunks(2)
        .map(|chunk| u16::from_be_bytes([chunk[0], *chunk.get(1).unwrap_or(&0)]))
        .collect())
}
