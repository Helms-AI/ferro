// Ferro Native Runtime PAL (C11): mimalloc dlopen + TLS slabs, 8B guard buffers,
// stack-scoped TLS bump Arena, 24B SSO str, Chase-Lev ScopeFrame pool, traps & telemetry.
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#else
#define _GNU_SOURCE 1
#endif
#include "ferro_rt.h"

#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <locale.h>
#ifdef __APPLE__
#include <pthread/qos.h>
#include <xlocale.h>
#endif
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#if defined(__aarch64__)
#include <arm_neon.h>
#endif

// ── 1. Optional libmimalloc dlopen + TLS size-class free-list slab fallback ──────────────
typedef void *(*mi_malloc_aligned_fn)(size_t, size_t);
typedef void *(*mi_realloc_aligned_fn)(void *, size_t, size_t);
typedef void (*mi_free_fn)(void *);

static pthread_once_t g_rt_once = PTHREAD_ONCE_INIT;
static mi_malloc_aligned_fn g_mi_malloc_aligned = NULL;
static mi_realloc_aligned_fn g_mi_realloc_aligned = NULL;
static mi_free_fn g_mi_free = NULL;
static pthread_key_t g_tls_cleanup_key;

#define TLS_NUM_CLASSES 8
static const size_t k_class_sizes[TLS_NUM_CLASSES] = {32, 64, 128, 256, 512, 1024, 2048, 4096};
static const uint16_t k_class_caps[TLS_NUM_CLASSES] = {256, 256, 128, 64, 32, 16, 8, 8};

typedef struct FreeNode { struct FreeNode *next; } FreeNode;
typedef struct ArenaSlab { struct ArenaSlab *prev; size_t cap; size_t used; uint8_t data[]; } ArenaSlab;

#define TLS_LARGE_BINS 20
typedef struct {
    FreeNode *heads[TLS_NUM_CLASSES];
    uint16_t counts[TLS_NUM_CLASSES];
    ArenaSlab *arena_head;
    ArenaSlab *arena_spare;
    void *large_bins[TLS_LARGE_BINS];
    void *zstd_dctx;
    uint8_t *zstd_stage;
    size_t zstd_stage_cap;
    uint64_t sort_tmp[4096];
    uint64_t heap_allocs;
    uint64_t heap_bytes;
    uint64_t buffer_copies;
    FerroScopeFrame *active_scope;
    int worker_slot;
} FerroTls;

static _Thread_local FerroTls g_tls;
static _Thread_local bool g_tls_registered = false;
static _Thread_local FerroTrapHook g_trap_hook = NULL;

static void free_slabs(ArenaSlab *s) {
    while (s) { ArenaSlab *prev = s->prev; free(s); s = prev; }
}

typedef void *(*zstd_create_dctx_fn)(void);
typedef size_t (*zstd_free_dctx_fn)(void *);
typedef size_t (*zstd_decompress_dctx_fn)(void *, void *, size_t, const void *, size_t);
typedef unsigned long long (*zstd_frame_size_fn)(const void *, size_t);
typedef unsigned (*zstd_is_error_fn)(size_t);
typedef size_t (*huf_read_x2_fn)(uint32_t *, const void *, size_t, void *, size_t, int);
typedef size_t (*huf_dec4x_fn)(void *, size_t, const void *, size_t, const uint32_t *, int);
typedef unsigned (*huf_is_err_fn)(size_t);
typedef uint64_t (*zstd_xxh64_fn)(const void *, size_t, uint64_t);

static zstd_create_dctx_fn g_zstd_create_dctx = NULL;
static zstd_free_dctx_fn g_zstd_free_dctx = NULL;
static zstd_decompress_dctx_fn g_zstd_decompress_dctx = NULL;
static zstd_frame_size_fn g_zstd_frame_size = NULL;
static zstd_is_error_fn g_zstd_is_error = NULL;
static huf_read_x2_fn g_huf_read_x2 = NULL;
static huf_dec4x_fn g_huf_dec4x = NULL;
static huf_dec4x_fn g_huf_dec1x = NULL;
static huf_is_err_fn g_huf_is_err = NULL;
static zstd_xxh64_fn g_zstd_xxh64 = NULL;
static locale_t g_c_locale = NULL;

#define P10_MIN (-342)
#define P10_MAX 325
#define P10_LEN (P10_MAX - P10_MIN + 1)
static uint64_t g_p10_g1[P10_LEN];
static uint64_t g_p10_g0[P10_LEN];
static int16_t g_p10_e2[P10_LEN];
static bool g_p10_ready = false;

static void init_pow10_table(void) {
    g_p10_g1[-P10_MIN] = 1ULL << 62;
    g_p10_g0[-P10_MIN] = 1ULL;
    g_p10_e2[-P10_MIN] = 0;
    uint64_t limbs[15];
    memset(limbs, 0, sizeof(limbs));
    limbs[0] = 1ULL;
    int nlimbs = 1;
    for (int p = 1; p <= -P10_MIN; p++) {
        uint64_t carry = 0;
        for (int i = 0; i < nlimbs; i++) {
            __uint128_t prod = (__uint128_t)limbs[i] * 5ULL + carry;
            limbs[i] = (uint64_t)prod;
            carry = (uint64_t)(prod >> 64);
        }
        if (carry != 0ULL) limbs[nlimbs++] = carry;
        int top = nlimbs - 1;
        int lz = __builtin_clzll(limbs[top]);
        int bits5 = top * 64 + (64 - lz);
        if (p <= P10_MAX) {
            uint64_t w2 = limbs[top], w1 = top >= 1 ? limbs[top - 1] : 0ULL, w0 = top >= 2 ? limbs[top - 2] : 0ULL;
            uint64_t u1 = (lz == 0) ? w2 : ((w2 << lz) | (w1 >> (64 - lz)));
            uint64_t u0 = (lz == 0) ? w1 : ((w1 << lz) | (w0 >> (64 - lz)));
            uint64_t g1 = u1 >> 1, g0 = (u1 << 63) | (u0 >> 1);
            if (++g0 == 0ULL) g1++;
            g_p10_g1[p - P10_MIN] = g1;
            g_p10_g0[p - P10_MIN] = g0;
            g_p10_e2[p - P10_MIN] = (int16_t)((bits5 - 1) + p);
        }
        uint64_t rem[16];
        memset(rem, 0, sizeof(rem));
        rem[bits5 >> 6] = 1ULL << (bits5 & 63);
        uint64_t q1 = 0ULL, q0 = 0ULL;
        for (int b = 126; b >= 0; b--) {
            bool ge = (rem[nlimbs] != 0ULL);
            if (!ge) {
                for (int i = nlimbs - 1; i >= 0; i--) {
                    if (rem[i] != limbs[i]) { ge = (rem[i] > limbs[i]); break; }
                    if (i == 0) ge = true;
                }
            }
            if (ge) {
                uint64_t borrow = 0ULL;
                for (int i = 0; i < nlimbs; i++) {
                    __uint128_t sub = (__uint128_t)limbs[i] + borrow;
                    borrow = ((__uint128_t)rem[i] < sub) ? 1ULL : 0ULL;
                    rem[i] = (uint64_t)((__uint128_t)rem[i] - sub);
                }
                rem[nlimbs] -= borrow;
                if (b >= 64) q1 |= (1ULL << (b - 64)); else q0 |= (1ULL << b);
            }
            if (b > 0) {
                for (int i = nlimbs; i > 0; i--) rem[i] = (rem[i] << 1) | (rem[i - 1] >> 63);
                rem[0] <<= 1;
            }
        }
        if (++q0 == 0ULL) q1++;
        g_p10_g1[(-p) - P10_MIN] = q1;
        g_p10_g0[(-p) - P10_MIN] = q0;
        g_p10_e2[(-p) - P10_MIN] = (int16_t)(-bits5 - p);
    }
    g_p10_ready = true;
}

static void tls_cleanup_cb(void *arg) {
    FerroTls *tls = (FerroTls *)arg;
    if (!tls) return;
    for (int c = 0; c < TLS_NUM_CLASSES; c++) {
        for (FreeNode *n = tls->heads[c], *nx; n; n = nx) { nx = n->next; free(n); }
        tls->heads[c] = NULL;
        tls->counts[c] = 0;
    }
    free_slabs(tls->arena_head);
    free_slabs(tls->arena_spare);
    tls->arena_head = tls->arena_spare = NULL;
    for (int b = 0; b < TLS_LARGE_BINS; b++) {
        if (tls->large_bins[b]) { free(tls->large_bins[b]); tls->large_bins[b] = NULL; }
    }
    if (tls->zstd_stage) { free(tls->zstd_stage); tls->zstd_stage = NULL; tls->zstd_stage_cap = 0; }
    if (tls->zstd_dctx && g_zstd_free_dctx) { g_zstd_free_dctx(tls->zstd_dctx); tls->zstd_dctx = NULL; }
}

static void rt_init_once(void) {
    pthread_key_create(&g_tls_cleanup_key, tls_cleanup_cb);
    g_c_locale = newlocale(LC_ALL_MASK, "C", NULL);
    init_pow10_table();
    const char *libs[] = {"libmimalloc.dylib", "/opt/homebrew/lib/libmimalloc.dylib", "libmimalloc.so.2", "libmimalloc.so"};
    for (size_t i = 0; i < sizeof(libs) / sizeof(libs[0]); i++) {
        void *h = dlopen(libs[i], RTLD_LAZY | RTLD_LOCAL);
        if (!h) continue;
        mi_malloc_aligned_fn ma = (mi_malloc_aligned_fn)(uintptr_t)dlsym(h, "mi_malloc_aligned");
        mi_realloc_aligned_fn ra = (mi_realloc_aligned_fn)(uintptr_t)dlsym(h, "mi_realloc_aligned");
        mi_free_fn fr = (mi_free_fn)(uintptr_t)dlsym(h, "mi_free");
        if (ma && ra && fr) { g_mi_malloc_aligned = ma; g_mi_realloc_aligned = ra; g_mi_free = fr; break; }
    }
    const char *zlibs[] = {"/opt/homebrew/lib/libzstd.dylib", "libzstd.dylib", "libzstd.so.1", "libzstd.so"};
    for (size_t i = 0; i < sizeof(zlibs) / sizeof(zlibs[0]); i++) {
        void *zh = dlopen(zlibs[i], RTLD_LAZY | RTLD_LOCAL);
        if (!zh) continue;
        zstd_create_dctx_fn cd = (zstd_create_dctx_fn)(uintptr_t)dlsym(zh, "ZSTD_createDCtx");
        zstd_free_dctx_fn fd = (zstd_free_dctx_fn)(uintptr_t)dlsym(zh, "ZSTD_freeDCtx");
        zstd_decompress_dctx_fn dd = (zstd_decompress_dctx_fn)(uintptr_t)dlsym(zh, "ZSTD_decompressDCtx");
        zstd_frame_size_fn fs = (zstd_frame_size_fn)(uintptr_t)dlsym(zh, "ZSTD_getFrameContentSize");
        zstd_is_error_fn ie = (zstd_is_error_fn)(uintptr_t)dlsym(zh, "ZSTD_isError");
        if (cd && fd && dd && fs && ie) {
            g_zstd_create_dctx = cd; g_zstd_free_dctx = fd; g_zstd_decompress_dctx = dd;
            g_zstd_frame_size = fs; g_zstd_is_error = ie;
            g_huf_read_x2 = (huf_read_x2_fn)(uintptr_t)dlsym(zh, "HUF_readDTableX2_wksp");
            g_huf_dec4x = (huf_dec4x_fn)(uintptr_t)dlsym(zh, "HUF_decompress4X_usingDTable");
            g_huf_dec1x = (huf_dec4x_fn)(uintptr_t)dlsym(zh, "HUF_decompress1X_usingDTable");
            g_huf_is_err = (huf_is_err_fn)(uintptr_t)dlsym(zh, "HUF_isError");
            g_zstd_xxh64 = (zstd_xxh64_fn)(uintptr_t)dlsym(zh, "ZSTD_XXH64");
            break;
        }
    }
}

void ferro_rt_init(void) {
    pthread_once(&g_rt_once, rt_init_once);
    if (!g_tls_registered) {
        g_tls_registered = true;
        g_tls.worker_slot = -1;
#ifdef __APPLE__
        pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
#endif
        pthread_setspecific(g_tls_cleanup_key, &g_tls);
    }
}

bool ferro_rt_using_mimalloc(void) { ferro_rt_init(); return g_mi_malloc_aligned != NULL; }

static int large_bin_for(size_t size, size_t *rounded_out) {
    if (size <= 4096U) return -1;
    size_t adj = size > 16U ? (size - 16U) : size;
    unsigned lg = 64U - (unsigned)__builtin_clzll((unsigned long long)(adj - 1U));
    if (lg < 13U) lg = 13U;
    unsigned idx = lg - 13U;
    if (idx >= TLS_LARGE_BINS) return -1;
    *rounded_out = ((size_t)1ULL << lg) + 16U;
    return (int)idx;
}

static int size_class_for(size_t size, size_t align) {
    if (align > 16 || size > k_class_sizes[TLS_NUM_CLASSES - 1]) return -1;
    for (int i = 0; i < TLS_NUM_CLASSES; i++) if (size <= k_class_sizes[i]) return i;
    return -1;
}

void *ferro_alloc(size_t size, size_t align) {
    ferro_rt_init();
    size_t req = size == 0 ? 1 : size;
    size_t eff_align = align < 16 ? 16 : align;
    void *p = NULL;
    if (g_mi_malloc_aligned) {
        p = g_mi_malloc_aligned(req, eff_align);
    } else {
        int cls = size_class_for(req, eff_align);
        size_t lcap = 0;
        int lbin = (cls < 0 && eff_align <= 16) ? large_bin_for(req, &lcap) : -1;
        if (cls >= 0 && g_tls.heads[cls]) {
            FreeNode *n = g_tls.heads[cls];
            g_tls.heads[cls] = n->next;
            g_tls.counts[cls]--;
            p = n;
        } else if (lbin >= 0 && g_tls.large_bins[lbin]) {
            p = g_tls.large_bins[lbin];
            g_tls.large_bins[lbin] = NULL;
        } else if (posix_memalign(&p, eff_align, cls >= 0 ? k_class_sizes[cls] : (lbin >= 0 ? lcap : req)) != 0) {
            p = NULL;
        }
    }
    if (!p) ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "ferro_alloc:oom");
    g_tls.heap_allocs++;
    g_tls.heap_bytes += req;
    return p;
}

void ferro_free(void *ptr, size_t size) {
    if (!ptr) return;
    ferro_rt_init();
    if (g_mi_free) { g_mi_free(ptr); return; }
    int cls = size_class_for(size == 0 ? 1 : size, 16);
    size_t lcap = 0;
    int lbin = (cls < 0) ? large_bin_for(size, &lcap) : -1;
    if (cls >= 0 && g_tls.counts[cls] < k_class_caps[cls]) {
        FreeNode *n = (FreeNode *)ptr;
        n->next = g_tls.heads[cls];
        g_tls.heads[cls] = n;
        g_tls.counts[cls]++;
    } else if (lbin >= 0 && !g_tls.large_bins[lbin]) {
        g_tls.large_bins[lbin] = ptr;
    } else {
        free(ptr);
    }
}

void *ferro_buf_alloc(size_t elem_size, size_t cap) {
    if (cap >= FERRO_CAP_LIMIT) ferro_trap(FERRO_TRAP_OVERFLOW, "ferro_buf_alloc:cap_limit");
    if (elem_size > 0 && cap > (SIZE_MAX - FERRO_BUF_GUARD_BYTES) / elem_size) {
        ferro_trap(FERRO_TRAP_OVERFLOW, "ferro_buf_alloc:mul_overflow");
    }
    size_t payload = cap * elem_size;
    uint8_t *p = (uint8_t *)ferro_alloc(payload + FERRO_BUF_GUARD_BYTES, 16);
    memset(p + payload, 0, FERRO_BUF_GUARD_BYTES);
    return p;
}

void *ferro_buf_realloc(void *ptr, size_t elem_size, size_t old_cap, size_t new_cap) {
    if (new_cap >= FERRO_CAP_LIMIT) ferro_trap(FERRO_TRAP_OVERFLOW, "ferro_buf_realloc:cap_limit");
    if (!ptr) return ferro_buf_alloc(elem_size, new_cap);
    size_t old_total = old_cap * elem_size + FERRO_BUF_GUARD_BYTES;
    size_t new_payload = new_cap * elem_size;
    size_t new_total = new_payload + FERRO_BUF_GUARD_BYTES;
    if (g_mi_realloc_aligned && old_total > 4096U && new_total > 4096U) {
        uint8_t *rp = (uint8_t *)g_mi_realloc_aligned(ptr, new_total, 16);
        if (!rp) ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "ferro_buf_realloc:oom");
        memset(rp + new_payload, 0, FERRO_BUF_GUARD_BYTES);
        g_tls.buffer_copies++;
        return rp;
    }
    if (!g_mi_realloc_aligned && old_total > 4096U && new_total > old_total) {
        size_t old_lcap = 0, new_lcap = 0;
        int ob = large_bin_for(old_total, &old_lcap), nb = large_bin_for(new_total, &new_lcap);
        if (ob >= 0 && ob == nb) {
            memset((uint8_t *)ptr + new_payload, 0, FERRO_BUF_GUARD_BYTES);
            return ptr;
        }
    }
    uint8_t *dst = (uint8_t *)ferro_buf_alloc(elem_size, new_cap);
    size_t copy_n = (old_cap < new_cap ? old_cap : new_cap) * elem_size;
    if (copy_n > 0) { memcpy(dst, ptr, copy_n); g_tls.buffer_copies++; }
    ferro_buf_free(ptr, elem_size, old_cap);
    return dst;
}

