//! RTC_CNTL (0x3FF4_8000): reset causes and software resets, CPU stalls, the
//! SoC clock source, RTC time and the retention registers.
//!
//! Other registers read back what was written. RTC_CNTL is in the RTC domain:
//! a system reset keeps its state.

use super::TICK_HZ;

const OPTIONS0: u32 = 0x000;
const TIME_UPDATE: u32 = 0x00c;
const TIME0: u32 = 0x010;
const TIME1: u32 = 0x014;
const RESET_STATE: u32 = 0x034;
const CLK_CONF: u32 = 0x070;
const SW_CPU_STALL: u32 = 0x0ac;
const DATE: u32 = 0x13c;
const SIZE: u32 = 0x140;

const SW_SYS_RESET: u32 = 1 << 31;
const SW_PROCPU_RESET: u32 = 1 << 5;
const SW_APPCPU_RESET: u32 = 1 << 4;
const TIME_UPDATE_REQ: u32 = 1 << 31;
const TIME_VALID: u32 = 1 << 30;
const STAT_VECTOR_SEL: u32 = (1 << 12) | (1 << 13);
/// SW_STALL_*_C1 (6 bits) above SW_STALL_*_C0 (2 bits) that stall a core.
const STALL_KEY: u32 = 0x86;

/// The RTC slow clock: the 150 kHz RC oscillator.
const SLOW_CLK_HZ: u64 = 150_000;

/// Reset causes, as RESET_STATE reports them.
pub mod cause {
    pub const POWERON: u32 = 1;
    pub const SW_SYS: u32 = 3;
    pub const SW_CPU: u32 = 12;
}

/// What the firmware asked to reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetRequest {
    /// The digital system: both cores and the peripherals.
    System,
    /// One core, by index.
    Cpu(usize),
}

pub struct RtcCntl {
    regs: Vec<u32>,
    reset_cause: [u32; 2],
    time_latched: u64,
    pub pending_reset: Vec<ResetRequest>,
}

impl Default for RtcCntl {
    fn default() -> Self {
        Self::new()
    }
}

impl RtcCntl {
    pub fn new() -> Self {
        let mut regs = vec![0; (SIZE / 4) as usize];
        regs[(RESET_STATE / 4) as usize] = STAT_VECTOR_SEL;
        // The CPU on the crystal, the RTC fast clock on the 8 MHz oscillator.
        regs[(CLK_CONF / 4) as usize] = (1 << 29) | 0x2210;
        RtcCntl {
            regs,
            reset_cause: [cause::POWERON; 2],
            time_latched: 0,
            pending_reset: Vec::new(),
        }
    }

    fn get(&self, off: u32) -> u32 {
        self.regs[(off / 4) as usize]
    }

    fn set(&mut self, off: u32, v: u32) {
        self.regs[(off / 4) as usize] = v;
    }

    /// SOC_CLK_SEL: 0 crystal, 1 PLL, 2 8 MHz oscillator, 3 audio PLL.
    pub fn soc_clk_sel(&self) -> u32 {
        (self.get(CLK_CONF) >> 27) & 3
    }

    /// Whether the software stall of `core` holds it.
    pub fn stalled(&self, core: usize) -> bool {
        let (c1_shift, c0_shift) = if core == 0 { (26, 2) } else { (20, 0) };
        let c1 = (self.get(SW_CPU_STALL) >> c1_shift) & 0x3f;
        let c0 = (self.get(OPTIONS0) >> c0_shift) & 3;
        (c1 << 2) | c0 == STALL_KEY
    }

    pub fn read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            TIME_UPDATE => self.get(TIME_UPDATE) | TIME_VALID,
            TIME0 => self.time_latched as u32,
            TIME1 => (self.time_latched >> 32) as u32,
            RESET_STATE => {
                (self.get(RESET_STATE) & STAT_VECTOR_SEL)
                    | self.reset_cause[0]
                    | (self.reset_cause[1] << 6)
            }
            DATE => 0x0160_4280,
            o if o < SIZE => self.get(o),
            _ => return None,
        })
    }

    pub fn write(&mut self, off: u32, v: u32, now: u64) -> bool {
        match off {
            OPTIONS0 => {
                if v & SW_SYS_RESET != 0 {
                    self.reset_cause = [cause::SW_SYS; 2];
                    self.pending_reset.push(ResetRequest::System);
                }
                for (core, bit) in [(0, SW_PROCPU_RESET), (1, SW_APPCPU_RESET)] {
                    if v & bit != 0 {
                        self.reset_cause[core] = cause::SW_CPU;
                        self.pending_reset.push(ResetRequest::Cpu(core));
                    }
                }
                self.set(
                    OPTIONS0,
                    v & !(SW_SYS_RESET | SW_PROCPU_RESET | SW_APPCPU_RESET),
                );
            }
            TIME_UPDATE => {
                if v & TIME_UPDATE_REQ != 0 {
                    self.time_latched =
                        (u128::from(now) * u128::from(SLOW_CLK_HZ) / u128::from(TICK_HZ)) as u64;
                }
                self.set(TIME_UPDATE, v & !TIME_UPDATE_REQ);
            }
            RESET_STATE => self.set(RESET_STATE, v & STAT_VECTOR_SEL),
            TIME0 | TIME1 | DATE => {}
            o if o < SIZE => self.set(o, v),
            _ => return false,
        }
        true
    }
}
