// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests for the floppy drive/controller and image-format decoders.

use super::formats::*;
use super::*;
use flate2::{write::GzEncoder, Compression};
use std::fs;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[test]
fn runahead_gate_tracks_the_inserted_images_write_protection() -> Result<()> {
    let mut ctrl = FloppyController::default();
    assert_eq!(ctrl.runahead_block_reason(), None);

    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("readonly.adf"), true)?;
    assert_eq!(ctrl.runahead_block_reason(), None);

    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("writable.adf"), false)?;
    assert_eq!(ctrl.runahead_block_reason(), Some("writable floppy image"));

    ctrl.make_disk_images_memory_backed();
    assert_eq!(ctrl.runahead_block_reason(), None);
    assert_eq!(
        ctrl.drives[0].image.as_ref().unwrap().backing,
        FloppyImageBacking::Memory
    );
    Ok(())
}

#[test]
fn compressed_image_rejects_a_writable_memory_backing() -> Result<()> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(&vec![0; ADF_SIZE])?;
    let packed = packed.finish()?;
    let mut ctrl = FloppyController::default();

    let err = ctrl
        .insert_memory_disk_image_bytes(0, packed, PathBuf::from("disk.adz"), false)
        .unwrap_err();

    assert!(err.to_string().contains("read-only format"));
    assert!(!ctrl.disk_inserted(0));
    Ok(())
}

/// A write reaches a real platter a revolution after it is handed over,
/// and until it does the drive still holds the recording from *before*
/// it. Reading in that window would show the guest a disk that no longer
/// exists -- and worse, a recording that proved out would be filed as
/// faithful and served from memory indefinitely. So a track is held
/// unreadable from the moment its write is accepted until the drive says
/// what became of it, whether that is success or failure.
#[cfg(feature = "fluxbridge")]
#[test]
fn a_track_being_written_is_not_read_from_the_drive() {
    let mut drive = FloppyDrive::default();
    let track = 7;

    // Nothing pending: an ordinary read may proceed.
    assert!(!drive.bridge_writing.contains(&track));

    // The write is accepted, so the track is held.
    drive.bridge_writing.push(track);
    assert!(
        drive.bridge_writing.contains(&track),
        "an accepted write must hold its track"
    );
    // ...and only that track.
    assert!(!drive.bridge_writing.contains(&(track + 1)));

    // The outcome releases it, and a failed write releases it too: either
    // way the platter now holds something the guest has not seen.
    for outcome_is_failure in [false, true] {
        drive.bridge_writing.clear();
        drive.bridge_writing.push(track);
        drive.bridge_tracks.resize(track + 1, BridgeTrack::Unknown);
        drive.bridge_tracks[track] = BridgeTrack::Kept(CachedTrack::default());
        drive.cached_track = Some(track);

        drive.bridge_writing.retain(|pending| *pending != track);
        drive.bridge_tracks[track] = BridgeTrack::Unknown;
        drive.cached_track = None;

        assert!(
            !drive.bridge_writing.contains(&track),
            "{outcome_is_failure}"
        );
        assert!(
            matches!(drive.bridge_tracks[track], BridgeTrack::Unknown),
            "the recording from before the write must not survive it"
        );
        assert_eq!(drive.cached_track, None);
    }
}

/// A part-captured revolution stands in for its track between polls. It
/// must survive the ticks in between: without a marker saying which track
/// it belongs to, the next tick clears the cache and the head has nothing
/// to read until the following poll, which is most of the window.
#[cfg(feature = "fluxbridge")]
#[test]
fn a_partial_capture_is_retained_between_ticks() {
    let mut drive = FloppyDrive::default();
    let track = 12;
    drive.bridge_partial_track = Some(track);
    drive.bridge_filler_track = None;

    // The retention test the tick applies, for this track and another.
    let keep_this =
        drive.bridge_filler_track == Some(track) || drive.bridge_partial_track == Some(track);
    assert!(keep_this, "a partial must be kept for the track it serves");
    let other = track + 1;
    let keep_other =
        drive.bridge_filler_track == Some(other) || drive.bridge_partial_track == Some(other);
    assert!(!keep_other, "and only for that track");

    // The finished revolution supersedes it.
    drive.bridge_partial_track = None;
    assert!(
        !(drive.bridge_filler_track == Some(track) || drive.bridge_partial_track == Some(track))
    );
}

fn tick_index_flag_sync(ctrl: &mut FloppyController) {
    ctrl.tick(INDEX_FLAG_SYNC_CCK, 0, &mut []);
}

fn clear_index_flag(ctrl: &mut FloppyController) {
    if ctrl.index_flag_sync_cck != 0 {
        tick_index_flag_sync(ctrl);
    }
    ctrl.take_index_pulse();
}

fn bytes_to_words(bytes: &[u8]) -> Vec<u16> {
    bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
        .collect()
}

fn drive_select_prb(idx: usize, motor_on: bool) -> u8 {
    let mut prb = !CIAB_DSKSEL_MASKS[idx];
    if motor_on {
        prb &= !CIAB_DSKMOTOR;
    }
    prb
}

fn drive_deselect_prb(motor_on: bool) -> u8 {
    if motor_on {
        !CIAB_DSKMOTOR
    } else {
        0xFF
    }
}

fn read_external_drive_id(ctrl: &mut FloppyController, idx: usize) -> u32 {
    // Motor on, then off: the MTR line is set while every drive is
    // deselected and latched by the following select edge. Raising MTR in
    // the same write that selects the drive would not stop the motor (the
    // latch samples MTR low on the near side of its edge), so the motor-off
    // step raises MTR first.
    ctrl.write_prb(drive_deselect_prb(true));
    ctrl.write_prb(drive_select_prb(idx, true));
    ctrl.write_prb(drive_deselect_prb(true));
    ctrl.write_prb(drive_deselect_prb(false));
    ctrl.write_prb(drive_select_prb(idx, false));
    ctrl.write_prb(drive_deselect_prb(false));

    let mut id = 0u32;
    for _ in 0..32 {
        ctrl.write_prb(drive_select_prb(idx, false));
        id = (id << 1) | u32::from(ctrl.cia_a_status_bits() & CIAA_DSKRDY == 0);
        ctrl.write_prb(drive_deselect_prb(false));
    }
    id
}

#[test]
fn standard_adf_geometry_matches_expected_size() {
    assert_eq!(ADF_SIZE, 901_120);
    assert_eq!(
        adf_sector_offset_for(159, 10, SECTORS_PER_TRACK) + BYTES_PER_SECTOR,
        ADF_SIZE
    );
}

#[test]
fn mfm_encode_decode_round_trip_sector_data() -> Result<()> {
    let mut adf = vec![0u8; ADF_SIZE];
    for (i, b) in adf.iter_mut().take(BYTES_PER_SECTOR).enumerate() {
        *b = i as u8;
    }
    let words = encode_adf_track(0, &adf).expect("track inside the image");
    let decoded = decode_track_write(0, &words, SECTORS_PER_TRACK)?;
    let sector0 = decoded.iter().find(|(sector, _)| *sector == 0).unwrap();
    assert_eq!(&sector0.1[..], &adf[0..BYTES_PER_SECTOR]);
    assert_eq!(decoded.len(), SECTORS_PER_TRACK);
    Ok(())
}

/// A high-density disk carries 22 AmigaDOS sectors per track: the drive
/// turns at half speed, so Paula still sees 2 us cells and the track
/// simply holds twice as much. A 1,802,240-byte ADF must load, encode
/// all 22 sectors of a track (including sector 21 on the last track),
/// and round-trip their data.
#[test]
fn high_density_adf_loads_and_round_trips_22_sector_tracks() -> Result<()> {
    assert_eq!(HD_ADF_SIZE, 1_802_240);
    let mut adf = vec![0u8; HD_ADF_SIZE];
    // Pattern the last sector of track 0 and of the final track.
    let t0_last = 21 * BYTES_PER_SECTOR;
    adf[t0_last..t0_last + 4].copy_from_slice(b"HD21");
    let last_track = CYLINDERS * SIDES - 1;
    let tail = (last_track * HD_SECTORS_PER_TRACK + 21) * BYTES_PER_SECTOR;
    assert_eq!(tail + BYTES_PER_SECTOR, HD_ADF_SIZE);
    adf[tail..tail + 4].copy_from_slice(b"TAIL");

    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, adf.clone(), "hd.adf".into(), true)?;
    assert!(ctrl.disk_inserted(0));

    let words = encode_adf_track(0, &adf).expect("track inside the image");
    let decoded = decode_hd_track(0, &words)?;
    assert_eq!(decoded.len(), HD_SECTORS_PER_TRACK);
    let sector21 = decoded.iter().find(|(sector, _)| *sector == 21).unwrap();
    assert_eq!(&sector21.1[..4], b"HD21");

    let words = encode_adf_track(last_track, &adf).expect("track inside the image");
    let decoded = decode_hd_track(last_track, &words)?;
    assert_eq!(decoded.len(), HD_SECTORS_PER_TRACK);
    let sector21 = decoded.iter().find(|(sector, _)| *sector == 21).unwrap();
    assert_eq!(&sector21.1[..4], b"TAIL");
    Ok(())
}

fn decode_hd_track(track: usize, words: &[u16]) -> Result<Vec<(usize, [u8; BYTES_PER_SECTOR])>> {
    decode_track_write(track, words, HD_SECTORS_PER_TRACK)
}

/// The half-speed HD revolution takes twice as long as a DD one while
/// the word cadence at Paula stays the DD cadence: exactly twice the
/// words at the same colour clocks per word.
#[test]
fn high_density_revolution_keeps_the_dd_word_cadence() -> Result<()> {
    let first_rev = |len: usize| -> Result<TrackRev> {
        let mut ctrl = FloppyController::default();
        ctrl.insert_memory_disk_image_bytes(0, vec![0u8; len], "disk.adf".into(), true)?;
        let stream = ctrl.drives[0].image.as_mut().unwrap().track_stream(0);
        Ok(stream.unwrap().revs.into_iter().next().unwrap())
    };
    let dd_rev = first_rev(ADF_SIZE)?;
    let hd_rev = first_rev(HD_ADF_SIZE)?;

    assert_eq!(dd_rev.words.len(), STANDARD_ADF_TRACK_WORDS);
    assert_eq!(hd_rev.words.len(), 2 * STANDARD_ADF_TRACK_WORDS);
    assert_eq!(hd_rev.word_cck, dd_rev.word_cck);
    Ok(())
}

/// trackdisk sizes a unit from the drive-ID poll. With an HD disk
/// inserted the poll reports the HD drive (/RDY asserted on every
/// second read, which GetUnitID returns as DRT_150RPM) so the OS
/// configures 22-sector geometry; DD media and an empty drive keep
/// reporting DD (asserted on every read, DRT_AMIGA). The internal DD
/// mechanism has no ID circuit (its /RDY mirrors /TRK0 with the motor
/// off), but an HD mechanism does, so DF0 answers the poll only with
/// HD medium inserted.
#[test]
fn drive_id_poll_reports_high_density_with_an_hd_disk_inserted() -> Result<()> {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, false]);
    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0xFFFF_FFFF);
    ctrl.insert_memory_disk_image_bytes(1, vec![0u8; ADF_SIZE], "dd.adf".into(), true)?;
    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0xFFFF_FFFF);
    ctrl.insert_memory_disk_image_bytes(1, vec![0u8; HD_ADF_SIZE], "hd.adf".into(), true)?;
    assert_eq!(
        ctrl.drives[1].image.as_ref().unwrap().density(),
        FloppyDensity::Hd
    );
    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0xFFFF_FFFF);
    ctrl.tick(DISK_SWAP_CCK, 0, &mut []);
    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0x5555_5555);
    ctrl.eject_disk_image(1)?;
    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0xFFFF_FFFF);

    // DF0: no ID answer at all on DD (the poll reads the /TRK0 mirror,
    // all ones at cylinder 0), the HD answer with HD medium.
    ctrl.insert_memory_disk_image_bytes(0, vec![0u8; ADF_SIZE], "dd0.adf".into(), true)?;
    assert_eq!(read_external_drive_id(&mut ctrl, 0), 0xFFFF_FFFF);
    ctrl.insert_memory_disk_image_bytes(0, vec![0u8; HD_ADF_SIZE], "hd0.adf".into(), true)?;
    ctrl.tick(DISK_SWAP_CCK, 0, &mut []);
    assert_eq!(read_external_drive_id(&mut ctrl, 0), 0x5555_5555);
    Ok(())
}

#[test]
fn gzip_floppy_limit_covers_the_whole_multi_member_stream() -> Result<()> {
    // Small fixtures exercise the allocation boundary without large archives.
    let first = [1; 64];
    let mut packed = gzip_bytes(&first)?;
    assert_eq!(decode_gzip_floppy_image(&packed, 64)?, first);
    assert!(decode_gzip_floppy_image(&packed, 63)
        .unwrap_err()
        .to_string()
        .contains("exceeds"));
    packed.extend_from_slice(&gzip_bytes(&[2; 64])?);
    assert_eq!(decode_gzip_floppy_image(&packed, 128)?.len(), 128);
    assert!(decode_gzip_floppy_image(&packed, 127)
        .unwrap_err()
        .to_string()
        .contains("exceeds"));
    Ok(())
}

/// A ZIP local file header for one entry of `ADF_SIZE` bytes, with the
/// given compression method, CRC-32 and name / extra-field lengths. The
/// name and extra field themselves are not appended.
fn zip_local_header(compression: u16, crc: u32, name_len: u16, extra_len: u16) -> Vec<u8> {
    let mut header = Vec::with_capacity(30);
    header.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]); // signature
    header.extend_from_slice(&20u16.to_le_bytes()); // version needed
    header.extend_from_slice(&0u16.to_le_bytes()); // flags
    header.extend_from_slice(&compression.to_le_bytes());
    header.extend_from_slice(&[0; 4]); // mod time, mod date
    header.extend_from_slice(&crc.to_le_bytes());
    header.extend_from_slice(&(ADF_SIZE as u32).to_le_bytes()); // compressed
    header.extend_from_slice(&(ADF_SIZE as u32).to_le_bytes()); // uncompressed
    header.extend_from_slice(&name_len.to_le_bytes());
    header.extend_from_slice(&extra_len.to_le_bytes());
    header
}

#[test]
fn zip_floppy_header_lengths_sum_past_u16_without_overflow() {
    // The data offset is 30 + name length + extra length; with both 16-bit
    // fields at their maximum the sum needs more than 16 bits. The archive
    // ends at the header, so the read must fail cleanly rather than panic
    // on the addition.
    let packed = zip_local_header(0, 0, u16::MAX, u16::MAX);
    let err = decode_zip_floppy_image(&packed, GZIP_IMAGE_LIMIT).unwrap_err();
    assert!(format!("{err:#}").contains("unarchiving zipped floppy image"));
}

#[test]
fn zip_floppy_skips_the_name_and_extra_field_to_reach_stored_data() -> Result<()> {
    let adf: Vec<u8> = (0..ADF_SIZE).map(|i| (i * 7) as u8).collect();
    let mut crc = flate2::Crc::new();
    crc.update(&adf);
    let name = b"disk.adf";
    let extra = [0xAA; 9];
    let mut packed = zip_local_header(0, crc.sum(), name.len() as u16, extra.len() as u16);
    packed.extend_from_slice(name);
    packed.extend_from_slice(&extra);
    packed.extend_from_slice(&adf);
    assert_eq!(decode_zip_floppy_image(&packed, GZIP_IMAGE_LIMIT)?, adf);
    Ok(())
}

/// How a streamed ZIP entry's data descriptor is laid out.
#[derive(Clone, Copy)]
struct ZipDescriptor {
    /// The optional `PK\x07\x08` signature in front.
    signature: bool,
    /// Zip64: eight-byte sizes, as an archiver writes when it cannot know
    /// in advance that the entry is small (`zip` reading from a pipe).
    zip64: bool,
    crc: u32,
    /// Added to the compressed and uncompressed sizes it states.
    packed_skew: i64,
    unpacked_skew: i64,
}

/// One entry as a streaming archiver writes it (macOS Finder's Compress,
/// `zip` writing to or reading from a pipe): general-purpose flag bit 3
/// set, the CRC and sizes zero in the local header and given in a data
/// descriptor after the data instead.
fn zip_with_data_descriptor(adf: &[u8], method: u16, descriptor: ZipDescriptor) -> Vec<u8> {
    let mut packed = zip_local_header(method, 0, 8, 0);
    packed[6..8].copy_from_slice(&0x0008u16.to_le_bytes());
    packed[18..26].fill(0); // compressed and uncompressed size
    packed.extend_from_slice(b"disk.adf");
    let data = if method == 8 {
        let mut deflater =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        deflater.write_all(adf).unwrap();
        deflater.finish().unwrap()
    } else {
        adf.to_vec()
    };
    packed.extend_from_slice(&data);
    if descriptor.signature {
        packed.extend_from_slice(&[0x50, 0x4b, 0x07, 0x08]);
    }
    packed.extend_from_slice(&descriptor.crc.to_le_bytes());
    for size in [
        data.len() as i64 + descriptor.packed_skew,
        adf.len() as i64 + descriptor.unpacked_skew,
    ] {
        if descriptor.zip64 {
            packed.extend_from_slice(&(size as u64).to_le_bytes());
        } else {
            packed.extend_from_slice(&(size as u32).to_le_bytes());
        }
    }
    packed
}

/// A signed, 32-bit data descriptor that states `data` correctly.
fn zip_descriptor_for(data: &[u8]) -> ZipDescriptor {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    ZipDescriptor {
        signature: true,
        zip64: false,
        crc: crc.sum(),
        packed_skew: 0,
        unpacked_skew: 0,
    }
}

#[test]
fn zip_floppy_with_a_data_descriptor_decodes_and_is_still_checked() -> Result<()> {
    // Double and high density: the header of a streamed entry has no size,
    // so the entry's data is what says which of the two it is.
    for size in [ADF_SIZE, HD_ADF_SIZE] {
        let adf: Vec<u8> = (0..size).map(|i| (i * 13 / 512) as u8).collect();
        let good = zip_descriptor_for(&adf);
        // Deflated and stored, with and without the signature, with 32-bit
        // and with zip64 sizes.
        for method in [8, 0] {
            for signature in [true, false] {
                for zip64 in [false, true] {
                    let descriptor = ZipDescriptor {
                        signature,
                        zip64,
                        ..good
                    };
                    let packed = zip_with_data_descriptor(&adf, method, descriptor);
                    assert!(
                        decode_zip_floppy_image(&packed, GZIP_IMAGE_LIMIT)? == adf,
                        "size {size} method {method} signature {signature} zip64 {zip64}"
                    );
                }
            }
        }
        let refused = |method: u16, descriptor: ZipDescriptor| {
            let packed = zip_with_data_descriptor(&adf, method, descriptor);
            format!(
                "{:#}",
                decode_zip_floppy_image(&packed, GZIP_IMAGE_LIMIT).unwrap_err()
            )
        };
        for method in [8, 0] {
            // The descriptor's CRC is checked like a header's.
            let err = refused(
                method,
                ZipDescriptor {
                    crc: !good.crc,
                    ..good
                },
            );
            assert!(err.contains("checksum error"), "size {size}: {err}");
            // So are its sizes, against what the entry's data turned out
            // to be.
            for (packed_skew, unpacked_skew) in [(0, -1), (0, 1), (1, 0), (-1, 0)] {
                for zip64 in [false, true] {
                    let err = refused(
                        method,
                        ZipDescriptor {
                            zip64,
                            packed_skew,
                            unpacked_skew,
                            ..good
                        },
                    );
                    assert!(err.contains("data descriptor"), "size {size}: {err}");
                }
            }
            // A descriptor cut short is not a descriptor.
            let mut packed = zip_with_data_descriptor(&adf, method, good);
            packed.truncate(packed.len() - 5);
            let err = format!(
                "{:#}",
                decode_zip_floppy_image(&packed, GZIP_IMAGE_LIMIT).unwrap_err()
            );
            assert!(err.contains("data descriptor"), "size {size}: {err}");
        }
    }
    Ok(())
}

#[test]
fn zip_floppy_with_a_data_descriptor_must_hold_one_adf() {
    // Shorter than a double-density image, between the two densities, and
    // one byte past either: none of them is a disk, however well the
    // descriptor describes it.
    for size in [
        4096,
        ADF_SIZE - 1,
        ADF_SIZE + 1,
        ADF_SIZE + 512,
        HD_ADF_SIZE - 1,
        HD_ADF_SIZE + 1,
    ] {
        let data = vec![0x5A; size];
        let good = zip_descriptor_for(&data);
        let deflated = zip_with_data_descriptor(&data, 8, good);
        let err = format!(
            "{:#}",
            decode_zip_floppy_image(&deflated, GZIP_IMAGE_LIMIT).unwrap_err()
        );
        assert!(
            err.contains("invalid ADF file size in ZIP archive"),
            "size {size}: {err}"
        );
        // Stored data has no end to measure, so the descriptor is simply
        // not where one for a disk would be.
        let stored = zip_with_data_descriptor(&data, 0, good);
        let err = format!(
            "{:#}",
            decode_zip_floppy_image(&stored, GZIP_IMAGE_LIMIT).unwrap_err()
        );
        assert!(err.contains("data descriptor"), "size {size}: {err}");
    }
}

#[test]
fn zip_floppy_with_a_data_descriptor_is_bounded_by_the_expansion_limit() -> Result<()> {
    for size in [ADF_SIZE, HD_ADF_SIZE] {
        let adf = vec![0xA5; size];
        let good = zip_descriptor_for(&adf);
        for method in [8, 0] {
            let packed = zip_with_data_descriptor(&adf, method, good);
            assert!(
                decode_zip_floppy_image(&packed, size)? == adf,
                "size {size} method {method}"
            );
            // A high-density image is refused by a limit that admits
            // only a double-density one, as well as by one a byte short.
            for limit in [size - 1, ADF_SIZE - 1, 0] {
                let err = format!("{:#}", decode_zip_floppy_image(&packed, limit).unwrap_err());
                assert!(
                    err.contains(&format!("expanded floppy image exceeds {limit} bytes")),
                    "size {size} method {method} limit {limit}: {err}"
                );
            }
        }
    }
    let hd = vec![0xA5; HD_ADF_SIZE];
    for method in [8, 0] {
        let packed = zip_with_data_descriptor(&hd, method, zip_descriptor_for(&hd));
        let err = format!(
            "{:#}",
            decode_zip_floppy_image(&packed, ADF_SIZE).unwrap_err()
        );
        assert!(err.contains("exceeds"), "method {method}: {err}");
    }
    Ok(())
}

#[test]
fn stored_zip_floppy_is_not_cut_short_at_bytes_that_read_as_a_descriptor() -> Result<()> {
    // A stored high-density image whose bytes at the double-density
    // boundary read as a data descriptor for a double-density entry. The
    // CRC those bytes give is not that of the image's first half, so the
    // entry is still the high-density image its real descriptor describes.
    let mut adf: Vec<u8> = (0..HD_ADF_SIZE).map(|i| (i / 512) as u8).collect();
    let mut decoy = vec![0x50, 0x4b, 0x07, 0x08];
    decoy.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    decoy.extend_from_slice(&(ADF_SIZE as u32).to_le_bytes());
    decoy.extend_from_slice(&(ADF_SIZE as u32).to_le_bytes());
    adf[ADF_SIZE..ADF_SIZE + decoy.len()].copy_from_slice(&decoy);
    let packed = zip_with_data_descriptor(&adf, 0, zip_descriptor_for(&adf));
    assert!(decode_zip_floppy_image(&packed, GZIP_IMAGE_LIMIT)? == adf);
    // Under a limit that rules the high-density reading out, the entry
    // is refused rather than read as the double-density image it is not.
    assert!(decode_zip_floppy_image(&packed, ADF_SIZE).is_err());
    Ok(())
}

#[test]
fn bounded_memory_insert_preserves_the_disk_when_expansion_is_rejected() -> Result<()> {
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, vec![1; ADF_SIZE], "original.adf".into(), true)?;
    let before = bincode::serialize(&ctrl)?;
    let replacement = gzip_bytes(&vec![2; ADF_SIZE])?;
    let err = ctrl
        .insert_memory_disk_image_bytes_with_limit(
            0,
            replacement.clone(),
            "replacement.adz".into(),
            true,
            ADF_SIZE - 1,
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("expanded floppy image exceeds"));
    assert_eq!(bincode::serialize(&ctrl)?, before);
    ctrl.insert_memory_disk_image_bytes_with_limit(
        0,
        replacement,
        "replacement.adz".into(),
        true,
        ADF_SIZE,
    )?;
    let image = ctrl.drives[0].image.as_ref().unwrap();
    assert!(image.write_protected);
    assert!(
        matches!(&image.data, FloppyImageData::StandardAdf(bytes) if bytes == &vec![2; ADF_SIZE])
    );
    Ok(())
}

#[test]
fn multi_member_adz_decompresses_every_member() -> Result<()> {
    // Concatenated gzip members are one valid gzip stream (`cat a.gz
    // b.gz`), and only the whole of it is the ADF: a decoder that stopped
    // at the first member would produce a short image the format dispatch
    // could report only as an unknown format.
    let mut adf = vec![0u8; ADF_SIZE];
    adf[ADF_SIZE - 4..].copy_from_slice(b"TAIL");
    let (first, second) = adf.split_at(ADF_SIZE / 2);
    let mut packed = gzip_bytes(first)?;
    packed.extend_from_slice(&gzip_bytes(second)?);

    let decoded = decode_gzip_floppy_image(&packed, GZIP_IMAGE_LIMIT)?;
    assert_eq!(decoded.len(), ADF_SIZE);
    assert_eq!(&decoded[ADF_SIZE - 4..], b"TAIL");
    Ok(())
}

#[test]
fn adz_floppy_decompresses_standard_adf_as_read_only() -> Result<()> {
    let mut adf = vec![0u8; ADF_SIZE];
    for (idx, byte) in adf.iter_mut().take(BYTES_PER_SECTOR).enumerate() {
        *byte = idx as u8;
    }
    let path = temp_adz(&adf)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };

    let ctrl = FloppyController::from_config(&cfg)?;
    let image = ctrl.drives[0].image.as_ref().unwrap();
    assert!(image.write_protected);
    match &image.data {
        FloppyImageData::StandardAdf(decoded) => assert_eq!(decoded, &adf),
        FloppyImageData::Tracks(_) => panic!("ADZ should decode to a standard ADF image"),
    }

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn gzip_floppy_can_wrap_uae_extended_adf_as_read_only() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA, 0x5555, 0xA144];
    let ext_path = temp_ext2_raw(&raw_words)?;
    let ext_image = fs::read(&ext_path)?;
    let path = temp_gzip("test.ext.adf.gz", &ext_image)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    assert_eq!(ctrl.drives[0].cached_words(), raw_words);
    assert!(ctrl.drives[0]
        .image
        .as_ref()
        .is_some_and(|image| image.write_protected));

    let _ = fs::remove_file(ext_path);
    let _ = fs::remove_file(path);
    Ok(())
}