void ferro_buf_free(void *ptr, size_t elem_size, size_t cap) {
    if (ptr) ferro_free(ptr, cap * elem_size + FERRO_BUF_GUARD_BYTES);
}

void *ferro_box_alloc(size_t size, size_t align) {
    void *p = ferro_alloc(size == 0 ? 16 : size, align < 16 ? 16 : align);
    if ((uintptr_t)p < 16U || (((uintptr_t)p) & 1U) != 0U) {
        ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "ferro_box_alloc:bad_align");
    }
    return p;
}

void ferro_box_free(void *ptr, size_t size) {
    if (ptr) ferro_free((void *)((uintptr_t)ptr & ~(uintptr_t)1U), size == 0 ? 16 : size);
}

// ── 2. Stack-Scoped TLS Bump Arena (0 B heap-budget charge) ─────────────────────────────
#define ARENA_DEFAULT_SLAB (1024U * 1024U)

static ArenaSlab *arena_new_slab(size_t min_cap) {
    size_t cap = min_cap > ARENA_DEFAULT_SLAB ? min_cap : ARENA_DEFAULT_SLAB;
    if (g_tls.arena_spare && g_tls.arena_spare->cap >= cap) {
        ArenaSlab *s = g_tls.arena_spare;
        g_tls.arena_spare = s->prev;
        s->prev = NULL; s->used = 0;
        return s;
    }
    ArenaSlab *s = (ArenaSlab *)malloc(sizeof(ArenaSlab) + cap);
    if (!s) ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "ferro_arena:oom");
    s->prev = NULL; s->cap = cap; s->used = 0;
    return s;
}

void ferro_arena_enter(FerroArenaMark *mark) {
    ferro_rt_init();
    mark->slab = g_tls.arena_head;
    mark->offset = g_tls.arena_head ? g_tls.arena_head->used : 0;
}

void *ferro_arena_alloc(size_t size, size_t align) {
    ferro_rt_init();
    size_t a = align < 8 ? 8 : align;
    size_t req = size == 0 ? 1 : size;
    ArenaSlab *s = g_tls.arena_head;
    if (s) {
        uintptr_t base = (uintptr_t)s->data;
        uintptr_t aligned = (base + s->used + a - 1) & ~(uintptr_t)(a - 1);
        size_t off = (size_t)(aligned - base);
        if (off <= s->cap && req <= s->cap - off) { s->used = off + req; return (void *)aligned; }
    }
    ArenaSlab *fresh = arena_new_slab(req + a);
    fresh->prev = s;
    g_tls.arena_head = fresh;
    uintptr_t base = (uintptr_t)fresh->data;
    uintptr_t aligned = (base + a - 1) & ~(uintptr_t)(a - 1);
    fresh->used = (size_t)(aligned - base) + req;
    return (void *)aligned;
}

void ferro_arena_leave(const FerroArenaMark *mark) {
    while (g_tls.arena_head && g_tls.arena_head != mark->slab) {
        ArenaSlab *dead = g_tls.arena_head;
        g_tls.arena_head = dead->prev;
        if (!g_tls.arena_spare && dead->cap == ARENA_DEFAULT_SLAB) {
            dead->prev = NULL; dead->used = 0; g_tls.arena_spare = dead;
        } else {
            free(dead);
        }
    }
    if (g_tls.arena_head) g_tls.arena_head->used = mark->offset;
}

// ── 3. 24-Byte SSO `str` Helpers ────────────────────────────────────────────────────────
static inline uint8_t str_tag_byte(const FerroStr *s) { return ((const uint8_t *)s)[23]; }
bool ferro_str_is_sso(const FerroStr *s) {
    uint8_t tag = str_tag_byte(s);
    return tag >= FERRO_STR_SSO_TAG && tag <= (FERRO_STR_SSO_TAG + FERRO_STR_SSO_MAX);
}
bool ferro_str_is_niche(const FerroStr *s) { return (uint64_t)s->cap >= FERRO_STR_NICHE_FIRST; }
FerroStr ferro_str_none_niche(void) { return (FerroStr){NULL, 0, (int64_t)FERRO_STR_NICHE_FIRST}; }
const uint8_t *ferro_str_data(const FerroStr *s) { return ferro_str_is_sso(s) ? (const uint8_t *)s : s->ptr; }
size_t ferro_str_len(const FerroStr *s) { return ferro_str_is_sso(s) ? (size_t)(str_tag_byte(s) & 0x1FU) : (size_t)s->len; }

FerroStr ferro_str_from_bytes(const uint8_t *data, size_t len) {
    FerroStr s;
    memset(&s, 0, sizeof(s));
    if (len <= FERRO_STR_SSO_MAX) {
        if (len > 0 && data) memcpy(&s, data, len);
        ((uint8_t *)&s)[23] = (uint8_t)(FERRO_STR_SSO_TAG | (uint8_t)len);
        return s;
    }
    size_t cap = len < 32 ? 32 : len;
    uint8_t *buf = (uint8_t *)ferro_buf_alloc(1, cap);
    if (data) memcpy(buf, data, len);
    return (FerroStr){buf, (int64_t)len, (int64_t)cap};
}

FerroStr ferro_str_from_static(const uint8_t *data, size_t len) {
    return (FerroStr){(uint8_t *)(uintptr_t)data, (int64_t)len, 0};
}

FerroStr ferro_str_view(const FerroStr *s) {
    return (FerroStr){(uint8_t *)(uintptr_t)ferro_str_data(s), (int64_t)ferro_str_len(s), (int64_t)FERRO_STR_CAP_BORROWED};
}

void ferro_str_push_bytes(FerroStr *s, const uint8_t *data, size_t add) {
    if (add == 0) return;
    if (s->cap > 0) {
        size_t cur_len = (size_t)s->len, next_len = cur_len + add;
        if (__builtin_expect(next_len <= (size_t)s->cap, 1)) {
            memcpy(s->ptr + cur_len, data, add);
            s->len = (int64_t)next_len;
            return;
        }
    }
    size_t cur_len = ferro_str_len(s), next_len = cur_len + add;
    if (s->cap <= 0 && next_len <= FERRO_STR_SSO_MAX) {
        if (!ferro_str_is_sso(s)) {
            uint8_t prev[24];
            if (cur_len > 0) memcpy(prev, s->ptr, cur_len);
            memset(s, 0, sizeof(*s));
            if (cur_len > 0) memcpy(s, prev, cur_len);
        }
        memcpy(((uint8_t *)s) + cur_len, data, add);
        ((uint8_t *)s)[23] = (uint8_t)(FERRO_STR_SSO_TAG | (uint8_t)next_len);
        return;
    }
    size_t new_cap = next_len < 64 ? 64 : next_len;
    if (s->cap > 0 && (size_t)s->cap * 2 > new_cap) new_cap = (size_t)s->cap * 2;
    uint8_t *buf = (s->cap > 0)
        ? (uint8_t *)ferro_buf_realloc(s->ptr, 1, (size_t)s->cap, new_cap)
        : (uint8_t *)ferro_buf_alloc(1, new_cap);
    if (s->cap <= 0 && cur_len > 0) memcpy(buf, ferro_str_data(s), cur_len);
    memcpy(buf + cur_len, data, add);
    s->ptr = buf; s->len = (int64_t)next_len; s->cap = (int64_t)new_cap;
}

static const char DEC_PAIRS[201] =
    "00010203040506070809101112131415161718192021222324252627282930313233343536373839"
    "40414243444546474849505152535455565758596061626364656667686970717273747576777879"
    "8081828384858687888990919293949596979899";

__attribute__((always_inline))
static inline void write_8digits(uint8_t *dst, uint32_t v) {
    uint32_t hi = (uint32_t)(((uint64_t)v * 109951163ULL) >> 40), lo = v - hi * 10000U;
    uint32_t q0 = (hi * 5243U) >> 19, r0 = hi - q0 * 100U;
    uint32_t q1 = (lo * 5243U) >> 19, r1 = lo - q1 * 100U;
    memcpy(dst + 0, DEC_PAIRS + q0 * 2U, 2); memcpy(dst + 2, DEC_PAIRS + r0 * 2U, 2);
    memcpy(dst + 4, DEC_PAIRS + q1 * 2U, 2); memcpy(dst + 6, DEC_PAIRS + r1 * 2U, 2);
}

__attribute__((always_inline))
static inline size_t fmt_head_u32(uint8_t *dst, uint32_t v) {
    if (v < 100U) {
        if (v < 10U) { dst[0] = (uint8_t)('0' + v); return 1; }
        memcpy(dst, DEC_PAIRS + v * 2U, 2); return 2;
    }
    if (v < 10000U) {
        uint32_t q = (v * 5243U) >> 19, r = (v - q * 100U) * 2U;
        if (q < 10U) { dst[0] = (uint8_t)('0' + q); memcpy(dst + 1, DEC_PAIRS + r, 2); return 3; }
        memcpy(dst, DEC_PAIRS + q * 2U, 2); memcpy(dst + 2, DEC_PAIRS + r, 2); return 4;
    }
    uint32_t hi = (uint32_t)(((uint64_t)v * 109951163ULL) >> 40), lo = v - hi * 10000U;
    uint32_t q1 = (lo * 5243U) >> 19, d2 = q1 * 2U, d3 = (lo - q1 * 100U) * 2U;
    size_t n;
    if (hi < 100U) {
        if (hi < 10U) { dst[0] = (uint8_t)('0' + hi); n = 1; }
        else { memcpy(dst, DEC_PAIRS + hi * 2U, 2); n = 2; }
    } else {
        uint32_t q = (hi * 5243U) >> 19, r = (hi - q * 100U) * 2U;
        if (q < 10U) { dst[0] = (uint8_t)('0' + q); memcpy(dst + 1, DEC_PAIRS + r, 2); n = 3; }
        else { memcpy(dst, DEC_PAIRS + q * 2U, 2); memcpy(dst + 2, DEC_PAIRS + r, 2); n = 4; }
    }
    memcpy(dst + n, DEC_PAIRS + d2, 2); memcpy(dst + n + 2, DEC_PAIRS + d3, 2);
    return n + 4U;
}

__attribute__((noinline))
static void ferro_str_push_u64_slow(FerroStr *s, uint64_t val) {
    uint8_t tmp[24];
    size_t n;
    if (val < 100000000ULL) {
        n = fmt_head_u32(tmp, (uint32_t)val);
    } else if (val < 10000000000000000ULL) {
        uint32_t hi = (uint32_t)(val / 100000000ULL), lo = (uint32_t)(val % 100000000ULL);
        n = fmt_head_u32(tmp, hi);
        write_8digits(tmp + n, lo);
        n += 8U;
    } else {
        uint64_t q = val / 100000000ULL;
        uint32_t lo = (uint32_t)(val % 100000000ULL);
        n = fmt_head_u32(tmp, (uint32_t)(q / 100000000ULL));
        write_8digits(tmp + n, (uint32_t)(q % 100000000ULL));
        write_8digits(tmp + n + 8U, lo);
        n += 16U;
    }
    ferro_str_push_bytes(s, tmp, n);
}

__attribute__((always_inline))
void ferro_str_push_u64(FerroStr *s, uint64_t val) {
    if (__builtin_expect((uint64_t)s->cap != 0x8000000000000000ULL, 0)) {
        ferro_str_push_u64_slow(s, val);
        return;
    }
    uint8_t buf[24];
    size_t n;
    if (__builtin_expect(val >= 10000000000000000ULL, 1)) {
        memset(buf + 16, 0, 8);
        uint64_t q = val / 100000000ULL;
        uint32_t lo = (uint32_t)(val - q * 100000000ULL);
        uint32_t top = (uint32_t)(q / 100000000ULL), mid = (uint32_t)(q - (uint64_t)top * 100000000ULL);
        if (__builtin_expect(top >= 100U, 1)) {
            uint32_t tq = (top * 5243U) >> 19, tr = (top - tq * 100U) * 2U;
            size_t two = (size_t)(tq >= 10U);
            memcpy(buf, DEC_PAIRS + tq * 2U + (1U - two), 2);
            memcpy(buf + 1U + two, DEC_PAIRS + tr, 2);
            n = 3U + two;
        } else {
            size_t two = (size_t)(top >= 10U);
            memcpy(buf, DEC_PAIRS + top * 2U + (1U - two), 2);
            n = 1U + two;
        }
        write_8digits(buf + n, mid);
        write_8digits(buf + n + 8U, lo);
        n += 16U;
    } else if (val < 100000000ULL) {
        memset(buf, 0, 24);
        n = fmt_head_u32(buf, (uint32_t)val);
    } else {
        memset(buf + 8, 0, 16);
        uint64_t hi64 = val / 100000000ULL;
        uint32_t hi = (uint32_t)hi64, lo = (uint32_t)(val - hi64 * 100000000ULL);
        n = fmt_head_u32(buf, hi);
        write_8digits(buf + n, lo);
        n += 8U;
    }
    uint8_t *p0; int64_t w1; uint64_t w2;
    memcpy(&p0, buf, 8); memcpy(&w1, buf + 8, 8); memcpy(&w2, buf + 16, 8);
    s->ptr = p0; s->len = w1;
    s->cap = (int64_t)((w2 & 0x00FFFFFFFFFFFFFFULL) | ((uint64_t)(FERRO_STR_SSO_TAG | (uint8_t)n) << 56));
}

FerroStr ferro_str_clone(const FerroStr *s) {
    return (ferro_str_is_sso(s) || s->cap == 0) ? *s : ferro_str_from_bytes(ferro_str_data(s), ferro_str_len(s));
}

bool ferro_str_eq(const FerroStr *a, const FerroStr *b) {
    uint8_t ta = str_tag_byte(a), tb = str_tag_byte(b);
    if (__builtin_expect(((ta & 0xE0U) == 0x80U) & ((tb & 0xE0U) == 0x80U), 1)) {
        const uint64_t *wa = (const uint64_t *)a, *wb = (const uint64_t *)b;
        return ((wa[0] ^ wb[0]) | (wa[1] ^ wb[1]) | (wa[2] ^ wb[2])) == 0ULL;
    }
    size_t la = ferro_str_len(a), lb = ferro_str_len(b);
    return la == lb && (la == 0 || memcmp(ferro_str_data(a), ferro_str_data(b), la) == 0);
}

void ferro_str_drop(FerroStr *s) {
    if (s->cap > 0) {
        ferro_buf_free(s->ptr, 1, (size_t)s->cap);
        s->ptr = NULL; s->len = 0; s->cap = 0;
    }
}

// ── 4. Stack-Pinned ScopeFrame + Chase-Lev Work-Stealing PoolTasks ──────────────────────
#define POOL_MAX_WORKERS 8
#define DEQUE_CAP        1024
#define DEQUE_MASK       (DEQUE_CAP - 1)

typedef struct { FerroJobFn fn; void *env; FerroScopeFrame *scope; } PoolJob;
typedef struct { _Atomic int64_t top; _Atomic int64_t bottom; PoolJob slots[DEQUE_CAP]; } ChaseLevDeque;

static pthread_mutex_t g_pool_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_pool_cv = PTHREAD_COND_INITIALIZER;
static bool g_pool_started = false;
static _Atomic bool g_pool_stop = false;
static _Atomic int64_t g_pool_pending = 0;
static int g_pool_width = 0;
static pthread_t g_pool_threads[POOL_MAX_WORKERS];
static ChaseLevDeque g_deques[POOL_MAX_WORKERS + 1];

static bool deque_push(ChaseLevDeque *d, PoolJob job) {
    int64_t b = atomic_load_explicit(&d->bottom, memory_order_relaxed);
    int64_t t = atomic_load_explicit(&d->top, memory_order_acquire);
    if (b - t >= DEQUE_CAP - 1) return false;
    d->slots[b & DEQUE_MASK] = job;
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
    return true;
}

static bool deque_pop(ChaseLevDeque *d, PoolJob *out) {
    int64_t b = atomic_load_explicit(&d->bottom, memory_order_relaxed) - 1;
    atomic_store_explicit(&d->bottom, b, memory_order_relaxed);
    atomic_thread_fence(memory_order_seq_cst);
    int64_t t = atomic_load_explicit(&d->top, memory_order_relaxed);
    if (t <= b) {
        *out = d->slots[b & DEQUE_MASK];
        if (t == b) {
            bool won = atomic_compare_exchange_strong_explicit(&d->top, &t, t + 1, memory_order_seq_cst, memory_order_relaxed);
            atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
            return won;
        }
        return true;
    }
    atomic_store_explicit(&d->bottom, b + 1, memory_order_relaxed);
    return false;
}

static bool deque_steal(ChaseLevDeque *d, PoolJob *out) {
    int64_t t = atomic_load_explicit(&d->top, memory_order_acquire);
    atomic_thread_fence(memory_order_seq_cst);
    int64_t b = atomic_load_explicit(&d->bottom, memory_order_acquire);
    if (t < b) {
        *out = d->slots[t & DEQUE_MASK];
        return atomic_compare_exchange_strong_explicit(&d->top, &t, t + 1, memory_order_seq_cst, memory_order_relaxed);
    }
    return false;
}

