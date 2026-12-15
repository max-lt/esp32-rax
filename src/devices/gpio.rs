//! GPIO matrix (0x3FF4_4000) and IO_MUX (0x3FF4_9000): output and enable
//! registers, input levels, the strapping pins.
//!
//! An output-enabled pin reads back its output level; another pin reads the
//! level the board sets ([`Gpio::set_input`]).

const OUT: u32 = 0x04;
const OUT_W1TS: u32 = 0x08;
const OUT_W1TC: u32 = 0x0c;
const OUT1: u32 = 0x10;
const OUT1_W1TS: u32 = 0x14;
const OUT1_W1TC: u32 = 0x18;
const ENABLE: u32 = 0x20;
const ENABLE_W1TS: u32 = 0x24;
const ENABLE_W1TC: u32 = 0x28;
const ENABLE1: u32 = 0x2c;
const ENABLE1_W1TS: u32 = 0x30;
const ENABLE1_W1TC: u32 = 0x34;
const STRAP: u32 = 0x38;
const IN: u32 = 0x3c;
const IN1: u32 = 0x40;
const SIZE: u32 = 0x1000;
const IOMUX_SIZE: u32 = 0x2000;

pub struct Gpio {
    regs: Vec<u32>,
    iomux: Vec<u32>,
    /// Pins 0..40: output level, output enable, input level from the board.
    out: u64,
    enable: u64,
    input: u64,
    strap: u32,
}

impl Gpio {
    pub fn new(strap: u32) -> Self {
        Gpio {
            regs: vec![0; (SIZE / 4) as usize],
            iomux: vec![0; (IOMUX_SIZE / 4) as usize],
            out: 0,
            enable: 0,
            input: 0,
            strap,
        }
    }

    pub fn reset(&mut self) {
        self.regs.fill(0);
        self.iomux.fill(0);
        self.out = 0;
        self.enable = 0;
    }

    /// The board drives `pin` to `level`.
    pub fn set_input(&mut self, pin: usize, level: bool) {
        let bit = 1u64 << pin;
        self.input = if level {
            self.input | bit
        } else {
            self.input & !bit
        };
    }

    /// Output level of `pin`, if the chip drives it.
    pub fn output(&self, pin: usize) -> Option<bool> {
        let bit = 1u64 << pin;
        (self.enable & bit != 0).then_some(self.out & bit != 0)
    }

    fn levels(&self) -> u64 {
        (self.out & self.enable) | (self.input & !self.enable)
    }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            OUT => self.out as u32,
            OUT1 => (self.out >> 32) as u32,
            ENABLE => self.enable as u32,
            ENABLE1 => (self.enable >> 32) as u32,
            STRAP => self.strap,
            IN => self.levels() as u32,
            IN1 => (self.levels() >> 32) as u32,
            o if o < SIZE => self.regs[(o / 4) as usize],
            _ => 0,
        }
    }

    pub fn write(&mut self, off: u32, v: u32) {
        let lo = u64::from(v);
        let hi = u64::from(v & 0xff) << 32;
        match off {
            OUT => self.out = (self.out & !0xffff_ffff) | lo,
            OUT_W1TS => self.out |= lo,
            OUT_W1TC => self.out &= !lo,
            OUT1 => self.out = (self.out & 0xffff_ffff) | hi,
            OUT1_W1TS => self.out |= hi,
            OUT1_W1TC => self.out &= !hi,
            ENABLE => self.enable = (self.enable & !0xffff_ffff) | lo,
            ENABLE_W1TS => self.enable |= lo,
            ENABLE_W1TC => self.enable &= !lo,
            ENABLE1 => self.enable = (self.enable & 0xffff_ffff) | hi,
            ENABLE1_W1TS => self.enable |= hi,
            ENABLE1_W1TC => self.enable &= !hi,
            STRAP | IN | IN1 => {}
            o if o < SIZE => self.regs[(o / 4) as usize] = v,
            _ => {}
        }
    }

    pub fn iomux_read(&self, off: u32) -> u32 {
        self.iomux.get((off / 4) as usize).copied().unwrap_or(0)
    }

    pub fn iomux_write(&mut self, off: u32, v: u32) {
        if let Some(r) = self.iomux.get_mut((off / 4) as usize) {
            *r = v;
        }
    }
}
