//! ESP32 address map: internal ROM and SRAM, RTC memories, external flash
//! through the cache MMU of each core, and the peripheral buses.

use std::collections::BTreeMap;

use crate::devices::Peripherals;
use crate::devices::dport::CacheWindow;
use rax::isa::xtensa::XtensaBus;

/// Internal ROM, I-bus view (ROM0, and ROM1 behind it).
pub const IROM_BASE: u32 = 0x4000_0000;
pub const ROM_SIZE: usize = 0x7_0000;
/// Internal ROM, D-bus view of ROM1.
pub const DROM_BASE: u32 = 0x3ff9_0000;
pub const DROM_OFFSET: usize = 0x6_0000;
pub const DROM_SIZE: usize = 0x1_0000;
/// Internal SRAM on the D-bus (SRAM2 and SRAM1).
pub const DRAM_BASE: u32 = 0x3ffa_e000;
pub const DRAM_SIZE: usize = 0x5_2000;
/// Internal SRAM on the I-bus: SRAM0 (its first 64 KB can be the flash cache of
/// the cores) and SRAM1.
pub const IRAM_BASE: u32 = 0x4007_0000;
pub const IRAM_SIZE: usize = 0x5_0000;
pub const RTC_FAST_D_BASE: u32 = 0x3ff8_0000;
pub const RTC_FAST_I_BASE: u32 = 0x400c_0000;
pub const RTC_SLOW_BASE: u32 = 0x5000_0000;
pub const RTC_MEM_SIZE: usize = 0x2000;
/// DPORT registers, the MMU tables included.
pub const DPORT_BASE: u32 = 0x3ff0_0000;
pub const DPORT_END: u32 = 0x3ff4_0000;
/// APB peripherals, seen from the DPORT bus and from the AHB bus.
pub const APB_BASE: u32 = 0x3ff4_0000;
pub const APB_END: u32 = 0x3ff8_0000;
pub const AHB_BASE: u32 = 0x6000_0000;
pub const AHB_END: u32 = 0x6004_0000;

/// The SoC as seen from the processors.
pub struct Soc {
    pub rom: Vec<u8>,
    pub dram: Vec<u8>,
    pub iram: Vec<u8>,
    pub rtc_slow: Vec<u8>,
    pub rtc_fast: Vec<u8>,
    pub periph: Peripherals,
    /// The core executing: 0 for PRO_CPU, 1 for APP_CPU.
    pub core: usize,
    /// Unmodelled peripheral registers: address -> (reads, writes).
    pub unmodelled: BTreeMap<u32, (u64, u64)>,
    /// Instruction count at the start of the current slice, and its time.
    slice_icount: u64,
    slice_ticks: u64,
    /// Ticks per CPU cycle during the slice.
    cycle_ticks: u64,
    /// Instruction count at the last [`XtensaBus::sync`].
    icount: u64,
    /// Latest time a peripheral access used: the cores run each slice in
    /// turn, and the peripherals must not see time go back.
    time_floor: u64,
    /// The last 4 KB page each core fetched from: its address, region and the
    /// offset of the page in the region.
    fetch_page: [Option<(u32, Region, usize)>; 2],
}

/// Memories instructions are fetched from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    Rom,
    Dram,
    Iram,
    Flash,
    RtcSlow,
    RtcFast,
}

impl Soc {
    pub fn new(mut rom: Vec<u8>, periph: Peripherals) -> Self {
        rom.resize(ROM_SIZE, 0);
        Soc {
            rom,
            dram: vec![0; DRAM_SIZE],
            iram: vec![0; IRAM_SIZE],
            rtc_slow: vec![0; RTC_MEM_SIZE],
            rtc_fast: vec![0; RTC_MEM_SIZE],
            periph,
            core: 0,
            unmodelled: BTreeMap::new(),
            slice_icount: 0,
            slice_ticks: 0,
            cycle_ticks: 60,
            icount: 0,
            time_floor: 0,
            fetch_page: [None; 2],
        }
    }

    fn region(&self, r: Region) -> &[u8] {
        match r {
            Region::Rom => &self.rom,
            Region::Dram => &self.dram,
            Region::Iram => &self.iram,
            Region::Flash => &self.periph.flash.data,
            Region::RtcSlow => &self.rtc_slow,
            Region::RtcFast => &self.rtc_fast,
        }
    }

