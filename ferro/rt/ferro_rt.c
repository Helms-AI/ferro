// Ferro Native Runtime PAL (C11): mimalloc dlopen + TLS slabs, 8B guard buffers,
// stack-scoped TLS bump Arena, 24B SSO str, Chase-Lev ScopeFrame pool, traps & telemetry.
#ifdef __APPLE__
#define _DARWIN_C_SOURCE 1
#else
#define _GNU_SOURCE 1
#endif
#include "ferro_rt.h"

#include <dlfcn.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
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

#define TLS_LARGE_BINS 18
typedef struct {
    FreeNode *heads[TLS_NUM_CLASSES];
    uint16_t counts[TLS_NUM_CLASSES];
    ArenaSlab *arena_head;
    ArenaSlab *arena_spare;
    void *large_bins[TLS_LARGE_BINS];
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
}

static void rt_init_once(void) {
    pthread_key_create(&g_tls_cleanup_key, tls_cleanup_cb);
    const char *libs[] = {"libmimalloc.dylib", "/opt/homebrew/lib/libmimalloc.dylib", "libmimalloc.so.2", "libmimalloc.so"};
    for (size_t i = 0; i < sizeof(libs) / sizeof(libs[0]); i++) {
        void *h = dlopen(libs[i], RTLD_LAZY | RTLD_LOCAL);
        if (!h) continue;
        mi_malloc_aligned_fn ma = (mi_malloc_aligned_fn)(uintptr_t)dlsym(h, "mi_malloc_aligned");
        mi_realloc_aligned_fn ra = (mi_realloc_aligned_fn)(uintptr_t)dlsym(h, "mi_realloc_aligned");
        mi_free_fn fr = (mi_free_fn)(uintptr_t)dlsym(h, "mi_free");
        if (ma && ra && fr) { g_mi_malloc_aligned = ma; g_mi_realloc_aligned = ra; g_mi_free = fr; break; }
    }
}

void ferro_rt_init(void) {
    pthread_once(&g_rt_once, rt_init_once);
    if (!g_tls_registered) {
        g_tls_registered = true;
        g_tls.worker_slot = -1;
        pthread_setspecific(g_tls_cleanup_key, &g_tls);
    }
}

bool ferro_rt_using_mimalloc(void) { ferro_rt_init(); return g_mi_malloc_aligned != NULL; }

