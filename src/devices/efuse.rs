//! eFuse controller (0x3FF5_A000): the four blocks of fuses as their read
//! registers show them, the read and program commands.
//!
//! A command stays in EFUSE_CMD for [`OP_TICKS`], then completes: a program
//! command ORs the write registers into the fuses.

const BLK0_RDATA: u32 = 0x000;
const BLK0_WDATA: u32 = 0x01c;
const BLK1_RDATA: u32 = 0x038;
const BLK1_WDATA: u32 = 0x098;
const CLK: u32 = 0x0f8;
const CONF: u32 = 0x0fc;
const CMD: u32 = 0x104;
const INT_RAW: u32 = 0x108;
const INT_ST: u32 = 0x10c;
const INT_ENA: u32 = 0x110;
const INT_CLR: u32 = 0x114;
const DATE: u32 = 0x1fc;

const CMD_READ: u32 = 1;
const CMD_PGM: u32 = 2;
const OP_READ: u32 = 0x5aa5;
const OP_PGM: u32 = 0x5a5a;
/// Duration of a read or program command. The ROM resets the chip when a
/// command it starts reads back complete at once.
pub const OP_TICKS: u64 = super::TICK_HZ / 100_000;

/// Words of BLK0, then of BLK1, BLK2 and BLK3.
const WORDS: usize = 7 + 3 * 8;

/// BLK0 word 3: CHIP_VER_REV1, and CHIP_PACKAGE (bits 9..12).
const RDATA3_REV1: u32 = 1 << 15;
const PACKAGE_D0WD: u32 = 1 << 9;
/// BLK0 word 5: CHIP_VER_REV2.
const RDATA5_REV2: u32 = 1 << 20;

pub struct Efuse {
    fuses: [u32; WORDS],
    wdata: [u32; WORDS],
    clk: u32,
    conf: u32,
    int_raw: u32,
    int_ena: u32,
    /// The command running and the time it completes.
    running: Option<(u32, u64)>,
}

impl Efuse {
    /// An ESP32-D0WD-V3, the chip of the ESP32-WROOM-32E, with factory MAC
    /// address `mac`. The third revision bit is APB_CTRL's DATE register.
    pub fn with_mac(mac: [u8; 6]) -> Self {
        let mut fuses = [0; WORDS];
        fuses[1] = u32::from_le_bytes([mac[5], mac[4], mac[3], mac[2]]);
        fuses[2] = u32::from(mac[1]) | (u32::from(mac[0]) << 8) | (u32::from(crc8(&mac)) << 16);
        fuses[3] = RDATA3_REV1 | PACKAGE_D0WD;
        fuses[5] = RDATA5_REV2;
        Efuse {
            fuses,
            wdata: [0; WORDS],
            clk: 0,
            conf: 0,
            int_raw: 0,
            int_ena: 0,
            running: None,
        }
    }

    pub fn irq(&self) -> bool {
        self.int_raw & self.int_ena != 0
    }

    /// Index in [`Efuse::fuses`] of the data register at `off` from `base`.
    fn word(off: u32, base: u32) -> usize {
        (off - base) as usize / 4
    }

    pub fn next_event(&self) -> Option<u64> {
        self.running.map(|(_, done)| done)
    }

    /// Advances to `now`. Returns whether the interrupt state may have changed.
    pub fn update(&mut self, now: u64) -> bool {
        let Some((cmd, done)) = self.running else {
            return false;
        };
        if now < done {
            return false;
        }
        self.running = None;
        if cmd == CMD_PGM {
            for (fuse, w) in self.fuses.iter_mut().zip(self.wdata) {
                *fuse |= w;
            }
        }
        self.int_raw |= cmd;
        true
    }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            BLK0_RDATA..BLK0_WDATA => self.fuses[Self::word(off, BLK0_RDATA)],
            BLK0_WDATA..BLK1_RDATA => self.wdata[Self::word(off, BLK0_WDATA)],
            BLK1_RDATA..BLK1_WDATA => self.fuses[7 + Self::word(off, BLK1_RDATA)],
            BLK1_WDATA..CLK => self.wdata[7 + Self::word(off, BLK1_WDATA)],
            CLK => self.clk,
            CONF => self.conf,
            CMD => self.running.map_or(0, |(cmd, _)| cmd),
            INT_RAW => self.int_raw,
            INT_ST => self.int_raw & self.int_ena,
            INT_ENA => self.int_ena,
            DATE => 0x1604_2600,
            _ => 0,
        }
    }

    /// Returns whether the interrupt state may have changed.
    pub fn write(&mut self, off: u32, v: u32, now: u64) -> bool {
        match off {
            BLK0_WDATA..BLK1_RDATA => self.wdata[Self::word(off, BLK0_WDATA)] = v,
            BLK1_WDATA..CLK => self.wdata[7 + Self::word(off, BLK1_WDATA)] = v,
            CLK => self.clk = v,
            CONF => self.conf = v,
            CMD => {
                let cmd = match (v & (CMD_READ | CMD_PGM), self.conf) {
                    (CMD_PGM, OP_PGM) => CMD_PGM,
                    (CMD_READ, OP_READ) => CMD_READ,
                    _ => return false,
                };
                self.running = Some((cmd, now + OP_TICKS));
            }
            INT_ENA => {
                self.int_ena = v;
                return true;
            }
            INT_CLR => {
                self.int_raw &= !v;
                return true;
            }
            _ => {}
        }
        false
    }
}

/// CRC-8 of the factory MAC address (reflected polynomial 0x8C).
fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, &b| {
        (0..8).fold(
            crc ^ b,
            |c, _| if c & 1 != 0 { (c >> 1) ^ 0x8c } else { c >> 1 },
        )
    })
}