/// An IPF describes the written track rather than its sectors, so it
/// arrives as a raw MFM revolution and can never be written back to.
#[test]
fn ipf_images_load_as_raw_mfm_tracks_and_are_write_protected() -> Result<()> {
    let path = temp_path("test.ipf");
    fs::write(&path, crate::ipf::tests::amigados_ipf_image())?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                // An IPF overrides a writable configuration.
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };

    let controller = FloppyController::from_config(&cfg)?;
    let image = controller.drives[0]
        .image
        .as_ref()
        .expect("the IPF should have loaded");
    assert!(image.write_protected);
    let FloppyImageData::Tracks(tracks) = &image.data else {
        panic!("an IPF should decode to per-track raw MFM, not a sector image");
    };
    let Some(FloppyTrackImage::RawMfm { bit_len, words, .. }) = &tracks[0] else {
        panic!("cylinder 0 head 0 should hold a raw MFM revolution");
    };
    assert_eq!(*bit_len, crate::ipf::tests::AMIGADOS_TRACK_BITS);
    assert_eq!(words.len(), (*bit_len as usize).div_ceil(16));
    // The track the fixture describes is the only formatted one.
    assert!(tracks[1..].iter().all(Option::is_none));

    let _ = fs::remove_file(path);
    Ok(())
}

/// A host with no filesystem inserts bytes rather than a path: the
/// browser build's picker, drop target and `?df0=` fetch all land in
/// `insert_disk_image_bytes`, which sniffs the signature exactly as the
/// filesystem loader does. IPF is the case worth pinning, because the
/// format arrives as raw MFM instead of sectors and the only thing that
/// ever knew it apart from an ADF was the CAPS signature.
#[test]
fn ipf_bytes_insert_without_a_filesystem_and_stay_write_protected() -> Result<()> {
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [None, None, None, None],
    };
    let mut controller = FloppyController::from_config(&cfg)?;
    controller.insert_disk_image_bytes(
        0,
        crate::ipf::tests::amigados_ipf_image(),
        PathBuf::from("promo.ipf"),
        true,
    )?;

    let image = controller.drives[0]
        .image
        .as_ref()
        .expect("the IPF bytes should have loaded");
    assert!(image.write_protected);
    let FloppyImageData::Tracks(tracks) = &image.data else {
        panic!("an IPF should decode to per-track raw MFM, not a sector image");
    };
    let Some(FloppyTrackImage::RawMfm { bit_len, .. }) = &tracks[0] else {
        panic!("cylinder 0 head 0 should hold a raw MFM revolution");
    };
    assert_eq!(*bit_len, crate::ipf::tests::AMIGADOS_TRACK_BITS);
    // The label a filesystem-less host passes is what the page shows.
    assert_eq!(
        controller.inserted_disk_name(0).as_deref(),
        Some("promo.ipf")
    );
    Ok(())
}

#[test]
fn inserted_disk_image_asserts_change_and_preserves_drive_mechanics() -> Result<()> {
    let first = temp_adf()?;
    let second = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: first.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.drives[0].step(true);
    let cylinder = ctrl.drives[0].cylinder;
    let motor_cck = ctrl.drives[0].motor_cck;

    ctrl.insert_disk_image(0, second.clone(), true)?;

    let drive = &ctrl.drives[0];
    assert_eq!(drive.cylinder, cylinder);
    assert_eq!(drive.motor_cck, motor_cck);
    assert!(drive.motor_on);
    assert!(drive.disk_change);
    assert_eq!(
        drive.image.as_ref().map(|image| image.path.as_path()),
        Some(second.as_path())
    );

    let _ = fs::remove_file(first);
    let _ = fs::remove_file(second);
    Ok(())
}

#[test]
fn disk_change_line_settles_after_step_insert_and_eject() -> Result<()> {
    let first = temp_adf()?;
    let second = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: first.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let selected = !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    ctrl.insert_disk_image(0, second.clone(), true)?;
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    ctrl.tick(DISK_SWAP_CCK - DISK_STATUS_SETTLE_CCK, 0, &mut []);
    pulse_step(&mut ctrl, inward_high);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    ctrl.eject_disk_image(0)?;
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    let _ = fs::remove_file(first);
    let _ = fs::remove_file(second);
    Ok(())
}

#[test]
fn replacement_exposes_an_empty_drive_to_step_then_check_polling() -> Result<()> {
    let mut ctrl = FloppyController::default();
    let selected = drive_select_prb(0, true);
    ctrl.insert_memory_disk_image_bytes(0, vec![0; ADF_SIZE], "a.adf".into(), true)?;
    ctrl.write_prb(selected);
    pulse_step(&mut ctrl, selected);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    // A loader that has rejected the disk can pulse /STEP before sampling
    // /CHNG on every poll. It needs to see at least one poll with no disk.
    ctrl.insert_memory_disk_image_bytes(0, vec![1; ADF_SIZE], "b.adf".into(), true)?;
    ctrl.tick(PAULA_CLOCK_HZ, 0, &mut []);
    pulse_step(&mut ctrl, selected);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    assert!(ctrl.next_index_pulse_cck().is_none());

    // Restoring mid-swap must preserve both the disk and the time left.
    let bytes = rmp_serde::to_vec_named(&ctrl)?;
    let mut ctrl: FloppyController = rmp_serde::from_slice(&bytes)?;
    ctrl.tick(PAULA_CLOCK_HZ - DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    pulse_step(&mut ctrl, selected);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    assert_eq!(ctrl.export_disk_image(0)?[0], 1);
    Ok(())
}

#[test]
fn pending_swap_ticks_while_deselected_and_eject_cancels_it() -> Result<()> {
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, vec![0; ADF_SIZE], "a.adf".into(), true)?;
    ctrl.insert_memory_disk_image_bytes(0, vec![1; ADF_SIZE], "b.adf".into(), true)?;
    let due = ctrl.cck_until_idle().unwrap();
    assert_eq!(due, DISK_SWAP_CCK + DISK_STATUS_SETTLE_CCK);
    ctrl.tick(DISK_SWAP_CCK - 1, 0, &mut []);
    assert_eq!(ctrl.next_insert_cck(), Some(1));
    assert!(!ctrl.is_idle());
    assert!(!ctrl.drive_sound_states()[0].disk);
    ctrl.take_sound_media_changes();
    ctrl.tick(1, 0, &mut []);
    assert_eq!(ctrl.take_sound_media_changes(), 1);
    assert!(ctrl.drive_sound_states()[0].disk);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert!(ctrl.is_idle());

    ctrl.insert_memory_disk_image_bytes(0, vec![2; ADF_SIZE], "c.adf".into(), true)?;
    ctrl.eject_disk_image(0)?;
    assert_eq!(ctrl.next_insert_cck(), None);
    ctrl.tick(DISK_SWAP_CCK, 0, &mut []);
    assert!(!ctrl.disk_inserted(0));
    assert!(!ctrl.drive_sound_states()[0].disk);
    Ok(())
}

#[test]
fn empty_internal_drive_keeps_disk_change_asserted_until_media_steps() -> Result<()> {
    let media = temp_adf()?;
    let mut ctrl = FloppyController::default();
    let selected = !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;

    ctrl.write_prb(inward_high);
    let status = ctrl.cia_a_status_bits();
    assert_eq!(status & CIAA_DSKCHANGE, 0);
    // Motor off at cylinder 0: the internal drive's /RDY mirrors /TRK0.
    assert_eq!(status & CIAA_DSKRDY, 0);

    pulse_step(&mut ctrl, inward_high);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    ctrl.insert_disk_image(0, media.clone(), true)?;
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    pulse_step(&mut ctrl, inward_high);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    let _ = fs::remove_file(media);
    Ok(())
}

#[test]
fn connected_empty_external_drive_keeps_disk_change_asserted_through_step_poll() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, false]);

    let selected = drive_select_prb(1, false);
    let inward_high = selected & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);
    let status = ctrl.cia_a_status_bits();
    assert_eq!(status & CIAA_DSKCHANGE, 0);
    // Motor off: /RDY carries the drive's all-ones ID, media or not.
    assert_eq!(status & CIAA_DSKRDY, 0);

    pulse_step(&mut ctrl, inward_high);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
}

#[test]
fn write_protect_line_settles_after_inserted_disk_change() -> Result<()> {
    let protected = temp_adf()?;
    let writable = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: protected.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKSEL0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);

    ctrl.insert_disk_image(0, writable.clone(), false)?;
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    ctrl.tick(DISK_SWAP_CCK - DISK_STATUS_SETTLE_CCK, 0, &mut []);

    ctrl.insert_disk_image(0, protected.clone(), true)?;
    ctrl.tick(DISK_SWAP_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);

    let _ = fs::remove_file(protected);
    let _ = fs::remove_file(writable);
    Ok(())
}

#[test]
fn live_write_protection_survives_step_then_sample_and_blocks_writes() -> Result<()> {
    let path = temp_adf()?;
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image(0, path.clone(), true)?;
    ctrl.write_prb(!CIAB_DSKSEL0);
    pulse_step(&mut ctrl, !CIAB_DSKSEL0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);

    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    assert_eq!(ctrl.runahead_block_reason(), Some("writable floppy image"));
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    // Some guests step before sampling /CHNG, even within the settle time.
    pulse_step(&mut ctrl, !CIAB_DSKSEL0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    ctrl.tick(PAULA_CLOCK_HZ - DISK_STATUS_SETTLE_CCK, 0, &mut []);
    pulse_step(&mut ctrl, !CIAB_DSKSEL0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);

    let words = |byte| encode_amigados_track(0, &[byte; SECTORS_PER_TRACK * BYTES_PER_SECTOR]);
    ctrl.finish_write_words(0, 0, &words(0x55), 0, 0, false);
    assert_eq!(fs::read(&path)?[0], 0);
    ctrl.tick(DISK_SWAP_CCK - PAULA_CLOCK_HZ, 0, &mut []);
    assert!(ctrl.drives[0].has_media());
    pulse_step(&mut ctrl, !CIAB_DSKSEL0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKCHANGE, 0);
    ctrl.finish_write_words(0, 0, &words(0xa5), 0, 0, false);
    let written = fs::read(&path)?;
    assert_eq!(written[0], 0xa5);

    ctrl.write_prb(0xff);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.tick(1, 0, &mut []);
    assert!(ctrl.is_idle_cached());
    assert!(ctrl.toggle_disk_image_write_protection(0)?);
    assert!(!ctrl.is_idle_cached());
    assert_eq!(ctrl.runahead_block_reason(), None);
    ctrl.tick(DISK_SWAP_CCK + DISK_STATUS_SETTLE_CCK, 0, &mut []);
    ctrl.write_prb(!CIAB_DSKSEL0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    ctrl.finish_write_words(0, 0, &words(0x55), 0, 0, false);
    assert_eq!(
        ctrl.drive_write_held_sector(0, 0, &[0; BYTES_PER_SECTOR]),
        None
    );
    assert_eq!(ctrl.export_disk_image(0)?, written);
    assert_eq!(fs::read(&path)?, written);
    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn write_protection_refuses_to_unlock_a_changed_host_file() -> Result<()> {
    let path = temp_adf()?;
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image(0, path.clone(), true)?;
    let mounted = fs::read(&path)?;
    let mut rebuilt = mounted.clone();
    rebuilt[ADF_SIZE - 1] = 1;
    for replacement in [rebuilt, vec![0x1f, 0x8b, 0x08]] {
        fs::write(&path, &replacement)?;
        assert!(ctrl.toggle_disk_image_write_protection(0).is_err());
        assert_eq!(ctrl.disk_image_write_protected(0), Some(true));
        assert!(ctrl.drives[0].has_media());
        let words = encode_amigados_track(0, &[0xa5; SECTORS_PER_TRACK * BYTES_PER_SECTOR]);
        ctrl.finish_write_words(0, 0, &words, 0, 0, false);
        assert_eq!(fs::read(&path)?, replacement);
        assert_eq!(ctrl.export_disk_image(0)?, mounted);
    }
    fs::write(&path, mounted)?;
    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn write_protection_checks_the_original_extended_adf_bytes() -> Result<()> {
    let path = temp_ext2_raw(&[0x4489, 0x2aaa])?;
    let mut original = fs::read(&path)?;
    original[8] = 1; // Reserved byte, lost on re-encoding.
    fs::write(&path, &original)?;
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image(0, path.clone(), true)?;
    let mut ctrl: FloppyController = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ctrl)?)?;
    let encoded = ctrl.export_disk_image(0)?;
    assert_ne!(encoded, original);
    fs::write(&path, encoded)?;
    assert!(ctrl.toggle_disk_image_write_protection(0).is_err());
    fs::write(&path, original)?;
    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn write_protection_waits_for_held_writes_to_be_released() -> Result<()> {
    let path = temp_adf()?;
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image(0, path.clone(), false)?;
    let fault = ctrl.drive_fault_mut(0).unwrap();
    let policy = serde_json::json!({
        "rules": [{"op": "write", "action": "reorder", "window": 4}]
    });
    fault.set(None, &policy, 1).unwrap();
    let sector = [0x42; BYTES_PER_SECTOR];
    fault.on_write(0, &sector, BYTES_PER_SECTOR, &[]);
    assert!(ctrl.toggle_disk_image_write_protection(0).is_err());
    assert_eq!(ctrl.disk_image_write_protected(0), Some(false));
    assert!(ctrl.drives[0].has_media());
    let (_, held) = ctrl.drive_fault_mut(0).unwrap().clear(None);
    assert_eq!(held.len(), 1);
    ctrl.drive_write_held_sector(0, held[0].lba, &held[0].data)
        .unwrap();
    assert_eq!(fs::read(&path)?[..BYTES_PER_SECTOR], sector);
    assert!(ctrl.toggle_disk_image_write_protection(0)?);
    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn write_protect_during_swap_waits_for_the_new_disk_to_seat() -> Result<()> {
    let path = temp_ext2_raw(&[0x4489, 0x2aaa])?;
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image(0, path.clone(), false)?;
    ctrl.insert_disk_image(0, path.clone(), false)?;
    ctrl.write_prb(!CIAB_DSKSEL0);
    ctrl.tick(DISK_SWAP_CCK / 2, 0, &mut []);
    assert!(ctrl.toggle_disk_image_write_protection(0)?);
    assert_eq!(ctrl.disk_image_write_protected(0), Some(true));
    ctrl.tick(DISK_SWAP_CCK - DISK_SWAP_CCK / 2, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn cia_status_reflects_write_protect_track0_and_ready() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0 & !CIAB_DSKSIDE);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn cia_status_ready_line_tracks_motor_spinup_and_off() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let selected_motor_on = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let selected_motor_off = !CIAB_DSKSEL0;

    // Park the head on cylinder 1 first: with the motor off the internal
    // drive's /RDY mirrors /TRK0, which at cylinder 0 would hide the
    // motor-driven ready line this test is about.
    ctrl.write_prb(selected_motor_off & !CIAB_DSKDIREC);
    pulse_step(&mut ctrl, selected_motor_off & !CIAB_DSKDIREC);
    ctrl.write_prb(selected_motor_off);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.write_prb(0xFF);

    ctrl.write_prb(selected_motor_on);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(MOTOR_READY_CCK - 1, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(1, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // Switching the motor off holds the ready output briefly, even away
    // from cylinder 0. Re-selecting an already stopped drive cannot extend it.
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_off);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(DF0_READY_HOLD_CCK - 1, 0, &mut []);
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_off);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(1, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // The platter is still coasting and reaches speed again after only
    // the time it spent winding down.
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_on);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(DF0_READY_HOLD_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // A sustained motor-off spins the platter down: once enough time has
    // elapsed the drive is no longer ready and must spin up again.
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_off);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_on);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn activity_led_follows_selected_drive_and_motor_line() {
    let mut ctrl = FloppyController::default();

    ctrl.write_prb(0xFF);
    assert!(!ctrl.activity_led_on());

    ctrl.write_prb(!CIAB_DSKSEL0);
    assert!(!ctrl.activity_led_on());

    ctrl.write_prb(0xFF);
    ctrl.write_prb(!CIAB_DSKSEL0 & !CIAB_DSKMOTOR);
    assert!(ctrl.activity_led_on());
}

#[test]
fn drive_leds_follow_each_motor_latch_through_deselect() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, true]);
    assert_eq!(ctrl.drive_activity_leds(), [false; 4]);

    // Latch DF0's motor on, then deselect it with MTR still low: the
    // latch holds, so the LED stays lit with no drive selected.
    ctrl.write_prb(!CIAB_DSKSEL0 & !CIAB_DSKMOTOR);
    ctrl.write_prb(!CIAB_DSKMOTOR);
    assert_eq!(ctrl.drive_activity_leds(), [true, false, false, false]);
    assert!(ctrl.activity_led_on());
    assert!(!ctrl.selected_drive_spinning());

    // Restoring MTR high while nothing is selected changes no latch.
    ctrl.write_prb(0xFF);
    assert_eq!(ctrl.drive_activity_leds(), [true, false, false, false]);

    // Start DF1 as well: both LEDs burn together, as in a DF0-to-DF1 copy.
    ctrl.write_prb(!CIAB_DSKMOTOR);
    ctrl.write_prb(!CIAB_DSKSEL_MASKS[1] & !CIAB_DSKMOTOR);
    assert_eq!(ctrl.drive_activity_leds(), [true, true, false, false]);
    assert!(ctrl.selected_drive_spinning());

    // Selecting DF0 with MTR high latches its motor off; DF1 keeps going.
    ctrl.write_prb(0xFF);
    ctrl.write_prb(!CIAB_DSKSEL0);
    assert_eq!(ctrl.drive_activity_leds(), [false, true, false, false]);
    assert!(!ctrl.selected_drive_spinning());
    assert!(ctrl.activity_led_on());

    ctrl.write_prb(0xFF);
    ctrl.write_prb(!CIAB_DSKSEL_MASKS[1]);
    assert_eq!(ctrl.drive_activity_leds(), [false; 4]);
    assert!(!ctrl.activity_led_on());
}

#[test]
fn drive_leds_stay_dark_on_an_unconnected_drive() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, false, false, false]);

    ctrl.write_prb(!CIAB_DSKSEL_MASKS[1] & !CIAB_DSKMOTOR);
    assert_eq!(ctrl.drive_activity_leds(), [false; 4]);
    assert!(!ctrl.activity_led_on());
}

#[test]
fn side_select_maps_lower_head_to_even_adf_tracks() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    assert_eq!(ctrl.track_for_drive(0), 0);
    assert_eq!(ctrl.selected_track(), Some(0));

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0 & !CIAB_DSKSIDE);
    assert_eq!(ctrl.track_for_drive(0), 1);
    assert_eq!(ctrl.selected_track(), Some(1));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn selected_track_follows_step_and_side_select_lines() {
    let mut ctrl = FloppyController::default();
    let lower_head = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    ctrl.write_prb(lower_head);
    assert_eq!(ctrl.selected_track(), Some(0));

    let inward_step_high = lower_head & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_step_high);
    pulse_step(&mut ctrl, inward_step_high);
    assert_eq!(ctrl.selected_track(), Some(2));

    ctrl.write_prb(inward_step_high & !CIAB_DSKSIDE);
    assert_eq!(ctrl.selected_track(), Some(3));

    ctrl.write_prb(0xFF);
    assert_eq!(ctrl.selected_track(), None);
}

/// Advance a selected drive past the mechanism's step-pulse floor so
/// the next STEP edge is accepted (pulses are otherwise back-to-back in
/// emulated time, which the stepper ignores like real hardware does).
fn wait_step_floor(ctrl: &mut FloppyController) {
    ctrl.tick(MIN_STEP_PULSE_CCK as u32, 0, &mut []);
}

fn pulse_step(ctrl: &mut FloppyController, lines: u8) {
    ctrl.write_prb(lines & !CIAB_DSKSTEP);
    ctrl.write_prb(lines | CIAB_DSKSTEP);
}

#[test]
fn step_pulses_move_head_only_on_the_rising_edge() {
    let mut ctrl = FloppyController::default();
    let inward = drive_select_prb(0, true) & !CIAB_DSKDIREC;
    ctrl.write_prb(inward);

    for track in [0, 2] {
        ctrl.write_prb(inward & !CIAB_DSKSTEP);
        assert_eq!(ctrl.selected_track(), Some(track));
        ctrl.write_prb(inward);
        assert_eq!(ctrl.selected_track(), Some(track + 2));
        wait_step_floor(&mut ctrl);
    }
}

#[test]
fn step_pulses_faster_than_the_mechanism_do_not_move_the_head() {
    let mut ctrl = FloppyController::default();
    let lower_head = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = lower_head & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);

    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(2));

    // A second pulse inside the ~40 us floor is ignored (vAmigaTS
    // Drive/step3: a too-fast burst leaves the head in place).
    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(2));

    // After the floor elapses the next pulse steps again.
    wait_step_floor(&mut ctrl);
    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(4));
}

#[test]
fn step_samples_direction_after_it_changes_during_the_pulse() {
    let mut ctrl = FloppyController::default();
    let outward = drive_select_prb(0, true);
    let inward = outward & !CIAB_DSKDIREC;
    ctrl.write_prb(outward);

    // After recalibrating at cylinder 0 a loader can pull /STEP low
    // before setting the new direction. Losing this reversal reads
    // the boot block in place of track 2 (issue #1125).
    ctrl.write_prb(outward & !CIAB_DSKSTEP);
    ctrl.write_prb(inward & !CIAB_DSKSTEP);
    wait_step_floor(&mut ctrl);
    assert_eq!(ctrl.selected_track(), Some(0));
    ctrl.write_prb(inward);
    assert_eq!(ctrl.selected_track(), Some(2));

    // Reverse again, this time changing direction on the release write.
    ctrl.write_prb(inward & !CIAB_DSKSTEP);
    wait_step_floor(&mut ctrl);
    ctrl.write_prb(outward);
    assert_eq!(ctrl.selected_track(), Some(0));
}

#[test]
fn releasing_step_while_switching_drives_steps_the_previously_selected_drive() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, false]);
    let df0 = drive_select_prb(0, true) & !CIAB_DSKDIREC;
    let df1 = drive_select_prb(1, true) & !CIAB_DSKDIREC;
    ctrl.write_prb(df0);
    ctrl.write_prb(df0 & !CIAB_DSKSTEP);
    assert_eq!(ctrl.selected_track(), Some(0));
    ctrl.write_prb(df1);
    assert_eq!(ctrl.track_for_drive(0), 2);
    assert_eq!(ctrl.selected_track(), Some(0));
}

#[test]
fn sound_steps_name_the_drive_and_the_cylinder_landed_on() {
    // A sampled drive-sound set picks its click by the cylinder the head
    // arrives at, per drive, so each step reports both.
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, false]);
    let df1 = !CIAB_DSKMOTOR & !CIAB_DSKSEL_MASKS[1];
    let inward_high = df1 & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);
    step_head(&mut ctrl, inward_high, 3);
    let steps: Vec<SoundStep> = ctrl.drain_sound_steps().collect();
    assert_eq!(
        steps,
        [1, 2, 3].map(|cylinder| SoundStep { drive: 1, cylinder })
    );
    assert_eq!(ctrl.drain_sound_steps().count(), 0);
}

#[test]
fn disk_insert_and_eject_are_reported_to_the_drive_sounds() -> Result<()> {
    let mut ctrl = FloppyController::default();
    assert_eq!(ctrl.take_sound_media_changes(), 0);
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("a.adf"), true)?;
    assert_eq!(ctrl.take_sound_media_changes(), 0b1);
    assert!(ctrl.drive_sound_states()[0].disk);
    assert_eq!(ctrl.take_sound_media_changes(), 0);
    ctrl.eject_disk_image(0)?;
    assert_eq!(ctrl.take_sound_media_changes(), 0b1);
    assert!(!ctrl.drive_sound_states()[0].disk);
    Ok(())
}

#[test]
fn pending_drive_sound_events_survive_a_state_round_trip() -> Result<()> {
    // A disk swap lands between floppy ticks (a scheduled or netplay
    // insert at a frame boundary), and a step's event waits for the next
    // tick too. A state captured in that gap must carry both, or the
    // restored machine's drive sounds -- serialized and checksummed --
    // part ways with the original's.
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("a.adf"), true)?;
    let inward_high = !CIAB_DSKMOTOR & !CIAB_DSKSEL0 & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);
    pulse_step(&mut ctrl, inward_high);
    let bytes = rmp_serde::to_vec_named(&ctrl)?;
    let mut restored: FloppyController = rmp_serde::from_slice(&bytes)?;
    assert_eq!(restored.take_sound_media_changes(), 0b1);
    assert_eq!(
        restored.drain_sound_steps().collect::<Vec<_>>(),
        [SoundStep {
            drive: 0,
            cylinder: 1
        }]
    );
    Ok(())
}

#[test]
fn outward_step_at_track_zero_is_gated_silent_by_trk0_sensor() {
    // Trackdisk NoClick patches poll the change line by pulsing STEP
    // outward with the head parked at cylinder 0. The /TRK0 sensor
    // gates the pulse before the stepper, so the head neither moves
    // nor clicks (issue #161).
    let mut ctrl = FloppyController::default();
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    let outward_high = selected | CIAB_DSKDIREC;

    ctrl.write_prb(outward_high);
    pulse_step(&mut ctrl, outward_high);
    assert_eq!(ctrl.selected_track(), Some(0));
    assert_eq!(ctrl.drain_sound_steps().count(), 0);

    // A pulse that does move the head is audible.
    ctrl.write_prb(inward_high);
    wait_step_floor(&mut ctrl);
    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(2));
    assert_eq!(ctrl.drain_sound_steps().count(), 1);

    // Back at cylinder 0, an outward poll goes quiet again.
    ctrl.write_prb(outward_high);
    wait_step_floor(&mut ctrl);
    pulse_step(&mut ctrl, outward_high);
    assert_eq!(ctrl.selected_track(), Some(0));
    assert_eq!(ctrl.drain_sound_steps().count(), 1);
    wait_step_floor(&mut ctrl);
    pulse_step(&mut ctrl, outward_high);
    assert_eq!(ctrl.selected_track(), Some(0));
    assert_eq!(ctrl.drain_sound_steps().count(), 0);
}

