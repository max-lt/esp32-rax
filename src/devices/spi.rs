//! SPI0 and SPI1 flash controllers (0x3FF4_3000 and 0x3FF4_2000) and the SPI
//! NOR flash on their CS0.
//!
//! Each transaction runs when it is started by a write to SPI_CMD: predefined
//! commands (read, write enable, page program, erases, status, ID) or user
//! transactions (command, address, dummy, MOSI and MISO phases). Program and
//! erase complete at once.

use super::regfile::RegFile;

const CMD: u32 = 0x00;
const ADDR: u32 = 0x04;
const CTRL: u32 = 0x08;
const STATUS: u32 = 0x10;
const USER: u32 = 0x1c;
const USER1: u32 = 0x20;
const USER2: u32 = 0x24;
const MOSI_DLEN: u32 = 0x28;
const MISO_DLEN: u32 = 0x2c;
const W0: u32 = 0x80;
const EXT2: u32 = 0xf8;
const DATE: u32 = 0x3fc;

/// CTRL FREAD_DIO and FREAD_QIO: the address phase sends the mode bits after the
/// 24-bit address.
const CTRL_FREAD_XIO: u32 = (1 << 23) | (1 << 24);

const CMD_READ: u32 = 1 << 31;
const CMD_WREN: u32 = 1 << 30;
const CMD_WRDI: u32 = 1 << 29;
const CMD_RDID: u32 = 1 << 28;
const CMD_RDSR: u32 = 1 << 27;
const CMD_WRSR: u32 = 1 << 26;
const CMD_PP: u32 = 1 << 25;
const CMD_SE: u32 = 1 << 24;
const CMD_BE: u32 = 1 << 23;
const CMD_CE: u32 = 1 << 22;
const CMD_RES: u32 = 1 << 20;
const CMD_USR: u32 = 1 << 18;

const USER_COMMAND: u32 = 1 << 31;
const USER_ADDR: u32 = 1 << 30;
const USER_MISO: u32 = 1 << 28;
const USER_MOSI: u32 = 1 << 27;

/// SPI NOR flash: array, status register and write-enable latch.
pub struct Flash {
    pub data: Vec<u8>,
    pub jedec_id: [u8; 3],
    wel: bool,
    status: u8,
    status2: u8,
    four_byte: bool,
    /// Set when the array changes.
    pub dirty: bool,
}

impl Flash {
    pub fn new(mut data: Vec<u8>) -> Self {
        let size = data.len().next_power_of_two().max(1 << 20);
        data.resize(size, 0xff);
        // Manufacturer, memory type, capacity (log2 of the size).
        let jedec_id = [0xc8, 0x40, size.trailing_zeros() as u8];
        Flash {
            data,
            jedec_id,
            wel: false,
            status: 0,
            status2: 0,
            four_byte: false,
            dirty: false,
        }
    }

    pub fn reset(&mut self) {
        self.wel = false;
        self.four_byte = false;
    }

    fn erase(&mut self, addr: u32, size: usize) {
        if !self.wel {
            return;
        }
        let start = (addr as usize & !(size - 1)) % self.data.len();
        let end = (start + size).min(self.data.len());
        self.data[start..end].fill(0xff);
        self.wel = false;
        self.dirty = true;
    }

    /// Runs one command: opcode, address (if any), bytes written, bytes to read.
    pub fn exec(&mut self, opcode: u8, addr: Option<u32>, mosi: &[u8], miso_len: usize) -> Vec<u8> {
        let a = addr.unwrap_or(0);
        let len = self.data.len();
        match opcode {
            0x03 | 0x0b | 0x3b | 0x6b | 0xbb | 0xeb | 0x13 | 0x0c => (0..miso_len)
                .map(|i| self.data[(a as usize + i) % len])
                .collect(),
            0x05 => vec![self.status | (u8::from(self.wel) << 1); miso_len],
            0x35 => vec![self.status2; miso_len],
            0x15 => vec![0; miso_len],
            0x06 => {
                self.wel = true;
                vec![0; miso_len]
            }
            0x04 => {
                self.wel = false;
                vec![0; miso_len]
            }
            0x01 => {
                if self.wel {
                    if let Some(&b) = mosi.first() {
                        self.status = b & 0x9c;
                    }
                    if let Some(&b) = mosi.get(1) {
                        self.status2 = b;
                    }
                    self.wel = false;
                }
                vec![0; miso_len]
            }
            0x31 => {
                if self.wel
                    && let Some(&b) = mosi.first()
                {
                    self.status2 = b;
                }
                vec![0; miso_len]
            }
            0x02 | 0x12 | 0x32 | 0x38 => {
                if self.wel {
                    let page = a as usize & !0xff;
                    for (i, &b) in mosi.iter().enumerate() {
                        let off = (page | ((a as usize + i) & 0xff)) % len;
                        self.data[off] &= b;
                    }
                    self.wel = false;
                    self.dirty = true;
                }
                vec![0; miso_len]
            }
            0x20 | 0x21 => {
                self.erase(a, 4 << 10);
                vec![0; miso_len]
            }
            0x52 => {
                self.erase(a, 32 << 10);
                vec![0; miso_len]
            }
            0xd8 | 0xdc => {
                self.erase(a, 64 << 10);
                vec![0; miso_len]
            }
            0x60 | 0xc7 => {
                if self.wel {
                    self.data.fill(0xff);
                    self.wel = false;
                    self.dirty = true;
                }
                vec![0; miso_len]
            }
            0x9f => (0..miso_len)
                .map(|i| self.jedec_id.get(i).copied().unwrap_or(0))
                .collect(),
            0x90 => (0..miso_len)
                .map(|i| {
                    if i % 2 == 0 {
                        self.jedec_id[0]
                    } else {
                        self.jedec_id[2] - 1
                    }
                })
                .collect(),
            0xab => vec![self.jedec_id[2] - 1; miso_len],
            0xb7 => {
                self.four_byte = true;
                vec![0; miso_len]
            }
            0xe9 => {
                self.four_byte = false;
                vec![0; miso_len]
            }
            0x66 | 0x99 => {
                self.wel = false;
                vec![0; miso_len]
            }
            _ => vec![0; miso_len],
        }
    }
}

