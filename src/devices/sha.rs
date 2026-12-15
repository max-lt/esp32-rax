//! SHA accelerator (0x3FF0_3000): SHA-1, SHA-256, SHA-384 and SHA-512 on the
//! 512 or 1024-bit block in SHA_TEXT. START hashes the block from the
//! algorithm's initial hash, CONTINUE from its current hash, and LOAD writes the
//! current hash into SHA_TEXT. Every operation ends within the write that
//! starts it: BUSY reads 0.
//!
//! The block and the hash are in SHA_TEXT as big-endian words; a 64-bit hash
//! word takes two registers, its high half first.

use sha2::digest::generic_array::GenericArray;

const TEXT_WORDS: usize = 32;
/// The registers of SHA-1, SHA-256, SHA-384 and SHA-512, 16 bytes apart.
const ALG_BASE: u32 = 0x80;
const ALG_END: u32 = 0xc0;
const START: u32 = 0x0;
const CONTINUE: u32 = 0x4;
const LOAD: u32 = 0x8;

#[derive(Clone, Copy)]
enum Alg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Alg {
    fn from_index(i: u32) -> Alg {
        match i {
            0 => Alg::Sha1,
            1 => Alg::Sha256,
            2 => Alg::Sha384,
            _ => Alg::Sha512,
        }
    }

    /// Registers of SHA_TEXT that LOAD writes.
    fn hash_words(self) -> usize {
        match self {
            Alg::Sha1 => 5,
            Alg::Sha256 => 8,
            Alg::Sha384 => 12,
            Alg::Sha512 => 16,
        }
    }

    fn initial(self) -> [u64; 8] {
        match self {
            Alg::Sha1 => {
                let mut h = [0; 8];
                h[..5].copy_from_slice(&SHA1_IV.map(u64::from));
                h
            }
            Alg::Sha256 => SHA256_IV.map(u64::from),
            Alg::Sha384 => SHA384_IV,
            Alg::Sha512 => SHA512_IV,
        }
    }
}

const SHA1_IV: [u32; 5] = [
    0x6745_2301,
    0xefcd_ab89,
    0x98ba_dcfe,
    0x1032_5476,
    0xc3d2_e1f0,
];
const SHA256_IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];
const SHA384_IV: [u64; 8] = [
    0xcbbb_9d5d_c105_9ed8,
    0x629a_292a_367c_d507,
    0x9159_015a_3070_dd17,
    0x152f_ecd8_f70e_5939,
    0x6733_2667_ffc0_0b31,
    0x8eb4_4a87_6858_1511,
    0xdb0c_2e0d_64f9_8fa7,
    0x47b5_481d_befa_4fa4,
];
const SHA512_IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

fn sha1_compress(state: &mut [u32; 5], block: &[u8; 128]) {
    let mut w = [0u32; 80];
    for i in 0..16 {
        w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let (mut a, mut b, mut c, mut d, mut e) = (state[0], state[1], state[2], state[3], state[4]);
    for (i, &wi) in w.iter().enumerate() {
        let (f, k) = match i {
            0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
            20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6),
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(v);
    }
}

pub struct Sha {
    text: [u32; TEXT_WORDS],
    /// Current hash of each algorithm, as 64-bit words (32-bit hashes in the
    /// low halves).
    h: [[u64; 8]; 4],
}

impl Default for Sha {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha {
    pub fn new() -> Self {
        Sha {
            text: [0; TEXT_WORDS],
            h: [0, 1, 2, 3].map(|i| Alg::from_index(i).initial()),
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    fn block(&self) -> [u8; 128] {
        let mut b = [0u8; 128];
        for (chunk, w) in b.as_chunks_mut::<4>().0.iter_mut().zip(self.text) {
            *chunk = w.to_be_bytes();
        }
        b
    }

    fn compress(&mut self, alg: Alg, index: usize) {
        let block = self.block();
        let h = &mut self.h[index];
        match alg {
            Alg::Sha1 => {
                let mut st = [0u32; 5];
                for (s, &v) in st.iter_mut().zip(h.iter()) {
                    *s = v as u32;
                }
                sha1_compress(&mut st, &block);
                for (v, s) in h.iter_mut().zip(st) {
                    *v = u64::from(s);
                }
            }
            Alg::Sha256 => {
                let mut st = h.map(|v| v as u32);
                sha2::compress256(&mut st, &[*GenericArray::from_slice(&block[..64])]);
                *h = st.map(u64::from);
            }
            Alg::Sha384 | Alg::Sha512 => {
                sha2::compress512(h, &[*GenericArray::from_slice(&block)]);
            }
        }
    }

    fn load(&mut self, alg: Alg, index: usize) {
        let h = self.h[index];
        let words = alg.hash_words();
        match alg {
            Alg::Sha1 | Alg::Sha256 => {
                for (t, v) in self.text[..words].iter_mut().zip(h) {
                    *t = v as u32;
                }
            }
            Alg::Sha384 | Alg::Sha512 => {
                for (pair, v) in self.text[..words].as_chunks_mut::<2>().0.iter_mut().zip(h) {
                    *pair = [(v >> 32) as u32, v as u32];
                }
            }
        }
    }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            0..ALG_BASE => self.text[(off / 4) as usize],
            _ => 0,
        }
    }

    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0..ALG_BASE => self.text[(off / 4) as usize] = v,
            ALG_BASE..ALG_END => {
                let index = (off - ALG_BASE) / 16;
                let alg = Alg::from_index(index);
                let index = index as usize;
                match (off - ALG_BASE) % 16 {
                    START => {
                        self.h[index] = alg.initial();
                        self.compress(alg, index);
                    }
                    CONTINUE => self.compress(alg, index),
                    LOAD => self.load(alg, index),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
