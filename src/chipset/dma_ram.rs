// SPDX-License-Identifier: GPL-3.0-or-later

//! The memory a chip-bus DMA address reaches.
//!
//! Agnus addresses its DRAM as two banks: A19 of a DMA address picks the
//! second 512 KiB bank. On most boards both banks are chip RAM (or the
//! second is simply not fitted), so a DMA channel only ever sees the chip
//! RAM image and each channel models addresses past the fitted RAM its own
//! way.
//!
//! An 8372A board strapped for 512 KiB of chip RAM (JP2 on an A500 rev 6A,
//! the matching jumper on an A2000 rev 6) is different. The motherboard
//! wires the 8372A's A19 input to CPU A23 instead of CPU A19, which places
//! the second bank at $C00000 as trapdoor ("slow") RAM for the CPU. The
//! bank is still Agnus's second bank, though, and Agnus selects it for any
//! DMA address with A19 set: a blit, bitplane, sprite, Copper, disk or
//! audio pointer at $080000-$0FFFFF reads and writes the trapdoor RAM. With
//! no trapdoor RAM fitted the bank is empty, writes go nowhere, and reads
//! float to the last value the chip data bus carried.
//!
//! [`DmaRam`] and [`DmaRamMut`] carry the chip RAM plus that second bank,
//! when the board routes it, into the channels that take a RAM slice.

/// Bytes in one Agnus DRAM bank (selected by RAS0 / RAS1).
pub const DRAM_BANK_BYTES: usize = 512 * 1024;

/// Byte offset of `addr` inside the second DRAM bank when the board routes
/// that bank separately and A19 is set, `None` when the address belongs to
/// the chip RAM image.
#[inline]
fn second_bank_offset(routed: bool, addr: u32) -> Option<usize> {
    let addr = addr as usize;
    (routed && addr & DRAM_BANK_BYTES != 0).then_some(addr & (DRAM_BANK_BYTES - 1))
}

#[inline]
fn bank_word(bank: &[u8], off: usize, floating: u16) -> u16 {
    match (bank.get(off), bank.get(off + 1)) {
        (Some(&hi), Some(&lo)) => u16::from_be_bytes([hi, lo]),
        _ => floating,
    }
}

/// Read-only view of the memory chip-bus DMA reaches.
#[derive(Clone, Copy, Debug)]
pub struct DmaRam<'a> {
    /// The chip RAM image (Agnus's first bank, or both banks when the
    /// second is chip RAM too).
    pub chip: &'a [u8],
    /// The separately routed second bank, `Some` only on an 8372A board
    /// strapped for 512 KiB of chip RAM. An empty slice is an unfitted bank.
    second_bank: Option<&'a [u8]>,
    /// The value an undriven read floats to.
    floating: u16,
}

impl<'a> DmaRam<'a> {
    /// The chip RAM alone: every DMA address belongs to its image.
    pub fn chip_only(chip: &'a [u8]) -> Self {
        Self {
            chip,
            second_bank: None,
            floating: 0,
        }
    }

    /// Chip RAM plus, when `second_bank` is `Some`, a separately routed
    /// second DRAM bank (possibly empty, i.e. unfitted). `floating` is what
    /// a read of an unfitted part of that bank returns.
    pub fn new(chip: &'a [u8], second_bank: Option<&'a [u8]>, floating: u16) -> Self {
        Self {
            chip,
            second_bank,
            floating,
        }
    }

    /// The word at `addr` when it lies in the separately routed second
    /// bank; `None` when the chip RAM image serves the address.
    #[inline]
    pub fn second_bank_word(&self, addr: u32) -> Option<u16> {
        let off = second_bank_offset(self.second_bank.is_some(), addr)?;
        Some(bank_word(
            self.second_bank.unwrap_or_default(),
            off,
            self.floating,
        ))
    }
}

/// Mutable view of the memory chip-bus DMA reaches, for channels that write
/// (blitter D, disk read DMA).
#[derive(Debug)]
pub struct DmaRamMut<'a> {
    pub chip: &'a mut [u8],
    second_bank: Option<&'a mut [u8]>,
    floating: u16,
}

impl<'a> DmaRamMut<'a> {
    /// The chip RAM alone: every DMA address belongs to its image.
    pub fn chip_only(chip: &'a mut [u8]) -> Self {
        Self {
            chip,
            second_bank: None,
            floating: 0,
        }
    }

    /// See [`DmaRam::new`].
    pub fn new(chip: &'a mut [u8], second_bank: Option<&'a mut [u8]>, floating: u16) -> Self {
        Self {
            chip,
            second_bank,
            floating,
        }
    }

