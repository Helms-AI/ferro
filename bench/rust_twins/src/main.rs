// Ferro Benchmark Rust -O3 Reference Twins (zero third-party crates).
// Implements 22 native BVR kernels + 4 WASM32 kernels + 1 self-contained 1BRC kernel
// with exact bit-for-bit golden checksum parity against `blood/bench/bvr/sums.tsv`,
// `blood/bench/wasm/expected.tsv`, and the pinned `one_brc_1m` golden checksum.

use std::collections::BTreeMap;
use std::convert::TryInto;
use std::env;
use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

const FNV0: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

#[inline]
fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn fold(acc: u64, x: u64) -> u64 {
    (acc ^ x).wrapping_mul(FNV_PRIME)
}

#[inline]
fn lcg_raw(s: &mut u64) -> u64 {
    *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    *s
}

#[inline]
fn lcg_next31(s: &mut u64) -> u64 {
    lcg_raw(s) >> 33
}

fn pow10_u64(d: u64) -> u64 {
    let mut p = 1u64;
    for _ in 0..d {
        p = p.wrapping_mul(10);
    }
    p
}

// ── Pure RFC BLAKE3 (zero external crates) ──────────────────────────────────────────────
const B3_IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];
const B3_PERM: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

#[inline(always)]
fn b3_g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(mx);
    s[d] = (s[d] ^ s[a]).rotate_right(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(12);
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(my);
    s[d] = (s[d] ^ s[a]).rotate_right(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(7);
}

fn b3_compress(cv: &[u32; 8], bw: &[u32; 16], ctr: u64, blen: u32, flags: u32) -> [u32; 16] {
    let mut s = [
        cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7], B3_IV[0], B3_IV[1], B3_IV[2],
        B3_IV[3], ctr as u32, (ctr >> 32) as u32, blen, flags,
    ];
    let mut m = *bw;
    for r in 0..7 {
        b3_g(&mut s, 0, 4, 8, 12, m[0], m[1]);
        b3_g(&mut s, 1, 5, 9, 13, m[2], m[3]);
        b3_g(&mut s, 2, 6, 10, 14, m[4], m[5]);
        b3_g(&mut s, 3, 7, 11, 15, m[6], m[7]);
        b3_g(&mut s, 0, 5, 10, 15, m[8], m[9]);
        b3_g(&mut s, 1, 6, 11, 12, m[10], m[11]);
        b3_g(&mut s, 2, 7, 8, 13, m[12], m[13]);
        b3_g(&mut s, 3, 4, 9, 14, m[14], m[15]);
        if r < 6 {
            let mut p = [0u32; 16];
            for i in 0..16 { p[i] = m[B3_PERM[i]]; }
            m = p;
        }
    }
    for i in 0..8 {
        s[i] ^= s[i + 8];
        s[i + 8] ^= cv[i];
    }
    s
}

#[inline]
fn b3_first8(o: [u32; 16]) -> [u32; 8] {
    [o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]]
}

fn b3_words(bytes: &[u8]) -> [u32; 16] {
    let mut blk = [0u8; 64];
    blk[..bytes.len()].copy_from_slice(bytes);
    let mut w = [0u32; 16];
    for (i, ch) in blk.chunks_exact(4).enumerate() {
        w[i] = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
    }
    w
}

struct B3Out { cv: [u32; 8], bw: [u32; 16], ctr: u64, blen: u32, flags: u32 }
impl B3Out {
    fn cv(&self) -> [u32; 8] { b3_first8(b3_compress(&self.cv, &self.bw, self.ctr, self.blen, self.flags)) }
    fn root(&self) -> [u8; 32] {
        let w = b3_first8(b3_compress(&self.cv, &self.bw, 0, self.blen, self.flags | 8));
        let mut out = [0u8; 32];
        for (i, word) in w.iter().enumerate() { out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_le_bytes()); }
        out
    }
}

fn b3_parent(l: [u32; 8], r: [u32; 8]) -> B3Out {
    let mut bw = [0u32; 16];
    bw[..8].copy_from_slice(&l);
    bw[8..].copy_from_slice(&r);
    B3Out { cv: B3_IV, bw, ctr: 0, blen: 64, flags: 4 }
}

fn b3_chunk(chunk: &[u8], ctr: u64) -> B3Out {
    let mut cv = B3_IV;
    let blocks = if chunk.is_empty() { 1 } else { chunk.len().div_ceil(64) };
    for bi in 0..blocks {
        let s = bi * 64;
        let sl = &chunk[s..(s + 64).min(chunk.len())];
        let bw = b3_words(sl);
        let mut fl = if bi == 0 { 1 } else { 0 };
        if bi + 1 == blocks {
            fl |= 2;
            return B3Out { cv, bw, ctr, blen: sl.len() as u32, flags: fl };
        }
        cv = b3_first8(b3_compress(&cv, &bw, ctr, sl.len() as u32, fl));
    }
    unreachable!()
}

fn blake3_hash(input: &[u8]) -> [u8; 32] {
    if input.len() <= 1024 { return b3_chunk(input, 0).root(); }
    let mut stack = [[0u32; 8]; 54];
    let mut slen = 0usize;
    let nchunks = input.len().div_ceil(1024);
    for ci in 0..nchunks {
        let s = ci * 1024;
        let out = b3_chunk(&input[s..(s + 1024).min(input.len())], ci as u64);
        if ci + 1 == nchunks {
            let mut root = out;
            while slen > 0 { slen -= 1; root = b3_parent(stack[slen], root.cv()); }
            return root.root();
        }
        let mut ncv = out.cv();
        let mut total = ci + 1;
        while total & 1 == 0 { slen -= 1; ncv = b3_parent(stack[slen], ncv).cv(); total >>= 1; }
        stack[slen] = ncv;
        slen += 1;
    }
    unreachable!()
}

// ── 19 BVR Native Kernels ───────────────────────────────────────────────────────────────
fn gen_words(n: usize) -> Vec<u64> { (0..n as u64).map(mix).collect() }
fn gen_bytes(n: usize) -> Vec<u8> { (0..n as u64).map(|i| (mix(i) & 255) as u8).collect() }

fn gen_decimals(n: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n as u64 {
        let d = 1 + (mix(i ^ 0x9e37_79b9_7f4a_7c15) % 19);
        let lo = if d == 1 { 1 } else { pow10_u64(d - 1) };
        let span = pow10_u64(d) - lo;
        out.push((lo + (mix(i) % span)).to_string());
    }
    out
}

fn k_vec_sum_i64() -> u64 {
    let data = gen_words(4_000_000);
    let mut s = 0u64;
    for &x in &data { s = s.wrapping_add(x); }
    s
}

fn k_bytes_eq() -> u64 {
    let a = gen_bytes(8_388_608);
    let b = gen_bytes(8_388_608);
    if a == b { fold(1, a.len() as u64) } else { 0 }
}

