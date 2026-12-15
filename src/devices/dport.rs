//! DPORT registers (0x3FF0_0000..0x3FF4_0000): APP_CPU control, the CPU clock
//! divider, the flash cache of each core with its MMU table, the interrupt
//! matrix and the cross-core interrupts.
//!
//! Other DPORT registers read back what was written.

use super::intmatrix::{IntMatrix, SOURCES};

const APPCPU_RESET: u32 = 0x02c;
const APPCPU_CLK: u32 = 0x030;
const APPCPU_RUNSTALL: u32 = 0x034;
const CPU_PER_CONF: u32 = 0x03c;
const PRO_CACHE_CTRL: u32 = 0x040;
const PRO_CACHE_CTRL1: u32 = 0x044;
const APP_CACHE_CTRL: u32 = 0x058;
const APP_CACHE_CTRL1: u32 = 0x05c;
const FROM_CPU_0: u32 = 0x0dc;
const FROM_CPU_3: u32 = 0x0e8;
const PRO_INTR_STATUS: u32 = 0x0ec;
const APP_INTR_STATUS: u32 = 0x0f8;
const PRO_INTR_MAP: u32 = 0x104;
const APP_INTR_MAP: u32 = 0x218;
const PRO_DCACHE_DBUG0: u32 = 0x3f0;
const APP_DCACHE_DBUG0: u32 = 0x418;
const DATE: u32 = 0xffc;
/// MMU tables of PRO_CPU and APP_CPU.
const PRO_MMU: u32 = 0x1_0000;
const APP_MMU: u32 = 0x1_2000;
const MMU_ENTRIES: usize = 512;

const CACHE_FLUSH_ENA: u32 = 1 << 4;
const CACHE_FLUSH_DONE: u32 = 1 << 5;
const CACHE_ENA: u32 = 1 << 3;
const MASK_IRAM0: u32 = 1 << 0;
const MASK_DROM0: u32 = 1 << 4;
/// DCACHE_DBUG0 CACHE_STATE: idle.
const CACHE_STATE_IDLE: u32 = 1 << 7;

const MMU_INVALID: u32 = 1 << 8;
const MMU_PAGE: u32 = 0xff;
const PAGE_BITS: u32 = 16;

/// The flash windows of a core's cache.
#[derive(Clone, Copy)]
pub enum CacheWindow {
    /// Data, 0x3F40_0000..0x3F80_0000: MMU entries 0..64.
    Drom0,
    /// Instructions, 0x4000_0000..0x4040_0000: MMU entries 64..128.
    Iram0,
}

pub struct Dport {
    regs: Vec<u32>,
    mmu: [[u32; MMU_ENTRIES]; 2],
    pub intmatrix: IntMatrix,
    from_cpu: [bool; 4],
    app_reset: bool,
    app_clk: bool,
    app_stall: bool,
    /// APP_CPU left reset since the machine last asked.
    app_reset_released: bool,
    /// The cache configuration or an MMU entry changed since the bus last asked.
    cache_changed: bool,
}

impl Default for Dport {
    fn default() -> Self {
        Self::new()
    }
}

impl Dport {
    pub fn new() -> Self {
        let mut d = Dport {
            regs: vec![0; 0x400],
            mmu: [[0; MMU_ENTRIES]; 2],
            intmatrix: IntMatrix::new(),
            from_cpu: [false; 4],
            app_reset: true,
            app_clk: false,
            app_stall: false,
            app_reset_released: false,
            cache_changed: true,
        };
        d.reset();
        d
    }

    pub fn reset(&mut self) {
        self.regs.fill(0);
        self.mmu = [[0; MMU_ENTRIES]; 2];
        self.intmatrix.reset();
        self.from_cpu = [false; 4];
        self.app_reset = true;
        self.app_clk = false;
        self.app_stall = false;
        self.app_reset_released = false;
        self.cache_changed = true;
    }

    /// Whether APP_CPU is out of reset, clocked and not stalled.
    pub fn app_cpu_runs(&self) -> bool {
        !self.app_reset && self.app_clk && !self.app_stall
    }

    /// Whether APP_CPU left reset since the last call.
    pub fn take_app_reset(&mut self) -> bool {
        std::mem::take(&mut self.app_reset_released)
    }

    pub fn take_cache_changed(&mut self) -> bool {
        std::mem::take(&mut self.cache_changed)
    }

    /// CPUPERIOD_SEL: the CPU clock is 80, 160 or 240 MHz when the PLL clocks
    /// the SoC.
    pub fn cpu_period_sel(&self) -> u32 {
        self.get(CPU_PER_CONF) & 3
    }

    pub fn from_cpu(&self) -> [bool; 4] {
        self.from_cpu
    }

    fn get(&self, off: u32) -> u32 {
        self.regs[(off / 4) as usize]
    }