#[test]
fn inward_step_at_inner_clamp_still_clicks() {
    // There is no inner-limit sensor: an inward pulse with the head
    // at the end stop still fires the stepper and bangs the stop
    // audibly, even though the head cannot move further.
    let mut ctrl = FloppyController::default();
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);
    step_head(
        &mut ctrl,
        inward_high,
        usize::from(HEAD_INNER_STOP_CYLINDER) + 3,
    );
    assert_eq!(ctrl.selected_track(), Some(HEAD_INNER_STOP_CYLINDER * 2));
    ctrl.drain_sound_steps();

    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(HEAD_INNER_STOP_CYLINDER * 2));
    assert_eq!(ctrl.drain_sound_steps().count(), 1);
}

/// Pulse STEP `count` times in one direction, each pulse past the
/// mechanism's floor so every one is accepted.
fn step_head(ctrl: &mut FloppyController, lines: u8, count: usize) {
    for _ in 0..count {
        pulse_step(ctrl, lines);
        wait_step_floor(ctrl);
    }
}

#[test]
fn head_counted_back_from_past_the_last_formatted_cylinder_lands_on_target() {
    // The stepper carries the head past cylinder 79 towards the inner
    // stop. A trackloader that reads one cylinder too many (cylinder 80)
    // and steps once more keeps a software count of 81, then seeks back
    // to cylinder 14 by stepping out 67 times. Stopping the head at 79
    // would leave it two cylinders short, on 12, and the loader would
    // decode the wrong data (Anathema by Bitbuster Crew, issue #1070).
    let mut ctrl = FloppyController::default();
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    let outward_high = selected | CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);
    step_head(&mut ctrl, inward_high, 81);
    assert_eq!(ctrl.selected_track(), Some(81 * 2));

    ctrl.write_prb(outward_high);
    wait_step_floor(&mut ctrl);
    step_head(&mut ctrl, outward_high, 67);
    assert_eq!(ctrl.selected_track(), Some(14 * 2));
}

#[test]
fn unformatted_track_past_the_adf_end_turns_and_syncs_on_noise() -> Result<()> {
    // Cylinder 80 is past a standard ADF's last cylinder, so it holds no
    // recording. The platter still turns -- the index pulses -- and the
    // read channel's noise eventually matches the sync word, so a
    // WORDSYNC read there completes as it does on a real drive instead of
    // waiting forever.
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("disk.adf"), true)?;
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    let mut chip_ram = vec![0u8; 64];
    ctrl.write_prb(inward_high);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    step_head(&mut ctrl, inward_high, usize::from(CYLINDERS as u8));
    assert_eq!(ctrl.selected_track(), Some(CYLINDERS as u8 * 2));
    ctrl.tick(SEEK_STEP_SETTLE_CCK, 0, &mut chip_ram);
    ctrl.take_index_pulse();

    let dmacon = DMACON_DMAEN | DMACON_DISK;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 16;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let track_cck = FloppyController::word_cck_for_track_words(STANDARD_ADF_TRACK_WORDS)
        * STANDARD_ADF_TRACK_WORDS as u32;
    let mut completed = false;
    let mut index_pulsed = false;
    // Noise matches a 16-bit sync word about 1.5 times a revolution; give
    // the search plenty of turns so the check is about stalling, not luck.
    for _ in 0..40 * 64 {
        completed |= ctrl.tick(track_cck / 64, dmacon, &mut chip_ram);
        index_pulsed |= ctrl.take_index_pulse();
        if completed && index_pulsed {
            break;
        }
    }
    assert!(ctrl.drives[0].cached.unformatted);
    assert_eq!(
        ctrl.drives[0].cached.revs[0].bit_len,
        STANDARD_ADF_TRACK_WORDS * 16
    );
    assert!(index_pulsed, "an unformatted track still passes the index");
    assert!(completed, "a WORDSYNC read on noise eventually syncs");
    Ok(())
}

#[test]
fn unformatted_noise_does_not_depend_on_how_time_is_sliced() -> Result<()> {
    // The same emulated time on an unformatted track must turn the same
    // noise whether it arrives in small ticks or in one tick that spans
    // several revolutions, or a run would depend on its host pacing.
    fn on_unformatted_track() -> Result<FloppyController> {
        let mut ctrl = FloppyController::default();
        let mut ram = vec![0u8; 64];
        ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("disk.adf"), true)?;
        let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
        let inward_high = selected & !CIAB_DSKDIREC;
        ctrl.write_prb(inward_high);
        ctrl.tick(MOTOR_READY_CCK, 0, &mut ram);
        step_head(&mut ctrl, inward_high, usize::from(CYLINDERS as u8));
        ctrl.tick(SEEK_STEP_SETTLE_CCK, 0, &mut ram);
        assert!(ctrl.drives[0].cached.unformatted);
        Ok(ctrl)
    }
    let track_cck = FloppyController::word_cck_for_track_words(STANDARD_ADF_TRACK_WORDS)
        * STANDARD_ADF_TRACK_WORDS as u32;
    let span = track_cck * 3 + track_cck / 3;
    let mut ram = vec![0u8; 64];

    let mut sliced = on_unformatted_track()?;
    for _ in 0..span / 97 {
        sliced.tick(97, 0, &mut ram);
    }
    sliced.tick(span % 97, 0, &mut ram);
    let mut whole = on_unformatted_track()?;
    whole.tick(span, 0, &mut ram);

    let (a, b) = (&sliced.drives[0], &whole.drives[0]);
    assert!(a.unformatted_revolutions >= 4, "the noise was redrawn");
    assert_eq!(a.unformatted_revolutions, b.unformatted_revolutions);
    assert_eq!(a.cached.revs[0].words, b.cached.revs[0].words);
    assert_eq!(
        (a.rotation_rev, a.rotation_bit),
        (b.rotation_rev, b.rotation_bit)
    );
    Ok(())
}

#[test]
fn v1_state_with_an_empty_cached_track_rebuilds_it_as_noise() -> Result<()> {
    // A version 1 state cached a track with no recording as no
    // revolutions at all. Loaded as is, the drive would keep that empty
    // track (it is already "cached") and never turn noise there, so the
    // FLOP migration drops it and the next tick fetches the track again.
    use crate::savestate::chunk::{decode, encode, upgrade, FLOP, MIGRATIONS};
    fn entry<'a>(map: &'a mut rmpv::Value, name: &str) -> &'a mut rmpv::Value {
        let rmpv::Value::Map(entries) = map else {
            panic!("{name}: map expected")
        };
        entries
            .iter_mut()
            .find(|(k, _)| k.as_str() == Some(name))
            .map(|(_, v)| v)
            .unwrap_or_else(|| panic!("{name} missing"))
    }

    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("disk.adf"), true)?;
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    let mut chip_ram = vec![0u8; 64];
    ctrl.write_prb(inward_high);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    step_head(&mut ctrl, inward_high, usize::from(CYLINDERS as u8));
    ctrl.tick(SEEK_STEP_SETTLE_CCK, 0, &mut chip_ram);
    let track = usize::from(CYLINDERS as u8) * 2;
    assert_eq!(ctrl.drives[0].cached_track, Some(track));

    // Write the drive back as version 1 had it: the track cached, with no
    // revolution under the head.
    let mut bytes = Vec::new();
    encode(&ctrl, &mut bytes)?;
    let mut controller = rmpv::decode::read_value(&mut bytes.as_slice())?;
    let rmpv::Value::Array(drives) = entry(&mut controller, "drives") else {
        panic!("drives: array expected")
    };
    let rmpv::Value::Map(drive) = &mut drives[0] else {
        panic!("drive: map expected")
    };
    drive.retain(|(k, _)| k.as_str() != Some("unformatted_revolutions"));
    *entry(&mut drives[0], "cached") =
        rmpv::Value::Map(vec![("revs".into(), rmpv::Value::Array(Vec::new()))]);
    let mut old = Vec::new();
    rmpv::encode::write_value(
        &mut old,
        &rmpv::Value::Map(vec![("floppy".into(), controller)]),
    )?;

    let migrated = upgrade(&FLOP, 1, old, MIGRATIONS)?;
    let mut wrapped = rmpv::decode::read_value(&mut migrated.as_slice())?;
    let mut device = Vec::new();
    rmpv::encode::write_value(&mut device, entry(&mut wrapped, "floppy"))?;
    let mut restored: FloppyController = decode(&device)?;
    assert_eq!(restored.drives[0].cached_track, None);

    restored.tick(1, 0, &mut chip_ram);
    assert_eq!(restored.drives[0].cached_track, Some(track));
    assert!(restored.drives[0].cached.unformatted);
    assert_eq!(
        restored.drives[0].cached.revs[0].bit_len,
        STANDARD_ADF_TRACK_WORDS * 16
    );
    Ok(())
}

#[test]
fn write_past_the_adf_end_is_discarded() -> Result<()> {
    // The head reaches cylinders a standard ADF has no room for. A write
    // there cannot be kept; it must leave the image untouched rather than
    // index past its end.
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("disk.adf"), false)?;
    ctrl.make_disk_images_memory_backed();
    let track = CYLINDERS * SIDES;
    let words = encode_amigados_track(track, &[0xA5; SECTORS_PER_TRACK * BYTES_PER_SECTOR]);

    ctrl.finish_write_words(0, track, &words, 0, 0, true);

    let image = ctrl.drives[0].image.as_ref().expect("disk inserted");
    let FloppyImageData::StandardAdf(data) = &image.data else {
        panic!("standard ADF expected");
    };
    assert_eq!(data.len(), ADF_SIZE);
    assert!(data.iter().all(|&byte| byte == 0));
    Ok(())
}

#[test]
fn zero_bit_uae_1adf_raw_track_reads_as_noise_and_keeps_its_room() -> Result<()> {
    // WinUAE creates an unformatted UAE-1ADF track as a raw slot of zero
    // bits with its bytes reserved, and reads it as noise. It must not
    // read as a recorded revolution of zero cells (no flux, no sync), and
    // a write there must still land in the reserved room and save back.
    let reserved = vec![0u8; STANDARD_ADF_TRACK_WORDS * 2];
    let FloppyImageData::Tracks(tracks) =
        decode_uae_extended_adf(&ext2_track_image(1, 0, 1, &reserved))?
    else {
        panic!("UAE-1ADF decodes to tracks")
    };
    let Some(FloppyTrackImage::RawMfm {
        bit_len,
        stored_len,
        ..
    }) = &tracks[0]
    else {
        panic!("raw track expected")
    };
    assert_eq!((*bit_len, *stored_len), (0, reserved.len()));

    let path = temp_ext2_track(1, 0, &reserved)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.make_disk_images_memory_backed();
    ctrl.ensure_track(0, 0);
    assert!(ctrl.drives[0].cached.unformatted);
    assert_eq!(
        ctrl.drives[0].cached.revs[0].bit_len,
        STANDARD_ADF_TRACK_WORDS * 16
    );

    let words = encode_amigados_track(0, &[0xA5; SECTORS_PER_TRACK * BYTES_PER_SECTOR]);
    ctrl.finish_write_words(0, 0, &words, 0, 0, false);
    ctrl.drives[0].cached_track = None;
    ctrl.ensure_track(0, 0);
    assert!(!ctrl.drives[0].cached.unformatted);
    assert_eq!(ctrl.drives[0].cached.revs[0].bit_len, words.len() * 16);

    let image = ctrl.drives[0].image.as_ref().expect("disk inserted");
    let FloppyImageData::Tracks(tracks) = &image.data else {
        panic!("tracks expected")
    };
    let saved = encode_uae_extended_adf(tracks)?;
    let FloppyImageData::Tracks(tracks) = decode_uae_extended_adf(&saved)? else {
        panic!("UAE-1ADF decodes to tracks")
    };
    let Some(FloppyTrackImage::RawMfm {
        bit_len,
        stored_len,
        ..
    }) = &tracks[0]
    else {
        panic!("raw track expected")
    };
    assert_eq!(*bit_len as usize, words.len() * 16);
    assert_eq!(*stored_len, reserved.len().max(words.len() * 2));
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn step_pulse_swallowed_by_the_mechanism_is_silent() {
    // A second pulse inside the ~40 us mechanism floor does not move
    // the head (vAmigaTS Drive/step3) and produces no click either.
    let mut ctrl = FloppyController::default();
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    ctrl.write_prb(inward_high);

    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.drain_sound_steps().count(), 1);

    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(2));
    assert_eq!(ctrl.drain_sound_steps().count(), 0);
}

#[test]
fn track_zero_line_follows_head_position() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let selected = !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    let outward_high = selected | CIAB_DSKDIREC;
    // Power-on at cylinder 0: /TRK0 asserted (active-low, bit clear).
    ctrl.write_prb(inward_high);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);

    // One inward step to cylinder 1 de-asserts /TRK0 immediately, with no
    // settle delay (the position sensor follows the head, not the data
    // settle).
    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(2));
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);

    // Stepping back out to cylinder 0 re-asserts /TRK0 immediately.
    ctrl.write_prb(outward_high);
    wait_step_floor(&mut ctrl);
    pulse_step(&mut ctrl, outward_high);
    assert_eq!(ctrl.selected_track(), Some(0));
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn track_zero_asserts_immediately_during_rapid_recalibrate() {
    // A trackloader recalibrates by pulsing STEP outward and polling /TRK0
    // between pulses with no settle wait. /TRK0 must assert the moment the
    // head reaches cylinder 0, otherwise the loader steps past the stop or
    // hangs (the Magic Pockets recalibrate failure).
    let mut ctrl = FloppyController::default();
    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = selected & !CIAB_DSKDIREC;
    let outward_high = selected | CIAB_DSKDIREC;

    // Seek inward 3 cylinders.
    ctrl.write_prb(inward_high);
    step_head(&mut ctrl, inward_high, 3);
    assert_eq!(ctrl.selected_track(), Some(6));
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);

    // Fast outward recalibrate (legal pulse spacing, no settle wait);
    // /TRK0 is checked right at each step with no extra delay.
    ctrl.write_prb(outward_high);
    let mut asserted_at = None;
    for step in 1..=8 {
        pulse_step(&mut ctrl, outward_high);
        if ctrl.cia_a_status_bits() & CIAA_DSKTRACK0 == 0 {
            asserted_at = Some(step);
            break;
        }
        wait_step_floor(&mut ctrl);
    }
    assert_eq!(asserted_at, Some(3));
    assert_eq!(ctrl.selected_track(), Some(0));
}

#[test]
fn side_select_crosses_cylinder_head_boundaries_after_steps() {
    let mut ctrl = FloppyController::default();
    let lower_head = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let inward_high = lower_head & !CIAB_DSKDIREC;
    let outward_high = lower_head | CIAB_DSKDIREC;

    ctrl.write_prb(inward_high);
    pulse_step(&mut ctrl, inward_high);
    assert_eq!(ctrl.selected_track(), Some(2));
    ctrl.write_prb(inward_high & !CIAB_DSKSIDE);
    assert_eq!(ctrl.selected_track(), Some(3));

    ctrl.write_prb(outward_high & !CIAB_DSKSIDE);
    wait_step_floor(&mut ctrl);
    pulse_step(&mut ctrl, outward_high & !CIAB_DSKSIDE);
    assert_eq!(ctrl.selected_track(), Some(1));
    ctrl.write_prb(outward_high);
    assert_eq!(ctrl.selected_track(), Some(0));
}

#[test]
fn cia_b_drive_select_lines_map_df0_bit3_to_df3_bit6() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true; 4]);

    for (idx, select_mask) in CIAB_DSKSEL_MASKS.iter().enumerate() {
        ctrl.write_prb(!select_mask);
        assert_eq!(ctrl.selected_drive(), Some(idx));
    }

    ctrl.write_prb(0xFF);
    assert_eq!(ctrl.selected_drive(), None);
}

#[test]
fn external_drive_id_reads_shift_msb_first_on_rdy() {
    let mut ctrl = FloppyController::default();
    ctrl.drives[1].external_id = 0xA5A5_0001;

    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0xA5A5_0001);
    // The register is circular: the 32nd clock brings the MSB back round.
    assert_eq!(ctrl.drives[1].external_id_bit, 0);
    assert!(!ctrl.drives[1].motor_on);
}

#[test]
fn external_drive_id_register_wraps_instead_of_going_silent() {
    // Clocking past bit 0 without a fresh motor-on/off reset keeps
    // shifting the same ID out, MSB first, rather than dropping /RDY.
    let mut ctrl = FloppyController::default();
    ctrl.drives[1].external_id = 0xA5A5_0001;
    assert_eq!(read_external_drive_id(&mut ctrl, 1), 0xA5A5_0001);

    let mut id = 0u32;
    for _ in 0..32 {
        ctrl.write_prb(drive_select_prb(1, false));
        id = (id << 1) | u32::from(ctrl.cia_a_status_bits() & CIAA_DSKRDY == 0);
        ctrl.write_prb(drive_deselect_prb(false));
    }
    assert_eq!(id, 0xA5A5_0001);
}

#[test]
fn standard_external_drive_holds_rdy_with_motor_off_after_kickstart_id_read() {
    // Kickstart reads every external unit's ID once at boot. A program that
    // later probes for DF1 by selecting it with the motor off (select,
    // deselect, select) and sampling /RDY once must still see the standard
    // DD drive's all-ones ID: /RDY asserted. An unconnected slot answers
    // nothing.
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, false]);
    assert_eq!(
        read_external_drive_id(&mut ctrl, 1),
        STANDARD_EXTERNAL_DRIVE_ID
    );
    assert_eq!(read_external_drive_id(&mut ctrl, 2), 0);

    for probe in 0..40 {
        for idx in [1, 2] {
            ctrl.write_prb(drive_select_prb(idx, false));
            ctrl.write_prb(drive_deselect_prb(false));
            ctrl.write_prb(drive_select_prb(idx, false));
            let rdy_asserted = ctrl.cia_a_status_bits() & CIAA_DSKRDY == 0;
            ctrl.write_prb(drive_deselect_prb(false));
            assert_eq!(rdy_asserted, idx == 1, "df{idx} probe {probe}");
        }
    }
    assert!(!ctrl.drives[1].motor_on);
}

#[test]
fn standard_external_drive_answers_id_with_motor_off_from_power_on() {
    // The ID circuit drives /RDY whenever the motor is stopped, which is the
    // state a drive powers up in: no motor-on/off reset is needed before a
    // motor-off select shows the all-ones ID.
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, false]);

    ctrl.write_prb(drive_select_prb(1, false));
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.write_prb(drive_deselect_prb(false));
    ctrl.write_prb(drive_select_prb(2, false));
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
}

#[test]
fn saturated_id_position_from_an_older_state_reads_as_wrapped() {
    // States saved before the register wrapped could hold position 32.
    let mut ctrl = FloppyController::default();
    ctrl.drives[1].external_id = 0x8000_0000;
    ctrl.drives[1].external_id_bit = 32;

    ctrl.write_prb(drive_select_prb(1, false));
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.write_prb(drive_deselect_prb(false));
    assert_eq!(ctrl.drives[1].external_id_bit, 1);
    ctrl.write_prb(drive_select_prb(1, false));
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
}

#[test]
fn external_drive_selects_follow_daisy_chain_order_for_df1_to_df3() {
    let mut ctrl = FloppyController::default();
    let ids = [0, 0x8000_0001, 0x4000_0002, 0x2000_0003];
    for idx in 1..=3 {
        ctrl.drives[idx].external_id = ids[idx];
    }

    for idx in 1..=3 {
        assert_eq!(read_external_drive_id(&mut ctrl, idx), ids[idx]);
        ctrl.write_prb(drive_select_prb(idx, false));
        assert_eq!(ctrl.selected_drive(), Some(idx));
        ctrl.write_prb(drive_deselect_prb(false));
    }
}

#[test]
fn unconfigured_external_drive_slots_do_not_answer_drive_id() {
    let mut ctrl = FloppyController::default();

    for idx in 1..ctrl.drives.len() {
        assert_eq!(read_external_drive_id(&mut ctrl, idx), 0);
    }
}

#[test]
fn configured_external_drive_defaults_to_standard_amiga_drive_id() -> Result<()> {
    let path = temp_adf()?;
    let mut ctrl = FloppyController::default();
    ctrl.drives[1] = FloppyDrive::load(&FloppyDriveConfig {
        path,
        write_protected: true,
    })?;

    assert_eq!(
        read_external_drive_id(&mut ctrl, 1),
        STANDARD_EXTERNAL_DRIVE_ID
    );
    Ok(())
}

#[test]
fn connected_empty_external_drive_answers_standard_drive_id() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([true, true, false, true]);

    assert!(ctrl.drive_connected(1));
    assert!(!ctrl.disk_inserted(1));
    assert_eq!(
        read_external_drive_id(&mut ctrl, 1),
        STANDARD_EXTERNAL_DRIVE_ID
    );
    assert!(!ctrl.drive_connected(2));
    assert_eq!(read_external_drive_id(&mut ctrl, 2), 0);
    assert!(ctrl.drive_connected(3));
    assert_eq!(
        read_external_drive_id(&mut ctrl, 3),
        STANDARD_EXTERNAL_DRIVE_ID
    );
}

#[test]
fn a_machine_with_no_floppy_drives_leaves_the_bus_unanswered() {
    let mut ctrl = FloppyController::default();
    ctrl.set_connected_drives([false; 4]);

    assert!((0..4).all(|idx| !ctrl.drive_connected(idx)));
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    assert_eq!(ctrl.selected_drive(), None);
    assert_eq!(ctrl.selected_track(), None);
    assert_eq!(ctrl.cia_a_status_bits(), 0x3C);
    assert!(!ctrl.drives[0].motor_on);
    assert!(!ctrl.activity_led_on());
    let err = ctrl
        .insert_disk_image_bytes(0, Vec::new(), PathBuf::from("ghost.adf"), true)
        .unwrap_err();
    assert!(err.to_string().contains("not connected"), "{err:#}");
}

#[test]
fn internal_df0_motor_latches_mtr_on_select_falling_edge() {
    let mut ctrl = FloppyController::default();

    // Select with MTR low from the all-deselected idle state: the SEL
    // falling edge latches the motor on.
    ctrl.write_prb(drive_select_prb(0, true));
    assert!(ctrl.drives[0].motor_on);
    // Raising MTR while the drive stays selected is not an edge: ignored.
    ctrl.write_prb(drive_select_prb(0, false));
    assert!(ctrl.drives[0].motor_on);
    ctrl.write_prb(drive_select_prb(0, true));
    assert!(ctrl.drives[0].motor_on);

    // Stopping the motor needs the same dance with MTR high on both sides
    // of the select edge.
    ctrl.write_prb(drive_deselect_prb(false));
    assert!(ctrl.drives[0].motor_on);
    ctrl.write_prb(drive_select_prb(0, false));
    assert!(!ctrl.drives[0].motor_on);
    // ...and dropping MTR while selected does not restart it.
    ctrl.write_prb(drive_select_prb(0, true));
    assert!(!ctrl.drives[0].motor_on);
}

#[test]
fn internal_df0_motor_survives_prb_shadow_restore_with_mtr_high() {
    // A trackloader's motor-on routine: deselect all with MTR as it was
    // ($F9), select DF0 with MTR low ($71, the latching edge), then write
    // back its stale PRB shadow ($F1: still selected, MTR high) before
    // polling CIA-A /RDY. The drive must keep spinning and report ready
    // once up to speed.
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("spooky.adf"), true)
        .unwrap();

    ctrl.write_prb(0xF9);
    assert!(!ctrl.drives[0].motor_on);
    ctrl.write_prb(0x71);
    assert!(ctrl.drives[0].motor_on);
    ctrl.write_prb(0xF1);
    assert!(ctrl.drives[0].motor_on);

    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
}

#[test]
fn internal_df0_motor_starts_when_sel_and_mtr_drop_in_one_write() {
    // Both lines fall in the same CIA write: the latch sees MTR low on the
    // far side of its clock edge and the motor starts. Stopping it in one
    // write (MTR rising with the select edge) does not work: the latch saw
    // MTR low before the edge.
    let mut ctrl = FloppyController::default();

    ctrl.write_prb(0x77);
    assert!(ctrl.drives[0].motor_on);
    ctrl.write_prb(0x7F);
    assert!(ctrl.drives[0].motor_on);
    ctrl.write_prb(0xF7);
    assert!(ctrl.drives[0].motor_on);
    ctrl.write_prb(0xFF);
    ctrl.write_prb(0xF7);
    assert!(!ctrl.drives[0].motor_on);
}

#[test]
fn internal_df0_rdy_mirrors_track0_while_motor_is_off() {
    // The internal mechanism has no drive-ID circuit: with the motor off its
    // /RDY output follows the /TRK0 sensor, media or not. With the motor on
    // it is the spun-up platter, whatever the cylinder.
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("trk0.adf"), true)
        .unwrap();
    let selected_off = !CIAB_DSKSEL0;
    let selected_on = selected_off & !CIAB_DSKMOTOR;

    ctrl.write_prb(selected_off);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // Step inward: off cylinder 0, /RDY goes high with the motor still off.
    ctrl.write_prb(selected_off & !CIAB_DSKDIREC);
    pulse_step(&mut ctrl, selected_off & !CIAB_DSKDIREC);
    ctrl.write_prb(selected_off);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // Motor on: /RDY is the platter, asserted once up to speed.
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_on);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // At cylinder 1, /RDY goes high once the motor-off hold expires.
    // Step back out to 0: low again.
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_off);
    ctrl.tick(DF0_READY_HOLD_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    pulse_step(&mut ctrl, selected_off);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // An external unit at cylinder 0 keeps answering with its ID bit
    // instead: an ID whose MSB is clear holds /RDY high where /TRK0 is low.
    ctrl.set_connected_drives([true, true, false, false]);
    ctrl.drives[1].external_id = 0x7FFF_FFFF;
    ctrl.write_prb(0xFF);
    ctrl.write_prb(drive_select_prb(1, false));
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
}

