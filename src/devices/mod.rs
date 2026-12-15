//! ESP32 peripherals.
//!
//! [`Peripherals`] decodes the DPORT and APB register space
//! (0x3FF0_0000..0x3FF8_0000) to the device models, combines their interrupt
//! outputs through the interrupt matrix, and reports when the next timed event
//! (timer alarm, UART byte) is due. Times are in ticks of [`TICK_HZ`].

pub mod dport;
pub mod efuse;
pub mod gpio;
pub mod intmatrix;
pub mod regfile;
pub mod rtc_cntl;
pub mod sha;
pub mod spi;
pub mod timg;
pub mod uart;

use dport::Dport;
use efuse::Efuse;
use gpio::Gpio;
use intmatrix::SOURCES;
use regfile::RegFile;
use rtc_cntl::{ResetRequest, RtcCntl};
use sha::Sha;
use spi::{Flash, Spi};
use timg::Timg;
use uart::Uart;

/// Ticks per second.
pub const TICK_HZ: u64 = 2_400_000_000;

/// GPIO_STRAP value for booting from SPI flash.
pub const STRAP_SPI_BOOT: u32 = 0x12;

const XTAL_HZ: u64 = 40_000_000;
const PLL_APB_HZ: u64 = 80_000_000;

/// Interrupt matrix source numbers.
pub mod source {
    pub const TG0_T0: usize = 14;
    pub const TG1_T0: usize = 18;
    pub const FROM_CPU_INTR0: usize = 24;
    pub const UART0: usize = 34;
    pub const EFUSE: usize = 44;
}

/// APB_CTRL (SYSCON) SYSCLK_CONF: PRE_DIV_CNT divides the crystal or 8 MHz
/// clock for the CPU.
const APB_CTRL_BASE: u32 = 0x3ff6_6000;
const SYSCLK_CONF: u32 = 0x000;
/// APB_CTRL DATE: bit 31 is the third chip revision bit (ECO3).
const APB_CTRL_DATE: u32 = 0x07c;
/// The random number generator, in the Wi-Fi block.
const RNG_DATA: u32 = 0x3ff7_5144;

pub struct PeripheralsConfig {
    /// Flash image (its size picks the flash capacity).
    pub flash: Vec<u8>,
    pub efuse: Efuse,
    pub strap: u32,
}

pub struct Peripherals {
    pub dport: Dport,
    pub rtc_cntl: RtcCntl,
    pub uart: [Uart; 3],
    pub timg: [Timg; 2],
    pub efuse: Efuse,
    pub gpio: Gpio,
    pub sha: Sha,
    pub spi0: Spi,
    pub spi1: Spi,
    pub flash: Flash,
    /// Peripherals whose registers only read back what was written.
    regfiles: Vec<(u32, RegFile)>,
    rng: u64,
    /// The interrupt lines must be recomputed.
    pub irq_dirty: bool,
}

/// Register files: base, size, name.
const REGFILES: &[(u32, u32, &str)] = &[
    (0x3ff4_7000, 0x1000, "frc_timer"),
    (0x3ff4_8400, 0x0c00, "rtc_periph"),
    (0x3ff6_6000, 0x1000, "apb_ctrl"),
];

impl Peripherals {
    pub fn new(cfg: PeripheralsConfig) -> Self {
        let regfiles = REGFILES
            .iter()
            .map(|&(base, size, name)| {
                let mut rf = RegFile::new(name, size);
                if name == "apb_ctrl" {
                    rf = rf.with_fixed(APB_CTRL_DATE, 0x1604_2000 | (1 << 31));
                }
                (base, rf)
            })
            .collect();
        Peripherals {
            dport: Dport::new(),
            rtc_cntl: RtcCntl::new(),
            uart: [Uart::new(), Uart::new(), Uart::new()],
            timg: [Timg::new(), Timg::new()],
            efuse: cfg.efuse,
            gpio: Gpio::new(cfg.strap),
            sha: Sha::new(),
            spi0: Spi::new("spi0"),
            spi1: Spi::new("spi1"),
            flash: Flash::new(cfg.flash),
            regfiles,
            rng: 0x2545_f491_4f6c_dd1d,
            irq_dirty: true,
        }
    }

    /// System reset: every peripheral but RTC_CNTL, the eFuses and the flash array.
    pub fn reset(&mut self) {
        self.dport.reset();
        for u in &mut self.uart {
            u.reset();
        }
        for t in &mut self.timg {
            t.reset();
        }
        self.gpio.reset();
        self.sha.reset();
        self.spi0.reset();
        self.spi1.reset();
        self.flash.reset();
        for (_, rf) in &mut self.regfiles {
            rf.reset();
        }
        self.irq_dirty = true;
    }

    /// The next reset the firmware requested, if any.
    pub fn take_reset(&mut self) -> Option<ResetRequest> {
        self.rtc_cntl.pending_reset.pop()
    }

    /// The firmware asked for a reset.
    pub fn reset_pending(&self) -> bool {
        !self.rtc_cntl.pending_reset.is_empty()
    }

    fn pre_div(&self) -> u64 {
        let conf = self
            .regfiles
            .iter()
            .find(|(base, _)| *base == APB_CTRL_BASE);
        conf.map_or(0, |(_, rf)| u64::from(rf.get(SYSCLK_CONF) & 0x3ff)) + 1
    }

    /// CPU clock in Hz.
    pub fn cpu_hz(&self) -> u64 {
        match self.rtc_cntl.soc_clk_sel() {
            0 => XTAL_HZ / self.pre_div(),
            1 => [80_000_000, 160_000_000, 240_000_000]
                [(self.dport.cpu_period_sel() as usize).min(2)],
            2 => 8_000_000 / self.pre_div(),
            _ => PLL_APB_HZ,
        }
    }

