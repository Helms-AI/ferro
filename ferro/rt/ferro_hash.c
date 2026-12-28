// Freestanding zero-import RFC BLAKE3 + FIPS 180-4 SHA-256 (ARM64 NEON + Crypto accelerated on AArch64, portable C11 on WASM32).
#include <stddef.h>
#include <stdint.h>
#if defined(__aarch64__)
#include <arm_neon.h>
#endif

static inline uint32_t rotr32(uint32_t x, uint32_t n) { return (x >> n) | (x << (32U - n)); }

static inline uint32_t rd_le32(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static const uint32_t B3_IV[8] = {
    0x6A09E667U, 0xBB67AE85U, 0x3C6EF372U, 0xA54FF53AU,
    0x510E527FU, 0x9B05688CU, 0x1F83D9ABU, 0x5BE0CD19U
};
static const uint8_t B3_PERM[16] = {2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8};

#define B3_G(s, a, b, c, d, mx, my) do { \
    s[a] = s[a] + s[b] + (mx); s[d] = rotr32(s[d] ^ s[a], 16); \
    s[c] = s[c] + s[d];        s[b] = rotr32(s[b] ^ s[c], 12); \
    s[a] = s[a] + s[b] + (my); s[d] = rotr32(s[d] ^ s[a], 8);  \
    s[c] = s[c] + s[d];        s[b] = rotr32(s[b] ^ s[c], 7);  \
} while (0)

static void b3_compress(const uint32_t cv[8], const uint32_t blk[16], uint64_t ctr, uint32_t blen, uint32_t flags, uint32_t out8[8]) {
    uint32_t s[16] = {
        cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7],
        B3_IV[0], B3_IV[1], B3_IV[2], B3_IV[3],
        (uint32_t)ctr, (uint32_t)(ctr >> 32), blen, flags
    };
    uint32_t m[16];
    for (int i = 0; i < 16; i++) m[i] = blk[i];
    for (int r = 0; r < 7; r++) {
        B3_G(s, 0, 4,  8, 12, m[0],  m[1]);  B3_G(s, 1, 5,  9, 13, m[2],  m[3]);
        B3_G(s, 2, 6, 10, 14, m[4],  m[5]);  B3_G(s, 3, 7, 11, 15, m[6],  m[7]);
        B3_G(s, 0, 5, 10, 15, m[8],  m[9]);  B3_G(s, 1, 6, 11, 12, m[10], m[11]);
        B3_G(s, 2, 7,  8, 13, m[12], m[13]); B3_G(s, 3, 4,  9, 14, m[14], m[15]);
        if (r < 6) {
            uint32_t nxt[16];
            for (int i = 0; i < 16; i++) nxt[i] = m[B3_PERM[i]];
            for (int i = 0; i < 16; i++) m[i] = nxt[i];
        }
    }
    for (int i = 0; i < 8; i++) out8[i] = s[i] ^ s[i + 8];
}

#if defined(__aarch64__)
static inline uint32x4_t v_rotr16(uint32x4_t x) { return vreinterpretq_u32_u16(vrev32q_u16(vreinterpretq_u16_u32(x))); }
static inline uint32x4_t v_rotr8(uint32x4_t x)  { return vsriq_n_u32(vshlq_n_u32(x, 24), x, 8); }
static inline uint32x4_t v_rotr12(uint32x4_t x) { return vsriq_n_u32(vshlq_n_u32(x, 20), x, 12); }
static inline uint32x4_t v_rotr7(uint32x4_t x)  { return vsriq_n_u32(vshlq_n_u32(x, 25), x, 7); }

#define B3_VG(s, a, b, c, d, mx, my) do { \
    s[a] = vaddq_u32(vaddq_u32(s[a], s[b]), (mx)); s[d] = v_rotr16(veorq_u32(s[d], s[a])); \
    s[c] = vaddq_u32(s[c], s[d]);                  s[b] = v_rotr12(veorq_u32(s[b], s[c])); \
    s[a] = vaddq_u32(vaddq_u32(s[a], s[b]), (my)); s[d] = v_rotr8(veorq_u32(s[d], s[a]));  \
    s[c] = vaddq_u32(s[c], s[d]);                  s[b] = v_rotr7(veorq_u32(s[b], s[c]));  \
} while (0)