fn k_u64_to_str() -> u64 {
    let vals = gen_words(4_000_000);
    let mut acc = 0u64;
    let mut buf = [0u8; 24];
    for &v in &vals {
        let mut x = v;
        let mut pos = 24usize;
        loop {
            pos -= 1;
            buf[pos] = b'0' + (x % 10) as u8;
            x /= 10;
            if x == 0 { break; }
        }
        let len = (24 - pos) as u64;
        acc = fold(acc, len);
        acc = fold(acc, u64::from(buf[pos]) + u64::from(buf[23]));
    }
    acc
}

fn k_str_to_u64() -> u64 {
    let strs = gen_decimals(200_000);
    let mut s = 0u64;
    for item in &strs {
        let v = item.parse::<u64>().unwrap_or(0);
        s = s.wrapping_add(v);
    }
    s
}

fn k_bitset_and() -> u64 {
    const N_BITS: usize = 10_000_000;
    let nw = N_BITS.div_ceil(64);
    let mut a = vec![0u64; nw];
    let mut b = vec![0u64; nw];
    for i in 0..N_BITS {
        if mix(i as u64) & 1 == 0 { a[i / 64] |= 1u64 << (i % 64); }
        if mix((i + 999) as u64) & 1 == 0 { b[i / 64] |= 1u64 << (i % 64); }
    }
    let mut c = vec![0u64; nw];
    for i in 0..nw { c[i] = a[i] & b[i]; }
    c.iter().map(|w| u64::from(w.count_ones())).sum()
}

fn k_str_push() -> u64 {
    let mut s = String::new();
    let mut sum = 0u64;
    for i in 0..1_000_000u64 {
        s.push_str("abcdefgh");
        if s.len() == 4096 {
            sum = sum.wrapping_add(u64::from(s.as_bytes()[(i & 4095) as usize]));
            s.clear();
        }
    }
    sum ^ (s.len() as u64)
}

fn k_vec_sort_u64() -> u64 {
    let mut sum = 0u64;
    for p in 0..(262_144u64 / 4096) {
        let mut v: Vec<u64> = (0..4096u64).map(|i| mix((p << 12) | i)).collect();
        v.sort_unstable();
        let mut word = 0u64;
        for i in 0..4095 {
            word = word.wrapping_mul(31).wrapping_add(v[i]);
            if v[i] > v[i + 1] { word = word.wrapping_add((i + 1) as u64); }
        }
        word = word.wrapping_mul(31).wrapping_add(v[4095]);
        sum = sum.wrapping_add(word);
    }
    sum
}

fn k_bytes_push() -> u64 {
    let n = 4_000_000usize;
    let mut b = Vec::new();
    for i in 0..n { b.push((i & 255) as u8); }
    (b.len() as u64) ^ u64::from(b[n / 2])
}

fn k_vec_index_write() -> u64 {
    let mut v = vec![0u64; 4096];
    for i in 0..4_000_000u64 { v[((i * 7) & 4095) as usize] = i; }
    v[0] ^ v[4095]
}

fn k_vec_push_pop() -> u64 {
    let n = 4_000_000u64;
    let mut v = Vec::new();
    for i in 0..n { v.push(i); }
    let mut sum = 0u64;
    for _ in 0..n { sum = sum.wrapping_add(v.pop().unwrap_or(0)); }
    sum
}

fn k_vec_push() -> u64 {
    let n = 4_000_000u64;
    let mut v = Vec::new();
    for i in 0..n { v.push(i); }
    (v.len() as u64) ^ v[v.len() - 1]
}

fn heap_sift_down(a: &mut [i64], mut root: usize, end: usize) {
    loop {
        let c0 = 2 * root + 1;
        if c0 >= end { break; }
        let child = if c0 + 1 < end && a[c0] < a[c0 + 1] { c0 + 1 } else { c0 };
        if a[root] >= a[child] { break; }
        a.swap(root, child);
        root = child;
    }
}

fn k_heapsort() -> u64 {
    let n = black_box(1_048_576usize);
    let mut a = vec![0i64; n];
    let mut rng = 2u64;
    for slot in &mut a { *slot = lcg_next31(&mut rng) as i64 - 1_073_741_824; }
    for i in (0..n / 2).rev() { heap_sift_down(&mut a, i, n); }
    for end in (1..n).rev() {
        a.swap(0, end);
        heap_sift_down(&mut a, 0, end);
    }
    let mut h = 0u64;
    for (i, &val) in a.iter().enumerate() {
        h = h.wrapping_add((val as u64).wrapping_mul((i + 1) as u64));
    }
    h
}

#[derive(Copy, Clone)]
struct Body { x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64, mass: f64 }

fn k_nbody() -> u64 {
    const DT: f64 = 0.01;
    const PI: f64 = 3.141592653589793;
    const SOLAR: f64 = 4.0 * PI * PI;
    const DAYS: f64 = 365.24;
    let mut b = [
        Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, mass: SOLAR },
        Body { x: 4.841431442464721, y: -1.1603200440274284, z: -0.10362204447112311, vx: 0.001660076642744037 * DAYS, vy: 0.007699011184197404 * DAYS, vz: -6.90460016972063e-5 * DAYS, mass: 0.0009547919384243266 * SOLAR },
        Body { x: 8.34336671824458, y: 4.124798564124305, z: -0.4035234171143214, vx: -0.002767425107268624 * DAYS, vy: 0.004998528012349172 * DAYS, vz: 2.3041729757376393e-5 * DAYS, mass: 0.0002858859806661308 * SOLAR },
        Body { x: 12.894369562139131, y: -15.111151401698631, z: -0.22330757889265573, vx: 0.002964601375647616 * DAYS, vy: 0.0023784717395948095 * DAYS, vz: -2.9658956854023756e-5 * DAYS, mass: 4.366244043351563e-5 * SOLAR },
        Body { x: 15.379697114850917, y: -25.919314609987964, z: 0.17925877295037118, vx: 0.0026806777249038932 * DAYS, vy: 0.001628241700382423 * DAYS, vz: -9.515922545197159e-5 * DAYS, mass: 5.1513890204661145e-5 * SOLAR },
    ];
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    for body in &b { px += body.vx * body.mass; py += body.vy * body.mass; pz += body.vz * body.mass; }
    b[0].vx = -px / SOLAR; b[0].vy = -py / SOLAR; b[0].vz = -pz / SOLAR;
    let energy = |bodies: &[Body; 5]| -> f64 {
        let mut e = 0.0;
        for i in 0..5 {
            e += 0.5 * bodies[i].mass * (bodies[i].vx * bodies[i].vx + bodies[i].vy * bodies[i].vy + bodies[i].vz * bodies[i].vz);
            for j in (i + 1)..5 {
                let (dx, dy, dz) = (bodies[i].x - bodies[j].x, bodies[i].y - bodies[j].y, bodies[i].z - bodies[j].z);
                e -= bodies[i].mass * bodies[j].mass / (dx * dx + dy * dy + dz * dz).sqrt();
            }
        }
        e
    };
    let e0 = energy(&b);
    for _ in 0..black_box(2_000_000usize) {
        for i in 0..5 {
            for j in (i + 1)..5 {
                let (dx, dy, dz) = (b[i].x - b[j].x, b[i].y - b[j].y, b[i].z - b[j].z);
                let d2 = dx * dx + dy * dy + dz * dz;
                let mag = DT / (d2 * d2.sqrt());
                let (mi, mj) = (b[i].mass, b[j].mass);
                b[i].vx -= dx * mj * mag; b[i].vy -= dy * mj * mag; b[i].vz -= dz * mj * mag;
                b[j].vx += dx * mi * mag; b[j].vy += dy * mi * mag; b[j].vz += dz * mi * mag;
            }
        }
        for body in &mut b { body.x += DT * body.vx; body.y += DT * body.vy; body.z += DT * body.vz; }
    }
    let e1 = energy(&b);
    fold(e0.to_bits(), e1.to_bits())
}