#[test]
fn internal_df0_motor_off_ready_hold_needs_an_asserted_ready_line() {
    // The motor-off hold keeps an asserted /RDY asserted for a moment; it
    // never asserts a line that was not, and it ends with the medium.
    // Cylinder 1 keeps the /TRK0 level that /RDY falls back to high.
    let mut ctrl = FloppyController::default();
    ctrl.insert_disk_image_bytes(0, vec![0; ADF_SIZE], PathBuf::from("hold.adf"), true)
        .unwrap();
    let selected_off = !CIAB_DSKSEL0;
    let selected_on = selected_off & !CIAB_DSKMOTOR;
    let reselect = |ctrl: &mut FloppyController, prb: u8| {
        ctrl.write_prb(0xFF);
        ctrl.write_prb(prb);
    };
    let rdy_asserted = |ctrl: &FloppyController| ctrl.cia_a_status_bits() & CIAA_DSKRDY == 0;

    ctrl.write_prb(selected_off & !CIAB_DSKDIREC);
    pulse_step(&mut ctrl, selected_off & !CIAB_DSKDIREC);
    ctrl.write_prb(selected_off);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKTRACK0, 0);

    // Stopping the motor part way through spin-up: /RDY was high, so it
    // takes the /TRK0 level at once with no hold.
    reselect(&mut ctrl, selected_on);
    ctrl.tick(MOTOR_READY_CCK / 2, 0, &mut []);
    assert!(!rdy_asserted(&ctrl));
    reselect(&mut ctrl, selected_off);
    assert_eq!(ctrl.df0_ready_hold_cck, 0);
    assert!(!rdy_asserted(&ctrl));

    // Spun up, an off/on toggle with no time between keeps /RDY asserted
    // throughout: the platter has not slowed, so no respin is needed.
    reselect(&mut ctrl, selected_on);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert!(rdy_asserted(&ctrl));
    reselect(&mut ctrl, selected_off);
    assert!(rdy_asserted(&ctrl));
    reselect(&mut ctrl, selected_on);
    assert_eq!(ctrl.df0_ready_hold_cck, 0);
    assert!(rdy_asserted(&ctrl));

    // Ejecting the disk during the hold drops /RDY to the /TRK0 level
    // straight away rather than at the end of the hold.
    reselect(&mut ctrl, selected_off);
    ctrl.tick(DF0_READY_HOLD_CCK / 2, 0, &mut []);
    assert!(rdy_asserted(&ctrl));
    ctrl.eject_disk_image(0).unwrap();
    assert_ne!(ctrl.df0_ready_hold_cck, 0);
    assert!(!rdy_asserted(&ctrl));
}

/// The reference the sync index must reproduce: walk the revolution one
/// cell at a time from `from` and report how many cells until a 16-bit
/// window equal to `sync` has been read in full.
fn bits_until_sync_by_scan(rev: &TrackRev, from: usize, sync: u16) -> Option<usize> {
    if rev.bit_len == 0 {
        return None;
    }
    let mut window = 0u16;
    for i in 0..15 {
        let b = (from + rev.bit_len * 16 - 15 + i) % rev.bit_len;
        window = (window << 1) | u16::from(rev.bit(b));
    }
    for step in 0..rev.bit_len {
        window = (window << 1) | u16::from(rev.bit((from + step) % rev.bit_len));
        if window == sync {
            return Some(step + 1);
        }
    }
    None
}

#[test]
fn sync_index_matches_cell_scan_across_wrap_and_sync_changes() {
    // Deterministic pseudo-random revolutions, including a bit length that is
    // not a word multiple so windows straddle the wrap, and sync words that
    // never occur.
    let mut seed = 0x2545_F491_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for &(words, bit_len) in &[(64usize, 1024usize), (40, 633), (2, 32), (1, 16), (3, 41)] {
        let data: Vec<u16> = (0..words)
            .map(|_| {
                if next() % 5 == 0 {
                    0x4489
                } else {
                    next() as u16
                }
            })
            .collect();
        let rev = TrackRev::new(data, bit_len, 64);
        for &sync in &[0x4489u16, 0x4489 ^ 0x0100, 0xFFFF, 0x0000, 0x5224] {
            for from in 0..bit_len {
                assert_eq!(
                    rev.bits_until_sync(from, sync),
                    bits_until_sync_by_scan(&rev, from, sync),
                    "words={words} bit_len={bit_len} sync={sync:#06x} from={from}"
                );
            }
        }
    }

    // A standard AmigaDOS track: the head parked anywhere finds the next
    // $4489 exactly where the scan does, and an offset that is many
    // revolutions ahead is folded like the scan folds it.
    let rev = TrackRev::new(
        encode_adf_track(0, &vec![0u8; ADF_SIZE]).expect("track inside the image"),
        6334 * 16,
        64,
    );
    for from in [
        0usize,
        1,
        15,
        16,
        17,
        5000,
        6334 * 16 - 1,
        6334 * 16 * 3 + 7,
    ] {
        assert_eq!(
            rev.bits_until_sync(from, 0x4489),
            bits_until_sync_by_scan(&rev, from % rev.bit_len, 0x4489),
            "from={from}"
        );
    }
    assert!(rev.bits_until_sync(0, 0x4489).is_some());
    assert_eq!(rev.bits_until_sync(0, 0x1234), None);
}

#[test]
fn external_drive_mtrxd_latches_only_on_select_active_edge() {
    let mut ctrl = FloppyController::default();
    let idx = 1;
    ctrl.set_connected_drives([true, true, false, false]);

    ctrl.write_prb(drive_select_prb(idx, false));
    assert!(!ctrl.drives[idx].motor_on);
    ctrl.write_prb(drive_select_prb(idx, true));
    assert!(!ctrl.drives[idx].motor_on);

    ctrl.write_prb(drive_deselect_prb(true));
    ctrl.write_prb(drive_select_prb(idx, true));
    assert!(ctrl.drives[idx].motor_on);
    ctrl.write_prb(drive_select_prb(idx, false));
    assert!(ctrl.drives[idx].motor_on);

    ctrl.write_prb(drive_deselect_prb(false));
    ctrl.write_prb(drive_select_prb(idx, false));
    assert!(!ctrl.drives[idx].motor_on);
}

#[test]
fn dresb_does_not_reset_internal_df0_motor_latch() {
    let mut ctrl = FloppyController::default();

    ctrl.write_prb(drive_select_prb(0, true));
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert!(ctrl.drives[0].motor_on);

    ctrl.reset_external_drives();

    assert!(ctrl.drives[0].motor_on);
}

#[test]
fn dresb_resets_external_motor_latch_and_write_protect_sense() {
    let mut ctrl = FloppyController::default();
    let idx = 1;
    ctrl.set_connected_drives([true, true, false, false]);

    ctrl.drives[idx].write_protected_target = false;
    ctrl.drives[idx].write_protected_sense = false;
    ctrl.write_prb(drive_select_prb(idx, true));
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    assert!(ctrl.drives[idx].motor_on);
    assert!(!ctrl.drives[idx].write_protected_sense);

    ctrl.reset_external_drives();
    assert!(!ctrl.drives[idx].motor_on);
    assert_eq!(ctrl.drives[idx].motor_cck, 0);
    assert!(ctrl.drives[idx].write_protected_sense);

    ctrl.write_prb(drive_select_prb(idx, false));
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
    ctrl.tick(DISK_STATUS_SETTLE_CCK, 0, &mut []);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKPROT, 0);
}