// 4-way parallel 1024-byte chunk compression in 128-bit NEON lanes.
static void b3_chunks4_neon(const uint8_t *p, uint64_t base_ctr, uint32_t out_cvs[4][8]) {
    uint32x4_t cv[8];
    for (int i = 0; i < 8; i++) cv[i] = vdupq_n_u32(B3_IV[i]);
    const uint64_t c0 = base_ctr, c1 = base_ctr + 1, c2 = base_ctr + 2, c3 = base_ctr + 3;
    const uint32_t lo_arr[4] = {(uint32_t)c0, (uint32_t)c1, (uint32_t)c2, (uint32_t)c3};
    const uint32_t hi_arr[4] = {(uint32_t)(c0 >> 32), (uint32_t)(c1 >> 32), (uint32_t)(c2 >> 32), (uint32_t)(c3 >> 32)};
    const uint32x4_t ctr_lo = vld1q_u32(lo_arr), ctr_hi = vld1q_u32(hi_arr);
    const uint32x4_t vlen = vdupq_n_u32(64U);

    for (size_t b = 0; b < 16U; b++) {
        const uint8_t *b0 = p + b * 64U;
        const uint8_t *b1 = p + 1024U + b * 64U;
        const uint8_t *b2 = p + 2048U + b * 64U;
        const uint8_t *b3 = p + 3072U + b * 64U;
        uint32x4_t m[16];
        for (int w = 0; w < 4; w++) {
            uint32x4_t r0 = vld1q_u32((const uint32_t *)(const void *)(b0 + (size_t)w * 16U));
            uint32x4_t r1 = vld1q_u32((const uint32_t *)(const void *)(b1 + (size_t)w * 16U));
            uint32x4_t r2 = vld1q_u32((const uint32_t *)(const void *)(b2 + (size_t)w * 16U));
            uint32x4_t r3 = vld1q_u32((const uint32_t *)(const void *)(b3 + (size_t)w * 16U));
            uint32x4x2_t t01 = vtrnq_u32(r0, r1);
            uint32x4x2_t t23 = vtrnq_u32(r2, r3);
            m[w * 4 + 0] = vcombine_u32(vget_low_u32(t01.val[0]), vget_low_u32(t23.val[0]));
            m[w * 4 + 1] = vcombine_u32(vget_low_u32(t01.val[1]), vget_low_u32(t23.val[1]));
            m[w * 4 + 2] = vcombine_u32(vget_high_u32(t01.val[0]), vget_high_u32(t23.val[0]));
            m[w * 4 + 3] = vcombine_u32(vget_high_u32(t01.val[1]), vget_high_u32(t23.val[1]));
        }
        uint32_t fl = (b == 0 ? 1U : 0U) | (b == 15U ? 2U : 0U);
        uint32x4_t s[16] = {
            cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7],
            vdupq_n_u32(B3_IV[0]), vdupq_n_u32(B3_IV[1]), vdupq_n_u32(B3_IV[2]), vdupq_n_u32(B3_IV[3]),
            ctr_lo, ctr_hi, vlen, vdupq_n_u32(fl)
        };
        for (int r = 0; r < 7; r++) {
            B3_VG(s, 0, 4,  8, 12, m[0],  m[1]);  B3_VG(s, 1, 5,  9, 13, m[2],  m[3]);
            B3_VG(s, 2, 6, 10, 14, m[4],  m[5]);  B3_VG(s, 3, 7, 11, 15, m[6],  m[7]);
            B3_VG(s, 0, 5, 10, 15, m[8],  m[9]);  B3_VG(s, 1, 6, 11, 12, m[10], m[11]);
            B3_VG(s, 2, 7,  8, 13, m[12], m[13]); B3_VG(s, 3, 4,  9, 14, m[14], m[15]);
            if (r < 6) {
                uint32x4_t nxt[16];
                for (int i = 0; i < 16; i++) nxt[i] = m[B3_PERM[i]];
                for (int i = 0; i < 16; i++) m[i] = nxt[i];
            }
        }
        for (int i = 0; i < 8; i++) cv[i] = veorq_u32(s[i], s[i + 8]);
    }
    for (int i = 0; i < 8; i++) {
        uint32_t lanes[4];
        vst1q_u32(lanes, cv[i]);
        out_cvs[0][i] = lanes[0]; out_cvs[1][i] = lanes[1]; out_cvs[2][i] = lanes[2]; out_cvs[3][i] = lanes[3];
    }
}
#endif