fn k_particles() -> u64 {
    const W: i64 = 1_048_576;
    let n = black_box(4096usize);
    let steps = black_box(20_000usize);
    let mut ps = vec![(0i64, 0i64, 0i64, 0i64); n];
    let mut rng = 1u64;
    for p in &mut ps {
        let x = (lcg_next31(&mut rng) % (W as u64)) as i64;
        let y = (lcg_next31(&mut rng) % (W as u64)) as i64;
        let vx = (lcg_next31(&mut rng) % 2001) as i64 - 1000;
        let vy = (lcg_next31(&mut rng) % 2001) as i64 - 1000;
        *p = (x, y, vx, vy);
    }
    for _ in 0..steps {
        for p in &mut ps {
            p.3 = p.3.wrapping_add(1);
            p.0 = p.0.wrapping_add(p.2);
            p.1 = p.1.wrapping_add(p.3);
            if p.0 < 0 { p.0 = p.0.wrapping_neg(); p.2 = p.2.wrapping_neg(); }
            if p.0 >= W { p.0 = (2 * (W - 1)).wrapping_sub(p.0); p.2 = p.2.wrapping_neg(); }
            if p.1 < 0 { p.1 = p.1.wrapping_neg(); p.3 = p.3.wrapping_neg(); }
            if p.1 >= W { p.1 = (2 * (W - 1)).wrapping_sub(p.1); p.3 = p.3.wrapping_neg(); }
        }
    }
    let pmix = |h: u64, v: i64| h.wrapping_mul(1_000_003).wrapping_add(v as u64);
    let mut h = 0u64;
    for &(x, y, vx, vy) in &ps { h = pmix(pmix(pmix(pmix(h, x), y), vx), vy); }
    h
}

fn k_hashmap() -> u64 {
    let n = black_box(262_144usize);
    let mut inputs = vec![0u64; n];
    let mut rng = 3u64;
    for slot in &mut inputs { *slot = lcg_raw(&mut rng) | 1; }
    let mut keys = vec![0u64; 1_048_576];
    let mut vals = vec![0u64; 1_048_576];
    let mask = keys.len() - 1;
    let slot_of = |k: u64| ((k.wrapping_mul(11_400_714_819_323_198_485) >> 44) as usize) & mask;
    for (i, &k) in inputs.iter().enumerate() {
        let mut idx = slot_of(k);
        loop {
            if keys[idx] == 0 { keys[idx] = k; vals[idx] = i as u64; break; }
            if keys[idx] == k { vals[idx] = i as u64; break; }
            idx = (idx + 1) & mask;
        }
    }
    let mut h = 14_695_981_039_346_656_037u64;
    for j in 0..(2 * n) {
        let k = inputs[(j * 7) % n] ^ if j % 2 == 1 { 2 } else { 0 };
        let mut idx = slot_of(k);
        let found = loop {
            if keys[idx] == 0 { break 0u64; }
            if keys[idx] == k { break vals[idx].wrapping_add(1); }
            idx = (idx + 1) & mask;
        };
        h = (h ^ found).wrapping_mul(1_099_511_628_211);
    }
    h
}

#[derive(Copy, Clone)]
enum AstNode {
    LitInt(i64), LitBool(bool), LitByte(u8), Var(u32),
    Neg(u32), Not(u32), BitNot(u32), Abs(u32),
    Add(u32, u32), Sub(u32, u32), Mul(u32, u32), Xor(u32, u32),
    And(u32, u32), Or(u32, u32), Shl(u32, u8), Shr(u32, u8),
    CmpEq(u32, u32), CmpLt(u32, u32), IfElse(u32, u32, u32),
    LetBind { id: u32, init: u32, body: u32, is_mut: bool },
}

fn build_ast(nodes: &mut Vec<AstNode>, rng: &mut u64, budget: u64) -> u32 {
    let r = lcg_raw(rng) >> 32;
    let node = if budget <= 1 {
        match r & 3 {
            0 => AstNode::LitInt((((r as i64).wrapping_sub(1_073_741_824)) & 65535) - 32768),
            1 => AstNode::LitBool(((r >> 2) & 1) != 0),
            2 => AstNode::LitByte(((r >> 3) & 255) as u8),
            _ => AstNode::Var(((r >> 4) & 63) as u32),
        }
    } else if budget == 2 {
        let c = build_ast(nodes, rng, 1);
        match r % 6 {
            0 => AstNode::Neg(c), 1 => AstNode::Not(c), 2 => AstNode::BitNot(c),
            3 => AstNode::Abs(c), 4 => AstNode::Shl(c, ((r >> 4) & 7) as u8),
            _ => AstNode::Shr(c, ((r >> 4) & 7) as u8),
        }
    } else if budget == 3 {
        let la = build_ast(nodes, rng, 1);
        let lb = build_ast(nodes, rng, 1);
        match r & 7 {
            0 => AstNode::Add(la, lb), 1 => AstNode::Sub(la, lb), 2 => AstNode::Mul(la, lb),
            3 => AstNode::Xor(la, lb), 4 => AstNode::And(la, lb), 5 => AstNode::Or(la, lb),
            6 => AstNode::CmpEq(la, lb), _ => AstNode::CmpLt(la, lb),
        }
    } else {
        let rem = budget - 1;
        let kind = r % 16;
        if kind < 6 {
            let c = build_ast(nodes, rng, rem);
            match kind {
                0 => AstNode::Neg(c), 1 => AstNode::Not(c), 2 => AstNode::BitNot(c),
                3 => AstNode::Abs(c), 4 => AstNode::Shl(c, ((r >> 5) & 7) as u8),
                _ => AstNode::Shr(c, ((r >> 5) & 7) as u8),
            }
        } else if kind < 14 {
            let split = 1 + ((lcg_raw(rng) >> 32) % (rem - 1));
            let la = build_ast(nodes, rng, split);
            let lb = build_ast(nodes, rng, rem - split);
            match kind - 6 {
                0 => AstNode::Add(la, lb), 1 => AstNode::Sub(la, lb), 2 => AstNode::Mul(la, lb),
                3 => AstNode::Xor(la, lb), 4 => AstNode::And(la, lb), 5 => AstNode::Or(la, lb),
                6 => AstNode::CmpEq(la, lb), _ => AstNode::CmpLt(la, lb),
            }
        } else {
            let s1 = 1 + ((lcg_raw(rng) >> 32) % (rem - 2));
            let s2 = 1 + ((lcg_raw(rng) >> 32) % (rem - s1 - 1));
            let s3 = rem - s1 - s2;
            let (c1, c2, c3) = (build_ast(nodes, rng, s1), build_ast(nodes, rng, s2), build_ast(nodes, rng, s3));
            if kind == 14 { AstNode::IfElse(c1, c2, c3) }
            else { AstNode::LetBind { id: ((r >> 6) & 63) as u32, init: c1, body: c2, is_mut: ((r >> 12) & 1) != 0 } }
        }
    };
    let idx = nodes.len() as u32;
    nodes.push(node);
    idx
}

