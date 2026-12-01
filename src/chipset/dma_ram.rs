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
//! float to the last value the chip data bus carried. The first bank keeps
//! the chip RAM, repeating through its 512 KiB when less is fitted, and
//! the 8372A's 20-bit addresses wrap past $0FFFFF back to $000000.
//!
//! [`DmaRam`] and [`DmaRamMut`] carry the chip RAM plus that second bank,
//! when the board routes it, into the channels that take a RAM slice.

use std::cell::Cell;

/// Bytes in one Agnus DRAM bank (selected by RAS0 / RAS1).
pub const DRAM_BANK_BYTES: usize = 512 * 1024;

/// Where a DMA word address lands on a board that routes the second DRAM
/// bank separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bank {
    /// Byte offset into the chip RAM image (the first bank).
    First(usize),
    /// Byte offset into the second bank.
    Second(usize),
}

/// Decode a DMA address on a board that routes the second bank separately:
/// A19 picks the bank and A1-A18 the word inside it (Agnus drives no A0,
/// and an 8372A has no A20). The first bank repeats chip RAM smaller than
/// the bank; `None` when no chip RAM is fitted at all.
#[inline]
fn decode(addr: u32, chip_len: usize) -> Option<Bank> {
    let addr = addr as usize & !1;
    let off = addr & (DRAM_BANK_BYTES - 1);
    if addr & DRAM_BANK_BYTES != 0 {
        Some(Bank::Second(off))
    } else if chip_len >= 2 {
        Some(Bank::First(off % chip_len))
    } else {
        None
    }
}

#[inline]
fn bank_word(bank: &[u8], off: usize) -> Option<u16> {
    match (bank.get(off), bank.get(off + 1)) {
        (Some(&hi), Some(&lo)) => Some(u16::from_be_bytes([hi, lo])),
        _ => None,
    }
}

/// The chip data bus as a DMA view sees it. An undriven read returns its
/// value; a live latch also takes every word a channel drives through the
/// view, so the next undriven read floats to it.
#[derive(Clone, Copy, Debug)]
enum BusLatch<'a> {
    /// A snapshot that transfers leave alone (side-effect-free views, and
    /// views over a bare chip RAM image).
    Fixed(u16),
    /// The machine's chip data bus latch.
    Live(&'a Cell<u16>),
}

impl BusLatch<'_> {
    #[inline]
    fn get(self) -> u16 {
        match self {
            Self::Fixed(word) => word,
            Self::Live(cell) => cell.get(),
        }
    }

    #[inline]
    fn drive(self, word: u16) {
        if let Self::Live(cell) = self {
            cell.set(word);
        }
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
    /// What an undriven read floats to.
    bus: BusLatch<'a>,
}

impl<'a> DmaRam<'a> {
    /// The chip RAM alone: every DMA address belongs to its image.
    pub fn chip_only(chip: &'a [u8]) -> Self {
        Self {
            chip,
            second_bank: None,
            bus: BusLatch::Fixed(0),
        }
    }

    /// Chip RAM plus, when `second_bank` is `Some`, a separately routed
    /// second DRAM bank (possibly empty, i.e. unfitted). `floating` is what
    /// a read of an unfitted part of that bank returns. Reads through this
    /// view have no side effects.
    pub fn new(chip: &'a [u8], second_bank: Option<&'a [u8]>, floating: u16) -> Self {
        Self {
            chip,
            second_bank,
            bus: BusLatch::Fixed(floating),
        }
    }

    /// The word at `addr` when the board routes the second bank
    /// separately, decoded as Agnus does there (A19 picks the bank, the
    /// first bank repeats smaller chip RAM, an unfitted location floats);
    /// `None` when it does not, and the chip RAM image serves every address
    /// the channel's own way.
    #[inline]
    pub fn routed_word(&self, addr: u32) -> Option<u16> {
        let second_bank = self.second_bank?;
        let word = match decode(addr, self.chip.len()) {
            Some(Bank::First(off)) => bank_word(self.chip, off),
            Some(Bank::Second(off)) => bank_word(second_bank, off),
            None => None,
        };
        Some(match word {
            Some(word) => {
                self.bus.drive(word);
                word
            }
            None => self.bus.get(),
        })
    }