typedef struct { uint32_t cv[8]; uint32_t blk[16]; uint64_t ctr; uint32_t blen; uint32_t flags; } B3Out;

static B3Out b3_chunk(const uint8_t *p, size_t len, uint64_t ctr) {
    uint32_t cv[8];
    for (int i = 0; i < 8; i++) cv[i] = B3_IV[i];
    size_t nblocks = len == 0 ? 1 : (len + 63U) / 64U;
    for (size_t b = 0; b < nblocks; b++) {
        size_t off = b * 64U, take = (off + 64U <= len) ? 64U : (len - off);
        uint32_t w[16] = {0};
        if (take == 64U) {
            for (int i = 0; i < 16; i++) w[i] = rd_le32(p + off + (size_t)i * 4U);
        } else {
            uint8_t pad[64] = {0};
            for (size_t i = 0; i < take; i++) pad[i] = p[off + i];
            for (int i = 0; i < 16; i++) w[i] = rd_le32(pad + (size_t)i * 4U);
        }
        uint32_t fl = (b == 0 ? 1U : 0U) | (b + 1 == nblocks ? 2U : 0U);
        if (b + 1 == nblocks) {
            B3Out o;
            for (int i = 0; i < 8; i++) o.cv[i] = cv[i];
            for (int i = 0; i < 16; i++) o.blk[i] = w[i];
            o.ctr = ctr; o.blen = (uint32_t)take; o.flags = fl;
            return o;
        }
        b3_compress(cv, w, ctr, (uint32_t)take, fl, cv);
    }
    B3Out dummy = {{0}, {0}, 0, 0, 0};
    return dummy;
}

static inline void b3_push_cv(uint32_t stack[54][8], size_t *sp, uint32_t ncv[8], uint64_t total) {
    while ((total & 1ULL) == 0ULL) {
        (*sp)--;
        uint32_t pblk[16];
        for (int i = 0; i < 8; i++) { pblk[i] = stack[*sp][i]; pblk[i + 8] = ncv[i]; }
        b3_compress(B3_IV, pblk, 0, 64U, 4U, ncv);
        total >>= 1;
    }
    for (int i = 0; i < 8; i++) stack[*sp][i] = ncv[i];
    (*sp)++;
}