fn eval_ast(nodes: &[AstNode], idx: u32, env: u64) -> u64 {
    match nodes[idx as usize] {
        AstNode::LitInt(v) => v as u64,
        AstNode::LitBool(b) => u64::from(b),
        AstNode::LitByte(b) => u64::from(b),
        AstNode::Var(id) => (env ^ (u64::from(id).wrapping_mul(0x9e37_79b9_7f4a_7c15))) & 0xffff_ffff,
        AstNode::Neg(a) => 0u64.wrapping_sub(eval_ast(nodes, a, env)),
        AstNode::Not(a) => u64::from(eval_ast(nodes, a, env) == 0),
        AstNode::BitNot(a) => !eval_ast(nodes, a, env),
        AstNode::Abs(a) => {
            let v = eval_ast(nodes, a, env) as i64;
            if v < 0 { 0i64.wrapping_sub(v) as u64 } else { v as u64 }
        }
        AstNode::Add(a, b) => eval_ast(nodes, a, env).wrapping_add(eval_ast(nodes, b, env)),
        AstNode::Sub(a, b) => eval_ast(nodes, a, env).wrapping_sub(eval_ast(nodes, b, env)),
        AstNode::Mul(a, b) => eval_ast(nodes, a, env).wrapping_mul(eval_ast(nodes, b, env) | 1),
        AstNode::Xor(a, b) => eval_ast(nodes, a, env) ^ eval_ast(nodes, b, env),
        AstNode::And(a, b) => eval_ast(nodes, a, env) & eval_ast(nodes, b, env),
        AstNode::Or(a, b) => eval_ast(nodes, a, env) | eval_ast(nodes, b, env),
        AstNode::Shl(a, sh) => eval_ast(nodes, a, env).wrapping_shl(u32::from(sh & 31)),
        AstNode::Shr(a, sh) => eval_ast(nodes, a, env).wrapping_shr(u32::from(sh & 31)),
        AstNode::CmpEq(a, b) => u64::from(eval_ast(nodes, a, env) == eval_ast(nodes, b, env)),
        AstNode::CmpLt(a, b) => u64::from((eval_ast(nodes, a, env) as i64) < (eval_ast(nodes, b, env) as i64)),
        AstNode::IfElse(c, t, e) => if (eval_ast(nodes, c, env) & 1) != 0 { eval_ast(nodes, t, env) } else { eval_ast(nodes, e, env) },
        AstNode::LetBind { id, init, body, is_mut } => {
            let iv = eval_ast(nodes, init, env);
            let next_env = env ^ iv.wrapping_add(u64::from(id)).wrapping_add(if is_mut { 17 } else { 3 });
            eval_ast(nodes, body, next_env)
        }
    }
}

fn k_ast_enum_fold() -> u64 {
    let mut nodes = Vec::with_capacity(100_000);
    let mut roots = Vec::with_capacity(1_000);
    let mut rng = 0x1234_5678_9abc_def0u64;
    for _ in 0..1_000 { roots.push(build_ast(&mut nodes, &mut rng, 100)); }
    let mut acc = FNV0;
    for r in 0..4u64 {
        let env = mix(r + 1);
        for &rt in &roots { acc = fold(acc, eval_ast(&nodes, rt, env)); }
    }
    let mut hits = 0u64;
    for &nd in &nodes {
        let delta = match nd {
            AstNode::Add(a, b) => match (nodes[a as usize], nodes[b as usize]) {
                (AstNode::LitInt(va), AstNode::LitInt(vb)) => (va.wrapping_add(vb) as u64) ^ 1, _ => 0,
            },
            AstNode::Sub(a, b) => match (nodes[a as usize], nodes[b as usize]) {
                (AstNode::LitInt(va), AstNode::LitInt(vb)) => (va.wrapping_sub(vb) as u64) ^ 2, _ => 0,
            },
            AstNode::Mul(a, b) => match (nodes[a as usize], nodes[b as usize]) {
                (AstNode::LitInt(va), AstNode::LitInt(vb)) => (va.wrapping_mul(vb) as u64) ^ 3, _ => 0,
            },
            AstNode::Neg(a) => match nodes[a as usize] { AstNode::LitInt(v) => (0i64.wrapping_sub(v) as u64) ^ 4, _ => 0 },
            AstNode::IfElse(c, t, e) => match nodes[c as usize] {
                AstNode::LitBool(b) => if b { u64::from(t) + 5 } else { u64::from(e) + 6 }, _ => 0,
            },
            AstNode::Not(a) => match nodes[a as usize] { AstNode::LitBool(b) => if b { 7 } else { 8 }, _ => 0 },
            _ => 0,
        };
        hits = hits.wrapping_add(delta);
    }
    fold(acc, hits)
}

enum EvalErr { DivZero(u32), Overflow(u32), OutOfRange(u64) }

fn fp_step(depth: u32, x: u64, trigger: bool, tag: u32) -> Result<u64, EvalErr> {
    if depth == 0 {
        if trigger {
            match tag % 3 {
                0 => Err(EvalErr::DivZero(tag)),
                1 => Err(EvalErr::Overflow(tag.wrapping_add(1))),
                _ => Err(EvalErr::OutOfRange(x)),
            }
        } else {
            Ok((x ^ 0x9e37_79b9_7f4a_7c15).wrapping_mul(0xbf58_476d_1ce4_e5b9))
        }
    } else {
        let d = u64::from(depth);
        let pre = x.wrapping_add(d.wrapping_mul(0x517c_c1b7)) ^ (x >> 13);
        let inner = fp_step(depth - 1, pre, trigger, tag)?;
        Ok((inner ^ pre).wrapping_add(d.wrapping_mul(FNV_PRIME)))
    }
}