    fn set(&mut self, off: u32, v: u32) {
        self.regs[(off / 4) as usize] = v;
    }

    /// Offset in flash of `addr` in a cache window of `core`, if the cache maps it.
    #[inline]
    pub fn cache_map(&self, core: usize, window: CacheWindow, addr: u32) -> Option<usize> {
        let (ctrl, ctrl1) = if core == 0 {
            (PRO_CACHE_CTRL, PRO_CACHE_CTRL1)
        } else {
            (APP_CACHE_CTRL, APP_CACHE_CTRL1)
        };
        let (mask, first, base) = match window {
            CacheWindow::Drom0 => (MASK_DROM0, 0, 0x3f40_0000),
            CacheWindow::Iram0 => (MASK_IRAM0, 64, 0x4000_0000),
        };
        if self.get(ctrl) & CACHE_ENA == 0 || self.get(ctrl1) & mask != 0 {
            return None;
        }
        let off = addr - base;
        let entry = self.mmu[core][first + (off >> PAGE_BITS) as usize];
        if entry & MMU_INVALID != 0 {
            return None;
        }
        Some((((entry & MMU_PAGE) << PAGE_BITS) | (off & ((1 << PAGE_BITS) - 1))) as usize)
    }

    /// Reads the register at `off` from the DPORT base.
    pub fn read(&self, off: u32, levels: &[bool; SOURCES]) -> u32 {
        match off {
            PRO_MMU..0x1_0800 => self.mmu[0][((off - PRO_MMU) / 4) as usize],
            APP_MMU..0x1_2800 => self.mmu[1][((off - APP_MMU) / 4) as usize],
            APPCPU_RESET => u32::from(self.app_reset),
            APPCPU_CLK => u32::from(self.app_clk),
            APPCPU_RUNSTALL => u32::from(self.app_stall),
            FROM_CPU_0..=FROM_CPU_3 => u32::from(self.from_cpu[((off - FROM_CPU_0) / 4) as usize]),
            PRO_INTR_STATUS..APP_INTR_STATUS => {
                IntMatrix::status(levels, (off - PRO_INTR_STATUS) / 4)
            }
            APP_INTR_STATUS..PRO_INTR_MAP => IntMatrix::status(levels, (off - APP_INTR_STATUS) / 4),
            PRO_INTR_MAP..APP_INTR_MAP => self.intmatrix.map(0, (off - PRO_INTR_MAP) / 4),
            APP_INTR_MAP..0x32c => self.intmatrix.map(1, (off - APP_INTR_MAP) / 4),
            PRO_DCACHE_DBUG0 | APP_DCACHE_DBUG0 => CACHE_STATE_IDLE,
            DATE => 0x0160_5190,
            0..0x1000 => self.get(off),
            _ => 0,
        }
    }

    /// Writes the register at `off` from the DPORT base. Returns whether the
    /// interrupt state may have changed.
    pub fn write(&mut self, off: u32, v: u32) -> bool {
        match off {
            PRO_MMU..0x1_0800 => {
                self.mmu[0][((off - PRO_MMU) / 4) as usize] = v & 0x1ff;
                self.cache_changed = true;
                false
            }
            APP_MMU..0x1_2800 => {
                self.mmu[1][((off - APP_MMU) / 4) as usize] = v & 0x1ff;
                self.cache_changed = true;
                false
            }
            APPCPU_RESET => {
                let was = self.app_reset;
                self.app_reset = v & 1 != 0;
                if was && !self.app_reset {
                    self.app_reset_released = true;
                }
                false
            }
            APPCPU_CLK => {
                self.app_clk = v & 1 != 0;
                false
            }
            APPCPU_RUNSTALL => {
                self.app_stall = v & 1 != 0;
                false
            }
            PRO_CACHE_CTRL | APP_CACHE_CTRL => {
                let v = if v & CACHE_FLUSH_ENA != 0 {
                    (v & !CACHE_FLUSH_ENA) | CACHE_FLUSH_DONE
                } else {
                    v
                };
                self.set(off, v);
                self.cache_changed = true;
                false
            }
            PRO_CACHE_CTRL1 | APP_CACHE_CTRL1 => {
                self.set(off, v);
                self.cache_changed = true;
                false
            }
            FROM_CPU_0..=FROM_CPU_3 => {
                self.from_cpu[((off - FROM_CPU_0) / 4) as usize] = v & 1 != 0;
                true
            }
            PRO_INTR_STATUS..PRO_INTR_MAP | DATE => false,
            PRO_INTR_MAP..APP_INTR_MAP => {
                self.intmatrix.set_map(0, (off - PRO_INTR_MAP) / 4, v);
                true
            }
            APP_INTR_MAP..0x32c => {
                self.intmatrix.set_map(1, (off - APP_INTR_MAP) / 4, v);
                true
            }
            0..0x1000 => {
                self.set(off, v);
                false
            }
            _ => false,
        }
    }
}