static void run_pool_job(PoolJob job) {
    FerroScopeFrame *prev = g_tls.active_scope;
    g_tls.active_scope = job.scope;
    FerroArenaMark mark;
    ferro_arena_enter(&mark);
    job.fn(job.env);
    ferro_arena_leave(&mark);
    g_tls.active_scope = prev;
    atomic_fetch_sub_explicit(&job.scope->live, 1, memory_order_release);
}

static bool try_steal_any(int self_slot, PoolJob *out) {
    int total = g_pool_width + 1;
    for (int off = 1; off <= total; off++) {
        int victim = (self_slot + off) % total;
        if (victim != self_slot && deque_steal(&g_deques[victim], out)) return true;
    }
    return false;
}

static void *pool_worker_main(void *arg) {
    int slot = (int)(intptr_t)arg;
    ferro_rt_init();
    g_tls.worker_slot = slot;
    PoolJob job;
    while (!atomic_load_explicit(&g_pool_stop, memory_order_acquire)) {
        if (deque_pop(&g_deques[slot], &job) || try_steal_any(slot, &job)) {
            atomic_fetch_sub_explicit(&g_pool_pending, 1, memory_order_relaxed);
            run_pool_job(job);
            continue;
        }
        pthread_mutex_lock(&g_pool_mu);
        if (!atomic_load_explicit(&g_pool_stop, memory_order_acquire) &&
            atomic_load_explicit(&g_pool_pending, memory_order_acquire) <= 0) {
            pthread_cond_wait(&g_pool_cv, &g_pool_mu);
        }
        pthread_mutex_unlock(&g_pool_mu);
    }
    return NULL;
}

static void pool_ensure_started(void) {
    pthread_mutex_lock(&g_pool_mu);
    if (!g_pool_started) {
        long cpus = sysconf(_SC_NPROCESSORS_ONLN);
        int w = cpus > 1 ? (int)(cpus - 1) : 1;
        if (w > POOL_MAX_WORKERS) w = POOL_MAX_WORKERS;
        g_pool_width = w;
        atomic_store_explicit(&g_pool_stop, false, memory_order_release);
        for (int i = 0; i <= w; i++) {
            atomic_store_explicit(&g_deques[i].top, 0, memory_order_relaxed);
            atomic_store_explicit(&g_deques[i].bottom, 0, memory_order_relaxed);
        }
        for (int i = 1; i <= w; i++) pthread_create(&g_pool_threads[i - 1], NULL, pool_worker_main, (void *)(intptr_t)i);
        g_pool_started = true;
    }
    pthread_mutex_unlock(&g_pool_mu);
}

void ferro_scope_enter(FerroScopeFrame *frame) {
    ferro_rt_init();
    frame->parent = g_tls.active_scope;
    atomic_store_explicit(&frame->cancelled, 0, memory_order_relaxed);
    atomic_store_explicit(&frame->live, 0, memory_order_relaxed);
    g_tls.active_scope = frame;
}

void ferro_scope_fork(FerroScopeFrame *frame, FerroJobFn fn, void *env) {
    ferro_rt_init();
    pool_ensure_started();
    int slot = g_tls.worker_slot >= 0 ? g_tls.worker_slot : 0;
    atomic_fetch_add_explicit(&frame->live, 1, memory_order_relaxed);
    PoolJob job = {fn, env, frame};
    if (deque_push(&g_deques[slot], job)) {
        atomic_fetch_add_explicit(&g_pool_pending, 1, memory_order_release);
        pthread_mutex_lock(&g_pool_mu);
        pthread_cond_signal(&g_pool_cv);
        pthread_mutex_unlock(&g_pool_mu);
    } else {
        run_pool_job(job);
    }
}

void ferro_scope_cancel(FerroScopeFrame *frame) {
    if (frame) atomic_store_explicit(&frame->cancelled, 1, memory_order_release);
}

bool ferro_scope_is_cancelled(const FerroScopeFrame *frame) {
    for (const FerroScopeFrame *cur = frame; cur != NULL; cur = cur->parent) {
        if (atomic_load_explicit(&cur->cancelled, memory_order_acquire) != 0) return true;
    }
    return false;
}

void ferro_scope_exit(FerroScopeFrame *frame) {
    int slot = g_tls.worker_slot >= 0 ? g_tls.worker_slot : 0;
    PoolJob job;
    while (atomic_load_explicit(&frame->live, memory_order_acquire) > 0) {
        if (deque_pop(&g_deques[slot], &job) || try_steal_any(slot, &job)) {
            atomic_fetch_sub_explicit(&g_pool_pending, 1, memory_order_relaxed);
            run_pool_job(job);
        } else {
            sched_yield();
        }
    }
    g_tls.active_scope = frame->parent;
}

void ferro_pool_shutdown(void) {
    pthread_mutex_lock(&g_pool_mu);
    if (!g_pool_started) { pthread_mutex_unlock(&g_pool_mu); return; }
    atomic_store_explicit(&g_pool_stop, true, memory_order_release);
    pthread_cond_broadcast(&g_pool_cv);
    int w = g_pool_width;
    g_pool_started = false;
    pthread_mutex_unlock(&g_pool_mu);
    for (int i = 0; i < w; i++) pthread_join(g_pool_threads[i], NULL);
}

// ── 5. Checked Traps & Monotonic/RSS Telemetry + Blood ABI Aliases ──────────────────────
static const char *trap_name(uint32_t code) {
    switch (code) {
        case FERRO_TRAP_OVERFLOW: return "integer_overflow";
        case FERRO_TRAP_DIV_ZERO: return "division_by_zero";
        case FERRO_TRAP_SHIFT_OOB: return "shift_out_of_bounds";
        case FERRO_TRAP_BOUNDS: return "bounds_check";
        case FERRO_TRAP_UTF8: return "utf8_boundary";
        case FERRO_TRAP_REQUIRES: return "requires_violation";
        case FERRO_TRAP_ENSURES: return "ensures_violation";
        case FERRO_TRAP_ASSERT: return "assertion_failed";
        case FERRO_TRAP_USE_AFTER_FREE: return "use_after_free";
        case FERRO_TRAP_DOUBLE_FREE: return "double_free";
        default: return "unknown_trap";
    }
}

void ferro_set_trap_hook(FerroTrapHook hook) { g_trap_hook = hook; }

void ferro_trap(uint32_t code, const char *site) {
    if (g_trap_hook) { g_trap_hook(code, site); return; }
    fprintf(stderr, "ferro trap: %s at %s\n", trap_name(code), site ? site : "<unknown>");
    _Exit(101);
}

uint64_t ferro_now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

uint64_t ferro_peak_rss_bytes(void) {
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) return 0;
#ifdef __APPLE__
    return (uint64_t)ru.ru_maxrss;
#else
    return (uint64_t)ru.ru_maxrss * 1024ULL;
#endif
}

uint64_t ferro_heap_allocs(void) { return g_tls.heap_allocs; }
uint64_t ferro_heap_bytes(void) { return g_tls.heap_bytes; }
uint64_t ferro_buffer_copies(void) { return g_tls.buffer_copies; }

void *__blood_alloc(size_t size, size_t align) { return ferro_alloc(size, align); }
void __blood_free(void *ptr, size_t size) { ferro_free(ptr, size); }
void __blood_trap(uint32_t code, const char *site) { ferro_trap(code, site); }
uint64_t __blood_now_ns(void) { return ferro_now_ns(); }
uint64_t __blood_peak_rss_bytes(void) { return ferro_peak_rss_bytes(); }
uint64_t __blood_heap_allocs(void) { return ferro_heap_allocs(); }
uint64_t __blood_heap_bytes(void) { return ferro_heap_bytes(); }
uint64_t __blood_buffer_copies(void) { return ferro_buffer_copies(); }

// ── 6. Compiler ABI Bridges for 24B SSO `str`, `Vec<T>`, `Bytes`, `sort_u64` & UTF-8 ────
typedef struct { uint8_t *ptr; int64_t len; int64_t cap; } FerroVecRaw;

void ferro_rt_write_stdout(const FerroStr *s) {
    size_t n = ferro_str_len(s);
    if (n > 0) { ssize_t _ = write(1, ferro_str_data(s), n); (void)_; }
}

void ferro_rt_str_concat(FerroStr *out, const FerroStr *a, const FerroStr *b) {
    *out = ferro_str_from_bytes(NULL, 0);
    ferro_str_push_bytes(out, ferro_str_data(a), ferro_str_len(a));
    ferro_str_push_bytes(out, ferro_str_data(b), ferro_str_len(b));
}

void ferro_rt_str_push_str(FerroStr *dst, const FerroStr *rhs) {
    if (__builtin_expect(dst->cap > 0, 1)) {
        uint8_t rt = str_tag_byte(rhs);
        bool rsso = (rt & 0xE0U) == 0x80U;
        size_t rlen = rsso ? (size_t)(rt & 0x1FU) : (size_t)rhs->len;
        size_t clen = (size_t)dst->len, nlen = clen + rlen;
        if (__builtin_expect(nlen <= (size_t)dst->cap, 1)) {
            const uint8_t *rp = rsso ? (const uint8_t *)rhs : rhs->ptr;
            memcpy(dst->ptr + clen, rp, rlen);
            dst->len = (int64_t)nlen;
            return;
        }
    }
    ferro_str_push_bytes(dst, ferro_str_data(rhs), ferro_str_len(rhs));
}

void ferro_rt_str_reset_empty(FerroStr *s) {
    if (!ferro_str_is_sso(s) && s->cap > 0) { s->len = 0; return; }
    *s = ferro_str_from_bytes(NULL, 0);
}

uint8_t ferro_rt_str_byte(const FerroStr *s, uint64_t idx) { return ferro_str_data(s)[idx]; }
uint64_t ferro_rt_str_len(const FerroStr *s) { return (uint64_t)ferro_str_len(s); }

void *ferro_rt_vec_alloc_ptr(uint64_t elem_size, uint64_t cap) {
    return cap > 0 ? ferro_buf_alloc((size_t)elem_size, (size_t)cap) : NULL;
}

void *ferro_rt_vec_calloc_ptr(uint64_t elem_size, uint64_t n) {
    if (n == 0) return NULL;
    ferro_rt_init();
    size_t bytes = (size_t)n * (size_t)elem_size;
    bool use_os_calloc = (!g_mi_malloc_aligned && bytes > 4096U);
    uint8_t *p = use_os_calloc ? (uint8_t *)calloc(1, bytes + FERRO_BUF_GUARD_BYTES)
                               : (uint8_t *)ferro_buf_alloc((size_t)elem_size, (size_t)n);
    if (!p) ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "vec_calloc_ptr:oom");
    if (!use_os_calloc) memset(p, 0, bytes);
    return p;
}

__attribute__((noinline, cold))
void *ferro_rt_vec_grow_ptr(void *old_ptr, uint64_t elem_size, uint64_t old_cap, uint64_t new_cap) {
    return ferro_buf_realloc(old_ptr, (size_t)elem_size, (size_t)old_cap, (size_t)new_cap);
}

void ferro_rt_vec_free_ptr(void *ptr, uint64_t elem_size, uint64_t cap) {
    if (ptr && cap > 0) ferro_buf_free(ptr, (size_t)elem_size, (size_t)cap);
}

void ferro_rt_vec_with_cap(void *vec_slot, uint64_t elem_size, uint64_t cap) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    if (v->ptr && v->cap > 0) {
        if ((uint64_t)v->cap >= cap) { v->len = 0; return; }
        ferro_buf_free(v->ptr, (size_t)elem_size, (size_t)v->cap);
    }
    v->ptr = cap > 0 ? (uint8_t *)ferro_buf_alloc((size_t)elem_size, (size_t)cap) : NULL;
    v->len = 0;
    v->cap = (int64_t)cap;
}

void ferro_rt_vec_drop(void *vec_slot, uint64_t elem_size) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    if (v->ptr && v->cap > 0) {
        ferro_buf_free(v->ptr, (size_t)elem_size, (size_t)v->cap);
    }
    v->ptr = NULL; v->len = 0; v->cap = 0;
}

void ferro_rt_str_drop(FerroStr *s) {
    if (!ferro_str_is_sso(s) && s->ptr && s->cap > 0 && !ferro_str_is_niche(s)) {
        ferro_buf_free(s->ptr, 1, (size_t)s->cap);
    }
    *s = ferro_str_from_bytes(NULL, 0);
}

void ferro_rt_vec_filled_zero(void *vec_slot, uint64_t elem_size, uint64_t n) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    if (n == 0) { v->ptr = NULL; v->len = 0; v->cap = 0; return; }
    ferro_rt_init();
    size_t bytes = (size_t)n * (size_t)elem_size;
    bool use_os_calloc = (!g_mi_malloc_aligned && bytes > 4096U);
    uint8_t *p = use_os_calloc ? (uint8_t *)calloc(1, bytes + FERRO_BUF_GUARD_BYTES)
                               : (uint8_t *)ferro_buf_alloc((size_t)elem_size, (size_t)n);
    if (!p) ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "vec_filled_zero:oom");
    if (!use_os_calloc) memset(p, 0, bytes);
    v->ptr = p; v->len = (int64_t)n; v->cap = (int64_t)n;
}

__attribute__((noinline, cold))
void ferro_rt_vec_grow(void *vec_slot, uint64_t elem_size) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    size_t old_cap = v->cap > 0 ? (size_t)v->cap : 0;
    size_t new_cap = old_cap < 64 ? 64 : old_cap * 2;
    v->ptr = (uint8_t *)ferro_buf_realloc(v->ptr, (size_t)elem_size, old_cap, new_cap);
    v->cap = (int64_t)new_cap;
}

void ferro_rt_bytes_from_str(void *bytes_slot, const FerroStr *s) {
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    size_t n = ferro_str_len(s);
    size_t cap = n < 16 ? 16 : n;
    b->ptr = (uint8_t *)ferro_buf_alloc(1, cap);
    if (n > 0) memcpy(b->ptr, ferro_str_data(s), n);
    b->len = (int64_t)n;
    b->cap = (int64_t)cap;
}

static const uint64_t k_u64_pow10[9] = {
    1ULL, 10ULL, 100ULL, 1000ULL, 10000ULL, 100000ULL, 1000000ULL, 10000000ULL, 100000000ULL
};

static inline bool swar_parse8(uint64_t chunk, uint64_t *val_out) {
    if (((chunk & 0xF0F0F0F0F0F0F0F0ULL) | ((chunk + 0x0606060606060606ULL) & 0xF0F0F0F0F0F0F0F0ULL)) != 0x3030303030303030ULL) return false;
    uint64_t v = chunk & 0x0F0F0F0F0F0F0F0FULL;
    v = ((v * 10ULL) + (v >> 8)) & 0x00FF00FF00FF00FFULL;
    v = ((v * 100ULL) + (v >> 16)) & 0x0000FFFF0000FFFFULL;
    *val_out = ((v * 10000ULL) + (v >> 32)) & 0xFFFFFFFFULL;
    return true;
}

__attribute__((always_inline))
bool ferro_rt_parse_u64(const FerroStr *s, uint64_t *out) {
    uint64_t w2 = ((const uint64_t *)s)[2];
    uint8_t tag = (uint8_t)(w2 >> 56);
    bool sso = (tag & 0xE0U) == 0x80U;
    const uint8_t *p = sso ? (const uint8_t *)s : s->ptr;
    size_t n = sso ? (size_t)(tag & 0x1FU) : (size_t)s->len;
    if (__builtin_expect(sso && (n - 1U < 8U), 1)) {
        uint64_t chunk, v;
        memcpy(&chunk, p, 8);
        unsigned sh = (unsigned)((8U - n) * 8U);
        uint64_t pad = (sh == 0U) ? chunk : ((chunk << sh) | (0x3030303030303030ULL >> (n * 8U)));
        if (!swar_parse8(pad, &v)) return false;
        *out = v;
        return true;
    }
    if (__builtin_expect(n - 9U < 8U, 1)) {
        uint64_t c0, c1, v0, v1;
        memcpy(&c0, p, 8);
        if (!swar_parse8(c0, &v0)) return false;
        size_t r = n - 8U;
        unsigned sh = (unsigned)((8U - r) * 8U);
        memcpy(&c1, p + n - 8U, 8);
        uint64_t pad1 = (sh == 0U) ? c1 : ((c1 >> sh) << sh | (0x3030303030303030ULL >> (r * 8U)));
        if (!swar_parse8(pad1, &v1)) return false;
        *out = v0 * k_u64_pow10[r] + v1;
        return true;
    }
    if (n == 0U || n > 20U) return false;
    if (n <= 19U) {
        uint64_t c0, c1, v0, v1;
        memcpy(&c0, p, 8);
        memcpy(&c1, p + 8U, 8);
        if (!swar_parse8(c0, &v0) || !swar_parse8(c1, &v1)) return false;
        uint64_t acc = v0 * 100000000ULL + v1;
        for (size_t i = 16U; i < n; i++) {
            uint8_t d = (uint8_t)(p[i] - '0');
            if (d > 9U) return false;
            acc = acc * 10ULL + d;
        }
        *out = acc;
        return true;
    }
    uint64_t acc = 0ULL;
    for (size_t i = 0U; i < n; i++) {
        uint8_t d = (uint8_t)(p[i] - '0');
        if (d > 9U || acc > (UINT64_MAX - d) / 10ULL) return false;
        acc = acc * 10ULL + d;
    }
    *out = acc;
    return true;
}