fn k_fails_propagate() -> u64 {
    let depth = black_box(8u32);
    let mut acc = FNV0;
    for i in 0..200_000u64 {
        let v = match fp_step(depth, i.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(17), i % 50 == 0, i as u32) {
            Ok(ok) => ok,
            Err(EvalErr::DivZero(at)) => u64::from(at) ^ 0x1111,
            Err(EvalErr::Overflow(code)) => u64::from(code) ^ 0x2222,
            Err(EvalErr::OutOfRange(val)) => val ^ 0x3333,
        };
        acc = fold(acc, v);
    }
    acc
}

trait Scorer { fn score(&self, acc: u64, x: u64) -> u64; }
struct MixScorer(u64);
impl Scorer for MixScorer {
    #[inline]
    fn score(&self, acc: u64, x: u64) -> u64 {
        let t = (acc ^ x.wrapping_mul(self.0)).wrapping_add(0x517c_c1b7_2722_0a95);
        (t ^ (t >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb)
    }
}

fn k_service_dispatch() -> u64 {
    let scorer = MixScorer(0x9e37_79b9_7f4a_7c15);
    let mut acc = black_box(FNV0);
    for i in 0..black_box(2_000_000u64) {
        acc = scorer.score(acc, i.wrapping_add(acc >> 33));
    }
    acc
}

fn k_blake3_16mb() -> u64 {
    let raw = gen_bytes(16_777_216);
    let d = blake3_hash(&raw);
    let mut s = 0u64;
    for &b in &d { s = s.wrapping_mul(257).wrapping_add(u64::from(b)); }
    s
}

// ── 3 WASM32 Kernels (exact fixtures from `blood/bench/wasm/run.mjs`) ─────────────────────
fn gen_wasm_rand_4mb() -> Vec<u8> {
    let mut raw = vec![0u8; 4_194_304];
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    for chunk in raw.chunks_exact_mut(8) {
        s ^= s >> 12; s ^= s << 25; s ^= s >> 27;
        chunk.copy_from_slice(&s.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes());
    }
    raw
}

fn gen_wasm_csv_18k() -> Vec<u8> {
    let mut out = String::with_capacity(900_000);
    out.push_str("id,name,city,note,amount\r\n");
    for i in 0..18_000u64 {
        out.push_str(&format!(
            "{i},\"name, {}\",\"say \"\"hi\"\" {}\",note-{},{}.{:02}\r\n",
            i % 997, i % 13, i % 250, i % 1000, i % 100
        ));
    }
    out.into_bytes()
}

trait CsvSink {
    fn field(&mut self, start: u64, end: u64, kind: u64);
    fn row(&mut self, fields: u64);
}

fn csv_walk(data: &[u8], sink: &mut impl CsvSink) -> (u64, u64) {
    let n = data.len();
    let (mut i, mut rows, mut fields, mut row_fields) = (0usize, 0u64, 0u64, 0u64);
    while i < n {
        if data[i] == b'\n' || data[i] == b'\r' {
            if data[i] == b'\r' && i + 1 < n && data[i + 1] == b'\n' { i += 1; }
            i += 1; rows += 1; fields += row_fields; sink.row(row_fields); row_fields = 0;
            continue;
        }
        let start = i as u64;
        if data[i] == b'"' {
            i += 1;
            let inner = i as u64;
            let mut end = n as u64;
            let mut escaped = false;
            while i < n {
                if data[i] == b'"' {
                    if i + 1 < n && data[i + 1] == b'"' { escaped = true; i += 2; continue; }
                    end = i as u64; i += 1; break;
                }
                i += 1;
            }
            sink.field(inner, end, if escaped { 2 } else { 1 });
            while i < n && data[i] != b',' && data[i] != b'\n' && data[i] != b'\r' { i += 1; }
        } else {
            while i < n && data[i] != b',' && data[i] != b'\n' && data[i] != b'\r' { i += 1; }
            sink.field(start, i as u64, 0);
        }
        row_fields += 1;
        if i < n && data[i] == b',' { i += 1; continue; }
        if i < n && data[i] == b'\r' { i += 1; }
        if i < n && data[i] == b'\n' { i += 1; }
        rows += 1; fields += row_fields; sink.row(row_fields); row_fields = 0;
    }
    if row_fields > 0 { rows += 1; fields += row_fields; sink.row(row_fields); }
    (rows, fields)
}

fn k_wasm_blake3_4mb() -> u64 {
    let d = blake3_hash(&gen_wasm_rand_4mb());
    let mut h = FNV0;
    for (i, &b) in d.iter().enumerate() {
        h = (h ^ u64::from(b)).wrapping_mul(fold(FNV_PRIME, i as u64));
    }
    h
}

fn k_wasm_csv_count() -> u64 {
    struct NullSink;
    impl CsvSink for NullSink {
        fn field(&mut self, _: u64, _: u64, _: u64) {}
        fn row(&mut self, _: u64) {}
    }
    let data = gen_wasm_csv_18k();
    let (rows, fields) = csv_walk(&data, &mut NullSink);
    fold(rows * 1_000_003 + fields, rows)
}

fn k_wasm_csv_parse() -> u64 {
    struct SpanFold { h: u64, rows: u64, fields: u64, bad: u64 }
    impl CsvSink for SpanFold {
        fn field(&mut self, s: u64, e: u64, k: u64) { self.h = fold(fold(self.h, e - s), k); self.fields += 1; }
        fn row(&mut self, nf: u64) { self.rows += 1; self.h = fold(self.h, nf); if nf != 5 { self.bad += 1; } }
    }
    let data = gen_wasm_csv_18k();
    let mut sink = SpanFold { h: FNV0, rows: 0, fields: 0, bad: 0 };
    let _ = csv_walk(&data, &mut sink);
    fold(fold(fold(sink.h, sink.rows), sink.fields), sink.bad)
}

// ── Pure RFC SHA-256 (FIPS 180-4, zero external crates) ────────────────────────────────
fn sha256_hash(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (input.len() as u64) * 8;
    let full_blocks = input.len() / 64;
    let mut compress_block = |blk: &[u8; 64]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([blk[i * 4], blk[i * 4 + 1], blk[i * 4 + 2], blk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a); h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c); h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e); h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g); h[7] = h[7].wrapping_add(hh);
    };
    for bi in 0..full_blocks {
        let blk: &[u8; 64] = input[bi * 64..(bi + 1) * 64].try_into().unwrap();
        compress_block(blk);
    }
    let rem = &input[full_blocks * 64..];
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    if rem.len() >= 56 {
        compress_block(&tail);
        tail = [0u8; 64];
    }
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress_block(&tail);
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn k_utf8_validate_16mb() -> u64 {
    let len = 16_777_216usize;
    let mut b = Vec::with_capacity(len + 32);
    let mut rng = 0x3141_5926_5358_9793u64;
    while b.len() + 16 <= len {
        let r = lcg_raw(&mut rng) >> 32;
        for k in 0..12u64 { b.push((97 + ((r + k * 5) % 26)) as u8); }
        match r % 3 {
            0 => {
                b.push(0xc3); b.push((0xa0 + (r & 0x1f)) as u8);
                b.push(0xc3); b.push((0xa0 + ((r >> 5) & 0x1f)) as u8);
            }
            1 => { b.push(0xe4); b.push(0xb8); b.push((0x80 + (r & 0x1f)) as u8); b.push(32); }
            _ => { b.push(0xf0); b.push(0x9f); b.push(0x98); b.push((0x80 + (r & 0x1f)) as u8); }
        }
    }
    b.resize(len, 32);
    let valid_len = if std::str::from_utf8(&b).is_ok() { b.len() as u64 } else { 0 };
    let bad_tails: [&[u8]; 8] = [
        &[0x80], &[0xc0, 0xaf], &[0xe0, 0x80, 0xaf], &[0xed, 0xa0, 0x80],
        &[0xf4, 0x90, 0x80, 0x80], &[0xc3], &[0xf0, 0x9f, 0x98], &[0xff],
    ];
    let mut mask = 0u64;
    for (i, tail) in bad_tails.iter().enumerate() {
        let mut probe = b"ok_prefix_".to_vec();
        probe.extend_from_slice(tail);
        if std::str::from_utf8(&probe).is_err() { mask |= 1u64 << i; }
    }
    fold(fold(FNV0, valid_len), mask)
}

