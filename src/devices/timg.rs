//! Timer groups (TIMG0 0x3FF5_F000, TIMG1 0x3FF6_0000): two 64-bit timers and
//! the LACT timer with alarms, the main watchdog (interrupt stages only) and
//! the RTC slow clock calibration.

use super::TICK_HZ;

const T1_OFFSET: u32 = 0x24;
const WDTCONFIG0: u32 = 0x48;
const WDTCONFIG5: u32 = 0x5c;
const WDTFEED: u32 = 0x60;
const WDTWPROTECT: u32 = 0x64;
const RTCCALICFG: u32 = 0x68;
const RTCCALICFG1: u32 = 0x6c;
/// LACT: a timer with LACTRTC between its configuration and its count.
const LACTCONFIG: u32 = 0x70;
const LACTRTC: u32 = 0x74;
const LACT_END: u32 = 0x98;
const INT_ENA: u32 = 0x98;
const INT_RAW: u32 = 0x9c;
const INT_ST: u32 = 0xa0;
const INT_CLR: u32 = 0xa4;
const DATE: u32 = 0xf8;

const WDT_KEY: u32 = 0x50d8_3aa1;
/// Interrupt bits: T0, T1, WDT, LACT.
const INT_WDT: u32 = 1 << 2;
const INT_MASK: u32 = 0xf;

const CONFIG_EN: u32 = 1 << 31;
const CONFIG_INCREASE: u32 = 1 << 30;
const CONFIG_AUTORELOAD: u32 = 1 << 29;
const CONFIG_ALARM_EN: u32 = 1 << 10;
const CAL_START: u32 = 1 << 31;
const CAL_RDY: u32 = 1 << 15;
const CAL_START_CYCLING: u32 = 1 << 12;

const XTAL_HZ: u64 = 40_000_000;

#[derive(Default)]
struct Timer {
    config: u32,
    /// Count at `base_time`.
    base_value: u64,
    base_time: u64,
    latched: u64,
    alarm: u64,
    load: u64,
}

impl Timer {
    fn enabled(&self) -> bool {
        self.config & CONFIG_EN != 0
    }

    fn increase(&self) -> bool {
        self.config & CONFIG_INCREASE != 0
    }

    fn rate(&self, apb_hz: u64) -> u64 {
        let div = match (self.config >> 13) & 0xffff {
            0 => 65536,
            1 => 2,
            d => u64::from(d),
        };
        apb_hz / div
    }

    fn elapsed(&self, now: u64, apb_hz: u64) -> u64 {
        (u128::from(now - self.base_time) * u128::from(self.rate(apb_hz)) / u128::from(TICK_HZ))
            as u64
    }

    fn value(&self, now: u64, apb_hz: u64) -> u64 {
        if !self.enabled() {
            return self.base_value;
        }
        let ticks = self.elapsed(now, apb_hz);
        if self.increase() {
            self.base_value.wrapping_add(ticks)
        } else {
            self.base_value.wrapping_sub(ticks)
        }
    }

    fn rebase(&mut self, now: u64, apb_hz: u64) {
        self.base_value = self.value(now, apb_hz);
        self.base_time = now;
    }

    /// Time the alarm fires, if armed.
    fn alarm_time(&self, now: u64, apb_hz: u64) -> Option<u64> {
        if !self.enabled() || self.config & CONFIG_ALARM_EN == 0 {
            return None;
        }
        let value = self.value(now, apb_hz);
        let ticks = if self.increase() {
            self.alarm.wrapping_sub(value)
        } else {
            value.wrapping_sub(self.alarm)
        };
        if ticks == 0 || ticks > (1 << 63) {
            return Some(now);
        }
        // The first time the count reaches the alarm.
        let rate = u128::from(self.rate(apb_hz));
        let target = u128::from(self.elapsed(now, apb_hz)) + u128::from(ticks);
        Some(self.base_time + (target * u128::from(TICK_HZ)).div_ceil(rate) as u64)
    }

