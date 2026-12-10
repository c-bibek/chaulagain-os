// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! SHA-1 and SHA-256 (FIPS 180-4), fed in pieces. For keys and checksums,
//! such as the names of cached thumbnails, not for anything secret.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Sha1,
    Sha256,
}

const SHA256_CONSTANTS: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

#[derive(Clone)]
pub struct CryptographicHash {
    algorithm: Algorithm,
    state: [u32; 8],
    buffer: [u8; 64],
    buffered: usize,
    length: u64,
}

impl CryptographicHash {
    pub fn new(algorithm: Algorithm) -> Self {
        let mut hash = CryptographicHash { algorithm, state: [0; 8], buffer: [0; 64], buffered: 0, length: 0 };
        hash.reset();
        hash
    }

    pub fn reset(&mut self) {
        self.state = match self.algorithm {
            Algorithm::Sha1 => [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0, 0, 0, 0],
            Algorithm::Sha256 => {
                [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19]
            }
        };
        self.buffered = 0;
        self.length = 0;
    }

    fn compress(&mut self, block: &[u8]) {
        let word = |i: usize| u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        if self.algorithm == Algorithm::Sha1 {
            let mut w = [0u32; 80];
            for (i, slot) in w.iter_mut().enumerate().take(16) {
                *slot = word(i);
            }
            for i in 16..80 {
                w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
            }
            let [mut a, mut b, mut c, mut d, mut e, ..] = self.state;
            for (i, wi) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..20 => ((b & c) | (!b & d), 0x5A827999),
                    20..40 => (b ^ c ^ d, 0x6ED9EBA1),
                    40..60 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                    _ => (b ^ c ^ d, 0xCA62C1D6),
                };
                let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
                e = d;
                d = c;
                c = b.rotate_left(30);
                b = a;
                a = temp;
            }
            for (state, value) in self.state.iter_mut().zip([a, b, c, d, e]) {
                *state = state.wrapping_add(value);
            }
            return;
        }

        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().enumerate().take(16) {
            *slot = word(i);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = self.state;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let temp1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_CONSTANTS[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let temp2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(temp1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = temp1.wrapping_add(temp2);
        }
        for (state, value) in self.state.iter_mut().zip(v) {
            *state = state.wrapping_add(value);
        }
    }

    pub fn add_data(&mut self, data: impl AsRef<[u8]>) {
        let mut bytes = data.as_ref();
        self.length = self.length.wrapping_add(bytes.len() as u64);
        if self.buffered > 0 {
            let take = bytes.len().min(64 - self.buffered);
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&bytes[..take]);
            self.buffered += take;
            bytes = &bytes[take..];
            if self.buffered < 64 {
                return;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffered = 0;
        }
        while bytes.len() >= 64 {
            self.compress(&bytes[..64]);
            bytes = &bytes[64..];
        }
        self.buffer[..bytes.len()].copy_from_slice(bytes);
        self.buffered = bytes.len();
    }

    /// The raw digest, 20 or 32 bytes; no data may follow.
    pub fn result(&mut self) -> Vec<u8> {
        let bits = self.length.wrapping_mul(8);
        let mut padding = [0u8; 72];
        padding[0] = 0x80;
        let pad_length = if self.buffered < 56 { 56 } else { 120 } - self.buffered;
        padding[pad_length..pad_length + 8].copy_from_slice(&bits.to_be_bytes());
        let length = self.length;
        self.add_data(&padding[..pad_length + 8]);
        self.length = length;
        let words = if self.algorithm == Algorithm::Sha1 { 5 } else { 8 };
        self.state[..words].iter().flat_map(|word| word.to_be_bytes()).collect()
    }

    pub fn hash(data: impl AsRef<[u8]>, algorithm: Algorithm) -> Vec<u8> {
        let mut hash = CryptographicHash::new(algorithm);
        hash.add_data(data);
        hash.result()
    }

    /// Lower-case hex of [`CryptographicHash::hash`].
    pub fn hash_hex(data: impl AsRef<[u8]>, algorithm: Algorithm) -> String {
        crate::strings::to_hex(&CryptographicHash::hash(data, algorithm))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_vectors() {
        let hex = |data: &[u8]| CryptographicHash::hash_hex(data, Algorithm::Sha256);
        assert_eq!(hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(hex(&vec![b'a'; 1000000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn sha1_vectors() {
        let hex = |data: &[u8]| CryptographicHash::hash_hex(data, Algorithm::Sha1);
        assert_eq!(hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn pieces_match_whole() {
        let data: Vec<u8> = (0..300).map(|i: u32| (i * 7) as u8).collect();
        for algorithm in [Algorithm::Sha1, Algorithm::Sha256] {
            for step in [1, 3, 55, 56, 63, 64, 65, 200] {
                let mut hash = CryptographicHash::new(algorithm);
                for piece in data.chunks(step) {
                    hash.add_data(piece);
                }
                assert_eq!(hash.result(), CryptographicHash::hash(&data, algorithm), "{step}");
            }
        }
        assert_eq!(CryptographicHash::hash("x", Algorithm::Sha256).len(), 32);
        assert_eq!(CryptographicHash::hash("x", Algorithm::Sha1).len(), 20);
    }
}
