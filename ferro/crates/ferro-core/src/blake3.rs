use std::fmt;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    pub const ZERO: Self = Self([0u8; 32]);

    #[inline]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[inline]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &b in &self.0 {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({})", self.to_hex())
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

const IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];

const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

const CHUNK_START: u32 = 1 << 0;
const CHUNK_END: u32 = 1 << 1;
const PARENT: u32 = 1 << 2;
const ROOT: u32 = 1 << 3;
const KEYED_HASH: u32 = 1 << 4;

const BLOCK_LEN: usize = 64;
const CHUNK_LEN: usize = 1024;

#[inline(always)]
fn g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

#[inline(always)]
fn round(state: &mut [u32; 16], m: &[u32; 16]) {
    g(state, 0, 4, 8, 12, m[0], m[1]);
    g(state, 1, 5, 9, 13, m[2], m[3]);
    g(state, 2, 6, 10, 14, m[4], m[5]);
    g(state, 3, 7, 11, 15, m[6], m[7]);
    g(state, 0, 5, 10, 15, m[8], m[9]);
    g(state, 1, 6, 11, 12, m[10], m[11]);
    g(state, 2, 7, 8, 13, m[12], m[13]);
    g(state, 3, 4, 9, 14, m[14], m[15]);
}

#[inline(always)]
fn permute(m: &mut [u32; 16]) {
    let mut permuted = [0u32; 16];
    for i in 0..16 {
        permuted[i] = m[MSG_PERMUTATION[i]];
    }
    *m = permuted;
}