    /// Region and offset of `addr`, if it is memory the executing core sees.
    #[inline]
    fn locate(&self, addr: u32) -> Option<(Region, usize)> {
        let at = |base: u32| (addr - base) as usize;
        let (region, off) = match addr {
            0x3f40_0000..0x3f80_0000 => {
                let flash = self
                    .periph
                    .dport
                    .cache_map(self.core, CacheWindow::Drom0, addr)?;
                (Region::Flash, flash)
            }
            0x3ff8_0000..0x3ff8_2000 if self.core == 0 => (Region::RtcFast, at(RTC_FAST_D_BASE)),
            0x3ff9_0000..0x3ffa_0000 => (Region::Rom, DROM_OFFSET + at(DROM_BASE)),
            0x3ffa_e000..0x4000_0000 => (Region::Dram, at(DRAM_BASE)),
            0x4000_0000..0x4007_0000 => (Region::Rom, at(IROM_BASE)),
            0x4007_0000..0x400c_0000 => (Region::Iram, at(IRAM_BASE)),
            0x400c_0000..0x400c_2000 if self.core == 0 => (Region::RtcFast, at(RTC_FAST_I_BASE)),
            0x400c_2000..0x4040_0000 => {
                let flash = self
                    .periph
                    .dport
                    .cache_map(self.core, CacheWindow::Iram0, addr)?;
                (Region::Flash, flash)
            }
            0x5000_0000..0x5000_2000 => (Region::RtcSlow, at(RTC_SLOW_BASE)),
            _ => return None,
        };
        (off < self.region(region).len()).then_some((region, off))
    }

    /// Forgets the fetch pages (after the MMU or the cache configuration changed).
    pub fn invalidate_fetch(&mut self) {
        self.fetch_page = [None; 2];
    }

    /// Starts an execution slice at `ticks`, the processor having executed `icount`
    /// instructions.
    pub fn begin_slice(&mut self, ticks: u64, icount: u64) {
        self.slice_ticks = ticks;
        self.slice_icount = icount;
        self.icount = icount;
        self.cycle_ticks = self.periph.cycle_ticks();
    }

    /// The current time, in ticks.
    #[inline]
    pub fn now(&self) -> u64 {
        self.slice_ticks + (self.icount - self.slice_icount) * self.cycle_ticks
    }

    /// The time of a peripheral access: the executing core's time, or a
    /// later one already seen by the peripherals.
    fn access_time(&mut self) -> u64 {
        let t = self.now().max(self.time_floor);
        self.time_floor = t;
        t
    }

    /// Latest time a peripheral access used.
    pub fn time_floor(&self) -> u64 {
        self.time_floor
    }

    /// Ends the slice at instruction count `icount`, returning its time.
    pub fn end_slice(&mut self, icount: u64) -> u64 {
        self.icount = icount;
        self.now()
    }

    /// The processor interrupt lines of the executing core.
    pub fn irq_lines(&mut self) -> u32 {
        self.periph.irq_lines(self.core)
    }

    /// Memory backing `addr` for `len` bytes, if it is RAM or ROM (not MMIO).
    #[inline]
    fn mem(&self, addr: u32, len: usize) -> Option<&[u8]> {
        let (region, off) = self.locate(addr)?;
        self.region(region).get(off..off.checked_add(len)?)
    }

    #[inline]
    fn mem_mut(&mut self, addr: u32, len: usize) -> Option<&mut [u8]> {
        let (region, off) = self.locate(addr)?;
        let buf: &mut [u8] = match region {
            Region::Dram => &mut self.dram,
            Region::Iram => &mut self.iram,
            Region::RtcSlow => &mut self.rtc_slow,
            Region::RtcFast => &mut self.rtc_fast,
            Region::Rom | Region::Flash => return None,
        };
        buf.get_mut(off..off.checked_add(len)?)
    }

    /// The peripheral address `addr` decodes to: the AHB view of the APB
    /// peripherals is the same registers as their DPORT view.
    fn periph_addr(addr: u32) -> Option<u32> {
        match addr {
            DPORT_BASE..APB_END => Some(addr),
            AHB_BASE..AHB_END => Some(addr - AHB_BASE + APB_BASE),
            _ => None,
        }
    }

    /// Reads `len` bytes of guest memory (RAM, ROM or mapped flash) for the host.
    pub fn read_bytes(&self, addr: u32, len: usize) -> Option<Vec<u8>> {
        self.mem(addr, len).map(|b| b.to_vec())
    }

    /// Writes guest RAM for the host.
    pub fn write_bytes(&mut self, addr: u32, bytes: &[u8]) -> bool {
        match self.mem_mut(addr, bytes.len()) {
            Some(b) => {
                b.copy_from_slice(bytes);
                true
            }
            None => false,
        }
    }