    fn read(&self, o: u32) -> u32 {
        match o {
            0x00 => self.config,
            0x04 => self.latched as u32,
            0x08 => (self.latched >> 32) as u32,
            0x10 => self.alarm as u32,
            0x14 => (self.alarm >> 32) as u32,
            0x18 => self.load as u32,
            0x1c => (self.load >> 32) as u32,
            _ => 0,
        }
    }

    fn write(&mut self, o: u32, v: u32, now: u64, apb_hz: u64) {
        let lo = |x: u64| (x & !0xffff_ffff) | u64::from(v);
        let hi = |x: u64| (x & 0xffff_ffff) | (u64::from(v) << 32);
        match o {
            0x00 => {
                self.rebase(now, apb_hz);
                self.config = v;
            }
            0x0c => self.latched = self.value(now, apb_hz),
            0x10 => self.alarm = lo(self.alarm),
            0x14 => self.alarm = hi(self.alarm),
            0x18 => self.load = lo(self.load),
            0x1c => self.load = hi(self.load),
            0x20 => {
                self.base_value = self.load;
                self.base_time = now;
            }
            _ => {}
        }
    }
}

pub struct Timg {
    /// T0, T1 and LACT.
    timers: [Timer; 3],
    lactrtc: u32,
    int_ena: u32,
    int_raw: u32,
    wdt_config: [u32; 6],
    wdt_protect: u32,
    wdt_stage: usize,
    wdt_stage_start: u64,
    rtccali: u32,
    rtccali1: u32,
    /// APB clock in Hz, the clock of the timers and the watchdog.
    pub apb_hz: u64,
}

impl Default for Timg {
    fn default() -> Self {
        Self::new()
    }
}

impl Timg {
    pub fn new() -> Self {
        let mut t = Timg {
            timers: Default::default(),
            lactrtc: 0,
            int_ena: 0,
            int_raw: 0,
            wdt_config: [0; 6],
            wdt_protect: WDT_KEY,
            wdt_stage: 0,
            wdt_stage_start: 0,
            rtccali: 0,
            rtccali1: 0,
            apb_hz: XTAL_HZ,
        };
        t.reset();
        t
    }

    pub fn reset(&mut self) {
        for timer in &mut self.timers {
            *timer = Timer {
                config: CONFIG_INCREASE | CONFIG_AUTORELOAD | (1 << 13),
                ..Timer::default()
            };
        }
        self.lactrtc = 0;
        self.int_ena = 0;
        self.int_raw = 0;
        self.wdt_config = [0; 6];
        self.wdt_protect = WDT_KEY;
        self.wdt_stage = 0;
        // Cycling calibration at reset, with a first result ready.
        self.rtccali = 0x0001_9000;
    }

    /// Interrupt source levels: T0, T1, WDT, LACT.
    pub fn irqs(&self) -> [bool; 4] {
        let st = self.int_raw & self.int_ena;
        [st & 1 != 0, st & 2 != 0, st & 4 != 0, st & 8 != 0]
    }

    fn wdt_enabled(&self) -> bool {
        self.wdt_config[0] & (1 << 31) != 0
    }

    fn wdt_deadline(&self) -> Option<u64> {
        if !self.wdt_enabled() {
            return None;
        }
        let action = (self.wdt_config[0] >> (29 - 2 * self.wdt_stage as u32)) & 3;
        if action == 0 {
            return None;
        }
        let prescale = u64::from(self.wdt_config[1] >> 16).max(1);
        let hold = u64::from(self.wdt_config[2 + self.wdt_stage]).max(1);
        Some(self.wdt_stage_start + hold * prescale * TICK_HZ / self.apb_hz)
    }

    pub fn next_event(&self, now: u64) -> Option<u64> {
        let alarms = self
            .timers
            .iter()
            .filter_map(|t| t.alarm_time(now, self.apb_hz));
        alarms.chain(self.wdt_deadline()).min()
    }