fn k_wire_varint_codec() -> u64 {
    fn skewed(h: u64) -> u64 {
        let p = h % 100;
        if p < 50 { h & 0x7f }
        else if p < 75 { 0x80 + ((h >> 8) & 0x3f7f) }
        else if p < 90 { 0x4000 + ((h >> 8) & 0x0fff_ffff) }
        else { h & 0x00ff_ffff_ffff_ffff }
    }
    fn pack_u64(out: &mut Vec<u8>, mut x: u64) {
        while x >= 128 { out.push(((x & 127) | 128) as u8); x >>= 7; }
        out.push(x as u8);
    }
    fn unpack_u64(bytes: &[u8], at: &mut usize) -> u64 {
        let b0 = bytes[*at]; *at += 1;
        if b0 < 128 { return u64::from(b0); }
        let mut val = u64::from(b0 & 127);
        let mut shift = 7u32;
        while *at < bytes.len() {
            let b = bytes[*at]; *at += 1;
            val |= u64::from(b & 127) << shift;
            if b < 128 { break; }
            shift += 7;
        }
        val
    }
    let n = 250_000usize;
    let mut recs = Vec::with_capacity(n);
    let mut payload = Vec::with_capacity(n * 8);
    for i in 0..n as u64 {
        let (h0, h1, h2) = (mix(i * 3), mix(i * 3 + 1), mix(i * 3 + 2));
        let plen = ((h0 >> 56) & 15) as usize;
        let poff = payload.len();
        for k in 0..plen as u64 { payload.push(((h2 >> ((k & 7) * 8)) ^ k) as u8); }
        recs.push(((h0 & 31) as u8, skewed(h0), skewed(h1), skewed(h2), poff, plen));
    }
    let mut wire = Vec::with_capacity(n * 20);
    for &(tag, a, b, c, poff, plen) in &recs {
        wire.push(tag);
        pack_u64(&mut wire, a); pack_u64(&mut wire, b); pack_u64(&mut wire, c);
        pack_u64(&mut wire, plen as u64);
        wire.extend_from_slice(&payload[poff..poff + plen]);
    }
    let mut at = 0usize;
    let mut acc = fold(FNV0, wire.len() as u64);
    for _ in 0..n {
        let tag = wire[at]; at += 1;
        let a = unpack_u64(&wire, &mut at);
        let b = unpack_u64(&wire, &mut at);
        let c = unpack_u64(&wire, &mut at);
        let plen = unpack_u64(&wire, &mut at) as usize;
        let ps = if plen > 0 { u64::from(wire[at]) ^ (u64::from(wire[at + plen - 1]) << 8) } else { 0 };
        at += plen;
        acc = fold(acc, u64::from(tag) ^ a ^ b ^ c ^ ((plen as u64) << 16) ^ ps);
    }
    fold(acc, at as u64)
}

fn k_sha256_16mb() -> u64 {
    let d = sha256_hash(&gen_bytes(16_777_216));
    let mut acc = FNV0;
    for chunk in d.chunks_exact(8) {
        acc = fold(acc, u64::from_le_bytes(chunk.try_into().unwrap()));
    }
    acc
}

fn k_wasm_sha256_4mb() -> u64 {
    let d = sha256_hash(&gen_wasm_rand_4mb());
    let mut h = FNV0;
    for (i, &b) in d.iter().enumerate() {
        h = (h ^ u64::from(b)).wrapping_mul(fold(FNV_PRIME, i as u64));
    }
    h
}

fn k_wasm_json_ndjson() -> u64 {
    const LEVELS: [&str; 4] = ["info", "warn", "error", "debug"];
    const FILLER: [&str; 10] = ["amber", "birch", "cedar", "dune", "ember", "fern", "gale", "harbor", "iris", "juno"];
    let mut buf = String::with_capacity(6_200_000);
    for i in 0..64_000usize {
        let lvl = LEVELS[i % 4];
        buf.push_str(&format!(
            "{{\"id\":{i},\"ts\":{},\"level\":\"{lvl}\",\"msg\":\"{} {} {} {} {} #{}\",\"lat\":{}}}\n",
            1_765_000_000 + i,
            FILLER[i % 10], FILLER[(i * 3) % 10], FILLER[(i * 7) % 10], FILLER[(i * 11) % 10], FILLER[(i * 13) % 10],
            i % 977, 100 + (i % 4000)
        ));
    }
    let data = buf.as_bytes();
    let n = data.len();
    let (mut h, mut records, mut sum_id, mut sum_lat, mut levels, mut at) = (FNV0, 0u64, 0u64, 0u64, 0u64, 0usize);
    while at < n {
        while at < n && data[at] <= 32 { at += 1; }
        if at >= n { break; }
        if data[at] != b'{' { return 0xdead_beef_dead_beef; }
        at += 6;
        let mut id = 0u64;
        while at < n && data[at].is_ascii_digit() { id = id * 10 + u64::from(data[at] - b'0'); at += 1; }
        at += 6;
        let mut ts = 0u64;
        while at < n && data[at].is_ascii_digit() { ts = ts * 10 + u64::from(data[at] - b'0'); at += 1; }
        at += 10;
        let ls = at;
        while at < n && data[at] != b'"' { at += 1; }
        let lcode = match (at - ls, data[ls]) {
            (4, b'i') => 1, (4, b'w') => 2, (5, b'e') => 3, (5, b'd') => 4, _ => 5,
        };
        at += 9;
        let mut mh = fold(h, id);
        while at < n && data[at] != b'"' { mh = fold(mh, u64::from(data[at])); at += 1; }
        at += 8;
        let mut lat = 0u64;
        while at < n && data[at].is_ascii_digit() { lat = lat * 10 + u64::from(data[at] - b'0'); at += 1; }
        while at < n && data[at] != b'}' { at += 1; }
        if at < n { at += 1; }
        h = fold(mh, fold(ts, lat));
        records += 1; sum_id += id; sum_lat += lat; levels += lcode;
    }
    fold(fold(fold(fold(h, records), sum_id), sum_lat), levels)
}