    /// Note a word a channel moved over the chip data bus by its own route
    /// (a view that does not route the second bank).
    #[inline]
    pub fn drive(&self, word: u16) {
        self.bus.drive(word);
    }
}

/// Mutable view of the memory chip-bus DMA reaches, for channels that write
/// (blitter D, disk read DMA).
#[derive(Debug)]
pub struct DmaRamMut<'a> {
    pub chip: &'a mut [u8],
    second_bank: Option<&'a mut [u8]>,
    bus: BusLatch<'a>,
}

impl<'a> DmaRamMut<'a> {
    /// The chip RAM alone: every DMA address belongs to its image.
    pub fn chip_only(chip: &'a mut [u8]) -> Self {
        Self {
            chip,
            second_bank: None,
            bus: BusLatch::Fixed(0),
        }
    }

    /// Chip RAM plus, when `second_bank` is `Some`, a separately routed
    /// second DRAM bank (possibly empty, i.e. unfitted). `bus` is the chip
    /// data bus latch: every word a channel drives through this view lands
    /// in it, and an undriven read returns it.
    pub fn new(chip: &'a mut [u8], second_bank: Option<&'a mut [u8]>, bus: &'a Cell<u16>) -> Self {
        Self {
            chip,
            second_bank,
            bus: BusLatch::Live(bus),
        }
    }