    /// Advances to `now`. Returns whether the interrupt state may have changed.
    pub fn update(&mut self, now: u64) -> bool {
        let mut changed = false;
        for (i, timer) in self.timers.iter_mut().enumerate() {
            if let Some(t) = timer.alarm_time(now, self.apb_hz)
                && t <= now
            {
                timer.config &= !CONFIG_ALARM_EN;
                if timer.config & CONFIG_AUTORELOAD != 0 {
                    timer.base_value = timer.load;
                    timer.base_time = now;
                }
                // T0, T1 then LACT: interrupt bits 0, 1 and 3.
                self.int_raw |= if i == 2 { 8 } else { 1 << i };
                changed = true;
            }
        }
        if let Some(t) = self.wdt_deadline()
            && t <= now
        {
            let action = (self.wdt_config[0] >> (29 - 2 * self.wdt_stage as u32)) & 3;
            if action == 1 {
                self.int_raw |= INT_WDT;
                changed = true;
            }
            // Reset stages are not modelled: the watchdog moves to the next stage.
            self.wdt_stage = (self.wdt_stage + 1) % 4;
            self.wdt_stage_start = now;
        }
        changed
    }

    /// The timer and the offset in its register block of the register at `off`.
    fn timer_reg(off: u32) -> Option<(usize, u32)> {
        match off {
            0..T1_OFFSET => Some((0, off)),
            T1_OFFSET..WDTCONFIG0 => Some((1, off - T1_OFFSET)),
            LACTCONFIG => Some((2, 0)),
            0x78..LACT_END => Some((2, off - LACTCONFIG - 4)),
            _ => None,
        }
    }

    pub fn read(&self, off: u32) -> u32 {
        if let Some((t, o)) = Self::timer_reg(off) {
            return self.timers[t].read(o);
        }
        match off {
            WDTCONFIG0..=WDTCONFIG5 => self.wdt_config[((off - WDTCONFIG0) / 4) as usize],
            WDTWPROTECT => self.wdt_protect,
            RTCCALICFG => self.rtccali,
            RTCCALICFG1 => self.rtccali1,
            LACTRTC => self.lactrtc,
            INT_ENA => self.int_ena,
            INT_RAW => self.int_raw,
            INT_ST => self.int_raw & self.int_ena,
            DATE => 0x0160_4290,
            _ => 0,
        }
    }

    /// Returns whether the interrupt state may have changed.
    pub fn write(&mut self, off: u32, v: u32, now: u64) -> bool {
        if let Some((t, o)) = Self::timer_reg(off) {
            self.timers[t].write(o, v, now, self.apb_hz);
            return true;
        }
        match off {
            WDTCONFIG0 => {
                if self.wdt_protect == WDT_KEY {
                    let was = self.wdt_enabled();
                    self.wdt_config[0] = v;
                    if !was && self.wdt_enabled() {
                        self.wdt_stage = 0;
                        self.wdt_stage_start = now;
                    }
                }
            }
            0x4c..=WDTCONFIG5 => {
                if self.wdt_protect == WDT_KEY {
                    self.wdt_config[((off - WDTCONFIG0) / 4) as usize] = v;
                }
            }
            WDTFEED => {
                self.wdt_stage = 0;
                self.wdt_stage_start = now;
            }
            WDTWPROTECT => self.wdt_protect = v,
            RTCCALICFG => {
                let mut v = v & !CAL_RDY;
                if v & (CAL_START | CAL_START_CYCLING) != 0 {
                    // CLK_SEL: the 150 kHz RC oscillator, 8 MHz / 256, or the 32 kHz crystal.
                    let freq: u64 = match (v >> 13) & 3 {
                        0 => 150_000,
                        1 => 31_250,
                        _ => 32_768,
                    };
                    let max = u64::from((v >> 16) & 0x7fff);
                    self.rtccali1 = ((XTAL_HZ * max / freq) << 7) as u32;
                    v |= CAL_RDY;
                }
                self.rtccali = v;
            }
            LACTRTC => self.lactrtc = v,
            INT_ENA => self.int_ena = v & INT_MASK,
            INT_CLR => self.int_raw &= !(v & INT_MASK),
            _ => return false,
        }
        true
    }
}
