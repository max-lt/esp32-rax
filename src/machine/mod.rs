//! Espressif ESP32 machine.
//!
//! PRO_CPU and APP_CPU run the [`rax::isa::xtensa`] interpreter against
//! [`Soc`], the address map with the peripheral models of [`crate::devices`].
//! The machine boots like the chip: from the reset vector in the internal ROM,
//! which loads the second-stage bootloader from flash, which loads the
//! application. APP_CPU leaves reset when the firmware starts it; the two cores
//! run each time slice one after the other.
//!
//! Time is deterministic: each instruction is one CPU cycle at the frequency the
//! clock registers select, and `WAITI` skips to the next timer event. The unit of
//! time is the tick, 1/2.4 GHz, an integer number of cycles of every clock used.

pub mod bus;

#[cfg(test)]
mod tests;

pub use bus::Soc;

use crate::devices::rtc_cntl::ResetRequest;
use crate::devices::{Peripherals, PeripheralsConfig, TICK_HZ};
use rax::isa::xtensa::regs::cause;
use rax::isa::xtensa::{Exit, XtensaConfig, XtensaCpu};

/// Processor IDs of PRO_CPU and APP_CPU.
pub const PRO_CPU_PRID: u32 = 0xcdcd;
pub const APP_CPU_PRID: u32 = 0xabab;

/// The LX6 cores of the ESP32. They differ from the ESP32-S3's LX7 cores only
/// by their ConfigID in what [`XtensaConfig`] describes.
pub fn core_config() -> XtensaConfig {
    XtensaConfig {
        name: "esp32",
        configid0: 0xc2bc_fffe,
        configid1: 0x1cc5_fe96,
        ..XtensaConfig::esp32s3()
    }
}

/// Inputs of the machine.
pub struct Esp32Config {
    /// Internal ROM image (448 KB).
    pub rom: Vec<u8>,
    pub periph: PeripheralsConfig,
}

/// Something the host should know about, reported by [`Esp32::run_until`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `BREAK s, t` at `pc` (the PC after it). Execution goes on past it.
    Break {
        core: usize,
        pc: u32,
        s: u32,
        t: u32,
    },
    /// An exception the firmware will handle, reported for diagnosis.
    Exception {
        core: usize,
        pc: u32,
        cause: u32,
        vaddr: Option<u32>,
    },
    /// The chip was reset (software or watchdog reset).
    Reset,
}

pub struct Esp32 {
    /// PRO_CPU.
    pub cpu: XtensaCpu,
    /// APP_CPU: in reset until the firmware starts it.
    pub app: XtensaCpu,
    pub soc: Soc,
    /// Time, in ticks.
    pub now: u64,
    /// Longest slice, in instructions.
    pub max_slice: u64,
}

impl Esp32 {
    pub fn new(cfg: Esp32Config) -> Self {
        let report_causes = [
            cause::ILLEGAL_INSTRUCTION,
            cause::INSTRUCTION_FETCH_ERROR,
            cause::LOAD_STORE_ERROR,
            cause::INTEGER_DIVIDE_BY_ZERO,
            cause::LOAD_STORE_ALIGNMENT,
        ]
        .iter()
        .fold(0u64, |m, &c| m | (1 << c));
        let mut cpu = XtensaCpu::new(core_config(), PRO_CPU_PRID);
        cpu.stop_on_cause = report_causes;
        let mut app = XtensaCpu::new(core_config(), APP_CPU_PRID);
        app.stop_on_cause = report_causes;
        Esp32 {
            cpu,
            app,
            soc: Soc::new(cfg.rom, Peripherals::new(cfg.periph)),
            now: 0,
            max_slice: 2000,
        }
    }

    pub fn periph(&mut self) -> &mut Peripherals {
        &mut self.soc.periph
    }

    /// Instructions executed by both cores.
    pub fn icount(&self) -> u64 {
        self.cpu.icount + self.app.icount
    }

    /// Chip reset: the processors and the peripherals, not the memories.
    pub fn reset(&mut self) {
        self.cpu.reset();
        self.app.reset();
        self.soc.periph.reset();
        self.soc.invalidate_fetch();
    }

    /// Runs until `deadline` (ticks) or until an event to report.
    pub fn run_until(&mut self, deadline: u64) -> Option<Event> {
        while self.now < deadline {
            if let Some(ev) = self.slice(deadline) {
                return Some(ev);
            }
        }
        None
    }