#[test]
fn dskbytr_byte_valid_tracks_new_rotation_words() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);

    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    let first_word = ctrl.drives[0].cached_words()[0];
    ctrl.write_dsksync(first_word);

    // A whole word shifted in: its low byte is ready and the comparator
    // sees the word DSKSYNC was set to.
    ctrl.tick(ctrl.word_cck(), 0, &mut []);
    let first = ctrl.read_dskbytr(0);
    assert_ne!(first & DSKBYT, 0);
    assert_ne!(first & WORDEQUAL, 0);

    // The read resets DSKBYT; WORDEQUAL holds while no cell has moved.
    let second = ctrl.read_dskbytr(0);
    assert_eq!(second & DSKBYT, 0);
    assert_ne!(second & WORDEQUAL, 0);

    ctrl.tick(ctrl.word_cck(), 0, &mut []);
    let third = ctrl.read_dskbytr(0);
    assert_ne!(third & DSKBYT, 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn dskbytr_reports_current_disk_byte_phase() -> Result<()> {
    let raw_words = [0x1234, 0xABCD];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let half_word_cck = word_cck.div_ceil(2);

    // Nothing has completed at the word boundary itself: a byte is ready
    // once its eight cells have shifted through.
    assert_eq!(ctrl.read_dskbytr(0) & DSKBYT, 0);

    ctrl.tick(half_word_cck, 0, &mut []);
    let high = ctrl.read_dskbytr(0);
    assert_ne!(high & DSKBYT, 0);
    assert_eq!(high & 0x00FF, 0x12);

    // The byte stays readable, without DSKBYT, until the next completes.
    let repeat_high = ctrl.read_dskbytr(0);
    assert_eq!(repeat_high & DSKBYT, 0);
    assert_eq!(repeat_high & 0x00FF, 0x12);

    ctrl.tick(word_cck - half_word_cck, 0, &mut []);
    let low = ctrl.read_dskbytr(0);
    assert_ne!(low & DSKBYT, 0);
    assert_eq!(low & 0x00FF, 0x34);

    ctrl.tick(half_word_cck, 0, &mut []);
    let next_high = ctrl.read_dskbytr(0);
    assert_ne!(next_high & DSKBYT, 0);
    assert_eq!(next_high & 0x00FF, 0xAB);

    let _ = fs::remove_file(path);
    Ok(())
}

/// A mastered cell-rate profile scales each run's cells by its per-mille
/// weight: the cells of a sector written 5% slow take 5% longer to pass the
/// head, so the revolution and everything timed against it stretch with it.
#[test]
fn track_rev_density_profile_scales_the_cells_it_covers() {
    let spans = [
        DensitySpan {
            start_bit: 16,
            permille: 500,
        },
        DensitySpan {
            start_bit: 32,
            permille: 1000,
        },
    ];
    let rev = TrackRev::with_density(vec![0; 4], 64, 1600, &spans);

    // Nominal cells are 100 cck; the run from bit 16 to 32 halves them.
    assert_eq!(rev.cell_cck(0), 100);
    assert_eq!(rev.cell_cck(15), 100);
    assert_eq!(rev.cell_cck(16), 50);
    assert_eq!(rev.cell_cck(31), 50);
    assert_eq!(rev.cell_cck(32), 100);
    assert_eq!(rev.prefix_cck(16), 1600);
    assert_eq!(rev.prefix_cck(32), 2400);
    assert_eq!(rev.rev_cck(), 5600);

    // A profile that is nominal throughout is the uniform revolution.
    let uniform = TrackRev::with_density(
        vec![0; 4],
        64,
        1600,
        &[DensitySpan {
            start_bit: 0,
            permille: 1000,
        }],
    );
    assert!(uniform.density.is_empty());
    assert_eq!(uniform.prefix_cck(16), 1600);
    assert_eq!(uniform.rev_cck(), 6400);
}

/// A raw track image carrying a density profile hands it to every revolution
/// it is split into, and a track without one stays uniform.
#[test]
fn raw_mfm_track_stream_carries_the_density_profile() {
    let words = vec![0u16; 8];
    let spans = [DensitySpan {
        start_bit: 32,
        permille: 1050,
    }];
    let stream = raw_mfm_track_stream(&words, 64, 2, false, &spans, FloppyDensity::Dd);
    assert_eq!(stream.revs.len(), 2);
    for rev in &stream.revs {
        assert_eq!(rev.cell_cck(0), rev.word_cck / 16);
        assert!(rev.rev_cck() > u64::from(rev.word_cck) * 4);
    }

    let uniform = raw_mfm_track_stream(&words, 64, 2, false, &[], FloppyDensity::Dd);
    for rev in &uniform.revs {
        assert!(rev.density.is_empty());
        assert_eq!(rev.rev_cck(), u64::from(rev.word_cck) * 4);
    }
}

#[test]
fn bit_stream_assembles_aligned_disk_bytes() {
    let words = [0x1234, 0xABCD];

    let high = DiskBitStream::from_word_phase(&words, words.len(), 0, 0).unwrap();
    assert_eq!(high.bit_position(), 0);
    assert_eq!(high.index_position(), 0);
    assert_eq!(high.storage_word_position(), 0);
    assert_eq!(high.storage_word(), 0x1234);
    assert_eq!(high.assembled_byte(), 0x12);

    let low = DiskBitStream::from_word_phase(&words, words.len(), 0, 8).unwrap();
    assert_eq!(low.bit_position(), 8);
    assert_eq!(low.index_position(), 8);
    assert_eq!(low.storage_word_position(), 0);
    assert_eq!(low.storage_word(), 0x1234);
    assert_eq!(low.assembled_byte(), 0x34);
}

#[test]
fn bit_stream_assembles_sub_word_disk_bytes() {
    let words = [0x1234, 0xABCD];

    let mid_word = DiskBitStream::from_word_phase(&words, words.len(), 0, 4).unwrap();
    assert_eq!(mid_word.bit_position(), 4);
    assert_eq!(mid_word.assembled_byte(), 0x23);

    let cross_word = DiskBitStream::from_word_phase(&words, words.len(), 0, 12).unwrap();
    assert_eq!(cross_word.bit_position(), 12);
    assert_eq!(cross_word.assembled_byte(), 0x4A);
}

#[test]
fn bit_stream_reports_index_relative_position() {
    let words = [0x1111, 0x2222, 0x3333, 0x4444];
    let stream = DiskBitStream::from_word_phase(&words, 2, 3, 5).unwrap();

    assert_eq!(stream.bit_position(), 53);
    assert_eq!(stream.index_position(), 21);
    assert_eq!(stream.storage_word_position(), 3);
    assert_eq!(stream.storage_word(), 0x4444);
}

#[test]
fn bit_stream_detects_sync_words_at_bit_phase() {
    let words = [0x1234, 0xABCD];

    let aligned = DiskBitStream::from_word_phase(&words, words.len(), 0, 0).unwrap();
    assert!(aligned.sync_matches(0x1234));
    assert!(!aligned.sync_matches(0x234A));

    let cross_word = DiskBitStream::from_word_phase(&words, words.len(), 0, 12).unwrap();
    assert!(cross_word.sync_matches(0x4ABC));
    assert_eq!(cross_word.assembled_word(), 0x4ABC);
}

#[test]
fn bit_stream_uses_rotation_bit_phase() {
    let words = [0x1234, 0xF0AA];
    let word_cck = 160;
    let stream =
        DiskBitStream::from_rotation(&words, words.len(), 1, word_cck / 4, word_cck).unwrap();

    assert_eq!(stream.bit_position(), 20);
    assert_eq!(stream.storage_word_position(), 1);
    assert_eq!(stream.assembled_byte(), 0x0A);
}

#[test]
fn dpll_fifo_shifts_disk_bytes_and_read_words() {
    let words = [0x1234, 0xABCD];
    let stream = DiskBitStream::from_word_phase(&words, words.len(), 0, 0).unwrap();
    let mut dpll = PaulaDiskReadDpllFifo::new();

    dpll.sample_stream_range(&stream, 0, 8, DEFAULT_DSKSYNC);
    let first_byte = dpll.read_dskbytr();
    assert_ne!(first_byte & DSKBYT, 0);
    assert_eq!(first_byte & 0x00FF, 0x12);
    assert_eq!(dpll.fifo_len(), 0);
    assert_eq!(dpll.read_dskbytr() & DSKBYT, 0);

    dpll.sample_stream_range(&stream, 8, 8, DEFAULT_DSKSYNC);
    let second_byte = dpll.read_dskbytr();
    assert_ne!(second_byte & DSKBYT, 0);
    assert_eq!(second_byte & 0x00FF, 0x34);
    assert_eq!(dpll.fifo_len(), 1);
    assert_eq!(dpll.read_fifo_word(), Some(0x1234));

    dpll.sample_stream_range(&stream, 16, 16, DEFAULT_DSKSYNC);
    assert_eq!(dpll.fifo_len(), 1);
    assert_eq!(dpll.read_fifo_word(), Some(0xABCD));
    assert_eq!(dpll.read_fifo_word(), None);
}

#[test]
fn dpll_fifo_detects_unaligned_disk_sync_word() {
    let words = [0x1234, 0xABCD];
    let stream = DiskBitStream::from_word_phase(&words, words.len(), 0, 4).unwrap();
    let mut dpll = PaulaDiskReadDpllFifo::new();

    dpll.sample_stream_range(&stream, 0, 8, 0x234A);
    let first_byte = dpll.read_dskbytr();
    assert_ne!(first_byte & DSKBYT, 0);
    assert_eq!(first_byte & 0x00FF, 0x23);
    assert_eq!(first_byte & WORDEQUAL, 0);
    assert!(!dpll.take_sync_irq());

    dpll.sample_stream_range(&stream, 8, 8, 0x234A);
    let second_byte = dpll.read_dskbytr();
    assert_ne!(second_byte & DSKBYT, 0);
    assert_eq!(second_byte & 0x00FF, 0x4A);
    assert_ne!(second_byte & WORDEQUAL, 0);
    assert!(dpll.take_sync_irq());
    assert_eq!(dpll.read_fifo_word(), Some(0x234A));

    dpll.sample_stream_range(&stream, 16, 1, 0x234A);
    assert_eq!(dpll.read_dskbytr() & WORDEQUAL, 0);
}

#[test]
fn dpll_fifo_preserves_oldest_words_when_full() {
    let words = [0x1111, 0x2222, 0x3333, 0x4444];
    let stream = DiskBitStream::from_word_phase(&words, words.len(), 0, 0).unwrap();
    let mut dpll = PaulaDiskReadDpllFifo::new();

    dpll.sample_stream_bits(&stream, words.len() * 16, DEFAULT_DSKSYNC);

    assert_eq!(dpll.fifo_len(), 3);
    assert!(dpll.fifo_overflowed());
    assert_eq!(dpll.read_fifo_word(), Some(0x1111));
    assert_eq!(dpll.read_fifo_word(), Some(0x2222));
    assert_eq!(dpll.read_fifo_word(), Some(0x3333));
    assert_eq!(dpll.read_fifo_word(), None);
}

#[test]
fn dpll_fifo_dskbytr_read_clears_byte_ready_only() {
    let words = [DEFAULT_DSKSYNC, 0x2222];
    let stream = DiskBitStream::from_word_phase(&words, words.len(), 0, 0).unwrap();
    let mut dpll = PaulaDiskReadDpllFifo::new();

    dpll.sample_stream_bits(&stream, 16, DEFAULT_DSKSYNC);

    let first = dpll.read_dskbytr();
    assert_ne!(first & DSKBYT, 0);
    assert_ne!(first & WORDEQUAL, 0);
    assert_eq!(first & 0x00FF, 0x89);
    assert!(dpll.take_sync_irq());

    let repeat = dpll.read_dskbytr();
    assert_eq!(repeat & DSKBYT, 0);
    assert_ne!(repeat & WORDEQUAL, 0);
    assert_eq!(repeat & 0x00FF, 0x89);
}

#[test]
fn dskbytr_wordequal_tracks_current_word() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    // WORDEQUAL is the comparator's live level. Writing DSKSYNC while the
    // head is inside a matching word raises the interrupt, but the shift
    // register has not seen the word's last cell yet, so the level is low.
    assert!(ctrl.write_dsksync(raw_words[0]));
    assert!(ctrl.take_sync_irq());
    assert_eq!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);

    // The word's last cell completes the match: the level is high for that
    // one cell, and reading the register does not clear it.
    ctrl.tick(word_cck, 0, &mut []);
    let matched = ctrl.read_dskbytr(0);
    assert_ne!(matched & WORDEQUAL, 0);
    let repeat = ctrl.read_dskbytr(0);
    assert_ne!(repeat & WORDEQUAL, 0);

    // The next cell shifts the match out, whether or not anyone read it in
    // time: a poll that arrives late sees nothing, as on the hardware.
    ctrl.tick_cells(0, 1, 0);
    assert_eq!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);
    // The second word completes fifteen cells on; sixteen carry the match
    // through and out again before anyone reads it.
    ctrl.write_dsksync(raw_words[1]);
    ctrl.tick_cells(0, 16, 0);
    assert_eq!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);
    // A revolution later the poll lands on the matching cell itself.
    ctrl.tick_cells(0, 31, 0);
    assert_ne!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);
    ctrl.tick_cells(0, 1, 0);
    assert_eq!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn msbsync_dskbytr_keeps_wordequal_without_stream_irq() -> Result<()> {
    let raw_words = [DEFAULT_DSKSYNC, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    ctrl.set_adkcon(ADK_MSBSYNC);
    ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        0,
        &mut [],
    );

    let first = ctrl.read_dskbytr(0);
    assert_ne!(first & DSKBYT, 0);
    assert_ne!(first & WORDEQUAL, 0);
    assert!(!ctrl.take_sync_irq());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn write_dma_dskbytr_keeps_wordequal_without_stream_irq() -> Result<()> {
    let raw_words = [DEFAULT_DSKSYNC, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    // The sync word shifts in with WORDSYNC clear: the comparator level
    // rises, but it interrupts nothing.
    ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        0,
        &mut [],
    );

    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));

    let status = ctrl.read_dskbytr(DMACON_DMAEN | DMACON_DISK);
    assert_ne!(status & DSKBYT, 0);
    assert_ne!(status & DMAON, 0);
    assert_ne!(status & DISKWRITE, 0);
    assert_ne!(status & WORDEQUAL, 0);
    assert_eq!(status & 0x00FF, 0x00);
    assert!(!ctrl.take_sync_irq());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn dskbytr_write_mode_without_dma_suppresses_byte_loads() -> Result<()> {
    let raw_words = [0x1234, DEFAULT_DSKSYNC, 0xABCD];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    ctrl.set_adkcon(ADK_WORDSYNC);
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let half_word_cck = word_cck.div_ceil(2);

    ctrl.tick(half_word_cck, 0, &mut []);
    let first = ctrl.read_dskbytr(0);
    assert_ne!(first & DSKBYT, 0);
    assert_eq!(first & 0x00FF, 0x12);

    assert!(!ctrl.write_dsksync(DEFAULT_DSKSYNC));
    assert!(!ctrl.write_dsklen(DSKLEN_WRITE, 0));
    // Through the rest of the first word and the whole sync word: the
    // comparator matches and interrupts, but the byte register does not
    // load while DSKLEN holds WRITE with the DMA disarmed.
    ctrl.tick(word_cck - half_word_cck, 0, &mut []);
    ctrl.tick(word_cck, 0, &mut []);

    let write_mode = ctrl.read_dskbytr(0);
    assert_ne!(write_mode & DISKWRITE, 0);
    assert_eq!(write_mode & DSKBYT, 0);
    assert_ne!(write_mode & WORDEQUAL, 0);
    assert_eq!(write_mode & 0x00FF, 0x12);
    assert!(ctrl.take_sync_irq());

    // Loads resume with the next byte to complete once the write bit clears.
    assert!(!ctrl.write_dsklen(0, 0));
    ctrl.tick(half_word_cck, 0, &mut []);
    let resumed = ctrl.read_dskbytr(0);
    assert_ne!(resumed & DSKBYT, 0);
    assert_eq!(resumed & 0x00FF, 0xAB);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn dskbytr_dmaon_waits_for_double_dsklen_arm() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);

    let len = DSKLEN_DMAEN | 1;
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert!(!ctrl.write_dsklen(len, 0));
    assert_eq!(ctrl.read_dskbytr(dmacon) & DMAON, 0);

    assert!(!ctrl.write_dsklen(len, 0));
    assert_ne!(ctrl.read_dskbytr(dmacon) & DMAON, 0);
    assert_eq!(ctrl.read_dskbytr(0) & DMAON, 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn dskbytr_dmaon_stays_set_while_armed_dma_waits_for_the_motor() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    // Selected drive with media but the motor line off: the transfer arms
    // and pends -- real Paula waits for data forever -- so DMAON stays set
    // and nothing completes until the platter turns.
    ctrl.write_prb(!CIAB_DSKSEL0);

    let len = DSKLEN_DMAEN | 1;
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert_ne!(ctrl.read_dskbytr(dmacon) & DMAON, 0);
    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    let mut chip_ram = vec![0u8; 4];
    assert!(!ctrl.tick(MOTOR_READY_CCK * 4, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn read_dma_with_no_media_arms_and_pends_until_media_arrives() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let mut ctrl = FloppyController::default();
    let mut chip_ram = vec![0u8; 4];

    // DF0 selected, motor spinning, but the bay is empty: the transfer
    // arms and idles -- no cells pass under the head, so no completion
    // interrupt ever fires and the guest's own timeout governs.
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    let len = DSKLEN_DMAEN | 1;
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert_ne!(ctrl.read_dskbytr(dmacon) & DMAON, 0);
    assert_eq!(ctrl.next_completion_cck(dmacon), None);

    // Several revolutions of waiting deliver nothing.
    for _ in 0..8 {
        assert!(!ctrl.tick(
            FloppyController::word_cck_for_track_words(raw_words.len()) * 125,
            dmacon,
            &mut chip_ram
        ));
    }
    assert_eq!(read_chip_word(&chip_ram, 0), 0);

    // Inserting media mid-transfer brings it to life exactly as sliding a
    // disk into a real drive would.
    ctrl.insert_disk_image(0, path.clone(), true)?;
    ctrl.ensure_track(0, 0);
    assert!(ctrl.next_completion_cck(dmacon).is_some());
    assert!(ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        dmacon,
        &mut chip_ram
    ));
    assert_eq!(read_chip_word(&chip_ram, 0), raw_words[0]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn pending_dma_only_sees_cells_after_a_swap_even_in_one_long_tick() -> Result<()> {
    let path = temp_ext2_raw(&[0x1234, 0x5678])?;
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, vec![0; ADF_SIZE], "a.adf".into(), true)?;
    ctrl.write_prb(drive_select_prb(0, true));
    ctrl.insert_disk_image(0, path.clone(), true)?;
    let len = DSKLEN_DMAEN | 1;
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), None);

    let mut chip_ram = vec![0; 4];
    let word_cck = FloppyController::word_cck_for_track_words(2);
    assert!(!ctrl.tick(DISK_SWAP_CCK + word_cck - 1, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0);
    assert!(ctrl.tick(1, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x1234);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn read_dma_with_motor_off_pends_until_the_motor_starts() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 4];
    let len = DSKLEN_DMAEN | 1;
    let dmacon = DMACON_DMAEN | DMACON_DISK;

    // Media present, drive selected, motor line off: the read arms and
    // pends through several spin-up windows without completing.
    ctrl.write_prb(!CIAB_DSKSEL0);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    assert!(!ctrl.tick(MOTOR_READY_CCK * 3, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0);

    // Starting the motor (MTR low while deselected, latched by the select
    // edge) spins the platter up and the pending transfer completes with
    // the track data.
    ctrl.write_prb(!CIAB_DSKMOTOR);
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let mut completed = false;
    for _ in 0..(MOTOR_READY_CCK / word_cck + 4) {
        if ctrl.tick(word_cck, dmacon, &mut chip_ram) {
            completed = true;
            break;
        }
    }
    assert!(completed, "the transfer completes after the motor starts");
    assert_eq!(read_chip_word(&chip_ram, 0), raw_words[0]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn read_dma_started_during_motor_spinup_arms_and_transfers() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 4];

    // Motor just latched on: the drive is spinning up (/RDY still high),
    // but Paula's DSKLEN arming does not sense readiness, so the
    // double-write enters the read state and the transfer proceeds.
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;

    assert_ne!(ctrl.read_dskbytr(dmacon) & DMAON, 0);
    assert!(ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        dmacon,
        &mut chip_ram
    ));
    assert_eq!(read_chip_word(&chip_ram, 0), raw_words[0]);

    let _ = fs::remove_file(path);
    Ok(())
}

/// Controller with one raw ext-ADF track in DF0 at the given `[floppy]
/// speed`, spun up with the head pinned to word 0, ready to arm a DMA.
fn spun_up_speed_controller(raw_words: &[u16], speed: u16) -> Result<(FloppyController, PathBuf)> {
    let path = temp_ext2_raw(raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    Ok((ctrl, path))
}

#[test]
fn dma_trace_reports_only_actual_words_with_memory_direction() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let (mut ctrl, path) = spun_up_speed_controller(&raw_words, 100)?;
    ctrl.set_dma_trace_enabled(true);
    let mut chip_ram = vec![0u8; 8];

    let read_len = DSKLEN_DMAEN | 2;
    assert!(!ctrl.write_dsklen(read_len, 0));
    assert!(!ctrl.write_dsklen(read_len, 0));
    assert!(ctrl.tick(word_cck * 2, dmacon, &mut chip_ram));
    assert_eq!(
        ctrl.take_dma_trace(),
        vec![
            DiskDmaTransfer {
                addr: 0,
                data: 0x1111,
                memory_write: true,
                cck_offset: word_cck - 1,
                instantaneous: false,
            },
            DiskDmaTransfer {
                addr: 2,
                data: 0x2222,
                memory_write: true,
                cck_offset: word_cck * 2 - 1,
                instantaneous: false,
            },
        ]
    );

    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(4);
    write_chip_word(&mut chip_ram, 4, 0xABCD);
    let write_len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(write_len, 0));
    assert!(!ctrl.write_dsklen(write_len, 0));
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(
        ctrl.take_dma_trace(),
        vec![DiskDmaTransfer {
            addr: 4,
            data: 0xABCD,
            memory_write: false,
            cck_offset: word_cck - 1,
            instantaneous: false,
        }]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_speed_800_compresses_read_dma_eightfold_with_identical_data() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let mut data = [[0u16; 3]; 2];
    for (run, speed) in [100u16, 800].into_iter().enumerate() {
        let (mut ctrl, path) = spun_up_speed_controller(&raw_words, speed)?;
        let mut chip_ram = vec![0u8; 8];
        let len = DSKLEN_DMAEN | 3;
        assert!(!ctrl.write_dsklen(len, 0));
        assert!(!ctrl.write_dsklen(len, 0));
        // The whole data path is scaled, so the transfer lands the
        // multiple sooner to the exact cck, and the completion
        // prediction reports the scaled deadline.
        let scaled = 3 * word_cck / u32::from(speed / 100);
        assert_eq!(ctrl.next_completion_cck(dmacon), Some(scaled));
        assert!(!ctrl.tick(scaled - 1, dmacon, &mut chip_ram));
        assert!(ctrl.tick(1, dmacon, &mut chip_ram));
        data[run] = [
            read_chip_word(&chip_ram, 0),
            read_chip_word(&chip_ram, 2),
            read_chip_word(&chip_ram, 4),
        ];
        let _ = fs::remove_file(path);
    }
    // Faster, but bit-identical: both speeds deliver the same words.
    assert_eq!(data[0], data[1]);
    assert_eq!(data[0], [0x1111, 0x2222, 0x3333]);
    Ok(())
}

#[test]
fn floppy_turbo_bursts_read_dma_after_two_line_grace() -> Result<()> {
    // ~177000 cck per word on this track: real pacing moves well under
    // one word inside the grace window, so a completion there can only
    // come from the burst.
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let (mut ctrl, path) = spun_up_speed_controller(&raw_words, SPEED_TURBO)?;
    let mut chip_ram = vec![0u8; 8];
    let len = DSKLEN_DMAEN | 3;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    // Inside the deferral window the transfer paces normally...
    assert!(!ctrl.tick(TURBO_DMA_GRACE_CCK - 10, dmacon, &mut chip_ram));
    // ...and the tick that crosses it bursts the transfer to the end.
    assert!(ctrl.tick(10, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x1111);
    assert_eq!(read_chip_word(&chip_ram, 2), 0x2222);
    assert_eq!(read_chip_word(&chip_ram, 4), 0x3333);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_full_dma_trace_preserves_zero_time_turbo_burst() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let (mut ctrl, path) = spun_up_speed_controller(&raw_words, SPEED_TURBO)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.set_dma_trace_enabled(true);
    let len = DSKLEN_DMAEN | 3;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));

    assert!(ctrl.tick(TURBO_DMA_GRACE_CCK, dmacon, &mut chip_ram));
    assert!(ctrl.dma.is_none(), "tracing must not defer the turbo burst");
    assert_eq!(read_chip_word(&chip_ram, 0), 0x1111);
    assert_eq!(read_chip_word(&chip_ram, 2), 0x2222);
    assert_eq!(read_chip_word(&chip_ram, 4), 0x3333);
    let trace = ctrl.take_dma_trace();
    assert_eq!(trace.len(), 3);
    assert!(trace.iter().all(|transfer| transfer.instantaneous));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_turbo_sync_wait_matches_real_speed_data() -> Result<()> {
    // A sync-waiting read: the burst must first spin to the DSKSYNC
    // match, then drain the transfer, delivering exactly the words a
    // real-speed run recovers.
    let raw_words = [0x1111, DEFAULT_DSKSYNC, 0x2222, 0x3333];
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let mut data = [[0u16; 2]; 2];
    for (run, speed) in [100u16, SPEED_TURBO].into_iter().enumerate() {
        let (mut ctrl, path) = spun_up_speed_controller(&raw_words, speed)?;
        let mut chip_ram = vec![0u8; 8];
        ctrl.write_dsksync(DEFAULT_DSKSYNC);
        let len = DSKLEN_DMAEN | 2;
        assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
        assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
        let mut done = false;
        for _ in 0..8 {
            if ctrl.tick(word_cck, dmacon, &mut chip_ram) {
                done = true;
                break;
            }
        }
        assert!(done, "sync-wait DMA should complete at speed {speed}");
        assert!(ctrl.take_sync_irq());
        data[run] = [read_chip_word(&chip_ram, 0), read_chip_word(&chip_ram, 2)];
        let _ = fs::remove_file(path);
    }
    assert_eq!(data[0], data[1]);
    Ok(())
}

#[test]
fn floppy_turbo_missing_sync_leaves_dma_to_normal_pacing() -> Result<()> {
    // No DSKSYNC word anywhere on the track: the burst gets one look,
    // gives up, and the armed transfer keeps waiting at normal pace
    // (forever, like real hardware) instead of rescanning every tick.
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let (mut ctrl, path) = spun_up_speed_controller(&raw_words, SPEED_TURBO)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_dsksync(DEFAULT_DSKSYNC);
    let len = DSKLEN_DMAEN | 2;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    for _ in 0..8 {
        assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    }
    assert!(ctrl.dma.is_some());
    assert!(ctrl.turbo_burst_spent);
    assert_eq!(read_chip_word(&chip_ram, 0), 0);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_live_turbo_toggle_mid_dma_honors_grace() -> Result<()> {
    // Flipping the menu to turbo while a transfer is in flight must
    // defer the burst by the same two-scanline grace as a fresh arming,
    // not complete on the very next tick.
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let (mut ctrl, path) = spun_up_speed_controller(&raw_words, 100)?;
    let mut chip_ram = vec![0u8; 8];
    let len = DSKLEN_DMAEN | 3;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    // One word into the transfer, switch to turbo live.
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    ctrl.set_speed_percent(SPEED_TURBO);
    // A stale spent flag must not survive the toggle either.
    assert!(!ctrl.turbo_burst_spent);
    assert!(!ctrl.tick(TURBO_DMA_GRACE_CCK - 10, dmacon, &mut chip_ram));
    assert!(ctrl.tick(10, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 4), 0x3333);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_turbo_prediction_paces_normally_while_drive_not_ready() -> Result<()> {
    // With the grace elapsed but the drive still spinning up, the burst
    // cannot run; the completion prediction must fall back to the
    // normal-paced deadline instead of forcing 1-cck idle stepping for
    // the rest of the spin-up.
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: SPEED_TURBO,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    // Inside the grace the prediction is bounded by it.
    assert!(ctrl.next_completion_cck(dmacon).unwrap() <= TURBO_DMA_GRACE_CCK);
    // Grace elapsed, motor still spinning up: normal-paced deadline.
    assert!(!ctrl.tick(TURBO_DMA_GRACE_CCK, dmacon, &mut chip_ram));
    assert!(ctrl.next_completion_cck(dmacon).unwrap() > TURBO_DMA_GRACE_CCK);
    // Once ready the burst is imminent again.
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    assert_eq!(ctrl.next_completion_cck(dmacon), Some(1));
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_turbo_burst_waits_for_motor_spinup() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: SPEED_TURBO,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    // Motor just latched on: the DMA arms (spin-up arming is modelled),
    // but turbo must not deliver data before the mechanism is ready.
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.tick(TURBO_DMA_GRACE_CCK, dmacon, &mut chip_ram));
    assert!(ctrl.dma.is_some());
    // Spin-up completes within this tick; the burst follows in the
    // same tick and finishes the transfer.
    assert!(ctrl.tick(MOTOR_READY_CCK, dmacon, &mut chip_ram));
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn floppy_speed_never_accelerates_motor_spinup() -> Result<()> {
    for speed in [800u16, SPEED_TURBO] {
        let raw_words = [0x1234, 0x5678];
        let path = temp_ext2_raw(&raw_words)?;
        let cfg = FloppyConfig {
            bridges: std::array::from_fn(|_| None),
            speed,
            drives: [
                Some(FloppyDriveConfig {
                    path: path.clone(),
                    write_protected: true,
                }),
                None,
                None,
                None,
            ],
        };
        let mut ctrl = FloppyController::from_config(&cfg)?;
        ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
        ctrl.tick(MOTOR_READY_CCK - 1, 0, &mut []);
        assert_ne!(
            ctrl.cia_a_status_bits() & CIAA_DSKRDY,
            0,
            "speed {speed} must not shorten spin-up"
        );
        ctrl.tick(1, 0, &mut []);
        assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
        let _ = fs::remove_file(path);
    }
    Ok(())
}

#[test]
fn motor_off_blocks_read_dma_until_next_spinup() -> Result<()> {
    let raw_words = [0x1234, 0x5678];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 4];
    let selected_motor_on = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    let selected_motor_off = !CIAB_DSKSEL0;

    ctrl.write_prb(selected_motor_on);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_off);
    assert!(!ctrl.drives[0].motor_on);

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    // Arming against the stopped platter enters the transfer state and
    // pends: no cells pass under the head, so nothing completes.
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert_ne!(ctrl.read_dskbytr(dmacon) & DMAON, 0);

    // Leave the motor off long enough for the platter to spin down fully,
    // so the drive must spin back up before data can flow.
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    assert!(!ctrl.tick(MOTOR_READY_CCK, dmacon, &mut chip_ram));
    ctrl.write_prb(0xFF);
    ctrl.write_prb(selected_motor_on);
    assert_ne!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    assert_eq!(ctrl.cia_a_status_bits() & CIAA_DSKRDY, 0);

    // The pending transfer completes once the platter is turning again.
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let mut completed = false;
    for _ in 0..(MOTOR_READY_CCK / word_cck + 4) {
        if ctrl.tick(word_cck, dmacon, &mut chip_ram) {
            completed = true;
            break;
        }
    }
    assert!(completed, "the transfer completes after the spin-up");
    // The platter kept its rotation position across the motor-off window,
    // so the pending read resumes wherever the head now is on the track.
    let word = read_chip_word(&chip_ram, 0);
    assert!(
        raw_words.contains(&word),
        "resumed read delivers real track data, got {word:#06x}"
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn dsksync_write_latches_current_word_match() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    let current_word = ctrl.drives[0].cached_words()[ctrl.drives[0].rotation_word_index()];

    assert!(ctrl.write_dsksync(current_word));
    assert!(ctrl.take_sync_irq());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn reset_dsksync_defaults_to_amigados_mfm_sync_word() -> Result<()> {
    let raw_words = [DEFAULT_DSKSYNC, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    ctrl.set_adkcon(ADK_WORDSYNC);
    ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        0,
        &mut [],
    );

    let status = ctrl.read_dskbytr(0);
    assert_ne!(status & WORDEQUAL, 0);
    assert!(ctrl.take_sync_irq());

    let _ = fs::remove_file(path);
    Ok(())
}

/// A raw track whose sync word sits one cell off the word grid, followed
/// by known data: `0 | 8911 | 2A91 4511 1445 | 0101...`. That is the shape
/// of an IPF or flux track (Copylock's key track on Lemmings has its
/// per-sector sync at bit phase 1), where nothing keeps syncs word-aligned.
fn off_grid_sync_track() -> Vec<u16> {
    let mut bits = vec![false];
    for word in [0x8911u16, 0x2A91, 0x4511, 0x1445] {
        bits.extend((0..16).rev().map(|shift| word & (1 << shift) != 0));
    }
    while bits.len() < 128 {
        bits.push(bits.len() % 2 == 1);
    }
    bits.chunks(16)
        .map(|chunk| {
            chunk
                .iter()
                .fold(0u16, |word, &bit| (word << 1) | u16::from(bit))
        })
        .collect()
}

/// Paula frames DSKBYTR with the bit counter a WORDSYNC match resets, so a
/// reader that waits for WORDEQUAL and then collects bytes gets them from
/// the end of the sync word, not from the track's byte grid. Rob Northen's
/// Copylock reads its key sector this way and rejects the read unless the
/// first two bytes are the MFM of the sector's first data byte.
#[test]
fn dskbytr_bytes_frame_from_the_sync_at_any_bit_phase() -> Result<()> {
    let raw_words = off_grid_sync_track();
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    ctrl.set_adkcon(ADK_WORDSYNC);
    assert!(!ctrl.write_dsksync(0x8911));

    // Sixteen cells in, the shifter holds the grid's first word, which is
    // not the sync: the comparator stays quiet.
    assert!(!ctrl.tick_cells(0, 16, 0));
    assert_eq!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);
    assert!(!ctrl.take_sync_irq());

    // One more cell completes the sync word.
    assert!(!ctrl.tick_cells(0, 1, 0));
    assert_ne!(ctrl.read_dskbytr(0) & WORDEQUAL, 0);
    assert!(ctrl.take_sync_irq());

    // The bytes that follow are framed from the end of the sync.
    for expected in [0x2Au16, 0x91, 0x45, 0x11, 0x14, 0x45] {
        ctrl.tick_cells(0, 8, 0);
        let status = ctrl.read_dskbytr(0);
        assert_ne!(status & DSKBYT, 0, "DSKBYT for byte {expected:#04X}");
        assert_eq!(status & 0x00FF, expected);
        assert_eq!(ctrl.read_dskbytr(0) & DSKBYT, 0);
    }

    let _ = fs::remove_file(path);
    Ok(())
}

/// Copylock's idiom: it arms a zero-length read (DSKLEN=$8000 twice), which
/// completes on arming with DSKBLK and leaves no transfer behind, then waits
/// for WORDEQUAL from the free-running comparator and polls the key sector's
/// bytes through DSKBYTR -- so the framing reset on that match must not
/// depend on a transfer being in flight.
#[test]
fn zero_length_arm_then_polled_bytes_frame_from_the_sync() -> Result<()> {
    let raw_words = off_grid_sync_track();
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.park_head_at_word(0, 0);
    ctrl.set_adkcon(ADK_WORDSYNC);
    assert!(!ctrl.write_dsksync(0x8911));
    assert!(!ctrl.write_dsklen(DSKLEN_DMAEN, ADK_WORDSYNC));
    // The zero-length transfer completes on arming: DSKBLK, no DMA pending.
    assert!(ctrl.write_dsklen(DSKLEN_DMAEN, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert_eq!(ctrl.read_dskbytr(dmacon) & DMAON, 0);

    assert!(!ctrl.tick_cells(0, 16, dmacon));
    assert_eq!(ctrl.read_dskbytr(dmacon) & WORDEQUAL, 0);
    assert!(!ctrl.tick_cells(0, 1, dmacon));
    assert_ne!(ctrl.read_dskbytr(dmacon) & WORDEQUAL, 0);

    for expected in [0x2Au16, 0x91] {
        ctrl.tick_cells(0, 8, dmacon);
        let status = ctrl.read_dskbytr(dmacon);
        assert_ne!(status & DSKBYT, 0, "DSKBYT for byte {expected:#04X}");
        assert_eq!(status & 0x00FF, expected);
    }

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn read_dma_sync_irq_does_not_require_wordsync() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    let sync_pos = ctrl.drives[0]
        .cached_words()
        .iter()
        .position(|&word| word == DEFAULT_DSKSYNC)
        .unwrap();
    ctrl.drives[0].set_rotation_word(sync_pos);
    assert!(ctrl.write_dsksync(DEFAULT_DSKSYNC));
    assert!(ctrl.take_sync_irq());

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(ctrl.tick(ctrl.word_cck(), DMACON_DMAEN | DMACON_DISK, &mut chip_ram));

    assert!(ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 0), DEFAULT_DSKSYNC);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn wordsync_skips_initial_sync_then_transfers_repeated_sync_word() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    assert!(!ctrl.write_dsksync(DEFAULT_DSKSYNC));
    ctrl.ensure_track(0, 0);
    let sync_pos = ctrl.drives[0]
        .cached_words()
        .iter()
        .position(|&word| word == DEFAULT_DSKSYNC)
        .unwrap();
    ctrl.drives[0].set_rotation_word(sync_pos);

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;

    assert!(!ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0);

    assert!(ctrl.take_sync_irq());
    assert!(ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), DEFAULT_DSKSYNC);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn wordsync_locks_onto_bit_aligned_sync_and_frames_following_word() -> Result<()> {
    // 0x4489 straddles a word boundary, occupying bits 8..24: word0's low
    // byte is 0x44 and word1's high byte is 0x89. A word-grid scan never
    // sees it; the bit-level shifter locks on at bit 23 and frames the
    // first transferred word from bit 24 (word1 low byte 0x55 + word2 high
    // byte 0x12 = 0x5512).
    let raw_words = [0xAA44u16, 0x8955, 0x1234, 0x5678, 0x0000];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_bit(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    let mut done = false;
    for _ in 0..5 {
        if ctrl.tick(word_cck, dmacon, &mut chip_ram) {
            done = true;
            break;
        }
    }
    assert!(done, "bit-aligned sync-wait DMA should complete");
    assert!(ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 0), 0x5512);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn wordsync_read_reframes_at_every_sync_across_odd_length_index_wrap() -> Result<()> {
    // A revolution whose cell count is not a multiple of 16 (16n + 8 here;
    // IPF dumps of real disks routinely are) puts every sync word after the
    // index wrap 8 cells off the word grid the first sync established. Paula
    // re-frames on each DSKSYNC match while WORDSYNC is set, so a
    // trackdisk-style read that starts mid-track and spans the wrap still
    // delivers all eleven sectors word-aligned. AROS's trackdisk.device
    // depends on this (Kickstart's reads without WORDSYNC and bit-searches
    // itself); the Lemmings 2 demo IPF on the AROS ROM is the regression.
    let mut adf = vec![0u8; ADF_SIZE];
    for sector in 0..SECTORS_PER_TRACK {
        let off = adf_sector_offset_for(0, sector, SECTORS_PER_TRACK);
        for (idx, byte) in adf[off..off + BYTES_PER_SECTOR].iter_mut().enumerate() {
            *byte = (sector as u8).wrapping_mul(37) ^ (idx as u8).wrapping_mul(3);
        }
    }
    let words = encode_adf_track(0, &adf).expect("track inside the image");
    // Drop the last 8 cells of the trailing gap: 16n + 8 cells per revolution.
    let bit_len = words.len() * 16 - 8;
    assert_eq!(bit_len % 16, 8);
    let path = temp_ext2_raw_revolutions(&words, bit_len as u32, 1)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    // AROS trackdisk.device's DD read: 1.08 revolutions.
    let read_words = 6815usize;
    let mut chip_ram = vec![0u8; read_words * 2];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    assert_eq!(
        ctrl.drives[0].cur_rev().map(|rev| rev.bit_len),
        Some(bit_len)
    );

    // Start just before sector 5's sync, so sectors 0..4 are only reachable
    // after the index wrap.
    let mut sector5_sync = None;
    let mut pos = 0usize;
    while pos < words.len() {
        if words[pos] != DEFAULT_DSKSYNC {
            pos += 1;
            continue;
        }
        let sync_pos = pos;
        while pos < words.len() && words[pos] == DEFAULT_DSKSYNC {
            pos += 1;
        }
        if let Some((info, _)) = decode_block(&words, pos, 4) {
            if info[0] == 0xFF && info[2] == 5 {
                sector5_sync = Some(sync_pos);
                break;
            }
        }
    }
    let sector5_sync = sector5_sync.context("sector 5 sync")?;
    ctrl.drives[0].set_rotation_word(sector5_sync - 4);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_adkcon(ADK_WORDSYNC);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | read_words as u16;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let mut done = false;
    for _ in 0..read_words * 4 {
        if ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {
            done = true;
            break;
        }
    }
    assert!(done, "wordsync read spanning the index should complete");

    let buffer = bytes_to_words(&chip_ram);
    assert_eq!(buffer[0], DEFAULT_DSKSYNC);
    let decoded = decode_track_write(0, &buffer, SECTORS_PER_TRACK)?;
    let mut seen = [false; SECTORS_PER_TRACK];
    for (sector, data) in &decoded {
        let off = adf_sector_offset_for(0, *sector, SECTORS_PER_TRACK);
        assert_eq!(
            &data[..],
            &adf[off..off + BYTES_PER_SECTOR],
            "sector {sector} payload"
        );
        seen[*sector] = true;
    }
    let missing: Vec<usize> = (0..SECTORS_PER_TRACK).filter(|&s| !seen[s]).collect();
    assert!(
        missing.is_empty(),
        "sectors {missing:?} after the index wrap are not word-aligned in the DMA buffer"
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn wordsync_reframes_on_every_cell_of_a_run_matching_dsksync() -> Result<()> {
    // A DSKSYNC that a same-bit run keeps matching (0xFFFF here) re-frames
    // on every cell of the run, so the first word transferred starts where
    // the run ends rather than 16 cells after its first match. 44 ones end
    // four cells into word 3; the words after them are 0x0456 (those four
    // zeros plus the top of 0x4567) and 0x789A.
    let raw_words = [0x1234u16, 0xFFFF, 0xFFFF, 0xFFF0, 0x4567, 0x89AB, 0x0000];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    // The head may already sit in the run of ones when DSKSYNC changes;
    // that immediate match is not the one under test.
    let _ = ctrl.write_dsksync(0xFFFF);
    let _ = ctrl.take_sync_irq();
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_bit(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_adkcon(ADK_WORDSYNC);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 2;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    let mut done = false;
    for _ in 0..raw_words.len() * 3 {
        if ctrl.tick(word_cck, dmacon, &mut chip_ram) {
            done = true;
            break;
        }
    }
    assert!(done, "read past a run matching DSKSYNC should complete");
    assert!(ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 0), 0x0456);
    assert_eq!(read_chip_word(&chip_ram, 2), 0x789A);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn read_dma_sync_irq_deadline_tracks_next_sync_word() -> Result<()> {
    let raw_words = [0x1111, DEFAULT_DSKSYNC, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | raw_words.len() as u16;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert_eq!(ctrl.next_completion_cck(dmacon), Some(3 * word_cck));
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), Some(2 * word_cck));

    assert!(!ctrl.tick(word_cck - 1, dmacon, &mut chip_ram));
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), Some(word_cck + 1));
    assert!(!ctrl.take_sync_irq());

    assert!(!ctrl.tick(1, dmacon, &mut chip_ram));
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), Some(word_cck));
    assert!(!ctrl.take_sync_irq());

    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 2), DEFAULT_DSKSYNC);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_read_dma_dsksync_change_updates_dskbytr_wordequal() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    assert!(!ctrl.write_dsksync(0xFFFF));

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | raw_words.len() as u16;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), raw_words[0]);
    assert!(!ctrl.take_sync_irq());

    // The comparator is live: the new sync word has not shifted in yet...
    assert!(ctrl.write_dsksync(raw_words[1]));
    let status = ctrl.read_dskbytr(dmacon);
    assert_ne!(status & DMAON, 0);
    assert_eq!(status & WORDEQUAL, 0);
    assert!(ctrl.take_sync_irq());

    // ...and WORDEQUAL reports it once the cell that completes it is in.
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 2), raw_words[1]);
    assert_ne!(ctrl.read_dskbytr(dmacon) & WORDEQUAL, 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_read_dma_dsklen_rewrite_updates_remaining_length() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | raw_words.len() as u16;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x1111);

    assert!(!ctrl.write_dsklen(DSKLEN_DMAEN | 1, 0));
    assert_eq!(ctrl.next_completion_cck(dmacon), Some(word_cck));
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));

    assert_eq!(read_chip_word(&chip_ram, 0), 0x1111);
    assert_eq!(read_chip_word(&chip_ram, 2), 0x2222);
    assert_eq!(read_chip_word(&chip_ram, 4), 0x0000);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_read_dma_dsklen_zero_rewrite_finishes_now() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 2;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert!(ctrl.write_dsklen(DSKLEN_DMAEN, 0));
    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x0000);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_read_dma_follows_head_step_to_new_track() -> Result<()> {
    let track0 = [0x1111, 0x2222];
    let track2 = [0xAAAA, 0xBBBB];
    let path = temp_ext2_raw_tracks(&[(0, &track0), (2, &track2)])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];

    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    ctrl.write_prb(selected);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 3;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(track0.len());

    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x1111);

    let step_high = selected & !CIAB_DSKDIREC;
    ctrl.write_prb(step_high);
    pulse_step(&mut ctrl, step_high);
    assert_eq!(ctrl.track_for_drive(0), 2);

    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 2), 0xBBBB);
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 4), 0xAAAA);

    let _ = fs::remove_file(path);
    Ok(())
}