    /// APB clock in Hz: 80 MHz from the PLL, else the CPU clock.
    pub fn apb_hz(&self) -> u64 {
        match self.rtc_cntl.soc_clk_sel() {
            1 | 3 => PLL_APB_HZ,
            _ => self.cpu_hz(),
        }
    }

    /// Ticks per CPU cycle.
    pub fn cycle_ticks(&self) -> u64 {
        TICK_HZ / self.cpu_hz()
    }

    /// Levels of the interrupt sources.
    pub fn source_levels(&self) -> [bool; SOURCES] {
        let mut l = [false; SOURCES];
        for (g, base) in [source::TG0_T0, source::TG1_T0].into_iter().enumerate() {
            l[base..base + 4].copy_from_slice(&self.timg[g].irqs());
        }
        l[source::FROM_CPU_INTR0..source::FROM_CPU_INTR0 + 4]
            .copy_from_slice(&self.dport.from_cpu());
        for (i, u) in self.uart.iter().enumerate() {
            l[source::UART0 + i] = u.irq();
        }
        l[source::EFUSE] = self.efuse.irq();
        l
    }

    /// Interrupt lines of `core` (0 PRO_CPU, 1 APP_CPU).
    pub fn irq_lines(&self, core: usize) -> u32 {
        self.dport.intmatrix.lines(core, &self.source_levels())
    }

    /// Time of the next timed event after `now`, if any.
    pub fn next_event(&self, now: u64) -> Option<u64> {
        let t = self.timg.iter().filter_map(|t| t.next_event(now));
        let u = self.uart.iter().filter_map(|u| u.next_event());
        t.chain(u).chain(self.efuse.next_event()).min()
    }

    /// Advances the timed state to `now`.
    pub fn update(&mut self, now: u64) {
        let apb = self.apb_hz();
        let mut changed = self.efuse.update(now);
        for t in &mut self.timg {
            t.apb_hz = apb;
            changed |= t.update(now);
        }
        for u in &mut self.uart {
            u.apb_hz = apb;
            changed |= u.update(now);
        }
        if changed {
            self.irq_dirty = true;
        }
    }

    fn regfile(&mut self, addr: u32) -> Option<(u32, &mut RegFile)> {
        self.regfiles
            .iter_mut()
            .find(|(base, rf)| addr >= *base && rf.contains(addr - *base))
            .map(|(base, rf)| (addr - *base, rf))
    }

    /// Reads a register, `addr` in 0x3FF0_0000..0x3FF8_0000. None for an
    /// unmodelled address.
    pub fn read(&mut self, addr: u32) -> Option<u32> {
        let off = addr & 0xfff;
        Some(match addr >> 12 {
            0x3ff00 | 0x3ff10..0x3ff14 => {
                let levels = self.source_levels();
                self.dport.read(addr - 0x3ff0_0000, &levels)
            }
            0x3ff03 => self.sha.read(off),
            0x3ff40 => self.uart[0].read(off),
            0x3ff42 => self.spi1.read(off),
            0x3ff43 => self.spi0.read(off),
            0x3ff44 => self.gpio.read(off),
            0x3ff48 if off < 0x400 => self.rtc_cntl.read(off)?,
            0x3ff49 | 0x3ff4a => self.gpio.iomux_read(addr - 0x3ff4_9000),
            0x3ff50 => self.uart[1].read(off),
            0x3ff5a => self.efuse.read(off),
            0x3ff5f => self.timg[0].read(off),
            0x3ff60 => self.timg[1].read(off),
            0x3ff6e => self.uart[2].read(off),
            _ if addr == RNG_DATA => {
                // xorshift64*
                self.rng ^= self.rng >> 12;
                self.rng ^= self.rng << 25;
                self.rng ^= self.rng >> 27;
                (self.rng.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
            }
            _ => return self.regfile(addr).map(|(o, rf)| rf.read(o)),
        })
    }

    /// Writes a register, `addr` in 0x3FF0_0000..0x3FF8_0000. Returns false
    /// for an unmodelled address.
    pub fn write(&mut self, addr: u32, v: u32, now: u64) -> bool {
        let off = addr & 0xfff;
        let irq = match addr >> 12 {
            0x3ff00 | 0x3ff10..0x3ff14 => self.dport.write(addr - 0x3ff0_0000, v),
            0x3ff03 => {
                self.sha.write(off, v);
                false
            }
            0x3ff40 => self.uart[0].write(off, v, now),
            0x3ff42 => {
                self.spi1.write(off, v, &mut self.flash);
                false
            }
            0x3ff43 => {
                self.spi0.write(off, v, &mut self.flash);
                false
            }
            0x3ff44 => {
                self.gpio.write(off, v);
                false
            }
            0x3ff48 if off < 0x400 => {
                if !self.rtc_cntl.write(off, v, now) {
                    return false;
                }
                false
            }
            0x3ff49 | 0x3ff4a => {
                self.gpio.iomux_write(addr - 0x3ff4_9000, v);
                false
            }
            0x3ff50 => self.uart[1].write(off, v, now),
            0x3ff5a => self.efuse.write(off, v, now),
            0x3ff5f => self.timg[0].write(off, v, now),
            0x3ff60 => self.timg[1].write(off, v, now),
            0x3ff6e => self.uart[2].write(off, v, now),
            _ if addr == RNG_DATA => false,
            _ => match self.regfile(addr) {
                Some((o, rf)) => {
                    rf.write(o, v);
                    false
                }
                None => return false,
            },
        };
        if irq {
            self.irq_dirty = true;
        }
        true
    }
}