    /// Read-only reborrow.
    #[inline]
    pub fn view(&self) -> DmaRam<'_> {
        DmaRam {
            chip: self.chip,
            second_bank: self.second_bank.as_deref(),
            bus: self.bus,
        }
    }

    /// Mutable reborrow, for handing the view down a call chain.
    #[inline]
    pub fn reborrow(&mut self) -> DmaRamMut<'_> {
        DmaRamMut {
            chip: self.chip,
            second_bank: self.second_bank.as_deref_mut(),
            bus: self.bus,
        }
    }

    /// See [`DmaRam::routed_word`].
    #[inline]
    pub fn routed_word(&self, addr: u32) -> Option<u16> {
        self.view().routed_word(addr)
    }

    /// See [`DmaRam::drive`].
    #[inline]
    pub fn drive(&self, word: u16) {
        self.bus.drive(word);
    }

    /// Store `word` at `addr` when the board routes the second bank
    /// separately, decoded like [`DmaRam::routed_word`] (dropped where no
    /// DRAM is fitted), and return true; return false, storing nothing,
    /// when it does not and the channel writes the chip RAM image its own
    /// way.
    #[inline]
    pub fn write_routed_word(&mut self, addr: u32, word: u16) -> bool {
        let Some(second_bank) = self.second_bank.as_deref_mut() else {
            return false;
        };
        self.bus.drive(word);
        let (bank, off) = match decode(addr, self.chip.len()) {
            Some(Bank::First(off)) => (&mut *self.chip, off),
            Some(Bank::Second(off)) => (second_bank, off),
            None => return true,
        };
        if let Some(bytes) = bank.get_mut(off..off + 2) {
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
    fn chip_only_view_never_routes_an_address() {
        let chip = vec![0u8; DRAM_BANK_BYTES];
        let ram = DmaRam::chip_only(&chip);
        assert_eq!(ram.routed_word(0x0008_0000), None);
        assert_eq!(ram.routed_word(0x0000_1000), None);
    }

    #[test]
    fn routed_second_bank_serves_a19_addresses_from_its_own_dram() {
        let mut chip = vec![0u8; DRAM_BANK_BYTES];
        chip[0x2_0964] = 0xAB;
        chip[0x2_0965] = 0xCD;
        let mut bank = vec![0u8; DRAM_BANK_BYTES];
        bank[0x2_0964] = 0x12;
        bank[0x2_0965] = 0x34;
        let ram = DmaRam::new(&chip, Some(&bank), 0xBEEF);
        assert_eq!(ram.routed_word(0x000A_0964), Some(0x1234));
        // A19 clear selects the chip RAM in the first bank.
        assert_eq!(ram.routed_word(0x0002_0964), Some(0xABCD));
    }

    #[test]
    fn routed_first_bank_repeats_smaller_chip_ram_and_addresses_wrap_at_20_bits() {
        let mut chip = vec![0u8; 256 * 1024];
        chip[0x100] = 0x12;
        chip[0x101] = 0x34;
        let bank = vec![0u8; DRAM_BANK_BYTES];
        let ram = DmaRam::new(&chip, Some(&bank), 0);
        // 256 KiB of chip RAM repeats through the 512 KiB first bank.
        assert_eq!(ram.routed_word(0x0004_0100), Some(0x1234));
        // An 8372A has no A20: $100100 is $000100.
        assert_eq!(ram.routed_word(0x0010_0100), Some(0x1234));

        let mut chip = vec![0u8; 256 * 1024];
        let mut bank = vec![0u8; DRAM_BANK_BYTES];
        let cell = Cell::new(0);
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut bank), &cell);
        assert!(ram.write_routed_word(0x0004_0200, 0xA55A));
        assert_eq!(&chip[0x200..0x202], &[0xA5, 0x5A]);
    }

    #[test]
    fn unfitted_part_of_routed_bank_floats_and_drops_writes() {
        let mut chip = vec![0u8; DRAM_BANK_BYTES];
        let mut bank = vec![0u8; 256 * 1024];
        let cell = Cell::new(0xBEEF);
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut bank), &cell);
        // Past the 256 KiB actually fitted in the bank.
        assert_eq!(ram.routed_word(0x000C_0000), Some(0xBEEF));
        assert!(ram.write_routed_word(0x000C_0000, 0x5555));
        // Inside it.
        assert!(ram.write_routed_word(0x0008_0010, 0xA55A));
        assert_eq!(ram.routed_word(0x0008_0010), Some(0xA55A));
        assert_eq!(&bank[0x10..0x12], &[0xA5, 0x5A]);
        assert!(chip.iter().all(|&b| b == 0));

        let mut chip = vec![0u8; DRAM_BANK_BYTES];
        let mut empty: Vec<u8> = Vec::new();
        let ram = DmaRam::new(&chip, Some(&empty), 0x1234);
        assert_eq!(ram.routed_word(0x000A_0000), Some(0x1234));
        let cell = Cell::new(0x1234);
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut empty), &cell);
        assert!(ram.write_routed_word(0x000A_0000, 0xFFFF));
        assert!(chip.iter().all(|&b| b == 0));
    }

    #[test]
    fn an_undriven_read_floats_to_the_last_word_a_channel_drove() {
        let mut chip = vec![0u8; DRAM_BANK_BYTES];
        chip[0x400] = 0xAB;
        chip[0x401] = 0xCD;
        let mut empty: Vec<u8> = Vec::new();
        let cell = Cell::new(0x1234);
        let mut ram = DmaRamMut::new(&mut chip, Some(&mut empty), &cell);
        // A driven read from fitted RAM puts its word on the bus...
        assert_eq!(ram.routed_word(0x0000_0400), Some(0xABCD));
        // ...and the next read of the empty bank floats to it.
        assert_eq!(ram.routed_word(0x0008_0400), Some(0xABCD));
        // A write drives the bus too, even into the empty bank.
        assert!(ram.write_routed_word(0x0008_0000, 0x5A5A));
        assert_eq!(ram.routed_word(0x0008_0400), Some(0x5A5A));
        assert_eq!(cell.get(), 0x5A5A);

        // A side-effect-free view never moves the latch.
        let ram = DmaRam::new(&chip, Some(&empty), 0x1111);
        assert_eq!(ram.routed_word(0x0000_0400), Some(0xABCD));
        assert_eq!(ram.routed_word(0x0008_0400), Some(0x1111));
    }
}
