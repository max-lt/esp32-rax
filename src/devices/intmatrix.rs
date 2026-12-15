//! Interrupt matrix: routes the 69 peripheral interrupt sources to the
//! external interrupts of each core. Its map registers are in DPORT.

pub const SOURCES: usize = 69;

/// Map value of a source routed nowhere: interrupt 6 is a timer, which no
/// peripheral source reaches.
const UNMAPPED: u8 = 6;

/// Processor interrupts that peripheral sources can reach: all but the
/// timers (6, 15, 16), the software interrupts (7, 29) and profiling (11).
const ROUTABLE: u32 = !((1 << 6) | (1 << 7) | (1 << 11) | (1 << 15) | (1 << 16) | (1 << 29));

pub struct IntMatrix {
    map: [[u8; SOURCES]; 2],
}

impl Default for IntMatrix {
    fn default() -> Self {
        Self::new()
    }
}

impl IntMatrix {
    pub fn new() -> Self {
        IntMatrix {
            map: [[UNMAPPED; SOURCES]; 2],
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// The processor interrupt lines of `core` for the given source levels.
    pub fn lines(&self, core: usize, levels: &[bool; SOURCES]) -> u32 {
        levels
            .iter()
            .zip(self.map[core])
            .filter(|(level, _)| **level)
            .fold(0, |lines, (_, line)| lines | (1 << line))
            & ROUTABLE
    }

    /// Word `word` of the status of the sources (32 sources a word).
    pub fn status(levels: &[bool; SOURCES], word: u32) -> u32 {
        (0..32).fold(0, |acc, bit| {
            let src = word as usize * 32 + bit;
            acc | (u32::from(src < SOURCES && levels[src]) << bit)
        })
    }

    pub fn map(&self, core: usize, source: u32) -> u32 {
        self.map[core]
            .get(source as usize)
            .map_or(0, |&line| u32::from(line))
    }

    pub fn set_map(&mut self, core: usize, source: u32, v: u32) {
        if let Some(line) = self.map[core].get_mut(source as usize) {
            *line = (v & 0x1f) as u8;
        }
    }
}