fn k_wasm_regex_teddy() -> u64 {
    const NEEDLES: [&[u8]; 16] = [
        b"GET /api/v1/users", b"POST /api/v1/orders", b"401 Unauthorized", b"500 Internal Server Error",
        b"timeout after", b"connection reset", b"cache miss", b"TLS handshake", b"rate limit",
        b"permission denied", b"not found", b"invalid token", b"cold start", b"queue depth", b"heap grow",
        b"checksum mismatch",
    ];
    const LEVELS: [&str; 4] = ["info", "warn", "error", "debug"];
    const FILLER: [&str; 10] = ["amber", "birch", "cedar", "dune", "ember", "fern", "gale", "harbor", "iris", "juno"];
    let mut buf = String::with_capacity(4_800_000);
    for i in 0..50_609usize {
        let hit = if i % 37 == 0 {
            format!("{} ", std::str::from_utf8(NEEDLES[(i / 37) % 16]).unwrap())
        } else {
            String::new()
        };
        buf.push_str(&format!(
            "2026-12-09T10:{:02}:{:02}.{:03}Z level={} svc=api-{} msg={} {} {} {} {hit}dur={}ms id={i}\n",
            i % 60, (i * 7) % 60, (i * 13) % 1000, LEVELS[i % 4], i % 17,
            FILLER[i % 10], FILLER[(i * 3) % 10], FILLER[(i * 7) % 10], FILLER[(i * 11) % 10], i % 500
        ));
    }
    let data = buf.as_bytes();
    let n = data.len();
    let (mut h, mut count, mut at) = (FNV0, 0u64, 0usize);
    while at + 9 <= n {
        let mut matched: Option<(usize, usize)> = None;
        for (pid, pat) in NEEDLES.iter().enumerate() {
            if at + pat.len() <= n && &data[at..at + pat.len()] == *pat {
                matched = Some((pid, pat.len()));
                break;
            }
        }
        if let Some((pid, mlen)) = matched {
            h = fold(fold(fold(h, at as u64), mlen as u64), pid as u64);
            count += 1;
            at += mlen;
        } else {
            at += 1;
        }
    }
    fold(fold(h, count), n as u64)
}