static void qsort_small_u64(uint64_t *a, int64_t lo, int64_t hi) {
    while (hi - lo > 20) {
        int64_t mid = lo + ((hi - lo) >> 1);
        if (a[mid] < a[lo]) { uint64_t t = a[lo]; a[lo] = a[mid]; a[mid] = t; }
        if (a[hi] < a[lo])  { uint64_t t = a[lo]; a[lo] = a[hi];  a[hi] = t; }
        if (a[hi] < a[mid]) { uint64_t t = a[mid]; a[mid] = a[hi]; a[hi] = t; }
        uint64_t piv = a[mid];
        int64_t i = lo, j = hi;
        while (i <= j) {
            while (a[i] < piv) i++;
            while (a[j] > piv) j--;
            if (i <= j) { uint64_t t = a[i]; a[i] = a[j]; a[j] = t; i++; j--; }
        }
        if (j - lo < hi - i) { if (lo < j) qsort_small_u64(a, lo, j); lo = i; }
        else { if (i < hi) qsort_small_u64(a, i, hi); hi = j; }
    }
    for (int64_t i = lo + 1; i <= hi; i++) {
        uint64_t v = a[i]; int64_t j = i - 1;
        while (j >= lo && a[j] > v) { a[j + 1] = a[j]; j--; }
        a[j + 1] = v;
    }
}

void ferro_rt_sort_u64(uint64_t *data, uint64_t len) {
    if (len <= 1) return;
    if (len < 256U) { qsort_small_u64(data, 0, (int64_t)len - 1); return; }
    if (len <= 4096U) {
        uint64_t v0 = data[0];
        uint64_t span = (v0 ^ data[len >> 1U]) | (v0 ^ data[len - 1U]);
        int top = 63;
        if ((span >> 56U) == 0ULL) {
            for (uint64_t i = 1; i < len; i++) span |= (data[i] ^ v0);
            if (span == 0ULL) return;
            top = 63 - __builtin_clzll(span);
        }
        uint64_t *tmp = g_tls.sort_tmp;
        if (top < 8) {
            uint16_t cnt[256]; memset(cnt, 0, sizeof(cnt));
            for (uint64_t i = 0; i < len; i++) cnt[data[i] & 255U]++;
            uint16_t acc = 0;
            for (int b = 0; b < 256; b++) { uint16_t c = cnt[b]; cnt[b] = acc; acc = (uint16_t)(acc + c); }
            for (uint64_t i = 0; i < len; i++) { uint64_t v = data[i]; tmp[cnt[v & 255U]++] = v; }
            memcpy(data, tmp, (size_t)len * sizeof(uint64_t));
            return;
        }
        int sh1 = top - 7, sh0 = (top >= 15) ? (top - 15) : 0;
        uint16_t cnt0[256], cnt1[256];
        memset(cnt0, 0, sizeof(cnt0)); memset(cnt1, 0, sizeof(cnt1));
        for (uint64_t i = 0; i < len; i++) {
            uint64_t v = data[i];
            cnt0[(v >> sh0) & 255U]++;
            cnt1[(v >> sh1) & 255U]++;
        }
        uint16_t a0 = 0, a1 = 0, max_c1 = 0;
        for (int b = 0; b < 256; b++) {
            uint16_t c0 = cnt0[b], c1 = cnt1[b];
            if (c1 > max_c1) max_c1 = c1;
            cnt0[b] = a0; a0 = (uint16_t)(a0 + c0);
            cnt1[b] = a1; a1 = (uint16_t)(a1 + c1);
        }
        for (uint64_t i = 0; i < len; i++) { uint64_t v = data[i]; tmp[cnt0[(v >> sh0) & 255U]++] = v; }
        for (uint64_t i = 0; i < len; i++) { uint64_t v = tmp[i]; data[cnt1[(v >> sh1) & 255U]++] = v; }
        if (sh0 == 0) return;
        if (__builtin_expect(max_c1 <= 256U, 1)) {
            uint64_t prev = data[0];
            for (uint64_t k = 1; k < len; k++) {
                uint64_t v = data[k];
                if (__builtin_expect(v >= prev, 1)) { prev = v; }
                else {
                    data[k] = prev;
                    int64_t j = (int64_t)k - 1;
                    while (j > 0 && data[j - 1] > v) { data[j] = data[j - 1]; j--; }
                    data[j] = v;
                }
            }
            return;
        }
        uint16_t start = 0;
        for (int b = 0; b < 256; b++) {
            uint16_t end = cnt1[b];
            if (end - start > 1U) qsort_small_u64(data, (int64_t)start, (int64_t)end - 1);
            start = end;
        }
        return;
    }
    uint64_t *tmp = (uint64_t *)malloc((size_t)len * sizeof(uint64_t));
    if (!tmp) { qsort_small_u64(data, 0, (int64_t)len - 1); return; }
    size_t cnt[8][256];
    memset(cnt, 0, sizeof(cnt));
    for (uint64_t i = 0; i < len; i++) {
        uint64_t v = data[i];
        for (int p = 0; p < 8; p++) cnt[p][(v >> (p * 8)) & 255U]++;
    }
    uint64_t *src = data, *dst = tmp;
    for (int p = 0; p < 8; p++) {
        if (cnt[p][(src[0] >> (p * 8)) & 255U] == (size_t)len) continue;
        size_t off[256], acc = 0;
        for (int b = 0; b < 256; b++) { off[b] = acc; acc += cnt[p][b]; }
        int sh = p * 8;
        for (uint64_t i = 0; i < len; i++) { uint64_t v = src[i]; dst[off[(v >> sh) & 255U]++] = v; }
        uint64_t *sw = src; src = dst; dst = sw;
    }
    if (src != data) memcpy(data, src, (size_t)len * sizeof(uint64_t));
    free(tmp);
}

bool ferro_rt_bytes_eq(const uint8_t *a, const uint8_t *b, uint64_t len64) {
    if (a == b || len64 == 0ULL) return true;
    return memcmp(a, b, (size_t)len64) == 0;
}

uint64_t ferro_rt_find_byte(const uint8_t *p, uint64_t len, uint64_t from, uint64_t to, uint8_t b) {
    size_t end = (size_t)(to < len ? to : len);
    if (from >= end) return (uint64_t)end;
    size_t i = (size_t)from;
#if defined(__aarch64__)
    const uint8x16_t vb = vdupq_n_u8(b);
    for (; i + 16U <= end && i < (size_t)from + 64U; i += 16U) {
        uint8x16_t eq = vceqq_u8(vld1q_u8(p + i), vb);
        uint64_t mask = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8(eq), 4)), 0);
        if (mask != 0ULL) return (uint64_t)(i + ((unsigned)__builtin_ctzll(mask) >> 2U));
    }
    if (i >= end) return (uint64_t)end;
#endif
    const void *hit = memchr(p + i, (int)b, end - i);
    return hit ? (uint64_t)((const uint8_t *)hit - p) : (uint64_t)end;
}

uint64_t ferro_rt_bytes_find(const uint8_t *hay, uint64_t hlen, uint64_t from, uint64_t to, const uint8_t *ndl, uint64_t nlen) {
    size_t end = (size_t)(to < hlen ? to : hlen);
    size_t m = (size_t)nlen;
    if (m == 0) return from <= end ? from : (uint64_t)end;
    if (end < from || end - (size_t)from < m) return (uint64_t)end;
    if (m == 1) return ferro_rt_find_byte(hay, hlen, from, to, ndl[0]);
    size_t i = (size_t)from, limit = end - m + 1U;
    uint8_t first = ndl[0], last = ndl[m - 1U];
#if defined(__aarch64__)
    const uint8x16_t vf = vdupq_n_u8(first), vl = vdupq_n_u8(last);
    for (; i + 16U <= limit; i += 16U) {
        uint8x16_t eq = vandq_u8(vceqq_u8(vld1q_u8(hay + i), vf), vceqq_u8(vld1q_u8(hay + i + m - 1U), vl));
        uint64_t mask = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8(eq), 4)), 0);
        while (mask != 0ULL) {
            unsigned lane = (unsigned)__builtin_ctzll(mask) >> 2U;
            if (m <= 2U || memcmp(hay + i + lane + 1U, ndl + 1U, m - 2U) == 0) return (uint64_t)(i + lane);
            mask &= ~(0xFULL << (lane * 4U));
        }
    }
#endif
    for (; i < limit; i++) {
        if (hay[i] == first && hay[i + m - 1U] == last && (m <= 2U || memcmp(hay + i + 1U, ndl + 1U, m - 2U) == 0)) {
            return (uint64_t)i;
        }
    }
    return (uint64_t)end;
}

void ferro_rt_hex_encode(FerroStr *out, const uint8_t *src, uint64_t len64) {
    size_t len = (size_t)len64, out_len = len * 2U;
    if (out_len <= FERRO_STR_SSO_MAX) {
        uint8_t buf[24];
        static const char hx[16] = {'0','1','2','3','4','5','6','7','8','9','a','b','c','d','e','f'};
        for (size_t i = 0; i < len; i++) { buf[i * 2U] = (uint8_t)hx[src[i] >> 4]; buf[i * 2U + 1U] = (uint8_t)hx[src[i] & 15U]; }
        *out = ferro_str_from_bytes(buf, out_len);
        return;
    }
    if (out->ptr && out->cap > 0 && !ferro_str_is_sso(out) && !ferro_str_is_niche(out)) {
        if ((size_t)out->cap < out_len) {
            ferro_buf_free(out->ptr, 1, (size_t)out->cap);
            out->ptr = (uint8_t *)ferro_buf_alloc(1, out_len);
            out->cap = (int64_t)out_len;
        }
    } else {
        out->ptr = (uint8_t *)ferro_buf_alloc(1, out_len);
        out->cap = (int64_t)out_len;
    }
    uint8_t *dst = out->ptr;
    size_t i = 0;
#if defined(__aarch64__)
    static const uint8_t k_hex[16] = {'0','1','2','3','4','5','6','7','8','9','a','b','c','d','e','f'};
    const uint8x16_t lut = vld1q_u8(k_hex), m0f = vdupq_n_u8(0x0FU);
    for (; i + 16U <= len; i += 16U) {
        uint8x16_t v = vld1q_u8(src + i);
        uint8x16x2_t pair = {{vqtbl1q_u8(lut, vshrq_n_u8(v, 4)), vqtbl1q_u8(lut, vandq_u8(v, m0f))}};
        vst2q_u8(dst + i * 2U, pair);
    }
#endif
    static const char hx[16] = {'0','1','2','3','4','5','6','7','8','9','a','b','c','d','e','f'};
    for (; i < len; i++) { dst[i * 2U] = (uint8_t)hx[src[i] >> 4]; dst[i * 2U + 1U] = (uint8_t)hx[src[i] & 15U]; }
    out->len = (int64_t)out_len;
}

static inline uint8_t hex_nib_scalar(uint8_t c) {
    if (c >= '0' && c <= '9') return (uint8_t)(c - '0');
    uint8_t lc = (uint8_t)(c | 0x20U);
    if (lc >= 'a' && lc <= 'f') return (uint8_t)(lc - 'a' + 10U);
    return 0xFFU;
}

bool ferro_rt_hex_decode(void *bytes_slot, const FerroStr *hexs, uint64_t *written_out) {
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    const uint8_t *src = ferro_str_data(hexs);
    size_t slen = ferro_str_len(hexs);
    if ((slen & 1U) != 0U) return false;
    size_t half = slen >> 1U;
    if (half == 0U) { *written_out = 0; return true; }
    size_t cur = b->len > 0 ? (size_t)b->len : 0U, need = cur + half;
    if ((size_t)b->cap < need) {
        b->ptr = (uint8_t *)ferro_buf_realloc(b->ptr, 1, b->cap > 0 ? (size_t)b->cap : 0U, need);
        b->cap = (int64_t)need;
    }
    uint8_t *dst = b->ptr + cur;
    size_t i = 0;
#if defined(__aarch64__)
    const uint8x16_t c30 = vdupq_n_u8('0'), c09 = vdupq_n_u8(9U), c20 = vdupq_n_u8(0x20U), c61 = vdupq_n_u8('a'), c05 = vdupq_n_u8(5U), c0a = vdupq_n_u8(10U), cff = vdupq_n_u8(0xFFU);
    uint8x16_t bad0 = vdupq_n_u8(0), bad1 = vdupq_n_u8(0);
    for (; i + 32U <= half; i += 32U) {
        uint8x16x2_t p = vld2q_u8(src + i * 2U), q = vld2q_u8(src + i * 2U + 32U);
        uint8x16_t d0 = vsubq_u8(p.val[0], c30), d1 = vsubq_u8(p.val[1], c30);
        uint8x16_t a0 = vsubq_u8(vorrq_u8(p.val[0], c20), c61), a1 = vsubq_u8(vorrq_u8(p.val[1], c20), c61);
        uint8x16_t n0 = vbslq_u8(vcleq_u8(d0, c09), d0, vbslq_u8(vcleq_u8(a0, c05), vaddq_u8(a0, c0a), cff));
        uint8x16_t n1 = vbslq_u8(vcleq_u8(d1, c09), d1, vbslq_u8(vcleq_u8(a1, c05), vaddq_u8(a1, c0a), cff));
        uint8x16_t e0 = vsubq_u8(q.val[0], c30), e1 = vsubq_u8(q.val[1], c30);
        uint8x16_t b0 = vsubq_u8(vorrq_u8(q.val[0], c20), c61), b1 = vsubq_u8(vorrq_u8(q.val[1], c20), c61);
        uint8x16_t m0 = vbslq_u8(vcleq_u8(e0, c09), e0, vbslq_u8(vcleq_u8(b0, c05), vaddq_u8(b0, c0a), cff));
        uint8x16_t m1 = vbslq_u8(vcleq_u8(e1, c09), e1, vbslq_u8(vcleq_u8(b1, c05), vaddq_u8(b1, c0a), cff));
        bad0 = vorrq_u8(bad0, vorrq_u8(n0, n1));
        bad1 = vorrq_u8(bad1, vorrq_u8(m0, m1));
        vst1q_u8(dst + i, vorrq_u8(vshlq_n_u8(n0, 4), n1));
        vst1q_u8(dst + i + 16U, vorrq_u8(vshlq_n_u8(m0, 4), m1));
    }
    for (; i + 16U <= half; i += 16U) {
        uint8x16x2_t p = vld2q_u8(src + i * 2U);
        uint8x16_t d0 = vsubq_u8(p.val[0], c30), d1 = vsubq_u8(p.val[1], c30);
        uint8x16_t a0 = vsubq_u8(vorrq_u8(p.val[0], c20), c61), a1 = vsubq_u8(vorrq_u8(p.val[1], c20), c61);
        uint8x16_t n0 = vbslq_u8(vcleq_u8(d0, c09), d0, vbslq_u8(vcleq_u8(a0, c05), vaddq_u8(a0, c0a), cff));
        uint8x16_t n1 = vbslq_u8(vcleq_u8(d1, c09), d1, vbslq_u8(vcleq_u8(a1, c05), vaddq_u8(a1, c0a), cff));
        bad0 = vorrq_u8(bad0, vorrq_u8(n0, n1));
        vst1q_u8(dst + i, vorrq_u8(vshlq_n_u8(n0, 4), n1));
    }
    if (vmaxvq_u8(vorrq_u8(bad0, bad1)) > 15U) return false;
#endif
    for (; i < half; i++) {
        uint8_t hi = hex_nib_scalar(src[i * 2U]), lo = hex_nib_scalar(src[i * 2U + 1U]);
        if ((hi | lo) > 15U) return false;
        dst[i] = (uint8_t)((hi << 4U) | lo);
    }
    b->len = (int64_t)need;
    *written_out = (uint64_t)half;
    return true;
}