void ferro_rt_blake3(const uint8_t *data, uint64_t len64, uint8_t out32[32]) {
    size_t len = (size_t)len64;
    B3Out root;
    if (len <= 1024U) {
        root = b3_chunk(data, len, 0);
    } else {
        uint32_t stack[54][8];
        size_t sp = 0, nchunks = (len + 1023U) / 1024U, c = 0;
#if defined(__aarch64__)
        while (c + 4U < nchunks) {
            uint32_t cvs[4][8];
            b3_chunks4_neon(data + c * 1024U, (uint64_t)c, cvs);
            for (size_t k = 0; k < 4U; k++) b3_push_cv(stack, &sp, cvs[k], (uint64_t)(c + k + 1U));
            c += 4U;
        }
#endif
        for (; c < nchunks; c++) {
            size_t off = c * 1024U, take = (off + 1024U <= len) ? 1024U : (len - off);
            B3Out co = b3_chunk(data + off, take, (uint64_t)c);
            if (c + 1 == nchunks) {
                root = co;
                while (sp > 0) {
                    sp--;
                    uint32_t rcv[8];
                    b3_compress(root.cv, root.blk, root.ctr, root.blen, root.flags, rcv);
                    for (int i = 0; i < 8; i++) {
                        root.cv[i] = B3_IV[i];
                        root.blk[i] = stack[sp][i];
                        root.blk[i + 8] = rcv[i];
                    }
                    root.ctr = 0; root.blen = 64U; root.flags = 4U;
                }
                break;
            }
            uint32_t ncv[8];
            b3_compress(co.cv, co.blk, co.ctr, co.blen, co.flags, ncv);
            b3_push_cv(stack, &sp, ncv, (uint64_t)(c + 1));
        }
    }
    uint32_t words[8];
    b3_compress(root.cv, root.blk, 0, root.blen, root.flags | 8U, words);
    for (int i = 0; i < 8; i++) {
        out32[i * 4 + 0] = (uint8_t)(words[i]);
        out32[i * 4 + 1] = (uint8_t)(words[i] >> 8);
        out32[i * 4 + 2] = (uint8_t)(words[i] >> 16);
        out32[i * 4 + 3] = (uint8_t)(words[i] >> 24);
    }
}

static const uint32_t SHA256_K[64] = {
    0x428a2f98U,0x71374491U,0xb5c0fbcfU,0xe9b5dba5U,0x3956c25bU,0x59f111f1U,0x923f82a4U,0xab1c5ed5U,
    0xd807aa98U,0x12835b01U,0x243185beU,0x550c7dc3U,0x72be5d74U,0x80deb1feU,0x9bdc06a7U,0xc19bf174U,
    0xe49b69c1U,0xefbe4786U,0x0fc19dc6U,0x240ca1ccU,0x2de92c6fU,0x4a7484aaU,0x5cb0a9dcU,0x76f988daU,
    0x983e5152U,0xa831c66dU,0xb00327c8U,0xbf597fc7U,0xc6e00bf3U,0xd5a79147U,0x06ca6351U,0x14292967U,
    0x27b70a85U,0x2e1b2138U,0x4d2c6dfcU,0x53380d13U,0x650a7354U,0x766a0abbU,0x81c2c92eU,0x92722c85U,
    0xa2bfe8a1U,0xa81a664bU,0xc24b8b70U,0xc76c51a3U,0xd192e819U,0xd6990624U,0xf40e3585U,0x106aa070U,
    0x19a4c116U,0x1e376c08U,0x2748774cU,0x34b0bcb5U,0x391c0cb3U,0x4ed8aa4aU,0x5b9cca4fU,0x682e6ff3U,
    0x748f82eeU,0x78a5636fU,0x84c87814U,0x8cc70208U,0x90befffaU,0xa4506cebU,0xbef9a3f7U,0xc67178f2U
};