static int large_bin_for(size_t size, size_t *rounded_out) {
    if (size <= 4096U) return -1;
    unsigned lg = 64U - (unsigned)__builtin_clzll((unsigned long long)(size - 1U));
    if (lg < 13U) lg = 13U;
    unsigned idx = lg - 13U;
    if (idx >= TLS_LARGE_BINS) return -1;
    *rounded_out = (size_t)1ULL << lg;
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
    if (ferro_str_is_sso(s) && next_len <= FERRO_STR_SSO_MAX) {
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

static inline void write_8digits(uint8_t *dst, uint32_t v) {
    uint32_t hi = v / 10000U, lo = v % 10000U;
    uint32_t d0 = (hi / 100U) * 2U, d1 = (hi % 100U) * 2U;
    uint32_t d2 = (lo / 100U) * 2U, d3 = (lo % 100U) * 2U;
    memcpy(dst + 0, DEC_PAIRS + d0, 2);
    memcpy(dst + 2, DEC_PAIRS + d1, 2);
    memcpy(dst + 4, DEC_PAIRS + d2, 2);
    memcpy(dst + 6, DEC_PAIRS + d3, 2);
}

static inline size_t fmt_head_u32(uint8_t *dst, uint32_t v) {
    if (v < 10U) { dst[0] = (uint8_t)('0' + v); return 1; }
    if (v < 100U) { memcpy(dst, DEC_PAIRS + v * 2U, 2); return 2; }
    if (v < 10000U) {
        uint32_t q = v / 100U, r = (v % 100U) * 2U;
        if (q < 10U) { dst[0] = (uint8_t)('0' + q); memcpy(dst + 1, DEC_PAIRS + r, 2); return 3; }
        memcpy(dst, DEC_PAIRS + q * 2U, 2); memcpy(dst + 2, DEC_PAIRS + r, 2); return 4;
    }
    uint32_t hi = v / 10000U, lo = v % 10000U;
    size_t n = fmt_head_u32(dst, hi);
    uint32_t d2 = (lo / 100U) * 2U, d3 = (lo % 100U) * 2U;
    memcpy(dst + n, DEC_PAIRS + d2, 2);
    memcpy(dst + n + 2, DEC_PAIRS + d3, 2);
    return n + 4U;
}

void ferro_str_push_u64(FerroStr *s, uint64_t val) {
    uint8_t *sb = (uint8_t *)s;
    uint8_t tmp[24];
    uint8_t *dst = (sb[23] == FERRO_STR_SSO_TAG) ? sb : tmp;
    size_t n;
    if (val < 100000000ULL) {
        n = fmt_head_u32(dst, (uint32_t)val);
    } else if (val < 10000000000000000ULL) {
        uint32_t hi = (uint32_t)(val / 100000000ULL), lo = (uint32_t)(val % 100000000ULL);
        n = fmt_head_u32(dst, hi);
        write_8digits(dst + n, lo);
        n += 8U;
    } else {
        uint64_t q = val / 100000000ULL;
        uint32_t lo = (uint32_t)(val % 100000000ULL);
        uint32_t top = (uint32_t)(q / 100000000ULL), mid = (uint32_t)(q % 100000000ULL);
        n = fmt_head_u32(dst, top);
        write_8digits(dst + n, mid);
        write_8digits(dst + n + 8U, lo);
        n += 16U;
    }
    if (dst == sb) {
        sb[23] = (uint8_t)(FERRO_STR_SSO_TAG | (uint8_t)n);
        return;
    }
    ferro_str_push_bytes(s, tmp, n);
}

FerroStr ferro_str_clone(const FerroStr *s) {
    return (ferro_str_is_sso(s) || s->cap == 0) ? *s : ferro_str_from_bytes(ferro_str_data(s), ferro_str_len(s));
}

bool ferro_str_eq(const FerroStr *a, const FerroStr *b) {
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

bool ferro_rt_parse_u64(const FerroStr *s, uint64_t *out) {
    uint8_t tag = ((const uint8_t *)s)[23];
    bool sso = tag >= FERRO_STR_SSO_TAG && tag <= (FERRO_STR_SSO_TAG + FERRO_STR_SSO_MAX);
    const uint8_t *p = sso ? (const uint8_t *)s : s->ptr;
    size_t n = sso ? (size_t)(tag & 0x1FU) : (size_t)s->len;
    if (n == 0 || n > 20) return false;
    uint64_t acc = 0;
    if (n <= 19) {
        size_t i = 0;
        for (; i + 8U <= n; i += 8U) {
            uint64_t chunk;
            memcpy(&chunk, p + i, 8);
            if (((chunk & 0xF0F0F0F0F0F0F0F0ULL) | ((chunk + 0x0606060606060606ULL) & 0xF0F0F0F0F0F0F0F0ULL)) != 0x3030303030303030ULL) return false;
            uint64_t val = chunk & 0x0F0F0F0F0F0F0F0FULL;
            val = ((val * 10ULL) + (val >> 8)) & 0x00FF00FF00FF00FFULL;
            val = ((val * 100ULL) + (val >> 16)) & 0x0000FFFF0000FFFFULL;
            val = ((val * 10000ULL) + (val >> 32)) & 0xFFFFFFFFULL;
            acc = acc * 100000000ULL + val;
        }
        for (; i < n; i++) {
            uint8_t d = (uint8_t)(p[i] - (uint8_t)'0');
            if (d > 9U) return false;
            acc = acc * 10ULL + (uint64_t)d;
        }
        *out = acc;
        return true;
    }
    for (size_t i = 0; i < n; i++) {
        uint8_t d = (uint8_t)(p[i] - (uint8_t)'0');
        if (d > 9U || acc > (UINT64_MAX - (uint64_t)d) / 10ULL) return false;
        acc = acc * 10ULL + (uint64_t)d;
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
    if (len < 128U) { qsort_small_u64(data, 0, (int64_t)len - 1); return; }
    if (len <= 4096U) {
        uint64_t tmp[4096];
        uint16_t cnt[8][256];
        memset(cnt, 0, sizeof(cnt));
        uint16_t n16 = (uint16_t)len;
        for (uint64_t i = 0; i < len; i++) {
            uint64_t v = data[i];
            cnt[0][v & 255U]++;         cnt[1][(v >> 8) & 255U]++;
            cnt[2][(v >> 16) & 255U]++; cnt[3][(v >> 24) & 255U]++;
            cnt[4][(v >> 32) & 255U]++; cnt[5][(v >> 40) & 255U]++;
            cnt[6][(v >> 48) & 255U]++; cnt[7][(v >> 56) & 255U]++;
        }
        uint64_t *src = data, *dst = tmp;
        for (int p = 0; p < 8; p++) {
            int sh = p * 8;
            if (cnt[p][(src[0] >> sh) & 255U] == n16) continue;
            uint16_t off[256], acc = 0;
            for (int b = 0; b < 256; b++) { off[b] = acc; acc = (uint16_t)(acc + cnt[p][b]); }
            for (uint64_t i = 0; i < len; i++) { uint64_t v = src[i]; dst[off[(v >> sh) & 255U]++] = v; }
            uint64_t *sw = src; src = dst; dst = sw;
        }
        if (src != data) memcpy(data, src, (size_t)len * sizeof(uint64_t));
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
    size_t len = (size_t)len64, i = 0;
    if (a == b || len == 0) return true;
#if defined(__aarch64__)
    for (; i + 128U <= len; i += 128U) {
        uint8x16_t d0 = veorq_u8(vld1q_u8(a + i),        vld1q_u8(b + i));
        uint8x16_t d1 = veorq_u8(vld1q_u8(a + i + 16U),  vld1q_u8(b + i + 16U));
        uint8x16_t d2 = veorq_u8(vld1q_u8(a + i + 32U),  vld1q_u8(b + i + 32U));
        uint8x16_t d3 = veorq_u8(vld1q_u8(a + i + 48U),  vld1q_u8(b + i + 48U));
        uint8x16_t d4 = veorq_u8(vld1q_u8(a + i + 64U),  vld1q_u8(b + i + 64U));
        uint8x16_t d5 = veorq_u8(vld1q_u8(a + i + 80U),  vld1q_u8(b + i + 80U));
        uint8x16_t d6 = veorq_u8(vld1q_u8(a + i + 96U),  vld1q_u8(b + i + 96U));
        uint8x16_t d7 = veorq_u8(vld1q_u8(a + i + 112U), vld1q_u8(b + i + 112U));
        uint8x16_t a0 = vorrq_u8(vorrq_u8(d0, d1), vorrq_u8(d2, d3));
        uint8x16_t a1 = vorrq_u8(vorrq_u8(d4, d5), vorrq_u8(d6, d7));
        if (vmaxvq_u32(vreinterpretq_u32_u8(vorrq_u8(a0, a1))) != 0U) return false;
    }
#endif
    return memcmp(a + i, b + i, len - i) == 0;
}

uint64_t ferro_rt_find_byte(const uint8_t *p, uint64_t len, uint64_t from, uint64_t to, uint8_t b) {
    size_t end = (size_t)(to < len ? to : len);
    if (from >= end) return (uint64_t)end;
    const void *hit = memchr(p + from, (int)b, end - (size_t)from);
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
    for (; i + 16U <= half; i += 16U) {
        uint8x16x2_t p = vld2q_u8(src + i * 2U);
        uint8x16_t d0 = vsubq_u8(p.val[0], c30), d1 = vsubq_u8(p.val[1], c30);
        uint8x16_t a0 = vsubq_u8(vorrq_u8(p.val[0], c20), c61), a1 = vsubq_u8(vorrq_u8(p.val[1], c20), c61);
        uint8x16_t n0 = vbslq_u8(vcleq_u8(d0, c09), d0, vbslq_u8(vcleq_u8(a0, c05), vaddq_u8(a0, c0a), cff));
        uint8x16_t n1 = vbslq_u8(vcleq_u8(d1, c09), d1, vbslq_u8(vcleq_u8(a1, c05), vaddq_u8(a1, c0a), cff));
        if (vmaxvq_u8(vorrq_u8(n0, n1)) > 15U) return false;
        vst1q_u8(dst + i, vorrq_u8(vshlq_n_u8(n0, 4), n1));
    }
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
        const uint8x16_t m0f = vdupq_n_u8(0x0FU), c_e0 = vdupq_n_u8(0xE0U), c_f0 = vdupq_n_u8(0xF0U), c_80 = vdupq_n_u8(0x80U);
        uint8x16_t prev = vdupq_n_u8(0), err = vdupq_n_u8(0);
        size_t end16 = (len - 16U) & ~(size_t)15U;
        for (; i + 32U <= end16; i += 32U) {
            uint8x16_t cur0 = vld1q_u8(s + i);
            uint8x16_t p1_0 = vextq_u8(prev, cur0, 15);
            uint8x16_t sc0 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1_0, 4)),
                                               vqtbl1q_u8(t_b1l, vandq_u8(p1_0, m0f))),
                                      vqtbl1q_u8(t_b2h, vshrq_n_u8(cur0, 4)));
            uint8x16_t m23_0 = vandq_u8(vorrq_u8(vcgeq_u8(vextq_u8(prev, cur0, 14), c_e0),
                                                 vcgeq_u8(vextq_u8(prev, cur0, 13), c_f0)), c_80);
            err = vorrq_u8(err, veorq_u8(sc0, m23_0));

            uint8x16_t cur1 = vld1q_u8(s + i + 16U);
            uint8x16_t p1_1 = vextq_u8(cur0, cur1, 15);
            uint8x16_t sc1 = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1_1, 4)),
                                               vqtbl1q_u8(t_b1l, vandq_u8(p1_1, m0f))),
                                      vqtbl1q_u8(t_b2h, vshrq_n_u8(cur1, 4)));
            uint8x16_t m23_1 = vandq_u8(vorrq_u8(vcgeq_u8(vextq_u8(cur0, cur1, 14), c_e0),
                                                 vcgeq_u8(vextq_u8(cur0, cur1, 13), c_f0)), c_80);
            err = vorrq_u8(err, veorq_u8(sc1, m23_1));
            prev = cur1;
        }
        for (; i < end16; i += 16U) {
            uint8x16_t cur = vld1q_u8(s + i);
            uint8x16_t p1 = vextq_u8(prev, cur, 15);
            uint8x16_t sc = vandq_u8(vandq_u8(vqtbl1q_u8(t_b1h, vshrq_n_u8(p1, 4)),
                                              vqtbl1q_u8(t_b1l, vandq_u8(p1, m0f))),
                                     vqtbl1q_u8(t_b2h, vshrq_n_u8(cur, 4)));
            uint8x16_t m23 = vandq_u8(vorrq_u8(vcgeq_u8(vextq_u8(prev, cur, 14), c_e0),
                                               vcgeq_u8(vextq_u8(prev, cur, 13), c_f0)), c_80);
            err = vorrq_u8(err, veorq_u8(sc, m23));
            prev = cur;
        }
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