bool ferro_rt_validate_utf8(const uint8_t *s, uint64_t len64) {
    size_t len = (size_t)len64, i = 0;
#if defined(__aarch64__)
    if (len >= 32U) {
        static const uint8_t k_b1_hi[16] = {2,2,2,2,2,2,2,2, 0x80,0x80,0x80,0x80, 0x21,0x01,0x15,0x49};
        static const uint8_t k_b1_lo[16] = {0xE7,0xA3,0x83,0x83,0x8B,0xCB,0xCB,0xCB,0xCB,0xCB,0xCB,0xCB,0xCB,0xDB,0xCB,0xCB};
        static const uint8_t k_b2_hi[16] = {1,1,1,1,1,1,1,1, 0xE6,0xAE,0xBA,0xBA, 1,1,1,1};
        const uint8x16_t t_b1h = vld1q_u8(k_b1_hi), t_b1l = vld1q_u8(k_b1_lo), t_b2h = vld1q_u8(k_b2_hi);
        const uint8x16_t m0f = vdupq_n_u8(0x0FU), c_60 = vdupq_n_u8(96U), c_70 = vdupq_n_u8(112U);
        uint8x16_t z = vdupq_n_u8(0), f0 = vld1q_u8(s), fp1 = vextq_u8(z, f0, 15);
        uint8x16_t ep0 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(fp1, 4)), vqtbl1q_u8(t_b1l, vandq_u8(fp1, m0f))), vqtbl1q_u8(t_b2h, vshrq_n_u8(f0, 4)));
        uint8x16_t ec0 = veorq_u8(veorq_u8(ep0, vqsubq_u8(vextq_u8(z, f0, 14), c_60)), vqsubq_u8(vextq_u8(z, f0, 13), c_70));
        uint8x16_t ep1 = z, ec1 = z;
        i = 16U;
        size_t end16 = (len - 16U) & ~(size_t)15U;
        for (; i + 64U <= end16; i += 64U) {
            const uint8_t *p = s + i;
            uint8x16_t c0 = vld1q_u8(p), p1_0 = vld1q_u8(p - 1), c1 = vld1q_u8(p + 16U), p1_1 = vld1q_u8(p + 15U);
            uint8x16_t sc0 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1_0, 4)), vqtbl1q_u8(t_b1l, vandq_u8(p1_0, m0f))), vqtbl1q_u8(t_b2h, vshrq_n_u8(c0, 4)));
            uint8x16_t ct0 = veorq_u8(veorq_u8(sc0, vqsubq_u8(vld1q_u8(p - 2), c_60)), vqsubq_u8(vld1q_u8(p - 3), c_70));
            uint8x16_t sc1 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1_1, 4)), vqtbl1q_u8(t_b1l, vandq_u8(p1_1, m0f))), vqtbl1q_u8(t_b2h, vshrq_n_u8(c1, 4)));
            uint8x16_t ct1 = veorq_u8(veorq_u8(sc1, vqsubq_u8(vld1q_u8(p + 14U), c_60)), vqsubq_u8(vld1q_u8(p + 13U), c_70));
            uint8x16_t c2 = vld1q_u8(p + 32U), p1_2 = vld1q_u8(p + 31U), c3 = vld1q_u8(p + 48U), p1_3 = vld1q_u8(p + 47U);
            uint8x16_t sc2 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1_2, 4)), vqtbl1q_u8(t_b1l, vandq_u8(p1_2, m0f))), vqtbl1q_u8(t_b2h, vshrq_n_u8(c2, 4)));
            uint8x16_t ct2 = veorq_u8(veorq_u8(sc2, vqsubq_u8(vld1q_u8(p + 30U), c_60)), vqsubq_u8(vld1q_u8(p + 29U), c_70));
            uint8x16_t sc3 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1_3, 4)), vqtbl1q_u8(t_b1l, vandq_u8(p1_3, m0f))), vqtbl1q_u8(t_b2h, vshrq_n_u8(c3, 4)));
            uint8x16_t ct3 = veorq_u8(veorq_u8(sc3, vqsubq_u8(vld1q_u8(p + 46U), c_60)), vqsubq_u8(vld1q_u8(p + 45U), c_70));
            ep0 = vorrq_u8(ep0, vorrq_u8(sc0, sc1)); ep1 = vorrq_u8(ep1, vorrq_u8(sc2, sc3));
            ec0 = vorrq_u8(ec0, vorrq_u8(ct0, ct1)); ec1 = vorrq_u8(ec1, vorrq_u8(ct2, ct3));
        }
        for (; i < end16; i += 16U) {
            const uint8_t *p = s + i;
            uint8x16_t cur = vld1q_u8(p), p1 = vld1q_u8(p - 1);
            uint8x16_t sc = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1, 4)), vqtbl1q_u8(t_b1l, vandq_u8(p1, m0f))), vqtbl1q_u8(t_b2h, vshrq_n_u8(cur, 4)));
            uint8x16_t ct = veorq_u8(veorq_u8(sc, vqsubq_u8(vld1q_u8(p - 2), c_60)), vqsubq_u8(vld1q_u8(p - 3), c_70));
            ep0 = vorrq_u8(ep0, sc); ec0 = vorrq_u8(ec0, ct);
        }
        uint8x16_t err = vorrq_u8(vandq_u8(vorrq_u8(ep0, ep1), vdupq_n_u8(0x7FU)), vandq_u8(vorrq_u8(ec0, ec1), vdupq_n_u8(0x80U)));
        if (vmaxvq_u8(err) != 0U) return false;
        if (s[i - 1] >= 0xC0U) i -= 1U;
        else if (s[i - 2] >= 0xE0U) i -= 2U;
        else if (s[i - 3] >= 0xF0U) i -= 3U;
    }
#endif
    while (i < len) {
        while (i + 16U <= len) {
            uint64_t w0, w1;
            memcpy(&w0, s + i, 8);
            memcpy(&w1, s + i + 8U, 8);
            if (((w0 | w1) & 0x8080808080808080ULL) == 0ULL) { i += 16U; continue; }
            if ((w0 & 0x8080808080808080ULL) == 0ULL) { i += 8U; }
            break;
        }
        if (i >= len) break;
        uint8_t b0 = s[i];
        if (b0 < 0x80U) { i++; continue; }
        if (b0 < 0xC2U) return false;
        if (b0 <= 0xDFU) {
            if (i + 1 >= len || (s[i + 1] & 0xC0U) != 0x80U) return false;
            i += 2; continue;
        }
        if (b0 <= 0xEFU) {
            if (i + 2 >= len) return false;
            uint8_t b1 = s[i + 1], b2 = s[i + 2];
            if (((b1 & 0xC0U) | (b2 & 0xC0U)) != 0x80U) return false;
            if ((b0 == 0xE0U && b1 < 0xA0U) || (b0 == 0xEDU && b1 >= 0xA0U)) return false;
            i += 3; continue;
        }
        if (b0 <= 0xF4U) {
            if (i + 3 >= len) return false;
            uint8_t b1 = s[i + 1], b2 = s[i + 2], b3 = s[i + 3];
            if ((((b1 ^ 0x80U) | (b2 ^ 0x80U) | (b3 ^ 0x80U)) & 0xC0U) != 0U) return false;
            if ((b0 == 0xF0U && b1 < 0x90U) || (b0 == 0xF4U && b1 >= 0x90U)) return false;
            i += 4; continue;
        }
        return false;
    }
    return true;
}

static const double k_f64_pow10[23] = {
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11,
    1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22
};

static inline size_t fmt_u64_digits(uint8_t *dst, uint64_t val) {
    if (val < 100000000ULL) return fmt_head_u32(dst, (uint32_t)val);
    if (val < 10000000000000000ULL) {
        uint32_t hi = (uint32_t)(val / 100000000ULL), lo = (uint32_t)(val % 100000000ULL);
        size_t n = fmt_head_u32(dst, hi);
        write_8digits(dst + n, lo);
        return n + 8U;
    }
    uint64_t q = val / 100000000ULL;
    uint32_t lo = (uint32_t)(val % 100000000ULL);
    size_t n = fmt_head_u32(dst, (uint32_t)(q / 100000000ULL));
    write_8digits(dst + n, (uint32_t)(q % 100000000ULL));
    write_8digits(dst + n + 8U, lo);
    return n + 16U;
}

static inline uint64_t schubfach_rop(uint64_t g1, uint64_t g0, uint64_t cp2) {
    __uint128_t lo = (__uint128_t)cp2 * g0;
    __uint128_t mid = (__uint128_t)cp2 * g1 + (lo >> 64);
    return (uint64_t)(mid >> 62) | (uint64_t)(((uint64_t)mid & ((1ULL << 62) - 1ULL)) != 0ULL);
}

__attribute__((always_inline))
void ferro_rt_push_f64_shortest(FerroStr *s, double x) {
    if (__builtin_expect(!g_p10_ready, 0)) ferro_rt_init();
    uint64_t bits;
    memcpy(&bits, &x, 8);
    bool neg = (bits >> 63) != 0ULL;
    uint32_t ieee_exp = (uint32_t)((bits >> 52) & 0x7FFU);
    uint64_t ieee_mant = bits & 0x000FFFFFFFFFFFFFULL;
    uint8_t tmp[32];
    memset(tmp, 0, 24);
    uint64_t *sw = (uint64_t *)s;
    uint8_t *out = (s->cap >= 32 && s->len == 0) ? s->ptr : tmp;
    size_t pos = 0;

    if (__builtin_expect(ieee_exp == 0x7FFU, 0)) {
        if (ieee_mant != 0ULL) { memcpy(out, "NaN", 3); pos = 3; }
        else if (neg) { memcpy(out, "-inf", 4); pos = 4; }
        else { memcpy(out, "inf", 3); pos = 3; }
        goto commit;
    }
    if (neg) out[pos++] = '-';
    if (ieee_exp == 0U && ieee_mant == 0ULL) {
        out[pos] = '0'; out[pos + 1] = '.'; out[pos + 2] = '0'; pos += 3;
        goto commit;
    }
    if (ieee_exp >= 1023U && ieee_exp <= 1075U) {
        uint64_t fm = (1ULL << 52) | ieee_mant;
        unsigned sh = 1075U - ieee_exp;
        if ((sh == 0U || (fm & ((1ULL << sh) - 1ULL)) == 0ULL)) {
            uint64_t iv = fm >> sh;
            if (iv < 10000000000000000ULL) {
                pos += fmt_u64_digits(out + pos, iv);
                out[pos] = '.'; out[pos + 1] = '0'; pos += 2;
                goto commit;
            }
        }
    }
    if (ieee_exp >= 996U && ieee_exp <= 1040U) {
        double ax = neg ? -x : x;
        uint64_t n4 = (uint64_t)(ax * 10000.0 + 0.5);
        if (n4 < 100000000ULL && (double)n4 / 10000.0 == ax) {
            uint32_t ip = (uint32_t)(n4 / 10000ULL), fp = (uint32_t)(n4 % 10000ULL);
            pos += fmt_head_u32(out + pos, ip);
            out[pos++] = '.';
            uint32_t hi2 = (fp / 100U) * 2U, lo2 = (fp % 100U) * 2U;
            if (fp % 100U == 0U) {
                out[pos++] = (uint8_t)DEC_PAIRS[hi2];
                if (DEC_PAIRS[hi2 + 1U] != '0') out[pos++] = (uint8_t)DEC_PAIRS[hi2 + 1U];
            } else {
                memcpy(out + pos, DEC_PAIRS + hi2, 2);
                pos += 2U;
                out[pos++] = (uint8_t)DEC_PAIRS[lo2];
                if (DEC_PAIRS[lo2 + 1U] != '0') out[pos++] = (uint8_t)DEC_PAIRS[lo2 + 1U];
            }
            goto commit;
        }
    }

    uint64_t c = (ieee_exp != 0U) ? ((1ULL << 52) | ieee_mant) : ieee_mant;
    int q = (ieee_exp != 0U) ? ((int)ieee_exp - 1075) : -1074;
    bool regular = (ieee_mant != 0ULL || ieee_exp <= 1U);
    int k = regular ? (int)(((int64_t)q * 1262611LL) >> 22) : (int)((((int64_t)q * 1262611LL) - 524031LL) >> 22);
    int tidx = (-k) - P10_MIN;
    uint64_t g1 = g_p10_g1[tidx], g0 = g_p10_g0[tidx];
    int r = q + (int)g_p10_e2[tidx];
    uint64_t cb = c << 2, cbl = cb - (regular ? 2ULL : 1ULL), cbr = cb + 2ULL;
    uint64_t vb = schubfach_rop(g1, g0, cb << r);
    uint64_t vbl = schubfach_rop(g1, g0, cbl << r);
    uint64_t vbr = schubfach_rop(g1, g0, cbr << r);
    uint64_t adj = c & 1ULL;
    uint64_t sp10 = vb / 40ULL, up10 = sp10 * 40ULL;
    bool uin = (up10 >= vbl + adj), win = (up10 + 40ULL <= vbr - adj);
    uint64_t d;
    int exp10;
    if (uin != win) {
        d = sp10 + (uin ? 0ULL : 1ULL);
        exp10 = k + 1;
    } else {
        uint64_t s0 = vb >> 2, u0 = s0 << 2;
        bool uin0 = (u0 >= vbl + adj), win0 = (u0 + 4ULL <= vbr - adj);
        if (uin0 != win0) d = s0 + (uin0 ? 0ULL : 1ULL);
        else d = s0 + ((vb > u0 + 2ULL || (vb == u0 + 2ULL && (s0 & 1ULL) != 0ULL)) ? 1ULL : 0ULL);
        exp10 = k;
    }
    uint8_t digs[24];
    size_t nd = fmt_u64_digits(digs, d);
    while (nd > 1U && digs[nd - 1U] == '0') { nd--; exp10++; }
    int sci = exp10 + (int)nd - 1;
    if (exp10 < 0 && sci >= 0) {
        size_t ip = (size_t)((int)nd + exp10);
        memcpy(out + pos, digs, ip);
        out[pos + ip] = '.';
        memcpy(out + pos + ip + 1U, digs + ip, nd - ip);
        pos += nd + 1U;
    } else if (sci < 0 && sci >= -4) {
        out[pos++] = '0'; out[pos++] = '.';
        for (int z = 0; z < -sci - 1; z++) out[pos++] = '0';
        memcpy(out + pos, digs, nd);
        pos += nd;
    } else {
        out[pos++] = digs[0];
        if (nd > 1U) { out[pos++] = '.'; memcpy(out + pos, digs + 1, nd - 1U); pos += nd - 1U; }
        out[pos++] = 'e';
        int ae = sci;
        if (ae < 0) { out[pos++] = '-'; ae = -ae; }
        pos += fmt_head_u32(out + pos, (uint32_t)ae);
    }

commit:
    if (out == s->ptr) { s->len = (int64_t)pos; return; }
    if (sw[2] == 0x8000000000000000ULL && pos <= FERRO_STR_SSO_MAX) {
        tmp[23] = (uint8_t)(FERRO_STR_SSO_TAG | (uint8_t)pos);
        memcpy(s, tmp, 24);
        return;
    }
    ferro_str_push_bytes(s, out, pos);
}

__attribute__((always_inline))
bool ferro_rt_parse_f64(const FerroStr *s, double *out) {
    if (__builtin_expect(!g_p10_ready, 0)) ferro_rt_init();
    uint64_t w2 = ((const uint64_t *)s)[2];
    uint8_t tag = (uint8_t)(w2 >> 56);
    bool sso = (tag & 0xE0U) == 0x80U;
    const uint8_t *p = sso ? (const uint8_t *)s : s->ptr;
    size_t n = sso ? (size_t)(tag & 0x1FU) : (size_t)s->len;
    if (n == 0U) return false;
    size_t i = 0U;
    bool neg = false;
    if (p[0] == '-' || p[0] == '+') { neg = (p[0] == '-'); i = 1U; if (i == n) return false; }
    if (n - i == 3U) {
        if ((p[i] | 32U) == 'i' && (p[i + 1] | 32U) == 'n' && (p[i + 2] | 32U) == 'f') {
            uint64_t ib = (neg ? (1ULL << 63) : 0ULL) | (0x7FFULL << 52);
            memcpy(out, &ib, 8);
            return true;
        }
        if ((p[i] | 32U) == 'n' && (p[i + 1] | 32U) == 'a' && (p[i + 2] | 32U) == 'n') {
            uint64_t nb = 0x7FF8000000000000ULL;
            memcpy(out, &nb, 8);
            return true;
        }
    }
    uint64_t mant = 0ULL;
    int exp10 = 0, sig = 0;
    bool any = false, many_digits = false;
    if (n - i <= 19U && (uint8_t)(p[i] - '1') < 9U) {
        any = true;
        while (i < n) {
            uint8_t d = (uint8_t)(p[i] - '0');
            if (d > 9U) break;
            mant = mant * 10ULL + d;
            i++;
        }
        if (i < n && p[i] == '.') {
            i++;
            size_t f0 = i;
            while (i < n) {
                uint8_t d = (uint8_t)(p[i] - '0');
                if (d > 9U) break;
                mant = mant * 10ULL + d;
                i++;
            }
            exp10 = -(int)(i - f0);
        }
    } else {
        while (i < n && (uint8_t)(p[i] - '0') <= 9U) {
            uint8_t d = (uint8_t)(p[i++] - '0');
            any = true;
            if (mant != 0ULL || d != 0U) {
                if (sig < 19) { mant = mant * 10ULL + d; sig++; }
                else { exp10++; if (d != 0U) many_digits = true; }
            }
        }
        if (i < n && p[i] == '.') {
            i++;
            while (i < n && (uint8_t)(p[i] - '0') <= 9U) {
                uint8_t d = (uint8_t)(p[i++] - '0');
                any = true;
                if (mant != 0ULL || d != 0U) {
                    if (sig < 19) { mant = mant * 10ULL + d; sig++; exp10--; }
                    else if (d != 0U) { many_digits = true; }
                } else {
                    exp10--;
                }
            }
        }
    }
    if (!any) return false;
    if (i < n && (p[i] == 'e' || p[i] == 'E')) {
        i++;
        int esign = 1;
        if (i < n && (p[i] == '-' || p[i] == '+')) { if (p[i] == '-') esign = -1; i++; }
        if (i == n || (uint8_t)(p[i] - '0') > 9U) return false;
        int eval = 0;
        while (i < n && (uint8_t)(p[i] - '0') <= 9U) {
            uint8_t d = (uint8_t)(p[i++] - '0');
            if (eval < 10000000) eval = eval * 10 + (int)d;
        }
        exp10 += esign * eval;
    }
    if (i != n) return false;
    if (mant == 0ULL) { *out = neg ? -0.0 : 0.0; return true; }

    if (!many_digits && mant <= 9007199254740991ULL && exp10 >= -22 && exp10 <= 22) {
        double v = (exp10 >= 0) ? ((double)mant * k_f64_pow10[exp10]) : ((double)mant / k_f64_pow10[-exp10]);
        *out = neg ? -v : v;
        return true;
    }
    if (!many_digits && exp10 >= P10_MIN && exp10 <= 308) {
        int lz = __builtin_clzll(mant);
        uint64_t m = mant << lz;
        int tidx = exp10 - P10_MIN;
        uint64_t g1 = g_p10_g1[tidx], g0 = g_p10_g0[tidx];
        uint64_t hi10 = (g1 << 1) | (g0 >> 63);
        __uint128_t z = (__uint128_t)m * hi10;
        uint64_t upper = (uint64_t)(z >> 64);
        int msb = (int)(upper >> 63);
        int sh = msb + 9;
        uint64_t half = 1ULL << (msb + 8);
        uint64_t guard = upper & ((1ULL << sh) - 1ULL);
        int ieee_e = (63 - lz) + (int)g_p10_e2[tidx] + msb + 1023;
        if (ieee_e >= 1 && ieee_e <= 2046 && ((guard + 4ULL) & (half - 1ULL)) >= 8ULL) {
            uint64_t m53 = ((upper >> sh) + 1ULL) >> 1;
            if (m53 == (1ULL << 53)) { m53 >>= 1; ieee_e++; }
            if (ieee_e <= 2046) {
                uint64_t fb = ((neg ? 1ULL : 0ULL) << 63) | ((uint64_t)ieee_e << 52) | (m53 & 0x000FFFFFFFFFFFFFULL);
                memcpy(out, &fb, 8);
                return true;
            }
        }
    }
    if (exp10 > 309) {
        uint64_t ib = (neg ? (1ULL << 63) : 0ULL) | (0x7FFULL << 52);
        memcpy(out, &ib, 8);
        return true;
    }
    if (exp10 < -343) { *out = neg ? -0.0 : 0.0; return true; }

    char stack_c[128];
    char *cbuf = (n < sizeof(stack_c)) ? stack_c : (char *)malloc(n + 1U);
    if (!cbuf) return false;
    memcpy(cbuf, p, n);
    cbuf[n] = '\0';
    char *endp = NULL;
    double sv = g_c_locale ? strtod_l(cbuf, &endp, g_c_locale) : strtod(cbuf, &endp);
    bool ok = (endp == cbuf + n);
    if (cbuf != stack_c) free(cbuf);
    if (ok) *out = sv;
    return ok;
}