#if defined(__aarch64__)
__attribute__((target("sha2")))
static void sha256_blocks_hw(uint32_t state[8], const uint8_t *data, size_t nblocks) {
    uint32x4_t abcd = vld1q_u32(state);
    uint32x4_t efgh = vld1q_u32(state + 4);
    for (size_t b = 0; b < nblocks; b++, data += 64U) {
        uint32x4_t s0 = abcd, s1 = efgh;
        uint32x4_t m0 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data +  0U)));
        uint32x4_t m1 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data + 16U)));
        uint32x4_t m2 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data + 32U)));
        uint32x4_t m3 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(data + 48U)));
        uint32x4_t wk, tmp;
        #define SHA_RNDS(mi, mj, mk, ml, koff) do { \
            wk = vaddq_u32(mi, vld1q_u32(SHA256_K + (koff))); \
            tmp = abcd; abcd = vsha256hq_u32(abcd, efgh, wk); efgh = vsha256h2q_u32(efgh, tmp, wk); \
            mi = vsha256su1q_u32(vsha256su0q_u32(mi, mj), mk, ml); \
        } while (0)
        #define SHA_LAST(mi, koff) do { \
            wk = vaddq_u32(mi, vld1q_u32(SHA256_K + (koff))); \
            tmp = abcd; abcd = vsha256hq_u32(abcd, efgh, wk); efgh = vsha256h2q_u32(efgh, tmp, wk); \
        } while (0)
        SHA_RNDS(m0, m1, m2, m3,  0); SHA_RNDS(m1, m2, m3, m0,  4);
        SHA_RNDS(m2, m3, m0, m1,  8); SHA_RNDS(m3, m0, m1, m2, 12);
        SHA_RNDS(m0, m1, m2, m3, 16); SHA_RNDS(m1, m2, m3, m0, 20);
        SHA_RNDS(m2, m3, m0, m1, 24); SHA_RNDS(m3, m0, m1, m2, 28);
        SHA_RNDS(m0, m1, m2, m3, 32); SHA_RNDS(m1, m2, m3, m0, 36);
        SHA_RNDS(m2, m3, m0, m1, 40); SHA_RNDS(m3, m0, m1, m2, 44);
        SHA_LAST(m0, 48); SHA_LAST(m1, 52); SHA_LAST(m2, 56); SHA_LAST(m3, 60);
        #undef SHA_RNDS
        #undef SHA_LAST
        abcd = vaddq_u32(abcd, s0);
        efgh = vaddq_u32(efgh, s1);
    }
    vst1q_u32(state, abcd);
    vst1q_u32(state + 4, efgh);
}
#else
static inline uint32_t rd_be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static void sha256_block(uint32_t h[8], const uint8_t blk[64]) {
    uint32_t w[64];
    for (int i = 0; i < 16; i++) w[i] = rd_be32(blk + (size_t)i * 4U);
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = rotr32(w[i - 15], 7) ^ rotr32(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = rotr32(w[i - 2], 17) ^ rotr32(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
    for (int i = 0; i < 64; i++) {
        uint32_t S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t t1 = hh + S1 + ch + SHA256_K[i] + w[i];
        uint32_t S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t t2 = S0 + maj;
        hh = g; g = f; f = e; e = d + t1; d = c; c = b; b = a; a = t1 + t2;
    }
    h[0] += a; h[1] += b; h[2] += c; h[3] += d; h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
}
#endif

void ferro_rt_sha256(const uint8_t *data, uint64_t len64, uint8_t out32[32]) {
    uint32_t h[8] = {
        0x6a09e667U, 0xbb67ae85U, 0x3c6ef372U, 0xa54ff53aU,
        0x510e527fU, 0x9b05688cU, 0x1f83d9abU, 0x5be0cd19U
    };
    size_t len = (size_t)len64, full_blocks = len / 64U, off = full_blocks * 64U;
#if defined(__aarch64__)
    if (full_blocks > 0) sha256_blocks_hw(h, data, full_blocks);
#else
    for (size_t b = 0; b < full_blocks; b++) sha256_block(h, data + b * 64U);
#endif
    uint8_t tail[128] = {0};
    size_t rem = len - off;
    for (size_t i = 0; i < rem; i++) tail[i] = data[off + i];
    tail[rem] = 0x80U;
    size_t pad_blocks = (rem < 56U) ? 1U : 2U;
    uint64_t bits = len64 * 8ULL;
    size_t bl_off = pad_blocks * 64U - 8U;
    for (int i = 0; i < 8; i++) tail[bl_off + (size_t)i] = (uint8_t)(bits >> (56 - i * 8));
#if defined(__aarch64__)
    sha256_blocks_hw(h, tail, pad_blocks);
#else
    sha256_block(h, tail);
    if (pad_blocks == 2U) sha256_block(h, tail + 64U);
#endif
    for (int i = 0; i < 8; i++) {
        out32[i * 4 + 0] = (uint8_t)(h[i] >> 24);
        out32[i * 4 + 1] = (uint8_t)(h[i] >> 16);
        out32[i * 4 + 2] = (uint8_t)(h[i] >> 8);
        out32[i * 4 + 3] = (uint8_t)(h[i]);
    }
}