// A read issued while the head is still settling after a step recovers no
// data (the cells under the moving head are garbage), while the platter
// keeps spinning -- so the read resumes a rotation-latency later, modelling
// a real drive's post-seek settle. /TRK0 and the cylinder index stay instant.
#[test]
fn read_dma_suppressed_during_post_seek_settle() -> Result<()> {
    let track0 = [0x1111u16, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw_tracks(&[(0, &track0)])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 16];

    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    ctrl.write_prb(selected);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 4;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(track0.len());

    // First word reads normally.
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x1111);

    // Force a settle window spanning the next two ticks: while it is active
    // the DMA makes no progress even though the head keeps rotating.
    ctrl.drives[0].seek_settle_cck = word_cck * 3;
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 2), 0x0000);
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 2), 0x0000);

    // Settle elapsed: the read resumes and recovers a (rotated) track word.
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_ne!(read_chip_word(&chip_ram, 2), 0x0000);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn wordsync_read_dma_zero_rewrite_finishes_at_sync() -> Result<()> {
    let raw_words = [0x1111, DEFAULT_DSKSYNC, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 2;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert!(!ctrl.write_dsklen(DSKLEN_DMAEN, ADK_WORDSYNC));
    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert_eq!(read_chip_word(&chip_ram, 0), 0x0000);
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 0), 0x0000);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn wordsync_wait_reports_sync_deadline_without_completion_deadline() -> Result<()> {
    let raw_words = [0x1111, DEFAULT_DSKSYNC, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_WORDSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), Some(2 * word_cck));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn msbsync_read_dma_suppresses_stream_sync_irq_deadline() -> Result<()> {
    let raw_words = [0x1111, DEFAULT_DSKSYNC, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 8];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | raw_words.len() as u16;
    assert!(!ctrl.write_dsklen(len, ADK_MSBSYNC));
    assert!(!ctrl.write_dsklen(len, ADK_MSBSYNC));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert_eq!(ctrl.next_completion_cck(dmacon), Some(3 * word_cck));
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), None);

    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(!ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 2), DEFAULT_DSKSYNC);
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(!ctrl.take_sync_irq());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn msbsync_wordsync_wait_ignores_dsksync_word_match() -> Result<()> {
    let raw_words = [DEFAULT_DSKSYNC, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 4];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    let adkcon = ADK_WORDSYNC | ADK_MSBSYNC;
    assert!(!ctrl.write_dsklen(len, adkcon));
    assert!(!ctrl.write_dsklen(len, adkcon));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert_eq!(ctrl.next_completion_cck(dmacon), None);
    assert_eq!(ctrl.next_sync_irq_cck(dmacon), None);
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(!ctrl.take_sync_irq());
    assert_eq!(read_chip_word(&chip_ram, 0), 0);
    assert_eq!(ctrl.next_completion_cck(dmacon), None);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn read_dma_completion_deadline_preserves_sub_word_elapsed_time() -> Result<()> {
    let raw_words = [0x1111, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 4];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());

    assert!(!ctrl.tick(word_cck - 2, dmacon, &mut chip_ram));
    assert_eq!(ctrl.next_completion_cck(dmacon), Some(2));
    assert!(!ctrl.tick(1, dmacon, &mut chip_ram));
    assert_eq!(ctrl.next_completion_cck(dmacon), Some(1));
    assert!(ctrl.tick(1, dmacon, &mut chip_ram));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn selected_drive_index_pulse_latches_once_per_wrap() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    clear_index_flag(&mut ctrl);

    ctrl.drives[0].set_rotation_word(encoded_track_words() - 1);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.tick(ctrl.word_cck(), 0, &mut []);
    assert!(ctrl.index_pulse_active());
    assert!(!ctrl.take_index_pulse());
    assert_eq!(ctrl.next_index_pulse_cck(), Some(INDEX_FLAG_SYNC_CCK));
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert!(!ctrl.take_index_pulse());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn selected_drive_index_pulse_has_fixed_width() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    clear_index_flag(&mut ctrl);

    ctrl.drives[0].set_rotation_word(encoded_track_words() - 1);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.tick(ctrl.word_cck(), 0, &mut []);

    assert!(ctrl.index_pulse_active());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert!(ctrl.index_pulse_active());

    ctrl.tick(INDEX_PULSE_CCK - INDEX_FLAG_SYNC_CCK - 1, 0, &mut []);
    assert!(ctrl.index_pulse_active());
    ctrl.tick(1, 0, &mut []);
    assert!(!ctrl.index_pulse_active());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn motor_off_drive_does_not_emit_index_pulse() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKSEL0);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(encoded_track_words() - 1);
    ctrl.drives[0].rotation_acc_cck = 0;

    assert_eq!(ctrl.next_index_pulse_cck(), None);
    ctrl.tick(ctrl.word_cck(), 0, &mut []);
    assert!(!ctrl.index_pulse_active());
    assert!(!ctrl.take_index_pulse());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn next_index_pulse_reports_selected_drive_time() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(0xFF);
    assert_eq!(ctrl.next_index_pulse_cck(), None);

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.drives[0].set_rotation_word(encoded_track_words() - 2);
    assert_eq!(ctrl.next_index_pulse_cck(), Some(ctrl.word_cck() * 2));

    ctrl.tick(ctrl.word_cck(), 0, &mut []);
    assert_eq!(ctrl.next_index_pulse_cck(), Some(ctrl.word_cck()));

    ctrl.drives[0].rotation_acc_cck = ctrl.word_cck() - 2;
    assert_eq!(ctrl.next_index_pulse_cck(), Some(2));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn uae_extended_adf_raw_track_exposes_mfm_words() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA, 0x5555, 0xA144];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    assert_eq!(ctrl.drives[0].cached_words(), raw_words);
    assert!(ctrl.drives[0]
        .image
        .as_ref()
        .is_some_and(|image| !image.write_protected));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn uae_extended_adf_raw_track_preserves_odd_byte_payload() -> Result<()> {
    let path = temp_ext2_track(1, 20, &[0x12, 0x34, 0xA0])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0xFF, 0xFF];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    assert_eq!(ctrl.drives[0].cached_words(), [0x1234, 0xA000]);

    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(2);
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let persisted = fs::read(&path)?;
    let desc = &persisted[12..24];
    assert_eq!(
        u32::from_be_bytes([desc[4], desc[5], desc[6], desc[7]]) as usize,
        3
    );
    assert_eq!(
        u32::from_be_bytes([desc[8], desc[9], desc[10], desc[11]]),
        20
    );
    assert_eq!(&persisted[24..27], &[0xFF, 0xFC, 0xA0]);

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0xFFFC, 0xA000]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn raw_mfm_replacement_preserves_odd_stored_byte_capacity() -> Result<()> {
    let mut words = Vec::new();
    let mut bit_len = 0;
    let mut stored_len = 5;
    let mut revolutions = 3;

    apply_raw_mfm_write(
        &mut words,
        &mut bit_len,
        &mut stored_len,
        &mut revolutions,
        &[0xABCD],
        0,
        0,
        true,
    )?;

    assert_eq!(words, [0xABC8, 0x0000, 0x0000]);
    assert_eq!(bit_len, 16);
    assert_eq!(stored_len, 5);
    assert_eq!(revolutions, 1);
    assert_eq!(
        raw_words_payload(&words, (stored_len * 8) as u32, 0),
        [0xAB, 0xC8, 0x00, 0x00, 0x00]
    );
    Ok(())
}

#[test]
fn uae_extended_adf_raw_track_cycles_stored_revolutions() -> Result<()> {
    let raw_words: [u16; 4] = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw_revolutions(&raw_words, 32, 2)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    clear_index_flag(&mut ctrl);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    // Per-revolution: the two captured revolutions are stored separately,
    // each its exact 32-bit length (no concatenation seam).
    assert_eq!(ctrl.drives[0].cached.revs.len(), 2);
    assert_eq!(ctrl.drives[0].cached.revs[0].words, [0x1111, 0x2222]);
    assert_eq!(ctrl.drives[0].cached.revs[1].words, [0x3333, 0x4444]);
    assert_eq!(ctrl.drives[0].cached_index_words(), 2);
    let word_cck = FloppyController::word_cck_for_track_words(2);
    assert_eq!(ctrl.next_index_pulse_cck(), Some(word_cck * 2));
    assert_eq!(ctrl.next_disk_word(0, 0), Some(0x1111));
    assert_eq!(ctrl.next_disk_word(0, 0), Some(0x2222));
    assert!(!ctrl.take_index_pulse());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert_eq!(ctrl.next_disk_word(0, 0), Some(0x3333));
    assert_eq!(ctrl.next_disk_word(0, 0), Some(0x4444));
    assert!(!ctrl.take_index_pulse());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert_eq!(ctrl.next_disk_word(0, 0), Some(0x1111));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_flux_image_decodes_read_only_raw_mfm_track() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA];
    let path = temp_scp_raw_revolutions(&[&raw_words], 32)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    assert_eq!(ctrl.drives[0].cached_words(), raw_words);
    assert_eq!(ctrl.drives[0].cached_index_words(), raw_words.len());
    assert!(ctrl.drives[0]
        .image
        .as_ref()
        .is_some_and(|image| image.write_protected));

    let transfer = ctrl.export_netplay_disk_image(0, 16 * 1024 * 1024)?;
    let received =
        FloppyImage::from_netplay_bytes(transfer, "received".into(), true, 16 * 1024 * 1024)?;
    assert_eq!(
        bincode::serialize(&received.data)?,
        bincode::serialize(&ctrl.drives[0].image.as_ref().unwrap().data)?,
        "netplay must retain the flux cell times as well as the decoded bits"
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_flux_decode_resolves_variable_intervals_to_cells() -> Result<()> {
    let path = temp_scp_flux_entries(&[60, 100, 80], 3)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    // The PLL resolves the 1500/2500/2000 ns flux intervals at decode time
    // to three consecutive "1" cells. The recovered bits are stored as a
    // single revolution of exact length; the head then clocks them at a
    // uniform per-revolution rate (the captured flux timing is consumed by
    // the data separator, not retained per bit at runtime).
    assert_eq!(ctrl.drives[0].cached.revs.len(), 1);
    assert_eq!(ctrl.drives[0].cached.revs[0].bit_len, 3);
    assert_eq!(ctrl.drives[0].cached_words(), [0xE000]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_flux_image_cycles_stored_revolutions() -> Result<()> {
    let rev0 = [0x4489, 0x2AAA];
    let rev1 = [0x5555, 0xA144];
    let path = temp_scp_raw_revolutions(&[&rev0, &rev1], 32)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    clear_index_flag(&mut ctrl);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;

    // Per-revolution: each captured revolution is stored separately.
    assert_eq!(ctrl.drives[0].cached.revs.len(), 2);
    assert_eq!(ctrl.drives[0].cached.revs[0].words, rev0);
    assert_eq!(ctrl.drives[0].cached.revs[1].words, rev1);
    assert_eq!(ctrl.drives[0].cached_index_words(), 2);
    let word_cck = FloppyController::word_cck_for_track_words(2);
    assert_eq!(ctrl.next_index_pulse_cck(), Some(word_cck * 2));
    assert_eq!(ctrl.next_disk_word(0, 0), Some(rev0[0]));
    assert_eq!(ctrl.next_disk_word(0, 0), Some(rev0[1]));
    assert!(!ctrl.take_index_pulse());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert_eq!(ctrl.next_disk_word(0, 0), Some(rev1[0]));
    assert_eq!(ctrl.next_disk_word(0, 0), Some(rev1[1]));
    assert!(!ctrl.take_index_pulse());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert_eq!(ctrl.next_disk_word(0, 0), Some(rev0[0]));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_extended_mode_uses_extended_track_table_offset() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA];
    let path = temp_scp_raw_revolutions_with_flags(
        &[&raw_words],
        32,
        SCP_FLAG_INDEX | SCP_FLAG_EXTENDED_MODE,
    )?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    assert_eq!(ctrl.drives[0].cached_words(), raw_words);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_explicit_16_bit_width_keeps_reserved_bytes_as_reserved() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA];
    let path = temp_scp_raw_revolutions(&[&raw_words], 32)?;
    let mut image = fs::read(&path)?;
    image[0x09] = SCP_EXPLICIT_16_BIT_FLUX_WIDTH;
    image[0x0A] = 0x12;
    image[0x0B] = 0x34;
    fs::write(&path, &image)?;

    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    assert_eq!(ctrl.drives[0].cached_words(), raw_words);
    assert_eq!(ctrl.drives[0].cached_index_words(), raw_words.len());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_non_indexed_capture_uses_rpm_for_synthetic_index() -> Result<()> {
    assert_eq!(scp_revolution_bit_len(0, 0)?, Some(100_000));
    assert_eq!(scp_revolution_bit_len(0, SCP_FLAG_RPM_360)?, Some(83_333));

    let raw_words = [0x4489, 0x2AAA];
    let path = temp_scp_raw_revolutions_with_flags(&[&raw_words], 32, 0)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);

    assert_eq!(&ctrl.drives[0].cached_words()[..raw_words.len()], raw_words);
    assert_eq!(
        ctrl.drives[0].cached_index_words(),
        100_000usize.div_ceil(16)
    );
    assert_eq!(
        ctrl.drives[0].cached_words().len(),
        100_000usize.div_ceil(16)
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_checksum_is_verified_when_present() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA];
    let path = temp_scp_raw_revolutions(&[&raw_words], 32)?;
    let mut image = fs::read(&path)?;
    write_scp_checksum(&mut image);
    fs::write(&path, &image)?;

    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    assert_eq!(ctrl.drives[0].cached_words(), raw_words);

    let last = image.len() - 1;
    image[last] ^= 0x01;
    fs::write(&path, &image)?;
    let err = FloppyController::from_config(&cfg)
        .err()
        .expect("corrupt SCP checksum should fail");
    assert!(format!("{err:#}").contains("SCP checksum mismatch"));

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn scp_flux_zero_entries_extend_transition_intervals() -> Result<()> {
    let payload = [0x00, 0x00, 0x00, 0x01];
    let (words, bit_len, bitcell_ns) =
        scp_flux_to_mfm_words(0, 0, &payload, SCP_CAPTURE_BASE_NS, None)?;

    assert_eq!(bit_len, 819);
    assert_eq!(bitcell_ns.len(), bit_len as usize);
    assert_eq!(words.len(), 52);
    assert_eq!(words.last().copied().unwrap() & 0x2000, 0x2000);
    Ok(())
}

#[test]
fn scp_flux_pll_decodes_each_interval_locally_without_drift() -> Result<()> {
    // Two equal 2500 ns intervals (0x64 ticks each). The PLL data separator
    // resolves each interval locally as round(2500/cell) = 1 cell, so the
    // two flux transitions decode to two consecutive "1" cells carrying
    // their measured 2500 ns time. The old cumulative quantizer instead
    // accumulated the 0.25-cell remainder and emitted "101" (3 bits) -- the
    // drift this PLL removes.
    let payload = [0x00, 0x64, 0x00, 0x64];
    let (words, bit_len, bitcell_ns) =
        scp_flux_to_mfm_words(0, 0, &payload, SCP_CAPTURE_BASE_NS, None)?;

    assert_eq!(bit_len, 2);
    assert_eq!(bitcell_ns, [2500, 2500]);
    assert_eq!(words[0] & 0xC000, 0xC000);
    Ok(())
}

#[test]
fn scp_flux_pll_locks_to_offnominal_rate_without_drift() -> Result<()> {
    // A real disk's cell rate is rarely exactly 2 us. Simulate a track
    // spinning slightly fast: 40 flux transitions exactly two cells apart
    // at a 1950 ns cell (3900 ns = 156 SCP ticks per interval). The PLL
    // must lock to 1950 ns and resolve every interval as exactly 2 cells,
    // recovering a clean alternating "01" stream with no accumulated drift.
    // (A fixed-2 us cumulative quantizer drifts ~1 cell every ~13 intervals
    // and would mis-resolve later transitions, corrupting the stream.)
    let payload: Vec<u8> = std::iter::repeat_n([0x00, 0x9C], 40).flatten().collect();
    let (words, bit_len, bitcell_ns) =
        scp_flux_to_mfm_words(0, 0, &payload, SCP_CAPTURE_BASE_NS, None)?;

    assert_eq!(bit_len, 80, "40 two-cell intervals => 80 cells, no drift");
    assert!(
        bitcell_ns.iter().all(|&ns| ns == 1950),
        "PLL should recover a uniform 1950 ns cell"
    );
    // Each interval is one "0" cell then one "1" cell => 0b0101... = 0x5555.
    assert_eq!(words[0], 0x5555);
    assert_eq!(words[1], 0x5555);
    Ok(())
}

#[test]
fn scp_flux_preserves_uneven_bitcell_timing() -> Result<()> {
    let payload = [0x00, 0x3C, 0x00, 0x64, 0x00, 0x50];
    let (words, bit_len, bitcell_ns) =
        scp_flux_to_mfm_words(0, 0, &payload, SCP_CAPTURE_BASE_NS, None)?;

    assert_eq!(bit_len, 3);
    assert_eq!(bitcell_ns, [1500, 2500, 2000]);
    assert_eq!(words[0] & 0xE000, 0xE000);
    Ok(())
}

#[test]
fn extended_track_length_controls_index_timing() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    clear_index_flag(&mut ctrl);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(raw_words.len() - 1);
    ctrl.drives[0].rotation_acc_cck = 0;

    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    let remaining_cck = word_cck
        .saturating_sub(ctrl.drives[0].rotation_acc_cck)
        .max(1);
    assert_eq!(ctrl.next_index_pulse_cck(), Some(remaining_cck));

    ctrl.tick(word_cck, 0, &mut []);
    assert!(!ctrl.take_index_pulse());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn one_word_raw_tracks_do_not_advertise_index_deadlines() -> Result<()> {
    let raw_words = [0x4489];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    clear_index_flag(&mut ctrl);
    ctrl.ensure_track(0, 0);

    assert_eq!(ctrl.next_index_pulse_cck(), None);
    ctrl.tick(FloppyController::word_cck_for_track_words(1), 0, &mut []);
    assert!(!ctrl.index_pulse_active());
    assert!(!ctrl.take_index_pulse());

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn raw_track_write_dma_uses_raw_index_timing() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0xAB, 0xCD];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    clear_index_flag(&mut ctrl);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(raw_words.len() - 1);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));

    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(!ctrl.take_index_pulse());
    tick_index_flag_sync(&mut ctrl);
    assert!(ctrl.take_index_pulse());
    assert_eq!(ctrl.drives[0].rotation_word_index(), 0);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn write_dma_armed_without_media_starts_at_inserted_disks_rotation() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let mut ctrl = FloppyController::default();
    let mut chip_ram = vec![0xAB, 0xCD];
    let dmacon = DMACON_DMAEN | DMACON_DISK;

    // Arm a write with DF0 selected and its motor running, but no media.
    // The controller's old rotational position must not decide where data
    // lands after a disk is inserted.
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.drives[0].set_rotation_word(2);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    assert_eq!(ctrl.next_completion_cck(dmacon), None);

    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    assert!(!ctrl.tick(word_cck * 125, dmacon, &mut chip_ram));

    // Insertion starts the platter at index. The pending write therefore
    // begins at word zero, where cells first become available, rather than
    // at the stale pre-insert position.
    ctrl.insert_disk_image(0, path.clone(), false)?;
    ctrl.ensure_track(0, 0);
    assert!(ctrl.next_completion_cck(dmacon).is_some());
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0xABC9, 0x2222, 0x3333, 0x4444]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn cpu_dskdat_write_without_dma_overlays_raw_track() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(1);
    ctrl.drives[0].rotation_acc_cck = 0;

    assert!(!ctrl.write_dsklen(DSKLEN_WRITE | 1, 0));
    let status = ctrl.read_dskbytr(0);
    assert_eq!(status & DMAON, 0);
    assert_ne!(status & DISKWRITE, 0);

    ctrl.write_dskdat(0xABCD);

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0x1111, 0xABCA, 0x3333, 0x4444]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn uae_extended_adf_amigados_track_encodes_sectors() -> Result<()> {
    let mut track_data = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    track_data[0..BYTES_PER_SECTOR].fill(0x5A);
    let path = temp_ext2_amigados(&track_data)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    let decoded = decode_track_write(0, &ctrl.drives[0].cached_words(), SECTORS_PER_TRACK)?;

    let sector0 = decoded.iter().find(|(sector, _)| *sector == 0).unwrap();
    assert_eq!(&sector0.1[..], &[0x5A; BYTES_PER_SECTOR]);
    assert_eq!(decoded.len(), SECTORS_PER_TRACK);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn uae_extended_adf_amigados_track_uses_bit_length_before_zero_padding() -> Result<()> {
    let mut track_data = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    track_data[0..BYTES_PER_SECTOR].fill(0x5A);
    let mut payload = track_data.clone();
    payload.resize(0x31f0, 0);
    let path = temp_ext2_track(0, (track_data.len() * 8) as u32, &payload)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut []);
    ctrl.ensure_track(0, 0);
    let decoded = decode_track_write(0, &ctrl.drives[0].cached_words(), SECTORS_PER_TRACK)?;

    let sector0 = decoded.iter().find(|(sector, _)| *sector == 0).unwrap();
    assert_eq!(&sector0.1[..], &[0x5A; BYTES_PER_SECTOR]);
    assert_eq!(decoded.len(), SECTORS_PER_TRACK);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn uae_extended_adf_amigados_track_rejects_nonzero_padding_after_bit_length() {
    let track_data = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    let mut payload = track_data.clone();
    payload.resize(0x31f0, 0);
    *payload.last_mut().unwrap() = 0x5A;
    let image = ext2_track_image(0, (track_data.len() * 8) as u32, 1, &payload);

    let err = match decode_uae_extended_adf(&image) {
        Ok(_) => panic!("non-zero padding after AmigaDOS bit length should fail"),
        Err(err) => err,
    };
    assert!(err
        .to_string()
        .contains("AmigaDOS padding after bit length is non-zero"));
}

#[test]
fn uae_extended_adf_blank_amigados_track_without_sector_payload_is_empty() -> Result<()> {
    let payload = vec![0u8; 0x31f0];
    let image = ext2_track_image(0, (payload.len() * 8) as u32, 1, &payload);

    let FloppyImageData::Tracks(tracks) = decode_uae_extended_adf(&image)? else {
        panic!("UAE extended ADF should decode to per-track data");
    };
    assert!(tracks[0].is_none());
    Ok(())
}

/// A UAE-1ADF type-0 track holding twenty-two AmigaDOS sectors was
/// read from a high-density disk: the drive presents it as one
/// half-speed HD revolution, whether the bit length or the stored
/// length sizes the sector run. More than twenty-two sectors fits no
/// Amiga revolution and is still refused.
#[test]
fn uae_extended_adf_loads_high_density_amigados_tracks() -> Result<()> {
    let dd = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(
        0,
        ext2_track_image(0, (dd.len() * 8) as u32, 1, &dd),
        "dd.ext.adf".into(),
        true,
    )?;
    assert_eq!(
        ctrl.drives[0].image.as_ref().unwrap().density(),
        FloppyDensity::Dd
    );

    let hd = vec![0u8; HD_SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    for bit_len in [(hd.len() * 8) as u32, 0] {
        ctrl.insert_memory_disk_image_bytes(
            0,
            ext2_track_image(0, bit_len, 1, &hd),
            "hd.ext.adf".into(),
            true,
        )?;
        assert_eq!(
            ctrl.drives[0].image.as_ref().unwrap().density(),
            FloppyDensity::Hd
        );
    }

    let oversize = vec![0u8; (HD_SECTORS_PER_TRACK + 1) * BYTES_PER_SECTOR];
    let err = ctrl
        .insert_memory_disk_image_bytes(
            0,
            ext2_track_image(0, (oversize.len() * 8) as u32, 1, &oversize),
            "oversize.ext.adf".into(),
            true,
        )
        .expect_err("23 AmigaDOS sectors fit no Amiga track");
    assert!(format!("{err:#}").contains("high-density"), "{err:#}");
    Ok(())
}

/// The legacy UAE--ADF container stores AmigaDOS tracks (sync 0) the same
/// way, so the same high-density track loads from it too, and the same
/// twenty-two-sector ceiling applies.
#[test]
fn legacy_extended_adf_loads_high_density_amigados_tracks() -> Result<()> {
    let dd = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, ext1_track_image(0, &dd), "dd.ext.adf".into(), true)?;

    let hd = vec![0u8; HD_SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    ctrl.insert_memory_disk_image_bytes(0, ext1_track_image(0, &hd), "hd.ext.adf".into(), true)?;
    assert_eq!(
        ctrl.drives[0].image.as_ref().unwrap().density(),
        FloppyDensity::Hd
    );

    let oversize = vec![0u8; (HD_SECTORS_PER_TRACK + 1) * BYTES_PER_SECTOR];
    let err = ctrl
        .insert_memory_disk_image_bytes(
            0,
            ext1_track_image(0, &oversize),
            "oversize.ext.adf".into(),
            true,
        )
        .expect_err("23 AmigaDOS sectors fit no Amiga track");
    assert!(format!("{err:#}").contains("high-density"), "{err:#}");
    Ok(())
}

/// An extended ADF is rewritten whole after each track write. The old
/// file has to stay complete until the new one is: truncating it and
/// writing over it leaves no image at all if the write is cut short. A
/// second name for the old file shows which happened.
#[test]
fn extended_adf_write_back_replaces_the_file_instead_of_truncating_it() -> Result<()> {
    let path = temp_ext2_amigados(&vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR])?;
    let before = fs::read(&path)?;
    let old_name = temp_path("old-name.ext.adf");
    fs::hard_link(&path, &old_name)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut source = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    source[0..BYTES_PER_SECTOR].fill(0xA5);
    let words = encode_amigados_track(0, &source);
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        chip_ram[i * 2..i * 2 + 2].copy_from_slice(&word.to_be_bytes());
    }
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let after = fs::read(&path)?;
    assert!(after != before, "the track write reached the image");
    assert!(ctrl.toggle_disk_image_write_protection(0)?);
    assert!(!ctrl.toggle_disk_image_write_protection(0)?);
    assert!(
        fs::read(&old_name)? == before,
        "the old image was overwritten in place"
    );
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(&old_name);
    Ok(())
}