/// A flash controller: SPI0 serves the caches, SPI1 the firmware's flash
/// operations. Both reach the same flash.
pub struct Spi {
    regs: RegFile,
}

impl Spi {
    pub fn new(name: &'static str) -> Self {
        Spi {
            regs: RegFile::new(name, 0x400)
                .with_reset(USER, 0x8000_0000)
                .with_reset(USER1, 0x5c00_0007)
                .with_reset(USER2, 0x7000_0000)
                .with_fixed(EXT2, 0)
                .with_fixed(DATE, 0x0160_4270),
        }
    }

    pub fn reset(&mut self) {
        self.regs.reset();
    }

    fn buffer(&self) -> [u8; 64] {
        let mut b = [0u8; 64];
        for (i, chunk) in b.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            chunk.copy_from_slice(&self.regs.get(W0 + 4 * i as u32).to_le_bytes());
        }
        b
    }

    fn set_buffer(&mut self, data: &[u8]) {
        let mut b = self.buffer();
        let n = data.len().min(64);
        b[..n].copy_from_slice(&data[..n]);
        for (i, chunk) in b.as_chunks::<4>().0.iter().enumerate() {
            self.regs.set(W0 + 4 * i as u32, u32::from_le_bytes(*chunk));
        }
    }

    /// Bytes of a data phase of `bitlen_reg`, a bit count minus one.
    fn data_bytes(&self, bitlen_reg: u32) -> usize {
        ((self.regs.get(bitlen_reg) & 0xff_ffff) as usize + 1)
            .div_ceil(8)
            .min(64)
    }

    /// Address of a predefined command: the low 24 bits of SPI_ADDR.
    fn address(&self) -> u32 {
        self.regs.get(ADDR) & 0xff_ffff
    }

    /// Address of a user transaction: ADDR_BITLEN + 1 bits, aligned to the top
    /// of SPI_ADDR, or its top 24 bits in a dual or quad I/O read.
    fn user_address(&self) -> u32 {
        if self.regs.get(CTRL) & CTRL_FREAD_XIO != 0 {
            return self.regs.get(ADDR) >> 8;
        }

        let bits = (self.regs.get(USER1) >> 26) + 1;
        self.regs.get(ADDR).checked_shr(32 - bits).unwrap_or(0)
    }

    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            CMD => 0,
            _ => self.regs.read(off),
        }
    }

    pub fn write(&mut self, off: u32, v: u32, flash: &mut Flash) {
        if off != CMD {
            self.regs.write(off, v);
            return;
        }
        let miso_len = self.data_bytes(MISO_DLEN);
        match v {
            CMD_USR => self.user(flash),
            CMD_READ => {
                let data = flash.exec(0x03, Some(self.address()), &[], miso_len);
                self.set_buffer(&data);
            }
            CMD_WREN => {
                flash.exec(0x06, None, &[], 0);
            }
            CMD_WRDI => {
                flash.exec(0x04, None, &[], 0);
            }
            CMD_RDID => {
                let id = flash.exec(0x9f, None, &[], 3);
                self.set_buffer(&id);
            }
            CMD_RDSR => {
                let s = flash.exec(0x05, None, &[], 1);
                let old = self.regs.get(STATUS);
                self.regs.set(STATUS, (old & !0xff) | u32::from(s[0]));
            }
            CMD_WRSR => {
                let s = self.regs.get(STATUS);
                flash.exec(0x01, None, &[s as u8, (s >> 8) as u8], 0);
            }
            CMD_PP => {
                let a = self.regs.get(ADDR);
                let len = ((a >> 24) as usize).min(64);
                let data = self.buffer()[..len].to_vec();
                flash.exec(0x02, Some(a & 0xff_ffff), &data, 0);
            }
            CMD_SE => {
                flash.exec(0x20, Some(self.address()), &[], 0);
            }
            CMD_BE => {
                flash.exec(0xd8, Some(self.address()), &[], 0);
            }
            CMD_CE => {
                flash.exec(0x60, None, &[], 0);
            }
            CMD_RES => {
                let id = flash.exec(0xab, None, &[], 3);
                self.set_buffer(&id);
            }
            _ => {}
        }
    }

    fn user(&mut self, flash: &mut Flash) {
        let user = self.regs.get(USER);
        let user2 = self.regs.get(USER2);
        // A transaction without a command phase sends no opcode: nothing a NOR
        // flash answers.
        if user & USER_COMMAND == 0 {
            return;
        }
        let opcode = user2 as u8;
        let addr = (user & USER_ADDR != 0).then(|| self.user_address());
        let mosi = if user & USER_MOSI != 0 {
            self.buffer()[..self.data_bytes(MOSI_DLEN)].to_vec()
        } else {
            Vec::new()
        };
        let miso = if user & USER_MISO != 0 {
            self.data_bytes(MISO_DLEN)
        } else {
            0
        };
        let data = flash.exec(opcode, addr, &mosi, miso);
        if miso > 0 {
            self.set_buffer(&data);
        }
    }
}