#[inline]
fn compress(
    chaining_value: &[u32; 8],
    block_words: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut state = [
        chaining_value[0],
        chaining_value[1],
        chaining_value[2],
        chaining_value[3],
        chaining_value[4],
        chaining_value[5],
        chaining_value[6],
        chaining_value[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut block = *block_words;
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);
    permute(&mut block);
    round(&mut state, &block);

    for i in 0..8 {
        state[i] ^= state[i + 8];
        state[i + 8] ^= chaining_value[i];
    }
    state
}

#[inline]
fn first_8_words(output: [u32; 16]) -> [u32; 8] {
    [
        output[0], output[1], output[2], output[3], output[4], output[5], output[6], output[7],
    ]
}

#[inline]
fn words_from_le_bytes(bytes: &[u8]) -> [u32; 16] {
    let mut words = [0u32; 16];
    let mut block = [0u8; BLOCK_LEN];
    block[..bytes.len()].copy_from_slice(bytes);
    for (i, chunk) in block.chunks_exact(4).enumerate() {
        words[i] = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    words
}

#[derive(Copy, Clone)]
struct Output {
    input_cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Output {
    #[inline]
    fn chaining_value(&self) -> [u32; 8] {
        first_8_words(compress(
            &self.input_cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags,
        ))
    }

    #[inline]
    fn root_digest(&self) -> Digest {
        let words = first_8_words(compress(
            &self.input_cv,
            &self.block_words,
            0,
            self.block_len,
            self.flags | ROOT,
        ));
        let mut out = [0u8; 32];
        for (i, w) in words.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&w.to_le_bytes());
        }
        Digest(out)
    }
}

#[inline]
fn parent_output(left_cv: [u32; 8], right_cv: [u32; 8], key_words: [u32; 8], flags: u32) -> Output {
    let mut block_words = [0u32; 16];
    block_words[..8].copy_from_slice(&left_cv);
    block_words[8..].copy_from_slice(&right_cv);
    Output {
        input_cv: key_words,
        block_words,
        counter: 0,
        block_len: BLOCK_LEN as u32,
        flags: PARENT | flags,
    }
}

fn chunk_output(chunk: &[u8], chunk_counter: u64, key_words: [u32; 8], base_flags: u32) -> Output {
    let mut cv = key_words;
    let total_blocks = if chunk.is_empty() {
        1
    } else {
        chunk.len().div_ceil(BLOCK_LEN)
    };
    for block_idx in 0..total_blocks {
        let start = block_idx * BLOCK_LEN;
        let end = (start + BLOCK_LEN).min(chunk.len());
        let slice = &chunk[start..end];
        let words = words_from_le_bytes(slice);
        let mut flags = base_flags;
        if block_idx == 0 {
            flags |= CHUNK_START;
        }
        if block_idx + 1 == total_blocks {
            flags |= CHUNK_END;
            return Output {
                input_cv: cv,
                block_words: words,
                counter: chunk_counter,
                block_len: slice.len() as u32,
                flags,
            };
        }
        cv = first_8_words(compress(
            &cv,
            &words,
            chunk_counter,
            slice.len() as u32,
            flags,
        ));
    }
    unreachable!()
}

fn hash_with_key_words(input: &[u8], key_words: [u32; 8], base_flags: u32) -> Digest {
    if input.len() <= CHUNK_LEN {
        return chunk_output(input, 0, key_words, base_flags).root_digest();
    }
    let mut cv_stack: [[u32; 8]; 54] = [[0; 8]; 54];
    let mut stack_len = 0usize;
    let num_chunks = input.len().div_ceil(CHUNK_LEN);

    for chunk_idx in 0..num_chunks {
        let start = chunk_idx * CHUNK_LEN;
        let end = (start + CHUNK_LEN).min(input.len());
        let out = chunk_output(&input[start..end], chunk_idx as u64, key_words, base_flags);
        if chunk_idx + 1 == num_chunks {
            let mut root = out;
            while stack_len > 0 {
                stack_len -= 1;
                root = parent_output(cv_stack[stack_len], root.chaining_value(), key_words, base_flags);
            }
            return root.root_digest();
        }
        let mut new_cv = out.chaining_value();
        let mut total_chunks = chunk_idx + 1;
        while total_chunks & 1 == 0 {
            stack_len -= 1;
            new_cv = parent_output(cv_stack[stack_len], new_cv, key_words, base_flags).chaining_value();
            total_chunks >>= 1;
        }
        cv_stack[stack_len] = new_cv;
        stack_len += 1;
    }
    unreachable!()
}

pub fn hash(input: &[u8]) -> Digest {
    hash_with_key_words(input, IV, 0)
}

pub fn keyed_hash(key: &[u8; 32], input: &[u8]) -> Digest {
    let mut key_words = [0u32; 8];
    for (i, chunk) in key.chunks_exact(4).enumerate() {
        key_words[i] = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    hash_with_key_words(input, key_words, KEYED_HASH)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn splitmix64(mut x: u64) -> u64 {
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
        x ^ (x >> 31)
    }

    #[test]
    fn blake3_matches_official_empty_and_multichunk_vectors() {
        assert_eq!(
            hash(b"").to_hex(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        let mut seq = vec![0u8; 2048];
        for (i, slot) in seq.iter_mut().enumerate() {
            *slot = (i % 251) as u8;
        }
        assert_eq!(
            hash(&seq).to_hex(),
            "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a"
        );
    }

    #[test]
    fn blake3_matches_blood_wasm_4mb_golden_checksum() {
        let mut raw = vec![0u8; 4_194_304];
        let mut s: u64 = 0x9e3779b97f4a7c15;
        for chunk in raw.chunks_exact_mut(8) {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            let val = s.wrapping_mul(0x2545f4914f6cdd1d);
            chunk.copy_from_slice(&val.to_le_bytes());
        }
        let d = hash(&raw);
        const P: u64 = 0x100000001b3;
        const FNV0: u64 = 0xcbf29ce484222325;
        let mut h: u64 = FNV0;
        for (i, &byte) in d.as_bytes().iter().enumerate() {
            let mix_pi = (P ^ (i as u64)).wrapping_mul(P);
            h = (h ^ u64::from(byte)).wrapping_mul(mix_pi);
        }
        assert_eq!(h, 10_519_852_384_278_614_064);
    }

    #[test]
    fn blake3_matches_blood_bvr_16mb_golden_checksum() {
        let n = 16_777_216usize;
        let mut raw = Vec::with_capacity(n);
        for i in 0..n {
            raw.push((splitmix64(i as u64) & 255) as u8);
        }
        let d = hash(&raw);
        let mut s: u64 = 0;
        for &byte in d.as_bytes() {
            s = s.wrapping_mul(257).wrapping_add(u64::from(byte));
        }
        assert_eq!(s, 5_492_782_376_953_613_958);
    }
}