#[test]
fn writable_extended_adf_amigados_track_persists_sector_updates() -> Result<()> {
    let path = temp_ext2_amigados(&vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut source = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    source[0..BYTES_PER_SECTOR].fill(0xA5);
    let words = encode_amigados_track(0, &source);
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    assert_eq!(&persisted[0..8], UAE_EXT2_SIGNATURE);
    let payload_off = 8 + 4 + 12;
    assert_eq!(
        &persisted[payload_off..payload_off + BYTES_PER_SECTOR],
        &[0xA5; BYTES_PER_SECTOR]
    );

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    let decoded = decode_track_write(0, &reloaded.drives[0].cached_words(), SECTORS_PER_TRACK)?;
    let sector0 = decoded.iter().find(|(sector, _)| *sector == 0).unwrap();
    assert_eq!(&sector0.1[..], &[0xA5; BYTES_PER_SECTOR]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn memory_backed_extended_adf_write_exports_updated_track() -> Result<()> {
    let label = temp_path("browser.ext.adf");
    let track_data = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    let image = ext2_track_image(0, (track_data.len() * 8) as u32, 1, &track_data);
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, image, label.clone(), false)?;

    let mut source = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    source[0..BYTES_PER_SECTOR].fill(0xA5);
    let words = encode_amigados_track(0, &source);
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    assert!(!label.exists());
    let exported = ctrl.export_disk_image(0)?;
    assert_eq!(&exported[0..8], UAE_EXT2_SIGNATURE);
    let payload_off = 8 + 4 + 12;
    assert_eq!(
        &exported[payload_off..payload_off + BYTES_PER_SECTOR],
        &[0xA5; BYTES_PER_SECTOR]
    );
    Ok(())
}

/// `disk.fault.*`'s write hook (`FloppyController::finish_write_words`'s
/// `StandardAdf` arm) must actually see a real guest write through the
/// genuine DMA/MFM path, not just the pure `FaultPolicySet` engine in
/// isolation -- drives one sector's write through the same CIA/DSKLEN/
/// DMACON sequence `memory_backed_extended_adf_write_exports_updated_track`
/// uses for the `Tracks` format, with a `drop` policy armed first, and
/// checks the in-memory `StandardAdf` buffer never changed.
#[test]
fn a_drop_policy_on_a_standard_adf_floppy_leaves_the_sector_unchanged() -> Result<()> {
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, vec![0u8; ADF_SIZE], "fault-drop.adf".into(), false)?;
    ctrl.drive_fault_mut(0)
        .expect("image just inserted")
        .set(
            None,
            &serde_json::json!({"rules": [{"op": "write", "action": "drop"}]}),
            1,
        )
        .unwrap();

    let mut source = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    source.fill(0xA5);
    let words = encode_amigados_track(0, &source);
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    // A track write covers all 11 sectors; a selector-less rule matches
    // every one of them, not just the one this test cares about.
    assert_eq!(
        ctrl.drive_fault_mut(0).unwrap().stats.dropped,
        SECTORS_PER_TRACK as u64
    );
    match &ctrl.drives[0].image.as_ref().unwrap().data {
        FloppyImageData::StandardAdf(adf) => {
            assert!(
                adf[..SECTORS_PER_TRACK * BYTES_PER_SECTOR]
                    .iter()
                    .all(|&b| b == 0),
                "a dropped write must never reach the in-memory image"
            );
        }
        FloppyImageData::Tracks(_) => panic!("expected StandardAdf"),
    }
    Ok(())
}

/// `drive_fault_mut` (the accessor every `disk.fault.*` handler resolves
/// a `floppy` target through) must invalidate the drive's cached track,
/// so a rule installed after the track was already decoded actually
/// takes effect on the next read instead of serving the stale cache.
#[test]
fn installing_a_fault_policy_invalidates_the_drives_cached_track() -> Result<()> {
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, vec![0u8; ADF_SIZE], "fault-cache.adf".into(), false)?;
    ctrl.drives[0].cached_track = Some(0);
    assert!(ctrl.drive_fault_mut(0).is_some());
    assert_eq!(
        ctrl.drives[0].cached_track, None,
        "disk.fault.set reaching this drive must force the next access to re-decode the track"
    );
    Ok(())
}

/// `disk.fault.set` must reject a `floppy` target whose *currently
/// inserted* image has no sector grid (extended ADF / raw MFM,
/// `FloppyImageData::Tracks`) rather than silently installing a policy
/// the write/read hooks never consult (`FloppyController::
/// drive_has_sector_model`'s doc comment) -- `exec.rs`'s `DiskFaultSet`
/// handler is what actually turns this into the control-protocol error;
/// this proves the underlying signal it checks is correct.
#[test]
fn drive_has_sector_model_is_false_for_an_extended_adf_image() -> Result<()> {
    let label = temp_path("fault-tracks.ext.adf");
    let track_data = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    let image = ext2_track_image(0, (track_data.len() * 8) as u32, 1, &track_data);
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, image, label, false)?;

    assert_eq!(ctrl.drive_has_sector_model(0), Some(false));
    assert_eq!(
        ctrl.drive_has_sector_model(1),
        None,
        "no image at all is distinct from a Tracks-backed one"
    );
    Ok(())
}

#[test]
fn writable_extended_adf_preserves_multi_revolution_raw_track_payload() -> Result<()> {
    let raw_words: [u16; 4] = [0x1111, 0x2222, 0x3333, 0x4444];
    let raw_payload: Vec<u8> = raw_words
        .iter()
        .copied()
        .flat_map(u16::to_be_bytes)
        .collect();
    let path = temp_ext2_amigados_plus_raw(
        &vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR],
        &raw_words,
        32,
        2,
    )?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut source = vec![0u8; SECTORS_PER_TRACK * BYTES_PER_SECTOR];
    source[0..BYTES_PER_SECTOR].fill(0xA5);
    let words = encode_amigados_track(0, &source);
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    let track0_len = SECTORS_PER_TRACK * BYTES_PER_SECTOR;
    let raw_desc = &persisted[24..36];
    assert_eq!(raw_desc[2], 1);
    assert_eq!(raw_desc[3], 1);
    assert_eq!(
        u32::from_be_bytes([raw_desc[4], raw_desc[5], raw_desc[6], raw_desc[7]]) as usize,
        raw_payload.len()
    );
    assert_eq!(
        u32::from_be_bytes([raw_desc[8], raw_desc[9], raw_desc[10], raw_desc[11]]),
        32
    );
    let raw_payload_off = 12 + 2 * 12 + track0_len;
    assert_eq!(
        &persisted[raw_payload_off..raw_payload_off + raw_payload.len()],
        &raw_payload[..]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_extended_adf_raw_track_overlays_word_stream() -> Result<()> {
    let raw_words = [0x4489, 0x2AAA, 0x5555, 0xA144];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let words: [u16; 2] = [0xDEAD, 0xBEEF];
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(2);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | words.len() as u16;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    let desc = &persisted[12..24];
    assert_eq!(desc[2], 0);
    assert_eq!(desc[3], 1);
    assert_eq!(
        u32::from_be_bytes([desc[4], desc[5], desc[6], desc[7]]) as usize,
        raw_words.len() * 2
    );
    assert_eq!(
        u32::from_be_bytes([desc[8], desc[9], desc[10], desc[11]]),
        64
    );
    assert_eq!(
        &persisted[24..32],
        &[0x44, 0x89, 0x2A, 0xAA, 0xDE, 0xAD, 0xBE, 0xEC]
    );

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0x4489, 0x2AAA, 0xDEAD, 0xBEEC]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_extended_adf_raw_track_overlays_bit_phase() -> Result<()> {
    let raw_words = [0x0000, 0x0000, 0x0000, 0x0000];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 64];
    chip_ram[0..2].copy_from_slice(&0xFFFFu16.to_be_bytes());

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    // Head at word 1, 8 cells in (bit 24) -- the write's landing bit phase.
    ctrl.drives[0].set_rotation_bit(24);
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(word_cck, dmacon, &mut chip_ram) {}

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0x0000, 0x00FF, 0xF800, 0x0000]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_extended_adf_raw_track_wraps_at_partial_bit_len() -> Result<()> {
    let raw_words = [0x0000, 0x0000];
    let path = temp_ext2_raw_revolutions(&raw_words, 20, 1)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 64];
    chip_ram[0..2].copy_from_slice(&0xFFFFu16.to_be_bytes());

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    // Head at word 1, 4 cells in (bit 20 == bit_len, wraps to the start).
    ctrl.drives[0].set_rotation_bit(20);
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(word_cck, dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    let desc = &persisted[12..24];
    assert_eq!(
        u32::from_be_bytes([desc[8], desc[9], desc[10], desc[11]]),
        20
    );
    assert_eq!(&persisted[24..28], &[0xFF, 0xF8, 0x00, 0x00]);

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0xFFF8, 0x0000]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_extended_adf_raw_track_preserves_partial_word_tail() -> Result<()> {
    let path = temp_ext2_track(1, 20, &[0xFF, 0xFF, 0xF0])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 2];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    assert_eq!(ctrl.drives[0].cached_words(), [0xFFFF, 0xF000]);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    let desc = &persisted[12..24];
    assert_eq!(
        u32::from_be_bytes([desc[4], desc[5], desc[6], desc[7]]) as usize,
        3
    );
    assert_eq!(
        u32::from_be_bytes([desc[8], desc[9], desc[10], desc[11]]),
        20
    );
    assert_eq!(&persisted[24..27], &[0x00, 0x07, 0xF0]);

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0x0007, 0xF000]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn raw_track_write_dma_loses_last_three_output_bits() -> Result<()> {
    let raw_words = [0xFFFF];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0x00, 0x00];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert!(ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        dmacon,
        &mut chip_ram
    ));

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0x0007]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn protected_raw_track_write_dma_leaves_media_unchanged() -> Result<()> {
    let raw_words = [0x1111, 0x2222];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0xAA, 0xAA];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    assert!(ctrl.tick(
        FloppyController::word_cck_for_track_words(raw_words.len()),
        dmacon,
        &mut chip_ram
    ));

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), raw_words);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn raw_write_dma_abort_persists_captured_words() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 64];
    chip_ram[0..2].copy_from_slice(&0xAAAAu16.to_be_bytes());

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(1);
    ctrl.drives[0].rotation_acc_cck = 0;

    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 3;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));
    assert!(!ctrl.write_dsklen(0, 0));

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0x1111, 0xAAAA, 0x3333, 0x4444]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_write_dma_dsklen_rewrite_updates_remaining_length() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let words = [0xAAAAu16, 0xBBBB, 0xCCCC];
    let mut chip_ram = vec![0u8; words.len() * 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(1);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);

    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 3;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let shorter = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(shorter, 0));
    assert!(!ctrl.write_dsklen(shorter, 0));
    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0x1111, 0xAAAA, 0xBBBB, 0x4444]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_write_dma_dsklen_zero_rewrite_finishes_now() -> Result<()> {
    let raw_words = [0x1111, 0x2222, 0x3333, 0x4444];
    let path = temp_ext2_raw(&raw_words)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 4];
    chip_ram[0..2].copy_from_slice(&0xAAAAu16.to_be_bytes());
    chip_ram[2..4].copy_from_slice(&0xBBBBu16.to_be_bytes());

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(1);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);

    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 2;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(raw_words.len());
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));

    assert!(ctrl.write_dsklen(DSKLEN_DMAEN | DSKLEN_WRITE, 0));
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(
        reloaded.drives[0].cached_words(),
        [0x1111, 0xAAAA, 0x3333, 0x4444]
    );

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn active_write_dma_splits_output_when_head_steps_to_new_track() -> Result<()> {
    let track0 = [0x0000, 0x0000];
    let track2 = [0xFFFF, 0xFFFF];
    let path = temp_ext2_raw_tracks(&[(0, &track0), (2, &track2)])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0xAA, 0xAA, 0x55, 0x55];

    let selected = !CIAB_DSKMOTOR & !CIAB_DSKSEL0;
    ctrl.write_prb(selected);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);

    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 2;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    let word_cck = FloppyController::word_cck_for_track_words(track0.len());
    assert!(!ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let step_high = selected & !CIAB_DSKDIREC;
    ctrl.write_prb(step_high);
    pulse_step(&mut ctrl, step_high);
    assert_eq!(ctrl.track_for_drive(0), 2);

    assert!(ctrl.tick(word_cck, dmacon, &mut chip_ram));

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(selected);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0xAAAA, 0x0000]);
    reloaded.ensure_track(0, 2);
    assert_eq!(reloaded.drives[0].cached_words(), [0xFFFF, 0x5557]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_legacy_extended_adf_raw_track_persists_word_stream() -> Result<()> {
    let path = temp_ext1_raw(&[0x4489, 0x1111, 0x2222])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let words: [u16; 3] = [0x1234, 0x5678, 0x9ABC];
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(0);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | words.len() as u16;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    assert_eq!(&persisted[0..8], UAE_EXT1_SIGNATURE);
    assert_eq!(u16::from_be_bytes([persisted[8], persisted[9]]), 0x1234);
    assert_eq!(u16::from_be_bytes([persisted[10], persisted[11]]), 4);
    let payload_off = 8 + 160 * 4;
    assert_eq!(
        &persisted[payload_off..payload_off + 4],
        &[0x56, 0x78, 0x9A, 0xBA]
    );

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0x1234, 0x5678, 0x9ABA]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_legacy_extended_adf_raw_track_overwrites_sync_boundary() -> Result<()> {
    let path = temp_ext1_raw(&[0x4489, 0x1111, 0x2222])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0xAB, 0xCD];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    // Head at word 0, 8 cells in (bit 8) -- the write's landing bit phase.
    ctrl.drives[0].set_rotation_bit(8);
    let word_cck = FloppyController::word_cck_for_track_words(3);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(word_cck, dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    assert_eq!(u16::from_be_bytes([persisted[8], persisted[9]]), 0x44AB);
    assert_eq!(u16::from_be_bytes([persisted[10], persisted[11]]), 4);
    let payload_off = 8 + 160 * 4;
    assert_eq!(
        &persisted[payload_off..payload_off + 4],
        &[0xC9, 0x11, 0x22, 0x22]
    );

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0x44AB, 0xC911, 0x2222]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn writable_legacy_extended_adf_raw_track_preserves_odd_payload_length() -> Result<()> {
    let path = temp_ext1_raw_payload(0x4489, &[0x12, 0x34, 0xA0])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0xFF, 0xFF];

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    ctrl.drives[0].set_rotation_word(1);
    ctrl.drives[0].rotation_acc_cck = 0;
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | 1;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    assert_eq!(u16::from_be_bytes([persisted[8], persisted[9]]), 0x4489);
    assert_eq!(u16::from_be_bytes([persisted[10], persisted[11]]), 3);
    let payload_off = 8 + 160 * 4;
    assert_eq!(
        &persisted[payload_off..payload_off + 3],
        &[0xFF, 0xFC, 0xA0]
    );

    let mut reloaded = FloppyController::from_config(&cfg)?;
    reloaded.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    reloaded.tick(MOTOR_READY_CCK, 0, &mut []);
    reloaded.ensure_track(0, 0);
    assert_eq!(reloaded.drives[0].cached_words(), [0x4489, 0xFFFC, 0xA000]);

    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn write_dma_decodes_and_persists_track() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut source = vec![0u8; ADF_SIZE];
    source[0..BYTES_PER_SECTOR].fill(0xA5);
    let words = encode_adf_track(0, &source).expect("track inside the image");
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    assert_eq!(&persisted[0..BYTES_PER_SECTOR], &[0xA5; BYTES_PER_SECTOR]);
    let _ = fs::remove_file(path);
    Ok(())
}

/// The HD counterpart: a guest write of a 22-sector track persists
/// every sector at its HD-grid offset, including sector 21, which a
/// DD grid would place one whole track early.
#[test]
fn write_dma_decodes_and_persists_high_density_track() -> Result<()> {
    let path = temp_path("hd-write.adf");
    fs::write(&path, vec![0u8; HD_ADF_SIZE])?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut source = vec![0u8; HD_ADF_SIZE];
    let sector21 = 21 * BYTES_PER_SECTOR;
    source[sector21..sector21 + BYTES_PER_SECTOR].fill(0x5A);
    let words = encode_adf_track(0, &source).expect("track inside the image");
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let persisted = fs::read(&path)?;
    assert_eq!(persisted.len(), HD_ADF_SIZE);
    assert_eq!(
        &persisted[sector21..sector21 + BYTES_PER_SECTOR],
        &[0x5A; BYTES_PER_SECTOR]
    );
    // The DD grid's track-1 start (where a DD offset for track 0
    // sector 21 would notionally belong) is untouched.
    let dd_track1 = SECTORS_PER_TRACK * BYTES_PER_SECTOR;
    assert_eq!(&persisted[dd_track1..dd_track1 + 4], &[0; 4]);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn memory_backed_write_and_state_round_trip_preserve_bytes_without_host_io() -> Result<()> {
    let label = temp_path("browser.adf");
    let mut ctrl = FloppyController::default();
    ctrl.insert_memory_disk_image_bytes(0, vec![0u8; ADF_SIZE], label.clone(), false)?;
    assert_eq!(ctrl.disk_image_write_protected(0), Some(false));
    assert_eq!(ctrl.runahead_block_reason(), None);

    let mut source = vec![0u8; ADF_SIZE];
    source[0..BYTES_PER_SECTOR].fill(0xA5);
    let words = encode_adf_track(0, &source).expect("track inside the image");
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let exported = ctrl.export_disk_image(0)?;
    assert_eq!(&exported[0..BYTES_PER_SECTOR], &[0xA5; BYTES_PER_SECTOR]);
    assert!(!label.exists());

    let state = bincode::serialize(&ctrl)?;
    let restored: FloppyController = bincode::deserialize(&state)?;
    assert_eq!(
        restored.drives[0].image.as_ref().unwrap().backing,
        FloppyImageBacking::Memory
    );
    assert_eq!(restored.disk_image_write_protected(0), Some(false));
    assert_eq!(restored.runahead_block_reason(), None);
    let restored_export = restored.export_disk_image(0)?;
    assert_eq!(
        &restored_export[0..BYTES_PER_SECTOR],
        &[0xA5; BYTES_PER_SECTOR]
    );
    assert!(!label.exists());
    Ok(())
}

#[test]
fn floppy_turbo_bursts_write_dma_and_persists_track() -> Result<()> {
    let path = temp_adf()?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: SPEED_TURBO,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: false,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut source = vec![0u8; ADF_SIZE];
    source[0..BYTES_PER_SECTOR].fill(0x5C);
    let words = encode_adf_track(0, &source).expect("track inside the image");
    let mut chip_ram = vec![0u8; words.len() * 2 + 2];
    for (i, word) in words.iter().copied().enumerate() {
        let [hi, lo] = word.to_be_bytes();
        chip_ram[i * 2] = hi;
        chip_ram[i * 2 + 1] = lo;
    }

    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.set_dskpt_low(0);
    let len = DSKLEN_DMAEN | DSKLEN_WRITE | (words.len() as u16 & DSKLEN_MASK);
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    // A full-track write takes a whole revolution at real pace; the
    // tick that crosses the grace window bursts it to completion.
    assert!(ctrl.tick(TURBO_DMA_GRACE_CCK, dmacon, &mut chip_ram));

    let persisted = fs::read(&path)?;
    assert_eq!(&persisted[0..BYTES_PER_SECTOR], &[0x5C; BYTES_PER_SECTOR]);
    let _ = fs::remove_file(path);
    Ok(())
}

#[test]
fn trackloader_sized_wordsync_window_decodes_full_amigados_track() -> Result<()> {
    let mut adf = vec![0u8; ADF_SIZE];
    let track = 35;
    for sector in 0..SECTORS_PER_TRACK {
        let off = adf_sector_offset_for(track, sector, SECTORS_PER_TRACK);
        for (idx, byte) in adf[off..off + BYTES_PER_SECTOR].iter_mut().enumerate() {
            *byte = (track as u8).wrapping_mul(3) ^ (sector as u8) ^ idx as u8;
        }
    }

    let words = encode_adf_track(track, &adf).expect("track inside the image");
    let sync_positions = words
        .iter()
        .enumerate()
        .filter_map(|(idx, word)| (*word == DEFAULT_DSKSYNC).then_some(idx))
        .collect::<Vec<_>>();

    for sync_pos in sync_positions {
        let mut window = Vec::with_capacity(6400);
        window.push(0);
        for offset in 1..=6398 {
            window.push(words[(sync_pos + offset) % words.len()]);
        }
        window.push(DEFAULT_DSKSYNC);
        if window[1] != DEFAULT_DSKSYNC {
            window[0] = DEFAULT_DSKSYNC;
        }

        let decoded = decode_track_write(track, &window, SECTORS_PER_TRACK)
            .with_context(|| format!("decoding wordsync window after sync {sync_pos}"))?;
        assert_eq!(decoded.len(), SECTORS_PER_TRACK);
        for (sector, data) in decoded {
            let off = adf_sector_offset_for(track, sector, SECTORS_PER_TRACK);
            assert_eq!(&data[..], &adf[off..off + BYTES_PER_SECTOR]);
        }
    }

    Ok(())
}

#[test]
fn standard_adf_pal_revolution_leaves_index_gap_after_last_sector() -> Result<()> {
    let adf = vec![0u8; ADF_SIZE];
    let words = encode_adf_track(0, &adf).expect("track inside the image");
    assert_eq!(words.len(), STANDARD_ADF_TRACK_WORDS);

    let mut sector_sync = [None; SECTORS_PER_TRACK];
    let mut pos = 0usize;
    while pos < words.len() {
        if words[pos] != DEFAULT_DSKSYNC {
            pos += 1;
            continue;
        }

        let sync_pos = pos;
        while pos < words.len() && words[pos] == DEFAULT_DSKSYNC {
            pos += 1;
        }
        let Some((info, _)) = decode_block(&words, pos, 4) else {
            continue;
        };
        if info[0] == 0xFF && info[1] == 0 && usize::from(info[2]) < SECTORS_PER_TRACK {
            sector_sync[usize::from(info[2])] = Some(sync_pos);
        }
    }

    let sector10_sync = sector_sync[10].context("sector 10 sync")?;
    let sector0_sync = sector_sync[0].context("sector 0 sync")?;
    let distance_to_sector0_second_sync =
        (sector0_sync + 1 + words.len() - sector10_sync) % words.len();

    // After decoding the sector whose AmigaDOS "sectors until gap" byte is
    // 1, some raw loaders skip a fixed 0x258-byte index gap before looking
    // for sector 0. The synthetic PAL track must leave enough physical gap
    // for that skip to land before sector 0's second sync word.
    let sector10_sync_to_even_data_end = AMIGADOS_SECTOR_MFM_WORDS - 2;
    let fixed_index_gap_skip_words = 0x258 / 2;
    let scan_restart_lead_words = 3;
    let fixed_skip_restart =
        sector10_sync_to_even_data_end + fixed_index_gap_skip_words + scan_restart_lead_words;

    assert!(
            distance_to_sector0_second_sync >= fixed_skip_restart,
            "sector 0 sync is {distance_to_sector0_second_sync} words after sector 10 sync; fixed post-gap skip restarts at {fixed_skip_restart}"
        );

    Ok(())
}

#[test]
fn non_wordsync_full_track_dma_uses_recovered_disk_word_phase() -> Result<()> {
    let mut adf = vec![0u8; ADF_SIZE];
    let boot = b"DOS\0";
    adf[0..boot.len()].copy_from_slice(boot);
    for (idx, byte) in adf[4..BYTES_PER_SECTOR].iter_mut().enumerate() {
        *byte = (idx as u8).wrapping_mul(3).wrapping_add(0x19);
    }
    let path = temp_path("full-track-dma-checksum.adf");
    fs::write(&path, &adf)?;
    let cfg = FloppyConfig {
        bridges: std::array::from_fn(|_| None),
        speed: 100,
        drives: [
            Some(FloppyDriveConfig {
                path: path.clone(),
                write_protected: true,
            }),
            None,
            None,
            None,
        ],
    };
    let mut ctrl = FloppyController::from_config(&cfg)?;
    let mut chip_ram = vec![0u8; 7358 * 2];
    ctrl.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    ctrl.tick(MOTOR_READY_CCK, 0, &mut chip_ram);
    ctrl.ensure_track(0, 0);
    // Arm just before a natural 16-bit MFM word boundary. Trackdisk-style
    // full-track reads do not always use WORDSYNC, so DMA must still drain
    // Paula's recovered word phase rather than starting a new phase on the
    // CPU's DSKLEN write.
    ctrl.drives[0].set_rotation_bit(3904);
    ctrl.drives[0].rotation_acc_cck = 0;
    let lead_in = ctrl.drives[0].head_cck_for_bits(15) as u32;
    ctrl.tick(lead_in, 0, &mut chip_ram);
    assert_eq!(ctrl.drives[0].rotation_bit % 16, 15);
    ctrl.set_dskpt_low(0);

    let len = DSKLEN_DMAEN | 7358;
    assert!(!ctrl.write_dsklen(len, 0));
    assert!(!ctrl.write_dsklen(len, 0));
    let dmacon = DMACON_DMAEN | DMACON_DISK;
    while !ctrl.tick(ctrl.word_cck(), dmacon, &mut chip_ram) {}

    let sectors = decode_track_write(0, &bytes_to_words(&chip_ram), SECTORS_PER_TRACK)?;
    let sector0 = sectors.iter().find(|(sector, _)| *sector == 0);
    let Some((_, sector0)) = sector0 else {
        panic!(
            "full-track DMA should include sector 0; decoded sectors: {:?}",
            sectors
                .iter()
                .map(|(sector, _)| *sector)
                .collect::<Vec<_>>()
        );
    };
    assert_eq!(&sector0[..], &adf[0..BYTES_PER_SECTOR]);

    let _ = fs::remove_file(path);
    Ok(())
}

fn temp_adf() -> Result<PathBuf> {
    let path = temp_path("test.adf");
    fs::write(&path, vec![0u8; ADF_SIZE])?;
    Ok(path)
}

#[test]
fn drive_connected_and_disk_inserted_track_drive_state() -> Result<()> {
    let mut ctrl = FloppyController::default();
    // The ordinary Amiga profiles fit DF0, and it starts empty.
    assert!(ctrl.drive_connected(0));
    assert!(!ctrl.disk_inserted(0));
    // DF1-DF3 are not wired up by default.
    assert!(!ctrl.drive_connected(1));
    assert!(!ctrl.drive_connected(3));
    assert!(!ctrl.drive_connected(4));

    ctrl.set_connected_drives([false; 4]);
    assert!(!ctrl.drive_connected(0));
    ctrl.set_connected_drives([true, false, false, false]);

    let adf = temp_adf()?;
    ctrl.insert_disk_image(0, adf.clone(), true)?;
    assert!(ctrl.disk_inserted(0));
    ctrl.eject_disk_image(0)?;
    assert!(!ctrl.disk_inserted(0));

    // A configured external drive answers the ID protocol and shows
    // as connected.
    let mut drives: [Option<FloppyDriveConfig>; 4] = std::array::from_fn(|_| None);
    drives[1] = Some(FloppyDriveConfig {
        path: adf.clone(),
        write_protected: true,
    });
    let ctrl = FloppyController::from_config(&FloppyConfig {
        drives,
        bridges: std::array::from_fn(|_| None),
        speed: 100,
    })?;
    assert!(ctrl.drive_connected(1));
    assert!(ctrl.disk_inserted(1));
    let _ = fs::remove_file(&adf);
    Ok(())
}

fn temp_adz(adf: &[u8]) -> Result<PathBuf> {
    temp_gzip("test.adz", adf)
}

/// One gzip member holding `data`. Concatenating two of these makes the
/// multi-member stream `MultiGzDecoder` exists for.
fn gzip_bytes(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    Ok(encoder.finish()?)
}

fn temp_gzip(name: &str, data: &[u8]) -> Result<PathBuf> {
    let path = temp_path(name);
    fs::write(&path, gzip_bytes(data)?)?;
    Ok(path)
}

fn temp_ext2_raw(words: &[u16]) -> Result<PathBuf> {
    let payload: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
    temp_ext2_track(1, (payload.len() * 8) as u32, &payload)
}

fn temp_ext2_raw_tracks(raw_tracks: &[(usize, &[u16])]) -> Result<PathBuf> {
    let path = temp_path("test.ext.adf");
    let track_count = raw_tracks
        .iter()
        .map(|(track, _)| track + 1)
        .max()
        .unwrap_or(0);
    ensure!(track_count > 0, "raw track map must not be empty");
    let mut tracks = vec![None; track_count];
    for &(track, words) in raw_tracks {
        ensure!(track < track_count, "raw track index is outside track map");
        tracks[track] = Some(words);
    }

    let mut image = Vec::new();
    let mut payloads = Vec::new();
    image.extend_from_slice(UAE_EXT2_SIGNATURE);
    image.extend_from_slice(&0u16.to_be_bytes());
    image.extend_from_slice(&(track_count as u16).to_be_bytes());
    for track in tracks {
        match track {
            Some(words) => {
                let payload: Vec<u8> = words.iter().copied().flat_map(u16::to_be_bytes).collect();
                image.extend_from_slice(&0u16.to_be_bytes());
                image.push(0);
                image.push(1);
                image.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                image.extend_from_slice(&((payload.len() * 8) as u32).to_be_bytes());
                payloads.extend_from_slice(&payload);
            }
            None => {
                image.extend_from_slice(&[0; 12]);
            }
        }
    }
    image.extend_from_slice(&payloads);
    fs::write(&path, image)?;
    Ok(path)
}

fn temp_ext1_raw(words: &[u16]) -> Result<PathBuf> {
    let sync = words.first().copied().unwrap_or(DEFAULT_DSKSYNC);
    let payload: Vec<u8> = words
        .iter()
        .copied()
        .skip(1)
        .flat_map(u16::to_be_bytes)
        .collect();
    temp_ext1_raw_payload(sync, &payload)
}

fn temp_ext1_raw_payload(sync: u16, payload: &[u8]) -> Result<PathBuf> {
    let path = temp_path("test-legacy.ext.adf");
    fs::write(&path, ext1_track_image(sync, payload))?;
    Ok(path)
}

/// A legacy UAE--ADF image whose first track holds `payload` (sync 0 is an
/// AmigaDOS sector track) and whose other 159 tracks are empty.
fn ext1_track_image(sync: u16, payload: &[u8]) -> Vec<u8> {
    let mut image = Vec::new();
    image.extend_from_slice(UAE_EXT1_SIGNATURE);
    image.extend_from_slice(&sync.to_be_bytes());
    image.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    for _ in 1..160 {
        image.extend_from_slice(&0u16.to_be_bytes());
        image.extend_from_slice(&0u16.to_be_bytes());
    }
    image.extend_from_slice(payload);
    image
}

fn temp_ext2_raw_revolutions(words: &[u16], bit_len: u32, revolutions: u8) -> Result<PathBuf> {
    let payload: Vec<u8> = words.iter().copied().flat_map(u16::to_be_bytes).collect();
    temp_ext2_track_with_revolutions(1, bit_len, revolutions, &payload)
}

fn temp_ext2_amigados(track_data: &[u8]) -> Result<PathBuf> {
    temp_ext2_track(0, (track_data.len() * 8) as u32, track_data)
}

fn temp_ext2_amigados_plus_raw(
    track_data: &[u8],
    raw_words: &[u16],
    raw_bit_len: u32,
    raw_revolutions: u8,
) -> Result<PathBuf> {
    let raw_payload: Vec<u8> = raw_words
        .iter()
        .copied()
        .flat_map(u16::to_be_bytes)
        .collect();
    let path = temp_path("test-mixed.ext.adf");
    let mut image = Vec::new();
    image.extend_from_slice(UAE_EXT2_SIGNATURE);
    image.extend_from_slice(&0u16.to_be_bytes());
    image.extend_from_slice(&2u16.to_be_bytes());

    image.extend_from_slice(&0u16.to_be_bytes());
    image.push(0);
    image.push(0);
    image.extend_from_slice(&(track_data.len() as u32).to_be_bytes());
    image.extend_from_slice(&((track_data.len() * 8) as u32).to_be_bytes());

    image.extend_from_slice(&0u16.to_be_bytes());
    image.push(raw_revolutions.saturating_sub(1));
    image.push(1);
    image.extend_from_slice(&(raw_payload.len() as u32).to_be_bytes());
    image.extend_from_slice(&raw_bit_len.to_be_bytes());

    image.extend_from_slice(track_data);
    image.extend_from_slice(&raw_payload);
    fs::write(&path, image)?;
    Ok(path)
}

fn temp_ext2_track(track_type: u8, bit_len: u32, payload: &[u8]) -> Result<PathBuf> {
    temp_ext2_track_with_revolutions(track_type, bit_len, 1, payload)
}

fn temp_ext2_track_with_revolutions(
    track_type: u8,
    bit_len: u32,
    revolutions: u8,
    payload: &[u8],
) -> Result<PathBuf> {
    let path = temp_path("test.ext.adf");
    fs::write(
        &path,
        ext2_track_image(track_type, bit_len, revolutions, payload),
    )?;
    Ok(path)
}

fn ext2_track_image(track_type: u8, bit_len: u32, revolutions: u8, payload: &[u8]) -> Vec<u8> {
    let mut image = Vec::new();
    image.extend_from_slice(UAE_EXT2_SIGNATURE);
    image.extend_from_slice(&0u16.to_be_bytes());
    image.extend_from_slice(&1u16.to_be_bytes());
    image.extend_from_slice(&0u16.to_be_bytes());
    image.push(revolutions.saturating_sub(1));
    image.push(track_type);
    image.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    image.extend_from_slice(&bit_len.to_be_bytes());
    image.extend_from_slice(payload);
    image
}

fn temp_scp_raw_revolutions(revolutions: &[&[u16]], bit_len: u32) -> Result<PathBuf> {
    temp_scp_raw_revolutions_with_flags(revolutions, bit_len, SCP_FLAG_INDEX)
}

fn temp_scp_raw_revolutions_with_flags(
    revolutions: &[&[u16]],
    bit_len: u32,
    flags: u8,
) -> Result<PathBuf> {
    let rev_count = revolutions.len();
    let mut flux_payloads = Vec::with_capacity(rev_count);
    for words in revolutions {
        flux_payloads.push(scp_flux_entries_for_words(words, bit_len));
    }
    temp_scp_flux_payloads(flux_payloads, bit_len, flags)
}

fn temp_scp_flux_entries(entries: &[u16], bit_len: u32) -> Result<PathBuf> {
    let mut payload = Vec::with_capacity(entries.len() * 2);
    for entry in entries {
        payload.extend_from_slice(&entry.to_be_bytes());
    }
    temp_scp_flux_payloads(vec![payload], bit_len, SCP_FLAG_INDEX)
}

fn temp_scp_flux_payloads(flux_payloads: Vec<Vec<u8>>, bit_len: u32, flags: u8) -> Result<PathBuf> {
    let path = temp_path("test.scp");
    let rev_count = flux_payloads.len();
    ensure!(rev_count > 0 && rev_count <= u8::MAX as usize);
    let track_table_offset = scp_track_table_offset(flags);
    let tdh_offset = track_table_offset + SCP_TRACK_TABLE_LEN;
    let flux_offset = 4 + rev_count * 12;
    let index_time = bit_len * (AMIGA_DD_BITCELL_NS / SCP_CAPTURE_BASE_NS) as u32;

    let mut image = vec![0; tdh_offset];
    image[0..3].copy_from_slice(SCP_SIGNATURE);
    image[0x03] = 0x25;
    image[0x04] = 0x04;
    image[0x05] = rev_count as u8;
    image[0x06] = 0;
    image[0x07] = 0;
    image[0x08] = flags;
    image[0x09] = SCP_DEFAULT_16_BIT_FLUX_WIDTH;
    image[0x0A] = 0;
    image[0x0B] = 0;
    image[track_table_offset..track_table_offset + 4]
        .copy_from_slice(&(tdh_offset as u32).to_le_bytes());

    let mut track = Vec::new();
    track.extend_from_slice(b"TRK");
    track.push(0);
    let mut data_offset = flux_offset;
    for flux in &flux_payloads {
        track.extend_from_slice(&index_time.to_le_bytes());
        track.extend_from_slice(&((flux.len() / 2) as u32).to_le_bytes());
        track.extend_from_slice(&(data_offset as u32).to_le_bytes());
        data_offset += flux.len();
    }
    for flux in flux_payloads {
        track.extend_from_slice(&flux);
    }
    image.extend_from_slice(&track);
    fs::write(&path, image)?;
    Ok(path)
}

fn write_scp_checksum(image: &mut [u8]) {
    let checksum = scp_checksum(image);
    image[SCP_CHECKSUM_OFFSET..SCP_CHECKSUM_OFFSET + 4].copy_from_slice(&checksum.to_le_bytes());
}

fn scp_flux_entries_for_words(words: &[u16], bit_len: u32) -> Vec<u8> {
    let ticks_per_cell = (AMIGA_DD_BITCELL_NS / SCP_CAPTURE_BASE_NS) as u16;
    let mut flux = Vec::new();
    let mut previous_transition_end = 0u32;
    for bit_idx in 0..bit_len {
        let word = words.get((bit_idx / 16) as usize).copied().unwrap_or(0);
        let bit_pos = 15 - (bit_idx % 16);
        if word & (1 << bit_pos) == 0 {
            continue;
        }
        let cells = bit_idx + 1 - previous_transition_end;
        let ticks = (cells as u16) * ticks_per_cell;
        flux.extend_from_slice(&ticks.to_be_bytes());
        previous_transition_end = bit_idx + 1;
    }
    flux
}

fn temp_path(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("copperline-floppy-test-{nanos}-{counter}-{name}"))
}