void ferro_rt_read_file(void *bytes_slot, const FerroStr *path) {
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    size_t plen = ferro_str_len(path);
    char cpath[1024];
    if (plen >= sizeof(cpath)) { b->ptr = NULL; b->len = 0; b->cap = 0; return; }
    memcpy(cpath, ferro_str_data(path), plen);
    cpath[plen] = '\0';
    FILE *f = fopen(cpath, "rb");
    if (!f && plen > 3U && memcmp(cpath, "../", 3) == 0) f = fopen(cpath + 3, "rb");
    if (!f) { b->ptr = NULL; b->len = 0; b->cap = 0; return; }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (sz <= 0) { fclose(f); b->ptr = NULL; b->len = 0; b->cap = 0; return; }
    size_t n = (size_t)sz;
    uint8_t *buf = (uint8_t *)ferro_buf_alloc(1, n);
    size_t rd = fread(buf, 1, n, f);
    fclose(f);
    b->ptr = buf; b->len = (int64_t)rd; b->cap = (int64_t)n;
}

#if defined(__aarch64__)
static const uint32_t k_zll_base[36] = {
    0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,18,20,22,24,28,32,40,48,64,128,256,512,1024,2048,4096,8192,16384,32768,65536
};
static const uint8_t k_zll_bits[36] = {
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,1,1,1,2,2,3,3,4,6,7,8,9,10,11,12,13,14,15,16
};
static const uint32_t k_zml_base[53] = {
    3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,
    35,37,39,41,43,47,51,59,67,83,99,131,259,515,1027,2051,4099,8195,16387,32771,65539
};
static const uint8_t k_zml_bits[53] = {
    0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
    1,1,1,1,2,2,3,3,4,4,5,7,8,9,10,11,12,13,14,15,16
};
static const int16_t k_zpre_ll[36] = {4,3,2,2,2,2,2,2,2,2,2,2,2,1,1,1,2,2,2,2,2,2,2,2,2,3,2,1,1,1,1,1,-1,-1,-1,-1};
static const int16_t k_zpre_of[29] = {1,1,1,1,1,1,2,2,2,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,-1,-1,-1,-1,-1};
static const int16_t k_zpre_ml[53] = {1,4,3,2,2,2,2,2,2,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,-1,-1,-1,-1,-1,-1,-1};

static pthread_once_t g_ztbl_once = PTHREAD_ONCE_INIT;
static uint8_t g_ov_idx0[16][16], g_ov_step16[16][16];
static uint64_t g_zll_pk[64], g_zof_pk[64], g_zml_pk[64], g_zfse_lut[2048];
static uint64_t g_zpredef_ll[64], g_zpredef_of[32], g_zpredef_ml[64];

static uint64_t zpack_seq_sym(int kind, unsigned sym) {
    uint64_t vb, eb, slow = 0;
    if (kind == 0) { vb = k_zll_base[sym]; eb = k_zll_bits[sym]; if (eb != 0) slow = 1ULL << 63; }
    else if (kind == 1) { vb = sym >= 2U ? ((1ULL << sym) - 3ULL) : (1ULL << sym); eb = sym; if (eb <= 1U) slow = 1ULL << 63; }
    else { vb = k_zml_base[sym]; eb = k_zml_bits[sym]; if (eb != 0 || vb > 32ULL) slow = 1ULL << 63; }
    return vb | (eb << 32) | slow;
}

static bool zbuild_fse(int kind, const int16_t *counts, unsigned clen, unsigned acc, uint64_t *out_tbl) {
    unsigned max_log = (kind == 1) ? 8U : 9U;
    if (acc < 5U || acc > max_log || clen > 64U) return false;
    unsigned size = 1U << acc, mask = size - 1U, lim2 = size << 1U;
    uint8_t low_syms[64], syms[512];
    uint16_t next[64];
    unsigned sum = 0, active = 0, low_n = 0;
    for (unsigned s = 0; s < clen; s++) {
        int c = counts[s];
        if (c < -1 || c > (int)size) return false;
        if (c == -1) { low_syms[low_n++] = (uint8_t)s; next[s] = (uint16_t)(lim2 + 1U); active++; sum++; }
        else { next[s] = (uint16_t)(lim2 + (unsigned)c); if (c > 0) active++; sum += (unsigned)c; }
    }
    if (sum != size || active < 2U || low_n > size) return false;
    unsigned high = size - low_n, step = (size >> 1U) + (size >> 3U) + 3U, pos = 0;
    for (unsigned s = 0; s < clen; s++) {
        int c = counts[s];
        for (int k = 0; k < c; k++) {
            syms[pos] = (uint8_t)s;
            pos = (pos + step) & mask;
            while (pos >= high) pos = (pos + step) & mask;
        }
    }
    if (pos != 0U) return false;
    const uint64_t *pk = (kind == 0) ? g_zll_pk : ((kind == 1) ? g_zof_pk : g_zml_pk);
    for (unsigned k = 0; k < low_n; k++) out_tbl[size - 1U - k] = pk[low_syms[k]] | ((uint64_t)acc << 40);
    for (unsigned i = 0; i < high; i++) {
        unsigned sym = syms[i], n = next[sym]++;
        out_tbl[i] = pk[sym] | g_zfse_lut[n];
    }
    return true;
}

static void init_ztbl_once(void) {
    for (unsigned d = 1; d < 16; d++) {
        for (unsigned l = 0; l < 16; l++) {
            g_ov_idx0[d][l] = (uint8_t)(l % d);
            g_ov_step16[d][l] = (uint8_t)((16U + l) % d);
        }
    }
    for (unsigned s = 0; s < 36; s++) g_zll_pk[s] = zpack_seq_sym(0, s);
    for (unsigned s = 0; s < 32; s++) g_zof_pk[s] = zpack_seq_sym(1, s);
    for (unsigned s = 0; s < 53; s++) g_zml_pk[s] = zpack_seq_sym(2, s);
    for (unsigned acc = 5; acc <= 9; acc++) {
        unsigned size = 1U << acc, lim = size << 1U;
        for (unsigned n = 1; n < lim; n++) {
            unsigned bits = (n >= size) ? 0U : (acc - (63U - (unsigned)__builtin_clzll(n)));
            uint64_t base_v = ((uint64_t)n << bits) - size;
            g_zfse_lut[lim + n] = ((uint64_t)bits << 40) | (base_v << 48);
        }
    }
    zbuild_fse(0, k_zpre_ll, 36, 6, g_zpredef_ll);
    zbuild_fse(1, k_zpre_of, 29, 5, g_zpredef_of);
    zbuild_fse(2, k_zpre_ml, 53, 6, g_zpredef_ml);
}

static inline uint32_t zfwd_bits(const uint8_t *in, size_t len, size_t *bit_p, unsigned nb) {
    size_t bit = *bit_p;
    *bit_p = bit + nb;
    if (nb == 0U) return 0U;
    size_t ba = bit >> 3U, bo = bit & 7U;
    if (ba + 8U <= len) {
        uint64_t w; memcpy(&w, in + ba, 8);
        return (uint32_t)((w >> bo) & ((1ULL << nb) - 1ULL));
    }
    uint32_t v = 0;
    for (unsigned i = 0; i < nb; i++) {
        size_t p = bit + i;
        v |= (uint32_t)(((in[p >> 3U] >> (p & 7U)) & 1U) << i);
    }
    return v;
}

static bool zread_fse_custom(const uint8_t *in, size_t len, size_t *at_p, int kind, uint64_t *tbl_slot, unsigned *log_out) {
    unsigned max_sym = (kind == 0) ? 35U : ((kind == 1) ? 31U : 52U);
    unsigned max_log = (kind == 1) ? 8U : 9U;
    size_t bit = (*at_p) << 3U, tot_bits = len << 3U;
    if (bit + 4U > tot_bits) return false;
    unsigned acc = zfwd_bits(in, len, &bit, 4U) + 5U;
    if (acc > max_log) return false;
    unsigned rem = (1U << acc) + 1U, clen = 0;
    int16_t counts[64];
    memset(counts, 0, sizeof(counts));
    while (rem > 1U) {
        if (clen > max_sym) return false;
        unsigned n = 64U - (unsigned)__builtin_clzll(rem), nm1 = n - 1U;
        unsigned cutoff = (1U << n) - 1U - rem;
        if (bit + nm1 > tot_bits) return false;
        unsigned v0 = zfwd_bits(in, len, &bit, nm1), val = v0;
        if (v0 >= cutoff) {
            if (bit + 1U > tot_bits) return false;
            unsigned v1 = v0 + (zfwd_bits(in, len, &bit, 1U) << nm1);
            val = (v1 >= (1U << nm1)) ? (v1 - cutoff) : v1;
        }
        int cnt = (int)val - 1;
        unsigned used = (cnt == -1) ? 1U : (unsigned)cnt;
        if (used >= rem) return false;
        rem -= used;
        counts[clen++] = (int16_t)cnt;
        if (cnt == 0) {
            unsigned rep = 3U;
            while (rep == 3U) {
                if (bit + 2U > tot_bits) return false;
                rep = zfwd_bits(in, len, &bit, 2U);
                if (clen + rep > max_sym + 1U) return false;
                clen += rep;
            }
        }
    }
    *at_p = (bit + 7U) >> 3U;
    if (!zbuild_fse(kind, counts, clen, acc, tbl_slot)) return false;
    *log_out = acc;
    return true;
}

static inline void zrev_reload(const uint8_t *st, size_t *ptr, uint64_t *bits, unsigned *bc) {
    size_t sk = (*bc) >> 3U;
    if (*ptr >= sk) { *ptr -= sk; *bc &= 7U; memcpy(bits, st + *ptr, 8); }
    else if (*ptr > 0U) { *bc -= (unsigned)((*ptr) << 3U); *ptr = 0U; memcpy(bits, st, 8); }
}

static inline bool zrev_read(const uint8_t *st, size_t *ptr, uint64_t *bits, unsigned *bc, unsigned nb, uint64_t *out) {
    if (*bc > 64U || 64U - *bc < nb) {
        zrev_reload(st, ptr, bits, bc);
        if (*bc > 64U || 64U - *bc < nb) return false;
    }
    *out = ((*bits) >> ((64U - (*bc + nb)) & 63U)) & ((1ULL << nb) - 1ULL);
    *bc += nb;
    return true;
}

static void zcopy_overlap(uint8_t *dst, size_t pos, size_t dist, size_t ml) {
    if (dist == 1U) { memset(dst + pos, dst[pos - 1U], ml); return; }
    size_t end = pos + ml, s0 = pos - dist, d = pos, sp = dist;
    while (sp < 16U && d < end) {
        size_t ch = (sp < end - d) ? sp : (end - d);
        for (size_t k = 0; k < ch; k++) dst[d + k] = dst[s0 + k];
        d += ch; sp <<= 1U;
    }
    while (d < end) {
        size_t ch = (sp < end - d) ? sp : (end - d);
        memcpy(dst + d, dst + s0, ch);
        d += ch; if (sp <= 8192U) sp <<= 1U;
    }
}
#endif