    /// Whether APP_CPU runs, after restarting it if it went through reset.
    fn app_runs(&mut self) -> bool {
        if self.soc.periph.dport.take_app_reset() {
            self.app.reset();
        }
        self.soc.periph.dport.app_cpu_runs() && !self.soc.periph.rtc_cntl.stalled(1)
    }

    /// Both cores run the same time slice, one after the other.
    fn slice(&mut self, deadline: u64) -> Option<Event> {
        let cycle = self.soc.periph.cycle_ticks();
        let next = self
            .soc
            .periph
            .next_event(self.now)
            .unwrap_or(u64::MAX)
            .min(deadline);
        let budget = (next.saturating_sub(self.now) / cycle).clamp(1, self.max_slice);
        let start = self.now;
        let app = self.app_runs();
        let mut pro_waits = true;
        let mut event = None;
        if !self.soc.periph.rtc_cntl.stalled(0) {
            (pro_waits, event) = self.run_core(0, start, budget, cycle);
        }
        let mut app_waits = true;
        if app && !self.soc.periph.reset_pending() {
            let (waits, e) = self.run_core(1, start, budget, cycle);
            app_waits = waits;
            event = event.or(e);
        }
        self.now = (start + budget * cycle).max(self.soc.time_floor());
        self.soc.periph.update(self.now);
        if self.soc.periph.reset_pending() {
            while let Some(req) = self.soc.periph.take_reset() {
                match req {
                    ResetRequest::System => self.reset(),
                    ResetRequest::Cpu(0) => self.cpu.reset(),
                    ResetRequest::Cpu(_) => self.app.reset(),
                }
            }
            return Some(Event::Reset);
        }
        if pro_waits && app_waits && event.is_none() {
            self.idle(deadline, app);
        }
        event
    }

    /// Runs `core` for `budget` cycles from `start`. Returns whether it ended
    /// waiting for an interrupt, and the first event to report.
    fn run_core(
        &mut self,
        core: usize,
        start: u64,
        budget: u64,
        cycle: u64,
    ) -> (bool, Option<Event>) {
        let mut event = None;
        let mut done = 0;
        self.soc.core = core;
        while done < budget {
            let cpu = if core == 0 {
                &mut self.cpu
            } else {
                &mut self.app
            };
            self.soc.begin_slice(start + done * cycle, cpu.icount);
            let lines = self.soc.irq_lines();
            cpu.set_irq_lines(lines);
            let before = cpu.icount;
            let exit = cpu.run(&mut self.soc, budget - done);
            self.soc.end_slice(cpu.icount);
            done += cpu.icount - before;
            match exit {
                Exit::Budget | Exit::Simcall | Exit::Hook => {}
                Exit::Waiti => {
                    cpu.advance_ccount(budget.saturating_sub(done));
                    return (true, event);
                }
                Exit::Break { s, t } => {
                    event.get_or_insert(Event::Break {
                        core,
                        pc: cpu.pc,
                        s,
                        t,
                    });
                }
                Exit::Exception { cause, vaddr } => {
                    let pc = cpu.pc;
                    cpu.raise(cause, vaddr);
                    event.get_or_insert(Event::Exception {
                        core,
                        pc,
                        cause,
                        vaddr,
                    });
                }
            }
            if self.soc.periph.reset_pending() {
                break;
            }
        }
        (false, event)
    }

    /// Every running core waits for an interrupt: skips to the next event.
    fn idle(&mut self, deadline: u64, app: bool) {
        let cycle = self.soc.periph.cycle_ticks();
        let mut next = self
            .soc
            .periph
            .next_event(self.now)
            .unwrap_or(u64::MAX)
            .min(self.now + self.cpu.cycles_to_ccompare() * cycle)
            .min(deadline);
        if app {
            next = next.min(self.now + self.app.cycles_to_ccompare() * cycle);
        }
        if next > self.now {
            let cycles = (next - self.now).div_ceil(cycle);
            self.cpu.advance_ccount(cycles);
            if app {
                self.app.advance_ccount(cycles);
            }
            self.now += cycles * cycle;
            self.soc.periph.update(self.now);
        }
    }

    /// Seconds of emulated time.
    pub fn seconds(&self) -> f64 {
        self.now as f64 / TICK_HZ as f64
    }
}