fn k_one_brc_1m() -> u64 {
    const N_ROWS: u64 = 1_000_000;
    const N_STATIONS: u64 = 64;
    const HT_CAP: usize = 256;
    const HT_MASK: usize = 255;
    fn station_packed_key(sid: u64) -> u64 {
        let slen = 4 + (sid & 3);
        let b0 = 65 + (sid / 16);
        let b1 = 97 + (sid & 15);
        let b2 = 48 + (sid / 10);
        let b3 = 48 + (sid % 10);
        let mut key = b0 | (b1 << 8) | (b2 << 16) | (b3 << 24);
        if slen >= 5 { key |= (97 + ((sid * 3) % 26)) << 32; }
        if slen >= 6 { key |= (97 + ((sid * 7) % 26)) << 40; }
        if slen >= 7 { key |= (97 + ((sid * 11) % 26)) << 48; }
        key | (slen << 56)
    }
    let mut buf = vec![0u8; 16_777_216];
    let mut total_len = 0usize;
    for row in 0..N_ROWS {
        let h = mix(row.wrapping_add(0x9e37_79b9_7f4a_7c15));
        let sid = h & 63;
        let temp = ((h >> 8) % 1999) as i64 - 999;
        let key = station_packed_key(sid);
        let slen = (key >> 56) as usize;
        for k in 0..slen {
            buf[total_len] = ((key >> (k * 8)) & 255) as u8;
            total_len += 1;
        }
        buf[total_len] = b';';
        total_len += 1;
        let mag = if temp < 0 {
            buf[total_len] = b'-';
            total_len += 1;
            (-temp) as u64
        } else {
            temp as u64
        };
        let (whole, frac) = (mag / 10, mag % 10);
        if whole >= 10 {
            buf[total_len] = (b'0' as u64 + whole / 10) as u8;
            total_len += 1;
        }
        buf[total_len] = (b'0' as u64 + (whole % 10)) as u8;
        buf[total_len + 1] = b'.';
        buf[total_len + 2] = (b'0' as u64 + frac) as u8;
        buf[total_len + 3] = b'\n';
        total_len += 4;
    }
    let mut ht_keys = [0u64; HT_CAP];
    let mut ht_min = [0i64; HT_CAP];
    let mut ht_max = [0i64; HT_CAP];
    let mut ht_sum = [0i64; HT_CAP];
    let mut ht_cnt = [0u64; HT_CAP];
    let ht_slot = |k: u64| ((k.wrapping_mul(11_400_714_819_323_198_485) >> 56) as usize) & HT_MASK;

    let mut at = 0usize;
    let mut rows_seen = 0u64;
    while at < total_len {
        let mut key = 0u64;
        let mut slen = 0u64;
        while buf[at] != b';' {
            key |= u64::from(buf[at]) << (slen * 8);
            slen += 1;
            at += 1;
        }
        key |= slen << 56;
        at += 1;
        let neg = buf[at] == b'-';
        if neg { at += 1; }
        let mut val = i64::from(buf[at] - b'0');
        at += 1;
        if buf[at] != b'.' {
            val = val * 10 + i64::from(buf[at] - b'0');
            at += 1;
        }
        let frac = i64::from(buf[at + 1] - b'0');
        let temp = if neg { -(val * 10 + frac) } else { val * 10 + frac };
        at += 3;

        let mut idx = ht_slot(key);
        loop {
            if ht_keys[idx] == 0 {
                ht_keys[idx] = key; ht_min[idx] = temp; ht_max[idx] = temp; ht_sum[idx] = temp; ht_cnt[idx] = 1;
                break;
            } else if ht_keys[idx] == key {
                if temp < ht_min[idx] { ht_min[idx] = temp; }
                if temp > ht_max[idx] { ht_max[idx] = temp; }
                ht_sum[idx] = ht_sum[idx].wrapping_add(temp);
                ht_cnt[idx] += 1;
                break;
            }
            idx = (idx + 1) & HT_MASK;
        }
        rows_seen += 1;
    }
    assert_eq!(rows_seen, N_ROWS);
    let mut acc = fold(fold(FNV0, rows_seen), total_len as u64);
    for sid in 0..N_STATIONS {
        let key = station_packed_key(sid);
        let mut idx = ht_slot(key);
        while ht_keys[idx] != key { idx = (idx + 1) & HT_MASK; }
        assert!(ht_cnt[idx] > 0);
        acc = fold(acc, key);
        acc = fold(acc, ht_min[idx] as u64);
        acc = fold(acc, ht_sum[idx] as u64);
        acc = fold(acc, ht_cnt[idx]);
        acc = fold(acc, ht_max[idx] as u64);
    }
    acc
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum OracleKind { Bvr, Wasm, Local(u64) }

type KernelEntry = (&'static str, OracleKind, fn() -> u64);

const ONE_BRC_1M_GOLDEN: u64 = 871_757_694_058_025_460;

const KERNELS: &[KernelEntry] = &[
    ("vec_sum_i64", OracleKind::Bvr, k_vec_sum_i64),
    ("bytes_eq", OracleKind::Bvr, k_bytes_eq),
    ("u64_to_str", OracleKind::Bvr, k_u64_to_str),
    ("str_to_u64", OracleKind::Bvr, k_str_to_u64),
    ("bitset_and", OracleKind::Bvr, k_bitset_and),
    ("str_push", OracleKind::Bvr, k_str_push),
    ("vec_sort_u64", OracleKind::Bvr, k_vec_sort_u64),
    ("bytes_push", OracleKind::Bvr, k_bytes_push),
    ("vec_index_write", OracleKind::Bvr, k_vec_index_write),
    ("vec_push_pop", OracleKind::Bvr, k_vec_push_pop),
    ("vec_push", OracleKind::Bvr, k_vec_push),
    ("heapsort", OracleKind::Bvr, k_heapsort),
    ("nbody", OracleKind::Bvr, k_nbody),
    ("particles", OracleKind::Bvr, k_particles),
    ("hashmap", OracleKind::Bvr, k_hashmap),
    ("ast_enum_fold", OracleKind::Bvr, k_ast_enum_fold),
    ("fails_propagate", OracleKind::Bvr, k_fails_propagate),
    ("service_dispatch", OracleKind::Bvr, k_service_dispatch),
    ("blake3_16mb", OracleKind::Bvr, k_blake3_16mb),
    ("utf8_validate_16mb", OracleKind::Bvr, k_utf8_validate_16mb),
    ("wire_varint_codec", OracleKind::Bvr, k_wire_varint_codec),
    ("sha256_16mb", OracleKind::Bvr, k_sha256_16mb),
    ("blake3_4mb", OracleKind::Wasm, k_wasm_blake3_4mb),
    ("sha256_4mb", OracleKind::Wasm, k_wasm_sha256_4mb),
    ("csv_count", OracleKind::Wasm, k_wasm_csv_count),
    ("csv_parse", OracleKind::Wasm, k_wasm_csv_parse),
    ("json_ndjson", OracleKind::Wasm, k_wasm_json_ndjson),
    ("regex_teddy", OracleKind::Wasm, k_wasm_regex_teddy),
    ("one_brc_1m", OracleKind::Local(ONE_BRC_1M_GOLDEN), k_one_brc_1m),
];

fn load_tsv(path: &Path) -> BTreeMap<String, u64> {
    let mut map = BTreeMap::new();
    for line in fs::read_to_string(path).expect("read oracle tsv").lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') { continue; }
        let mut p = t.split('\t');
        if let (Some(k), Some(v)) = (p.next(), p.next()) {
            if let Ok(n) = v.parse::<u64>() { map.insert(k.to_owned(), n); }
        }
    }
    map
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--list") {
        for &(name, kind, _) in KERNELS {
            let tag = match kind { OracleKind::Bvr => "bvr", OracleKind::Wasm => "wasm", OracleKind::Local(_) => "ferro" };
            println!("{name}\t{tag}");
        }
        return ExitCode::SUCCESS;
    }
    if matches!(args.first().map(String::as_str), Some("--verify-oracle" | "--verify-all")) {
        let blood_root = Path::new(args.get(1).map(String::as_str).unwrap_or("../blood"));
        let bvr = load_tsv(&blood_root.join("bench/bvr/sums.tsv"));
        let wasm = load_tsv(&blood_root.join("bench/wasm/expected.tsv"));
        let mut failures = 0usize;
        for &(name, kind, func) in KERNELS {
            let expected = match kind {
                OracleKind::Bvr => bvr.get(name).copied(),
                OracleKind::Wasm => wasm.get(name).copied(),
                OracleKind::Local(g) => Some(g),
            };
            let t0 = Instant::now();
            let actual = func();
            let ns = t0.elapsed().as_nanos() as u64;
            match expected {
                Some(exp) if exp == actual => println!("OK   {name:<20} {actual:<22} {ns} ns"),
                Some(exp) => {
                    eprintln!("FAIL {name:<20} actual={actual} expected={exp}");
                    failures += 1;
                }
                None => {
                    eprintln!("FAIL {name:<20} missing from oracle tsv");
                    failures += 1;
                }
            }
        }
        if failures == 0 {
            println!("VERIFIED {}/{} golden checksums bit-identical!", KERNELS.len(), KERNELS.len());
            return ExitCode::SUCCESS;
        }
        return ExitCode::from(1);
    }
    if args.first().map(String::as_str) == Some("--only") {
        let target = args.get(1).map(String::as_str).unwrap_or("");
        let iters: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(5);
        for &(name, _, func) in KERNELS {
            if name == target {
                let mut times = Vec::with_capacity(iters);
                let mut ck = 0u64;
                for r in 0..iters {
                    let t0 = Instant::now();
                    let c = func();
                    let ns = t0.elapsed().as_nanos() as u64;
                    if r == 0 { ck = c; } else if c != ck { eprintln!("checksum drift on {name}"); return ExitCode::from(1); }
                    times.push(ns);
                }
                times.sort_unstable();
                println!("ROW {name} {ck} {}", times[times.len() / 2]);
                return ExitCode::SUCCESS;
            }
        }
        eprintln!("unknown kernel `{target}`");
        return ExitCode::from(2);
    }
    eprintln!("usage: rust_twins [--list | --verify-oracle <blood_root> | --only <kernel> [--iters N]]");
    ExitCode::from(2)
}