static bool try_zstd_neon_native(uint8_t *dst, size_t max_out, const uint8_t *in, size_t n, size_t *rc_out) {
#if defined(__aarch64__)
    if (!g_huf_read_x2 || !g_huf_dec4x || !g_huf_dec1x || !g_zstd_xxh64 || n < 12U) return false;
    uint32_t magic; memcpy(&magic, in, 4);
    if (magic != 0xFD2FB528U) return false;
    uint8_t fhd = in[4];
    if ((fhd & 0x0BU) != 0U) return false;
    pthread_once(&g_ztbl_once, init_ztbl_once);
    int single = (fhd >> 5) & 1, fcs = fhd >> 6, has_ck = (fhd >> 2) & 1;
    size_t at = 5U + (single ? 0U : 1U) + (fcs == 0 ? (size_t)single : (1ULL << fcs));
    if (at + 3U > n) return false;
    if (g_tls.zstd_stage_cap < 131136U) {
        free(g_tls.zstd_stage);
        g_tls.zstd_stage = (uint8_t *)malloc(131136U);
        g_tls.zstd_stage_cap = g_tls.zstd_stage ? 131136U : 0U;
    }
    uint8_t *lbuf = g_tls.zstd_stage;
    if (!lbuf) return false;
    uint32_t hdt[4097];
    uint64_t hwk[1024], tbl[1280];
    size_t pos = 0;
    uint64_t r0 = 1ULL, r1 = 4ULL, r2 = 8ULL;
    unsigned ll_log = 0U, of_log = 0U, ml_log = 0U;
    bool have_hdt = false, have_ll = false, have_of = false, have_ml = false;

    while (at + 3U <= n) {
        uint32_t bh = in[at] | ((uint32_t)in[at + 1] << 8) | ((uint32_t)in[at + 2] << 16);
        int last = (int)(bh & 1U), btype = (int)((bh >> 1) & 3U);
        uint32_t bsz = bh >> 3;
        at += 3U;
        if (btype == 3) return false;
        if (btype == 0) {
            if (at + bsz > n || pos + bsz > max_out) return false;
            memcpy(dst + pos, in + at, bsz); pos += bsz; at += bsz;
            if (last) break;
            continue;
        }
        if (btype == 1) {
            if (at + 1U > n || pos + bsz > max_out) return false;
            memset(dst + pos, in[at], bsz); pos += bsz; at += 1U;
            if (last) break;
            continue;
        }
        if (bsz < 2U || at + bsz > n) return false;
        const uint8_t *bp = in + at;
        size_t bat = 0;
        uint8_t lh = bp[0];
        int ltype = lh & 3, lfmt = (lh >> 2) & 3;
        const uint8_t *lits = lbuf;
        size_t lit_len = 0;
        if (ltype < 2) {
            size_t lhdr = (lfmt == 0 || lfmt == 2) ? 1U : ((lfmt == 1) ? 2U : 3U);
            if (lhdr > bsz) return false;
            uint32_t rsz = (lfmt == 0 || lfmt == 2) ? (lh >> 3U)
                : ((lfmt == 1) ? ((lh >> 4U) | ((uint32_t)bp[1] << 4U))
                               : ((lh >> 4U) | ((uint32_t)bp[1] << 4U) | ((uint32_t)bp[2] << 12U)));
            if (rsz > 131072U) return false;
            bat = lhdr; lit_len = rsz;
            if (ltype == 0) {
                if (bat + rsz > bsz) return false;
                if (at + bat + rsz + 64U <= n) lits = bp + bat;
                else memcpy(lbuf, bp + bat, rsz);
                bat += rsz;
            } else {
                if (bat + 1U > bsz) return false;
                memset(lbuf, bp[bat++], rsz);
            }
        } else {
            uint32_t rsz = 0, csz = 0;
            size_t lhdr = (lfmt <= 1) ? 3U : ((lfmt == 2) ? 4U : 5U);
            if (lhdr > bsz) return false;
            if (lfmt <= 1) { rsz = (lh >> 4U) | (((uint32_t)bp[1] & 63U) << 4U); csz = (bp[1] >> 6U) | ((uint32_t)bp[2] << 2U); }
            else if (lfmt == 2) { rsz = (lh >> 4U) | ((uint32_t)bp[1] << 4U) | (((uint32_t)bp[2] & 3U) << 12U); csz = (bp[2] >> 2U) | ((uint32_t)bp[3] << 6U); }
            else { rsz = (lh >> 4U) | ((uint32_t)bp[1] << 4U) | (((uint32_t)bp[2] & 63U) << 12U); csz = (bp[2] >> 6U) | ((uint32_t)bp[3] << 2U) | ((uint32_t)bp[4] << 10U); }
            if (rsz > 131072U || lhdr + csz > bsz) return false;
            size_t skip = 0U;
            if (ltype == 2) {
                hdt[0] = 12U;
                skip = g_huf_read_x2(hdt, bp + lhdr, csz, hwk, sizeof(hwk), 0);
                if (g_huf_is_err(skip) || skip >= csz) return false;
                have_hdt = true;
            } else if (!have_hdt) return false;
            size_t hrc = (lfmt == 0 ? g_huf_dec1x : g_huf_dec4x)(lbuf, rsz, bp + lhdr + skip, csz - skip, hdt, 0);
            if (g_huf_is_err(hrc) || hrc != rsz) return false;
            lit_len = rsz; bat = lhdr + csz;
        }
        if (bat >= bsz) return false;
        size_t scnt = bp[bat++];
        if (scnt >= 128U && scnt < 255U) {
            if (bat >= bsz) return false;
            scnt = ((scnt - 128U) << 8U) + bp[bat++];
        } else if (scnt == 255U) {
            if (bat + 2U > bsz) return false;
            scnt = (size_t)bp[bat] + ((size_t)bp[bat + 1] << 8U) + 0x7F00U;
            bat += 2U;
        }
        size_t cur = 0;
        if (scnt > 0U) {
            if (bat >= bsz) return false;
            uint8_t modes = bp[bat++];
            if ((modes & 3U) != 0U) return false;
            unsigned m_arr[3] = { modes >> 6U, (modes >> 4U) & 3U, (modes >> 2U) & 3U };
            uint64_t *t_arr[3] = { tbl, tbl + 1024U, tbl + 512U };
            unsigned *l_arr[3] = { &ll_log, &of_log, &ml_log };
            bool *h_arr[3] = { &have_ll, &have_of, &have_ml };
            unsigned max_s[3] = { 35U, 31U, 52U };
            for (int k = 0; k < 3; k++) {
                if (m_arr[k] == 0U) {
                    if (k == 0) { memcpy(t_arr[k], g_zpredef_ll, sizeof(g_zpredef_ll)); *l_arr[k] = 6U; }
                    else if (k == 1) { memcpy(t_arr[k], g_zpredef_of, sizeof(g_zpredef_of)); *l_arr[k] = 5U; }
                    else { memcpy(t_arr[k], g_zpredef_ml, sizeof(g_zpredef_ml)); *l_arr[k] = 6U; }
                    *h_arr[k] = true;
                } else if (m_arr[k] == 1U) {
                    if (bat >= bsz || bp[bat] > max_s[k]) return false;
                    t_arr[k][0] = zpack_seq_sym(k, bp[bat++]);
                    *l_arr[k] = 0U; *h_arr[k] = true;
                } else if (m_arr[k] == 2U) {
                    if (!zread_fse_custom(bp, bsz, &bat, k, t_arr[k], l_arr[k])) return false;
                    *h_arr[k] = true;
                } else if (!*h_arr[k]) return false;
            }
            if (bat >= bsz) return false;
            const uint8_t *st = bp + bat;
            size_t slen = bsz - bat;
            uint8_t last_b = st[slen - 1U];
            if (last_b == 0U) return false;
            unsigned bc = (unsigned)__builtin_clz((unsigned)last_b) - 23U;
            size_t ptr = 0; uint64_t bits = 0;
            if (slen >= 8U) { ptr = slen - 8U; memcpy(&bits, st + ptr, 8); }
            else { for (size_t z = 0; z < slen; z++) bits |= (uint64_t)st[z] << (z * 8U); bc += (unsigned)((8U - slen) * 8U); }
            uint64_t ls = 0, os = 0, ms = 0;
            if (!zrev_read(st, &ptr, &bits, &bc, ll_log, &ls)
                || !zrev_read(st, &ptr, &bits, &bc, of_log, &os)
                || !zrev_read(st, &ptr, &bits, &bc, ml_log, &ms)) return false;
            zrev_reload(st, &ptr, &bits, &bc);

            size_t seq_i = 0, fast_lim = scnt - 1U;
            if (lit_len >= 48U && max_out >= 128U) {
                size_t llim = lit_len - 48U, dlim = max_out - 128U;
                while (seq_i < fast_lim && ptr >= 9U && cur <= llim && pos <= dlim) {
                    uint64_t le = tbl[ls], me = tbl[512U + ms], oe = tbl[1024U + os];
                    uint64_t bw; memcpy(&bw, st + ptr, 8);
                    if (__builtin_expect(((int64_t)(le | me)) >= 0, 1)) {
                        unsigned o_eb = (unsigned)((oe >> 32U) & 31U);
                        unsigned l_nb = (unsigned)((le >> 40U) & 15U), m_nb = (unsigned)((me >> 40U) & 15U), o_nb = (unsigned)((oe >> 40U) & 15U);
                        unsigned bc1 = bc + o_eb, bc4 = bc1 + l_nb, bc5 = bc4 + m_nb, bc6 = bc5 + o_nb;
                        if (__builtin_expect(bc6 > 64U, 0)) break;
                        vst1q_u8(dst + pos, vld1q_u8(lits + cur));
                        size_t ll = (size_t)(le & 15ULL), ml = (size_t)(me & 63ULL);
                        size_t mpos = pos + ll;
                        uint64_t off_v = (uint32_t)oe + ((bw >> ((64U - bc1) & 63U)) & ((1ULL << o_eb) - 1ULL));
                        uint64_t dist;
                        if ((int64_t)oe >= 0) { r2 = r1; r1 = r0; r0 = off_v; dist = off_v; }
                        else {
                            uint64_t c = off_v + (ll == 0U);
                            dist = (c == 1ULL) ? r0 : ((c == 2ULL) ? r1 : ((c == 3ULL) ? r2 : (r0 - 1ULL)));
                            if (c >= 3ULL) r2 = r1;
                            if (c != 1ULL) r1 = r0;
                            r0 = dist;
                        }
                        if (__builtin_expect(dist == 0ULL || dist > mpos, 0)) return false;
                        cur += ll;
                        size_t s0 = mpos - (size_t)dist;
                        if (__builtin_expect(dist >= 16ULL, 1)) {
                            vst1q_u8(dst + mpos, vld1q_u8(dst + s0));
                            vst1q_u8(dst + mpos + 16U, vld1q_u8(dst + s0 + 16U));
                        } else {
                            uint8x16_t v0 = vqtbl1q_u8(vld1q_u8(dst + s0), vld1q_u8(g_ov_idx0[dist]));
                            vst1q_u8(dst + mpos, v0);
                            vst1q_u8(dst + mpos + 16U, vqtbl1q_u8(v0, vld1q_u8(g_ov_step16[dist])));
                        }
                        ls = ((le >> 48U) & 511ULL) + ((bw >> ((64U - bc4) & 63U)) & ((1ULL << l_nb) - 1ULL));
                        ms = ((me >> 48U) & 511ULL) + ((bw >> ((64U - bc5) & 63U)) & ((1ULL << m_nb) - 1ULL));
                        os = ((oe >> 48U) & 255ULL) + ((bw >> ((64U - bc6) & 63U)) & ((1ULL << o_nb) - 1ULL));
                        ptr -= (bc6 >> 3U); bc = bc6 & 7U;
                        pos = mpos + ml; seq_i++;
                        continue;
                    }
                    unsigned o_eb = (unsigned)((oe >> 32U) & 31U), m_eb = (unsigned)((me >> 32U) & 31U), l_eb = (unsigned)((le >> 32U) & 31U);
                    unsigned bc1 = bc + o_eb, bc2 = bc1 + m_eb;
                    if (bc2 > 64U) break;
                    uint64_t off_v = (uint32_t)oe + ((bw >> ((64U - bc1) & 63U)) & ((1ULL << o_eb) - 1ULL));
                    size_t ml = (size_t)((uint32_t)me + ((bw >> ((64U - bc2) & 63U)) & ((1ULL << m_eb) - 1ULL)));
                    size_t p_cur = ptr; uint64_t b_cur = bw; unsigned bc_m = bc2;
                    if (bc2 + l_eb > 37U) {
                        p_cur = ptr - (bc2 >> 3U); bc_m = bc2 & 7U;
                        if (p_cur < 8U) break;
                        memcpy(&b_cur, st + p_cur, 8);
                    }
                    unsigned bc3 = bc_m + l_eb;
                    size_t ll = (size_t)((uint32_t)le + ((b_cur >> ((64U - bc3) & 63U)) & ((1ULL << l_eb) - 1ULL)));
                    if (ll > llim - cur || ll + ml > dlim - pos) break;
                    unsigned l_nb = (unsigned)((le >> 40U) & 15U), m_nb = (unsigned)((me >> 40U) & 15U), o_nb = (unsigned)((oe >> 40U) & 15U);
                    unsigned bc4 = bc3 + l_nb, bc5 = bc4 + m_nb, bc6 = bc5 + o_nb;
                    if (bc6 > 64U) break;
                    size_t mpos = pos + ll;
                    uint64_t dist;
                    if ((int64_t)oe >= 0) { r2 = r1; r1 = r0; r0 = off_v; dist = off_v; }
                    else {
                        uint64_t c = off_v + (ll == 0U);
                        dist = (c == 1ULL) ? r0 : ((c == 2ULL) ? r1 : ((c == 3ULL) ? r2 : (r0 - 1ULL)));
                        if (c >= 3ULL) r2 = r1;
                        if (c != 1ULL) r1 = r0;
                        r0 = dist;
                    }
                    if (__builtin_expect(dist == 0ULL || dist > mpos, 0)) return false;
                    if (ll <= 32U) {
                        vst1q_u8(dst + pos, vld1q_u8(lits + cur));
                        if (ll > 16U) vst1q_u8(dst + pos + 16U, vld1q_u8(lits + cur + 16U));
                    } else memcpy(dst + pos, lits + cur, ll);
                    size_t s0 = mpos - (size_t)dist;
                    if (dist >= 16ULL && ml <= 64U) {
                        vst1q_u8(dst + mpos, vld1q_u8(dst + s0));
                        vst1q_u8(dst + mpos + 16U, vld1q_u8(dst + s0 + 16U));
                        if (ml > 32U) {
                            vst1q_u8(dst + mpos + 32U, vld1q_u8(dst + s0 + 32U));
                            vst1q_u8(dst + mpos + 48U, vld1q_u8(dst + s0 + 48U));
                        }
                    } else if (dist >= ml) {
                        memcpy(dst + mpos, dst + s0, ml);
                    } else {
                        zcopy_overlap(dst, mpos, (size_t)dist, ml);
                    }
                    ls = ((le >> 48U) & 511ULL) + ((b_cur >> ((64U - bc4) & 63U)) & ((1ULL << l_nb) - 1ULL));
                    ms = ((me >> 48U) & 511ULL) + ((b_cur >> ((64U - bc5) & 63U)) & ((1ULL << m_nb) - 1ULL));
                    os = ((oe >> 48U) & 255ULL) + ((b_cur >> ((64U - bc6) & 63U)) & ((1ULL << o_nb) - 1ULL));
                    ptr = p_cur - (bc6 >> 3U); bc = bc6 & 7U;
                    cur += ll; pos = mpos + ml; seq_i++;
                }
            }
            if (slen >= 8U) memcpy(&bits, st + ptr, 8);
            for (; seq_i < scnt; seq_i++) {
                uint64_t le = tbl[ls], me = tbl[512U + ms], oe = tbl[1024U + os];
                uint64_t ex_o = 0, ex_m = 0, ex_l = 0;
                if (!zrev_read(st, &ptr, &bits, &bc, (unsigned)((oe >> 32U) & 31U), &ex_o)
                    || !zrev_read(st, &ptr, &bits, &bc, (unsigned)((me >> 32U) & 31U), &ex_m)
                    || !zrev_read(st, &ptr, &bits, &bc, (unsigned)((le >> 32U) & 31U), &ex_l)) return false;
                uint64_t off_v = (uint32_t)oe + ex_o;
                size_t ml = (size_t)((uint32_t)me + ex_m), ll = (size_t)((uint32_t)le + ex_l);
                if (ll > lit_len - cur || ll + ml > max_out - pos) return false;
                uint64_t dist;
                if ((int64_t)oe >= 0) { r2 = r1; r1 = r0; r0 = off_v; dist = off_v; }
                else {
                    uint64_t c = off_v + (ll == 0U);
                    dist = (c == 1ULL) ? r0 : ((c == 2ULL) ? r1 : ((c == 3ULL) ? r2 : (r0 - 1ULL)));
                    if (c >= 3ULL) r2 = r1;
                    if (c != 1ULL) r1 = r0;
                    r0 = dist;
                }
                if (dist == 0ULL || dist > pos + ll) return false;
                if (ll > 0U) { memcpy(dst + pos, lits + cur, ll); cur += ll; pos += ll; }
                if (dist >= ml) memcpy(dst + pos, dst + pos - (size_t)dist, ml);
                else zcopy_overlap(dst, pos, (size_t)dist, ml);
                pos += ml;
                if (seq_i + 1U < scnt) {
                    uint64_t nl = 0, nm = 0, no = 0;
                    if (!zrev_read(st, &ptr, &bits, &bc, (unsigned)((le >> 40U) & 15U), &nl)
                        || !zrev_read(st, &ptr, &bits, &bc, (unsigned)((me >> 40U) & 15U), &nm)
                        || !zrev_read(st, &ptr, &bits, &bc, (unsigned)((oe >> 40U) & 15U), &no)) return false;
                    ls = ((le >> 48U) & 511ULL) + nl;
                    ms = ((me >> 48U) & 511ULL) + nm;
                    os = ((oe >> 48U) & 255ULL) + no;
                }
            }
            if (ptr != 0U || bc != 64U) return false;
        } else if (bat != bsz) return false;
        if (cur < lit_len) {
            size_t tl = lit_len - cur;
            if (tl > max_out - pos) return false;
            memcpy(dst + pos, lits + cur, tl);
            pos += tl;
        }
        at += bsz;
        if (last) break;
    }
    size_t tail = has_ck ? 4U : 0U;
    if (at + tail != n) return false;
    if (has_ck) {
        uint32_t want; memcpy(&want, in + at, 4);
        if ((uint32_t)g_zstd_xxh64(dst, pos, 0) != want) return false;
    }
    *rc_out = pos;
    return true;
#else
    (void)dst; (void)max_out; (void)in; (void)n; (void)rc_out;
    return false;
#endif
}

void ferro_rt_zstd_decompress(void *bytes_slot, const uint8_t *comp, uint64_t comp_len, uint64_t max_out) {
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    if (__builtin_expect(!g_p10_ready, 0)) ferro_rt_init();
    if (!g_zstd_decompress_dctx || comp_len == 0ULL || max_out == 0ULL) {
        b->ptr = NULL; b->len = 0; b->cap = 0; return;
    }
    unsigned long long fsz = g_zstd_frame_size(comp, (size_t)comp_len);
    size_t logical_max = (fsz > 0ULL && fsz <= (unsigned long long)max_out && fsz < (1ULL << 60))
        ? (size_t)fsz
        : (size_t)max_out;
    size_t alloc_cap = logical_max + 256U;
    uint8_t *dst = (uint8_t *)ferro_buf_alloc(1, alloc_cap);
    size_t rc = 0;
    if (!try_zstd_neon_native(dst, logical_max, comp, (size_t)comp_len, &rc)) {
        if (__builtin_expect(!g_tls.zstd_dctx, 0)) g_tls.zstd_dctx = g_zstd_create_dctx();
        rc = g_zstd_decompress_dctx(g_tls.zstd_dctx, dst, alloc_cap, comp, (size_t)comp_len);
    }
    if (g_zstd_is_error(rc) || rc > (size_t)max_out) {
        ferro_buf_free(dst, 1, alloc_cap);
        b->ptr = NULL; b->len = 0; b->cap = 0; return;
    }
    b->ptr = dst; b->len = (int64_t)rc; b->cap = (int64_t)alloc_cap;
}

__attribute__((always_inline))
void ferro_rt_bytes_push_slice(void *bytes_slot, const uint8_t *src, uint64_t n64) {
    size_t n = (size_t)n64;
    if (n == 0U) return;
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    size_t cur = (size_t)b->len, nlen = cur + n;
    if (__builtin_expect(nlen > (size_t)b->cap, 0)) {
        size_t oc = b->cap > 0 ? (size_t)b->cap : 0U;
        size_t nc = oc * 2U < nlen ? (nlen < 256U ? 256U : nlen) : oc * 2U;
        b->ptr = (uint8_t *)ferro_rt_vec_grow_ptr(b->ptr, 1, oc, nc);
        b->cap = (int64_t)nc;
    }
    uint8_t *dp = b->ptr + cur;
    if (__builtin_expect(n <= 16U, 1)) {
        if (n >= 8U) {
            uint64_t a, c; memcpy(&a, src, 8); memcpy(&c, src + n - 8U, 8);
            memcpy(dp, &a, 8); memcpy(dp + n - 8U, &c, 8);
        } else if (n >= 4U) {
            uint32_t a, c; memcpy(&a, src, 4); memcpy(&c, src + n - 4U, 4);
            memcpy(dp, &a, 4); memcpy(dp + n - 4U, &c, 4);
        } else {
            dp[0] = src[0]; dp[n >> 1U] = src[n >> 1U]; dp[n - 1U] = src[n - 1U];
        }
    } else {
        memcpy(dp, src, n);
    }
    b->len = (int64_t)nlen;
}