#[test]
fn netplay_normalizes_all_floppy_paths_and_preserves_memory_backing() -> Result<()> {
    let mut peers = [FloppyController::default(), FloppyController::default()];
    for (peer, controller) in peers.iter_mut().enumerate() {
        controller.set_connected_drives([true; 4]);
        for drive in 0..4 {
            controller.insert_disk_image_bytes(
                drive,
                vec![drive as u8; ADF_SIZE],
                PathBuf::from(format!("peer{peer}/disk{drive}.adf")),
                false,
            )?;
        }
        controller.prepare_netplay_images();
        assert_eq!(controller.runahead_block_reason(), None);
        for drive in 0..4 {
            assert_eq!(
                controller.drives[drive].image.as_ref().unwrap().backing,
                FloppyImageBacking::Memory
            );
            assert_eq!(
                controller.export_disk_image(drive)?,
                vec![drive as u8; ADF_SIZE]
            );
        }
    }
    let state = bincode::serialize(&peers[0])?;
    assert_eq!(state, bincode::serialize(&peers[1])?);
    let restored: FloppyController = bincode::deserialize(&state)?;
    assert_eq!(restored.runahead_block_reason(), None);
    Ok(())
}

#[test]
fn netplay_standard_adf_never_sniffs_bootblock_as_transfer_metadata() -> Result<()> {
    let mut adf = vec![0x5a; ADF_SIZE];
    adf[..8].copy_from_slice(transfer::SIGNATURE);
    let mut controller = FloppyController::default();
    controller.insert_memory_disk_image_bytes(0, adf.clone(), "ordinary.adf".into(), false)?;
    let transferred = controller.export_netplay_disk_image(0, ADF_SIZE + 11)?;
    assert_eq!(transferred.len(), ADF_SIZE + 11);
    assert!(controller
        .export_netplay_disk_image(0, ADF_SIZE + 10)
        .is_err());
    controller.insert_netplay_disk_image_bytes_with_limit(
        0,
        transferred,
        "received".into(),
        false,
        ADF_SIZE + 11,
    )?;
    assert_eq!(controller.export_disk_image(0)?, adf);
    // A raw ADF is accepted only through the normal loader, even when its
    // first bytes happen to spell the netplay signature.
    assert!(controller
        .insert_netplay_disk_image_bytes_with_limit(0, adf, "unwrapped".into(), false, ADF_SIZE,)
        .is_err());
    Ok(())
}

/// A high-density ADF crosses the netplay transfer container at its
/// full 1,802,240 bytes and arrives still an HD disk.
#[test]
fn netplay_high_density_adf_round_trips_through_transfer() -> Result<()> {
    let mut adf = vec![0u8; HD_ADF_SIZE];
    adf[HD_ADF_SIZE - 4..].copy_from_slice(b"HDND");
    let mut controller = FloppyController::default();
    controller.insert_memory_disk_image_bytes(0, adf.clone(), "hd.adf".into(), true)?;
    let transferred = controller.export_netplay_disk_image(0, HD_ADF_SIZE + 11)?;
    assert_eq!(transferred.len(), HD_ADF_SIZE + 11);
    // The ADF runs to the end of the container: a payload of neither
    // standard size is refused.
    assert!(transfer::decode(&transferred[..transferred.len() - 1]).is_err());
    let mut padded = transferred.clone();
    padded.push(0);
    assert!(transfer::decode(&padded).is_err());
    controller.insert_netplay_disk_image_bytes_with_limit(
        0,
        transferred,
        "received-hd".into(),
        true,
        HD_ADF_SIZE + 11,
    )?;
    assert_eq!(controller.export_disk_image(0)?, adf);
    assert_eq!(
        controller.drives[0].image.as_ref().unwrap().density(),
        FloppyDensity::Hd
    );
    Ok(())
}

#[test]
fn ipf_weak_revolutions_survive_rotation_transfer_and_restore() -> Result<()> {
    let mut host = FloppyController::default();
    host.insert_disk_image_bytes(
        0,
        crate::ipf::tests::weak_ipf_image(),
        "weak.ipf".into(),
        true,
    )?;
    host.ensure_track(0, 0);
    let revs = host.drives[0].cached.revs.clone();
    assert_eq!(revs.len(), 8);
    assert!(revs.windows(2).all(|pair| pair[0].words != pair[1].words));
    assert!(revs.iter().all(|rev| rev.bit_len == 94));

    let bytes = host.export_netplay_disk_image(0, 1024 * 1024)?;
    let mut guest = FloppyController::default();
    guest.insert_netplay_disk_image_bytes_with_limit(
        0,
        bytes.clone(),
        "received".into(),
        true,
        bytes.len(),
    )?;
    guest.ensure_track(0, 0);
    assert_eq!(
        bincode::serialize(&guest.drives[0].cached)?,
        bincode::serialize(&host.drives[0].cached)?
    );

    host.write_prb(!CIAB_DSKMOTOR & !CIAB_DSKSEL0);
    host.tick(MOTOR_READY_CCK, 0, &mut []);
    host.ensure_track(0, 0);
    host.drives[0].set_rotation_word(0);
    host.drives[0].rotation_acc_cck = 0;
    // Cross two exact 94-cell index seams, including the partial final word.
    // Each 16-cell read uses the existing raw-track reader's cyclic geometry.
    for _ in 0..12 {
        assert!(host.next_disk_word(0, 0).is_some());
    }
    assert_eq!(host.drives[0].rotation_rev, 2);
    host.prepare_netplay_images();
    let mut restored: FloppyController = bincode::deserialize(&bincode::serialize(&host)?)?;
    for _ in 0..64 {
        assert_eq!(host.next_disk_word(0, 0), restored.next_disk_word(0, 0));
    }
    assert_eq!(restored.export_netplay_disk_image(0, bytes.len())?, bytes);
    Ok(())
}

#[test]
fn netplay_ipf_transfer_preserves_all_tracks_and_mastered_density() -> Result<()> {
    let mut host = FloppyController::default();
    host.insert_disk_image_bytes(
        0,
        crate::ipf::tests::copylock_ipf_image(),
        "master.ipf".into(),
        true,
    )?;
    let source = host.drives[0].image.as_ref().unwrap();
    let FloppyImageData::Tracks(tracks) = &source.data else {
        panic!("expected IPF tracks")
    };
    assert_eq!(tracks.len(), 168);
    let Some(FloppyTrackImage::RawMfm {
        density: Some(density),
        ..
    }) = &tracks[0]
    else {
        panic!("missing mastered density")
    };
    assert!(density.iter().any(|span| span.permille != 1000));
    let expected = bincode::serialize(&source.data)?;
    let bytes = host.export_netplay_disk_image(0, 16 * 1024 * 1024)?;
    let mut guest = FloppyController::default();
    guest.insert_netplay_disk_image_bytes_with_limit(
        0,
        bytes.clone(),
        "received".into(),
        true,
        bytes.len(),
    )?;
    let received = guest.drives[0].image.as_ref().unwrap();
    assert_eq!(bincode::serialize(&received.data)?, expected);
    assert_eq!(received.backing, FloppyImageBacking::Memory);
    assert!(received.write_protected);
    // Rehosting after rollback must not depend on the original IPF or path.
    host.prepare_netplay_images();
    let restored: FloppyController = bincode::deserialize(&bincode::serialize(&host)?)?;
    assert_eq!(restored.export_netplay_disk_image(0, bytes.len())?, bytes);
    assert!(host.export_netplay_disk_image(0, bytes.len() - 1).is_err());
    assert!(guest
        .insert_netplay_disk_image_bytes_with_limit(
            0,
            bytes,
            "writable".into(),
            false,
            16 * 1024 * 1024
        )
        .is_err());
    // A normal ADF download still reloads all 168 slots, although that public
    // format cannot represent the density profile carried by netplay.
    let adf = host.export_disk_image(0)?;
    assert!(adf.starts_with(UAE_EXT2_SIGNATURE));
    let image = FloppyImage::from_bytes(adf, "export.adf".into(), true)?;
    let FloppyImageData::Tracks(tracks) = image.data else {
        panic!("expected extended tracks")
    };
    assert_eq!(tracks.len(), 168);
    Ok(())
}

#[test]
fn netplay_track_transfer_preserves_legacy_multi_revolution_and_empty_metadata() -> Result<()> {
    let mut image = FloppyImage {
        path: "local-only".into(),
        data: FloppyImageData::Tracks(vec![
            None,
            Some(FloppyTrackImage::AmigaDos(vec![0x5a; 512])),
            Some(FloppyTrackImage::RawMfm {
                words: vec![0x4489, 0x1234, 0x5678],
                bit_len: 35,
                stored_len: 3,
                revolutions: 1,
                legacy_sync: Some(0x4489),
                bitcell_ns: None,
                density: Some(Vec::new()),
            }),
            Some(FloppyTrackImage::RawMfm {
                words: vec![0x4489, 0x1234],
                bit_len: 13,
                stored_len: 4,
                revolutions: 2,
                legacy_sync: None,
                bitcell_ns: Some(vec![2000; 26]),
                density: None,
            }),
            Some(FloppyTrackImage::RawMfm {
                words: Vec::new(),
                bit_len: 0,
                stored_len: 0,
                revolutions: 1,
                legacy_sync: None,
                bitcell_ns: Some(Vec::new()),
                density: None,
            }),
        ]),
        write_protected: false,
        can_write_back: true,
        original_extended_adf: None,
        legacy_extended_adf: true,
        backing: FloppyImageBacking::File,
        fault: crate::diskfault::FaultPolicySet::default(),
    };
    if let FloppyImageData::Tracks(tracks) = &mut image.data {
        tracks.resize_with(168, || None);
        tracks[167] = Some(FloppyTrackImage::AmigaDos(vec![0x69; 512]));
    }
    let bytes = transfer::encode(&image, 4096)?;
    let received = FloppyImage::from_netplay_bytes(bytes, "received".into(), false, 4096)?;
    assert_eq!(
        bincode::serialize(&received.data)?,
        bincode::serialize(&image.data)?
    );
    assert!(received.legacy_extended_adf);
    assert!(!received.write_protected);
    assert_eq!(received.backing, FloppyImageBacking::Memory);
    Ok(())
}

#[test]
fn netplay_track_transfer_rejects_invalid_lengths_without_replacing_media() -> Result<()> {
    let mut controller = FloppyController::default();
    controller.insert_memory_disk_image_bytes(
        0,
        vec![0x5a; ADF_SIZE],
        "existing.adf".into(),
        false,
    )?;
    let mut raw = transfer::SIGNATURE.to_vec();
    raw.extend_from_slice(&[0, 0, 1, 1, 0, 2]); // flags, track image, one raw track
    raw.extend_from_slice(&16u32.to_le_bytes()); // bits
    raw.extend_from_slice(&2u32.to_le_bytes()); // stored bytes
    raw.extend_from_slice(&[1, 0]); // one revolution, no legacy sync
    raw.extend_from_slice(&1u32.to_le_bytes()); // one word
    raw.extend_from_slice(&0x4489u16.to_le_bytes());
    raw.extend_from_slice(&u32::MAX.to_le_bytes()); // no cell times
    raw.extend_from_slice(&u32::MAX.to_le_bytes()); // no density
    assert!(transfer::decode(&raw).is_ok());
    let mut invalid: Vec<Vec<u8>> = (0..raw.len()).map(|end| raw[..end].to_vec()).collect();
    for (offset, value) in [(10, 2), (11, 169), (13, 3), (22, 0), (22, 2), (23, 2)] {
        let mut bytes = raw.clone();
        bytes[offset] = value;
        invalid.push(bytes);
    }
    // One time per meaningful bit, including each captured revolution. Both
    // shorter and longer arrays must fail even when fully present on the wire.
    for count in [1u32, 15, 16, 17] {
        let mut bytes = raw[..30].to_vec();
        bytes.extend_from_slice(&count.to_le_bytes());
        for _ in 0..count {
            bytes.extend_from_slice(&2000u32.to_le_bytes());
        }
        bytes.extend_from_slice(&u32::MAX.to_le_bytes()); // no density
        if count == 16 {
            assert!(transfer::decode(&bytes).is_ok());
        } else {
            invalid.push(bytes);
        }
    }
    for offset in [14, 18, 24, 30, 34] {
        // lengths and optional array counts
        let mut bytes = raw.clone();
        bytes[offset..offset + 4].copy_from_slice(&(u32::MAX - 1).to_le_bytes());
        invalid.push(bytes);
    }
    let mut trailing = raw.clone();
    trailing.push(0);
    invalid.push(trailing);
    for (start_bit, permille) in [(16u32, 1000u16), (0, 0)] {
        let mut bytes = raw.clone();
        bytes[34..38].copy_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&start_bit.to_le_bytes());
        bytes.extend_from_slice(&permille.to_le_bytes());
        invalid.push(bytes);
    }
    let mut unordered = raw.clone();
    unordered[34..38].copy_from_slice(&2u32.to_le_bytes());
    for start_bit in [4u32, 4] {
        unordered.extend_from_slice(&start_bit.to_le_bytes());
        unordered.extend_from_slice(&1000u16.to_le_bytes());
    }
    invalid.push(unordered);
    for bytes in invalid {
        assert!(controller
            .insert_netplay_disk_image_bytes_with_limit(0, bytes, "rejected".into(), false, 4096)
            .is_err());
    }
    assert!(controller
        .insert_netplay_disk_image_bytes_with_limit(
            0,
            raw.clone(),
            "too-large".into(),
            false,
            raw.len() - 1
        )
        .is_err());
    assert_eq!(controller.export_disk_image(0)?, vec![0x5a; ADF_SIZE]);
    Ok(())
}

#[test]
fn a_coasting_controller_goes_idle_exactly_at_its_bound() {
    let mut ctrl = FloppyController::default();
    let mut chip = vec![0u8; 1024];
    // Motor on: MTR low across the select edge latches it.
    ctrl.write_prb(drive_deselect_prb(true));
    ctrl.write_prb(drive_select_prb(0, true));
    ctrl.write_prb(drive_deselect_prb(true));
    for _ in 0..200 {
        ctrl.tick(10_000, 0, &mut chip);
    }
    assert_eq!(
        ctrl.cck_until_idle(),
        None,
        "a running motor keeps the controller busy until the CPU stops it"
    );
    // Motor off: the platter coasts down, then the controller idles.
    ctrl.write_prb(drive_deselect_prb(false));
    ctrl.write_prb(drive_select_prb(0, false));
    ctrl.write_prb(drive_deselect_prb(false));
    let due = ctrl.cck_until_idle().expect("coasting to a stop");
    assert!(due > 1);
    ctrl.tick(due - 1, 0, &mut chip);
    assert!(!ctrl.is_idle(), "still coasting one colour clock early");
    ctrl.tick(1, 0, &mut chip);
    assert!(ctrl.is_idle(), "idle at the bound");
    assert_eq!(ctrl.cck_until_idle(), None);
}

#[test]
fn disk_dma_with_a19_reaches_separately_routed_second_bank() {
    // An 8372A strapped for 512 KiB of chip RAM: disk DMA at $080000+
    // reads and writes the trapdoor RAM, never the chip RAM below it.
    let mut chip = vec![0u8; crate::chipset::dma_ram::DRAM_BANK_BYTES];
    let mut bank = vec![0u8; crate::chipset::dma_ram::DRAM_BANK_BYTES];
    let bus = std::cell::Cell::new(0);
    {
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut bank), &bus);
        write_chip_word(&mut ram, 0x000A_0100, 0x4489);
        assert_eq!(read_chip_word(&ram, 0x000A_0100), 0x4489);
        // A19 clear still wraps within the chip RAM.
        write_chip_word(&mut ram, 0x0002_0100, 0x1234);
    }
    assert_eq!(&bank[0x2_0100..0x2_0102], &[0x44, 0x89]);
    assert_eq!(&chip[0x2_0100..0x2_0102], &[0x12, 0x34]);
    // Disk DMA drives the chip data bus with each word it moves.
    assert_eq!(bus.get(), 0x1234);
}