    /// Read-only reborrow.
    #[inline]
    pub fn view(&self) -> DmaRam<'_> {
        DmaRam {
            chip: self.chip,
            second_bank: self.second_bank.as_deref(),
            floating: self.floating,
        }
    }

    /// Mutable reborrow, for handing the view down a call chain.
    #[inline]
    pub fn reborrow(&mut self) -> DmaRamMut<'_> {
        DmaRamMut {
            chip: self.chip,
            second_bank: self.second_bank.as_deref_mut(),
            floating: self.floating,
        }
    }

    /// See [`DmaRam::second_bank_word`].
    #[inline]
    pub fn second_bank_word(&self, addr: u32) -> Option<u16> {
        self.view().second_bank_word(addr)
    }

    /// Store `word` at `addr` when it lies in the separately routed second
    /// bank (dropped where that bank has no DRAM fitted) and return true;
    /// return false, storing nothing, when the chip RAM image serves the
    /// address.
    #[inline]
    pub fn write_second_bank_word(&mut self, addr: u32, word: u16) -> bool {
        let Some(off) = second_bank_offset(self.second_bank.is_some(), addr) else {
            return false;
        };
        if let Some(bytes) = self
            .second_bank
            .as_deref_mut()
            .and_then(|bank| bank.get_mut(off..off + 2))
        {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
        true
    }
}

/// Memory a DMA channel can read through: a bare chip RAM image (no
/// separately routed second bank) or a [`DmaRam`] / [`DmaRamMut`] view.
pub trait AsDmaRam {
    fn dma_ram(&self) -> DmaRam<'_>;
}

/// Memory a DMA channel can write through; see [`AsDmaRam`].
pub trait AsDmaRamMut {
    fn dma_ram_mut(&mut self) -> DmaRamMut<'_>;
}

impl AsDmaRam for [u8] {
    fn dma_ram(&self) -> DmaRam<'_> {
        DmaRam::chip_only(self)
    }
}

impl AsDmaRam for Vec<u8> {
    fn dma_ram(&self) -> DmaRam<'_> {
        DmaRam::chip_only(self)
    }
}

impl<const N: usize> AsDmaRam for [u8; N] {
    fn dma_ram(&self) -> DmaRam<'_> {
        DmaRam::chip_only(self)
    }
}

impl AsDmaRam for DmaRam<'_> {
    fn dma_ram(&self) -> DmaRam<'_> {
        *self
    }
}

impl AsDmaRam for DmaRamMut<'_> {
    fn dma_ram(&self) -> DmaRam<'_> {
        self.view()
    }
}

impl AsDmaRamMut for [u8] {
    fn dma_ram_mut(&mut self) -> DmaRamMut<'_> {
        DmaRamMut::chip_only(self)
    }
}

impl AsDmaRamMut for Vec<u8> {
    fn dma_ram_mut(&mut self) -> DmaRamMut<'_> {
        DmaRamMut::chip_only(self)
    }
}

impl<const N: usize> AsDmaRamMut for [u8; N] {
    fn dma_ram_mut(&mut self) -> DmaRamMut<'_> {
        DmaRamMut::chip_only(self)
    }
}

impl AsDmaRamMut for DmaRamMut<'_> {
    fn dma_ram_mut(&mut self) -> DmaRamMut<'_> {
        self.reborrow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_only_view_never_claims_a19_addresses() {
        let chip = vec![0u8; DRAM_BANK_BYTES];
        let ram = DmaRam::chip_only(&chip);
        assert_eq!(ram.second_bank_word(0x0008_0000), None);
        assert_eq!(ram.second_bank_word(0x0000_1000), None);
    }

    #[test]
    fn routed_second_bank_serves_a19_addresses_from_its_own_dram() {
        let chip = vec![0u8; DRAM_BANK_BYTES];
        let mut bank = vec![0u8; DRAM_BANK_BYTES];
        bank[0x2_0964] = 0x12;
        bank[0x2_0965] = 0x34;
        let ram = DmaRam::new(&chip, Some(&bank), 0xBEEF);
        assert_eq!(ram.second_bank_word(0x000A_0964), Some(0x1234));
        // A19 clear stays with the chip RAM image.
        assert_eq!(ram.second_bank_word(0x0002_0964), None);
    }

    #[test]
    fn unfitted_part_of_routed_bank_floats_and_drops_writes() {
        let mut chip = vec![0u8; DRAM_BANK_BYTES];
        let mut bank = vec![0u8; 256 * 1024];
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut bank), 0xBEEF);
        // Past the 256 KiB actually fitted in the bank.
        assert_eq!(ram.second_bank_word(0x000C_0000), Some(0xBEEF));
        assert!(ram.write_second_bank_word(0x000C_0000, 0x5555));
        // Inside it.
        assert!(ram.write_second_bank_word(0x0008_0010, 0xA55A));
        assert_eq!(ram.second_bank_word(0x0008_0010), Some(0xA55A));
        assert_eq!(&bank[0x10..0x12], &[0xA5, 0x5A]);
        assert!(chip.iter().all(|&b| b == 0));

        let mut chip = vec![0u8; DRAM_BANK_BYTES];
        let mut empty: Vec<u8> = Vec::new();
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut empty), 0x1234);
        assert_eq!(ram.second_bank_word(0x000A_0000), Some(0x1234));
        assert!(ram.write_second_bank_word(0x000A_0000, 0xFFFF));
        assert!(chip.iter().all(|&b| b == 0));
    }
}