    pub fn read_u32(&self, addr: u32) -> Option<u32> {
        self.mem(addr, 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }

    fn mmio_read(&mut self, addr: u32) -> u32 {
        match self.periph.read(addr) {
            Some(v) => v,
            None => {
                self.unmodelled.entry(addr).or_default().0 += 1;
                0
            }
        }
    }

    fn mmio_write(&mut self, addr: u32, value: u32, mask: u32) {
        let now = self.access_time();
        let value = if mask == u32::MAX {
            value
        } else {
            let old = self.periph.read(addr).unwrap_or(0);
            (old & !mask) | (value & mask)
        };
        if !self.periph.write(addr, value, now) {
            self.unmodelled.entry(addr).or_default().1 += 1;
        }
        if self.periph.dport.take_cache_changed() {
            self.invalidate_fetch();
        }
    }

    /// Fetch across a page end or region end.
    fn fetch_slow(&mut self, addr: u32) -> Result<u32, ()> {
        if let Some(b) = self.mem(addr, 4) {
            return Ok(u32::from_le_bytes(b.try_into().unwrap()));
        }
        let mut word = [0u8; 4];
        word[0] = self.mem(addr, 1).ok_or(())?[0];
        for (i, b) in word.iter_mut().enumerate().skip(1) {
            if let Some(v) = self.mem(addr.wrapping_add(i as u32), 1) {
                *b = v[0];
            }
        }
        Ok(u32::from_le_bytes(word))
    }
}

impl XtensaBus for Soc {
    #[inline]
    fn fetch(&mut self, addr: u32) -> Result<u32, ()> {
        let page = addr & !0xfff;
        let off = (addr & 0xfff) as usize;
        if off > 0xffc {
            return self.fetch_slow(addr);
        }
        let (region, base) = match self.fetch_page[self.core] {
            Some((p, r, b)) if p == page => (r, b),
            _ => match self.locate(page) {
                Some((r, b)) if b + 0x1000 <= self.region(r).len() => {
                    self.fetch_page[self.core] = Some((page, r, b));
                    (r, b)
                }
                _ => return self.fetch_slow(addr),
            },
        };
        let b = &self.region(region)[base + off..base + off + 4];
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    fn read8(&mut self, addr: u32) -> Result<u8, ()> {
        if let Some(b) = self.mem(addr, 1) {
            return Ok(b[0]);
        }
        let a = Self::periph_addr(addr).ok_or(())?;
        Ok((self.mmio_read(a & !3) >> ((a & 3) * 8)) as u8)
    }

    #[inline]
    fn read16(&mut self, addr: u32) -> Result<u16, ()> {
        if let Some(b) = self.mem(addr, 2) {
            return Ok(u16::from_le_bytes([b[0], b[1]]));
        }
        let a = Self::periph_addr(addr).ok_or(())?;
        Ok((self.mmio_read(a & !3) >> ((a & 2) * 8)) as u16)
    }

    #[inline]
    fn read32(&mut self, addr: u32) -> Result<u32, ()> {
        if let Some(b) = self.mem(addr, 4) {
            return Ok(u32::from_le_bytes(b.try_into().unwrap()));
        }
        let a = Self::periph_addr(addr).ok_or(())?;
        Ok(self.mmio_read(a & !3))
    }

    #[inline]
    fn write8(&mut self, addr: u32, value: u8) -> Result<(), ()> {
        if let Some(b) = self.mem_mut(addr, 1) {
            b[0] = value;
            return Ok(());
        }
        let a = Self::periph_addr(addr).ok_or(())?;
        let sh = (a & 3) * 8;
        self.mmio_write(a & !3, u32::from(value) << sh, 0xff << sh);
        Ok(())
    }

    #[inline]
    fn write16(&mut self, addr: u32, value: u16) -> Result<(), ()> {
        if let Some(b) = self.mem_mut(addr, 2) {
            b.copy_from_slice(&value.to_le_bytes());
            return Ok(());
        }
        let a = Self::periph_addr(addr).ok_or(())?;
        let sh = (a & 2) * 8;
        self.mmio_write(a & !3, u32::from(value) << sh, 0xffff << sh);
        Ok(())
    }

    #[inline]
    fn write32(&mut self, addr: u32, value: u32) -> Result<(), ()> {
        if let Some(b) = self.mem_mut(addr, 4) {
            b.copy_from_slice(&value.to_le_bytes());
            return Ok(());
        }
        let a = Self::periph_addr(addr).ok_or(())?;
        self.mmio_write(a & !3, value, u32::MAX);
        Ok(())
    }

    #[inline]
    fn sync(&mut self, icount: u64) -> Option<u32> {
        self.icount = icount;
        if self.periph.irq_dirty {
            self.periph.irq_dirty = false;
            return Some(self.irq_lines());
        }
        None
    }
}