__attribute__((always_inline))
void ferro_rt_pack_varint(void *bytes_slot, uint64_t x) {
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    size_t cur = (size_t)b->len;
    if (__builtin_expect(cur + 10U > (size_t)b->cap, 0)) {
        size_t old_c = b->cap > 0 ? (size_t)b->cap : 0U;
        size_t new_c = old_c < 256U ? 256U : old_c * 2U;
        b->ptr = (uint8_t *)ferro_rt_vec_grow_ptr(b->ptr, 1, old_c, new_c);
        b->cap = (int64_t)new_c;
    }
    uint8_t *p = b->ptr + cur;
    if (__builtin_expect((x >> 56U) == 0ULL, 1)) {
        unsigned n = ((63U - (unsigned)__builtin_clzll(x | 1ULL)) * 9U + 73U) >> 6U;
        uint64_t w = (x & 0x0FFFFFFFULL) | ((x & 0x00FFFFFFF0000000ULL) << 4U);
        w = (w & 0x00003FFF00003FFFULL) | ((w & 0x0FFFC0000FFFC000ULL) << 2U);
        w = (w & 0x007F007F007F007FULL) | ((w & 0x3F803F803F803F80ULL) << 1U);
        w |= 0x0080808080808080ULL >> ((8U - n) * 8U);
        memcpy(p, &w, 8);
        b->len = (int64_t)(cur + (size_t)n);
        return;
    }
    size_t n = 0;
    while (x >= 128ULL) { p[n++] = (uint8_t)(x | 128ULL); x >>= 7U; }
    p[n++] = (uint8_t)x;
    b->len = (int64_t)(cur + n);
}

__attribute__((always_inline))
uint64_t ferro_rt_unpack_varint(const uint8_t *p, uint64_t len, uint64_t *at) {
    size_t i = (size_t)*at;
    if (__builtin_expect(i + 8U <= (size_t)len, 1)) {
        uint64_t w;
        memcpy(&w, p + i, 8);
        uint64_t term = ~w & 0x8080808080808080ULL;
        if (__builtin_expect(term != 0ULL, 1)) {
            unsigned tz = (unsigned)__builtin_ctzll(term);
            *at = (uint64_t)(i + (size_t)(tz >> 3U) + 1U);
            uint64_t d = (w & ((~0ULL) >> (63U - tz))) & 0x7F7F7F7F7F7F7F7FULL;
            d = (d & 0x007F007F007F007FULL) | ((d & 0x7F007F007F007F00ULL) >> 1U);
            d = (d & 0x00003FFF00003FFFULL) | ((d & 0x3FFF00003FFF0000ULL) >> 2U);
            return (d & 0x0FFFFFFFULL) | ((d >> 4U) & 0x00FFFFFFF0000000ULL);
        }
    }
    uint64_t v = 0;
    unsigned sh = 0;
    while (i < (size_t)len && sh < 64U) {
        uint8_t bk = p[i++];
        v |= (uint64_t)(bk & 127U) << sh;
        if (bk < 128U) break;
        sh += 7U;
    }
    *at = (uint64_t)i;
    return v;
}

__attribute__((always_inline))
uint64_t ferro_rt_str_hash_fast(const FerroStr *s) {
    const uint64_t *w = (const uint64_t *)s;
    uint8_t tag = (uint8_t)(w[2] >> 56);
    if (__builtin_expect((tag & 0xE0U) == 0x80U, 1)) {
        uint64_t h = (w[0] ^ 0x9e3779b97f4a7c15ULL) * 0xbf58476d1ce4e5b9ULL;
        h = (h ^ w[1] ^ (w[2] & 0x00FFFFFFFFFFFFFFULL) ^ ((uint64_t)(tag & 0x1FU) << 56)) * 0x94d049bb133111ebULL;
        return h ^ (h >> 31);
    }
    const uint8_t *p = s->ptr;
    size_t n = (size_t)s->len;
    uint64_t h = ((uint64_t)n << 32) ^ 0xcbf29ce484222325ULL;
    size_t i = 0;
    for (; i + 8U <= n; i += 8U) {
        uint64_t k;
        memcpy(&k, p + i, 8);
        h = (h ^ k) * 0xbf58476d1ce4e5b9ULL;
    }
    for (; i < n; i++) h = (h ^ p[i]) * 0x100000001b3ULL;
    return h ^ (h >> 31);
}

__attribute__((always_inline))
void ferro_rt_str_join_into(void *bytes_slot, const FerroStr *parts, uint64_t nparts, const FerroStr *sep) {
    FerroVecRaw *b = (FerroVecRaw *)bytes_slot;
    if (nparts == 0ULL) { b->len = 0; return; }
    uint8_t st = (uint8_t)(((const uint64_t *)sep)[2] >> 56);
    bool ssso = (st & 0xE0U) == 0x80U;
    const uint8_t *sp = ssso ? (const uint8_t *)sep : sep->ptr;
    size_t slen = ssso ? (size_t)(st & 0x1FU) : (size_t)sep->len;
    if (__builtin_expect(ssso && slen <= 8U && (size_t)b->cap >= (size_t)nparts * 24U + (size_t)(nparts - 1ULL) * slen + 8U, 1)) {
        uint8_t *dst = b->ptr;
        uint64_t sw; memcpy(&sw, sp, 8);
        size_t pos = 0;
        for (uint64_t i = 0; i < nparts; i++) {
            if (i > 0ULL) { memcpy(dst + pos, &sw, 8); pos += slen; }
            const FerroStr *pi = &parts[i];
            uint8_t pt = (uint8_t)(((const uint64_t *)pi)[2] >> 56);
            if (__builtin_expect((pt & 0xE0U) == 0x80U && (pt & 0x1FU) <= 8U, 1)) {
                uint64_t pw; memcpy(&pw, pi, 8); memcpy(dst + pos, &pw, 8);
                pos += (size_t)(pt & 0x1FU);
            } else {
                bool psso = (pt & 0xE0U) == 0x80U;
                size_t plen = psso ? (size_t)(pt & 0x1FU) : (size_t)pi->len;
                if ((size_t)b->cap < pos + plen + (size_t)(nparts - i) * (24U + slen)) goto slow_join;
                if (plen > 0U) { memcpy(dst + pos, psso ? (const uint8_t *)pi : pi->ptr, plen); pos += plen; }
            }
        }
        b->len = (int64_t)pos;
        return;
    }
slow_join:;
    size_t total = (size_t)(nparts - 1ULL) * slen;
    for (uint64_t i = 0; i < nparts; i++) {
        uint8_t pt = (uint8_t)(((const uint64_t *)&parts[i])[2] >> 56);
        total += ((pt & 0xE0U) == 0x80U) ? (size_t)(pt & 0x1FU) : (size_t)parts[i].len;
    }
    if ((size_t)b->cap < total) {
        b->ptr = (uint8_t *)ferro_buf_realloc(b->ptr, 1, b->cap > 0 ? (size_t)b->cap : 0U, total < 64U ? 64U : total);
        b->cap = (int64_t)(total < 64U ? 64U : total);
    }
    uint8_t *dst = b->ptr;
    size_t pos = 0;
    for (uint64_t i = 0; i < nparts; i++) {
        if (i > 0ULL && slen > 0U) { memcpy(dst + pos, sp, slen); pos += slen; }
        const FerroStr *pi = &parts[i];
        uint8_t pt = (uint8_t)(((const uint64_t *)pi)[2] >> 56);
        bool psso = (pt & 0xE0U) == 0x80U;
        size_t plen = psso ? (size_t)(pt & 0x1FU) : (size_t)pi->len;
        if (plen > 0U) { memcpy(dst + pos, psso ? (const uint8_t *)pi : pi->ptr, plen); pos += plen; }
    }
    b->len = (int64_t)pos;
}

// ── 7. Stage-0 Host Intrinsics (Env, Stdio, Fs, Process, Str/Bytes) ─────────────────────
static int g_ferro_argc = 0;
static char **g_ferro_argv = NULL;

static char *ferro_str_to_cstr(const FerroStr *s, char *stack_buf, size_t stack_cap) {
    size_t n = ferro_str_len(s);
    const uint8_t *data = ferro_str_data(s);
    if (n > 0U && memchr(data, '\0', n) != NULL) return NULL;
    char *dst = (n + 1U <= stack_cap) ? stack_buf : (char *)malloc(n + 1U);
    if (!dst) return NULL;
    if (n > 0U) memcpy(dst, data, n);
    dst[n] = '\0';
    return dst;
}

static int ferro_cmp_cstr_ptr(const void *a, const void *b) {
    const char *sa = *(const char *const *)a;
    const char *sb = *(const char *const *)b;
    return strcmp(sa, sb);
}

void ferro_rt_init_args(int argc, char **argv) {
    if (argc > 0 && argv != NULL) {
        g_ferro_argc = argc;
        g_ferro_argv = argv;
    } else {
        g_ferro_argc = 0;
        g_ferro_argv = NULL;
    }
}

uint64_t ferro_rt_env_argc(void) {
    return g_ferro_argc > 0 ? (uint64_t)g_ferro_argc : 0ULL;
}

void ferro_rt_env_arg(FerroStr *out, uint64_t idx) {
    if (g_ferro_argv && idx < (uint64_t)g_ferro_argc && g_ferro_argv[idx]) {
        const char *a = g_ferro_argv[idx];
        *out = ferro_str_from_bytes((const uint8_t *)a, strlen(a));
        return;
    }
    *out = ferro_str_from_bytes(NULL, 0);
}

void ferro_rt_env_var(FerroStr *out, const FerroStr *name) {
    char sbuf[256];
    char *cname = ferro_str_to_cstr(name, sbuf, sizeof(sbuf));
    if (!cname) { *out = ferro_str_from_bytes(NULL, 0); return; }
    const char *val = getenv(cname);
    if (cname != sbuf) free(cname);
    if (val) *out = ferro_str_from_bytes((const uint8_t *)val, strlen(val));
    else *out = ferro_str_from_bytes(NULL, 0);
}

void ferro_rt_env_cwd(FerroStr *out) {
    char sbuf[4096];
    if (getcwd(sbuf, sizeof(sbuf))) {
        *out = ferro_str_from_bytes((const uint8_t *)sbuf, strlen(sbuf));
        return;
    }
    if (errno != ERANGE) {
        *out = ferro_str_from_bytes(NULL, 0);
        return;
    }
    size_t cap = sizeof(sbuf) * 2U;
    while (cap <= (1U << 20)) {
        char *hbuf = (char *)malloc(cap);
        if (!hbuf) break;
        if (getcwd(hbuf, cap)) {
            *out = ferro_str_from_bytes((const uint8_t *)hbuf, strlen(hbuf));
            free(hbuf);
            return;
        }
        int err = errno;
        free(hbuf);
        if (err != ERANGE) break;
        cap *= 2U;
    }
    *out = ferro_str_from_bytes(NULL, 0);
}

void ferro_rt_write_stderr(const FerroStr *s) {
    size_t n = ferro_str_len(s);
    if (n > 0U) { ssize_t _ = write(2, ferro_str_data(s), n); (void)_; }
}

bool ferro_rt_fs_exists(const FerroStr *path) {
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) return false;
    struct stat st;
    bool ok = (stat(cpath, &st) == 0);
    if (cpath != sbuf) free(cpath);
    return ok;
}

bool ferro_rt_fs_is_dir(const FerroStr *path) {
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) return false;
    struct stat st;
    bool ok = (stat(cpath, &st) == 0) && S_ISDIR(st.st_mode);
    if (cpath != sbuf) free(cpath);
    return ok;
}

void ferro_rt_fs_read_str(FerroStr *out, const FerroStr *path) {
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) { *out = ferro_str_from_bytes(NULL, 0); return; }
    FILE *f = fopen(cpath, "rb");
    if (cpath != sbuf) free(cpath);
    if (!f) { *out = ferro_str_from_bytes(NULL, 0); return; }
    *out = ferro_str_from_bytes(NULL, 0);
    uint8_t chunk[8192];
    size_t rd;
    while ((rd = fread(chunk, 1, sizeof(chunk), f)) > 0U) {
        ferro_str_push_bytes(out, chunk, rd);
    }
    fclose(f);
}

bool ferro_rt_fs_write_str(const FerroStr *path, const FerroStr *content) {
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) return false;
    FILE *f = fopen(cpath, "wb");
    if (cpath != sbuf) free(cpath);
    if (!f) return false;
    size_t n = ferro_str_len(content);
    bool ok = true;
    if (n > 0U) {
        ok = (fwrite(ferro_str_data(content), 1, n, f) == n);
    }
    if (fclose(f) != 0) ok = false;
    return ok;
}

bool ferro_rt_fs_mkdir_all(const FerroStr *path) {
    size_t plen = ferro_str_len(path);
    if (plen == 0U) return false;
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) return false;
    bool ok = true;
    for (char *p = cpath + 1; *p; p++) {
        if (*p == '/') {
            *p = '\0';
            if (mkdir(cpath, 0755) != 0) {
                if (errno != EEXIST) { ok = false; break; }
                struct stat st;
                if (stat(cpath, &st) != 0 || !S_ISDIR(st.st_mode)) { ok = false; break; }
            }
            *p = '/';
        }
    }
    if (ok && mkdir(cpath, 0755) != 0) {
        if (errno != EEXIST) {
            ok = false;
        } else {
            struct stat st;
            ok = (stat(cpath, &st) == 0 && S_ISDIR(st.st_mode));
        }
    }
    if (cpath != sbuf) free(cpath);
    return ok;
}

bool ferro_rt_fs_remove(const FerroStr *path) {
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) return false;
    int rc = unlink(cpath);
    if (rc != 0 && (errno == EISDIR || errno == EPERM)) {
        rc = rmdir(cpath);
    }
    if (cpath != sbuf) free(cpath);
    return rc == 0;
}

void ferro_rt_fs_list_dir(FerroStr *out, const FerroStr *path) {
    *out = ferro_str_from_bytes(NULL, 0);
    char sbuf[1024];
    char *cpath = ferro_str_to_cstr(path, sbuf, sizeof(sbuf));
    if (!cpath) return;
    DIR *dir = opendir(cpath);
    if (cpath != sbuf) free(cpath);
    if (!dir) return;
    char **names = NULL;
    size_t count = 0U, cap = 0U;
    struct dirent *ent;
    while ((ent = readdir(dir)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        if (count == cap) {
            size_t ncap = cap == 0U ? 32U : cap * 2U;
            char **next = (char **)realloc(names, ncap * sizeof(char *));
            if (!next) break;
            names = next;
            cap = ncap;
        }
        size_t nl = strlen(ent->d_name);
        char *copy = (char *)malloc(nl + 1U);
        if (!copy) break;
        memcpy(copy, ent->d_name, nl + 1U);
        names[count++] = copy;
    }
    closedir(dir);
    if (count > 1U) qsort(names, count, sizeof(char *), ferro_cmp_cstr_ptr);
    for (size_t i = 0U; i < count; i++) {
        if (i > 0U) {
            uint8_t nl = '\n';
            ferro_str_push_bytes(out, &nl, 1U);
        }
        ferro_str_push_bytes(out, (const uint8_t *)names[i], strlen(names[i]));
        free(names[i]);
    }
    free(names);
}

int32_t ferro_rt_process_exec_sh(const FerroStr *cmd) {
    char sbuf[1024];
    char *ccmd = ferro_str_to_cstr(cmd, sbuf, sizeof(sbuf));
    if (!ccmd) return -1;
    int status = system(ccmd);
    if (ccmd != sbuf) free(ccmd);
    if (status == -1) return -1;
    if (WIFEXITED(status)) return (int32_t)WEXITSTATUS(status);
    if (WIFSIGNALED(status)) return (int32_t)(128 + WTERMSIG(status));
    return -1;
}

void ferro_rt_process_capture_sh(FerroStr *out, const FerroStr *cmd) {
    *out = ferro_str_from_bytes(NULL, 0);
    char sbuf[1024];
    char *ccmd = ferro_str_to_cstr(cmd, sbuf, sizeof(sbuf));
    if (!ccmd) return;
    FILE *fp = popen(ccmd, "r");
    if (ccmd != sbuf) free(ccmd);
    if (!fp) return;
    uint8_t chunk[4096];
    size_t rd;
    while ((rd = fread(chunk, 1, sizeof(chunk), fp)) > 0U) {
        ferro_str_push_bytes(out, chunk, rd);
    }
    pclose(fp);
}

void ferro_rt_str_push_byte(FerroStr *dst, uint8_t b) {
    if (__builtin_expect(dst->cap > 0 && dst->len < dst->cap, 1)) {
        dst->ptr[dst->len++] = b;
        return;
    }
    ferro_str_push_bytes(dst, &b, 1U);
}

void ferro_rt_bytes_to_str(FerroStr *out, const uint8_t *ptr, uint64_t len) {
    *out = ferro_str_from_bytes(ptr, (size_t)len);
}
