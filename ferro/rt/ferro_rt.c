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

typedef struct {
    FreeNode *heads[TLS_NUM_CLASSES];
    uint16_t counts[TLS_NUM_CLASSES];
    ArenaSlab *arena_head;
    ArenaSlab *arena_spare;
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
        if (cls >= 0 && g_tls.heads[cls]) {
            FreeNode *n = g_tls.heads[cls];
            g_tls.heads[cls] = n->next;
            g_tls.counts[cls]--;
            p = n;
        } else if (posix_memalign(&p, eff_align, cls >= 0 ? k_class_sizes[cls] : req) != 0) {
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
    if (cls >= 0 && g_tls.counts[cls] < k_class_caps[cls]) {
        FreeNode *n = (FreeNode *)ptr;
        n->next = g_tls.heads[cls];
        g_tls.heads[cls] = n;
        g_tls.counts[cls]++;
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
    size_t cur_len = ferro_str_len(s), next_len = cur_len + add;
    if (ferro_str_is_sso(s) && next_len <= FERRO_STR_SSO_MAX) {
        memcpy(((uint8_t *)s) + cur_len, data, add);
        ((uint8_t *)s)[23] = (uint8_t)(FERRO_STR_SSO_TAG | (uint8_t)next_len);
        return;
    }
    if (s->cap > 0 && next_len <= (size_t)s->cap) {
        memcpy(s->ptr + cur_len, data, add);
        s->len = (int64_t)next_len;
        return;
    }
    size_t new_cap = next_len < 32 ? 32 : next_len;
    if (s->cap > 0 && (size_t)s->cap * 2 > new_cap) new_cap = (size_t)s->cap * 2;
    uint8_t *buf;
    if (s->cap > 0) {
        buf = (uint8_t *)ferro_buf_realloc(s->ptr, 1, (size_t)s->cap, new_cap);
    } else {
        buf = (uint8_t *)ferro_buf_alloc(1, new_cap);
        if (cur_len > 0) memcpy(buf, ferro_str_data(s), cur_len);
    }
    memcpy(buf + cur_len, data, add);
    s->ptr = buf; s->len = (int64_t)next_len; s->cap = (int64_t)new_cap;
}

void ferro_str_push_u64(FerroStr *s, uint64_t val) {
    uint8_t tmp[24];
    size_t pos = sizeof(tmp);
    do { tmp[--pos] = (uint8_t)('0' + (val % 10)); val /= 10; } while (val > 0);
    ferro_str_push_bytes(s, tmp + pos, sizeof(tmp) - pos);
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

void ferro_rt_vec_with_cap(void *vec_slot, uint64_t elem_size, uint64_t cap) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    v->ptr = cap > 0 ? (uint8_t *)ferro_buf_alloc((size_t)elem_size, (size_t)cap) : NULL;
    v->len = 0;
    v->cap = (int64_t)cap;
}

void ferro_rt_vec_filled_zero(void *vec_slot, uint64_t elem_size, uint64_t n) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    if (n == 0) { v->ptr = NULL; v->len = 0; v->cap = 0; return; }
    size_t bytes = (size_t)n * (size_t)elem_size;
    uint8_t *p = (bytes >= 4096U) ? (uint8_t *)calloc(1, bytes + FERRO_BUF_GUARD_BYTES)
                                  : (uint8_t *)ferro_buf_alloc((size_t)elem_size, (size_t)n);
    if (!p) ferro_trap(FERRO_TRAP_USE_AFTER_FREE, "vec_filled_zero:oom");
    if (bytes < 4096U) memset(p, 0, bytes);
    v->ptr = p; v->len = (int64_t)n; v->cap = (int64_t)n;
}

void ferro_rt_vec_grow(void *vec_slot, uint64_t elem_size) {
    FerroVecRaw *v = (FerroVecRaw *)vec_slot;
    size_t old_cap = v->cap > 0 ? (size_t)v->cap : 0;
    size_t new_cap = old_cap < 8 ? 8 : old_cap * 2;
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
    const uint8_t *p = ferro_str_data(s);
    size_t n = ferro_str_len(s);
    if (n == 0) return false;
    uint64_t acc = 0;
    for (size_t i = 0; i < n; i++) {
        uint8_t c = p[i];
        if (c < '0' || c > '9') return false;
        uint64_t d = (uint64_t)(c - '0');
        if (acc > (UINT64_MAX - d) / 10ULL) return false;
        acc = acc * 10ULL + d;
    }
    *out = acc;
    return true;
}

static void qsort_u64(uint64_t *a, int64_t lo, int64_t hi) {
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
        if (j - lo < hi - i) { if (lo < j) qsort_u64(a, lo, j); lo = i; }
        else { if (i < hi) qsort_u64(a, i, hi); hi = j; }
    }
    for (int64_t i = lo + 1; i <= hi; i++) {
        uint64_t v = a[i];
        int64_t j = i - 1;
        while (j >= lo && a[j] > v) { a[j + 1] = a[j]; j--; }
        a[j + 1] = v;
    }
}

void ferro_rt_sort_u64(uint64_t *data, uint64_t len) {
    if (len <= 1) return;
    if (len < 256) { qsort_u64(data, 0, (int64_t)len - 1); return; }
    uint64_t stack_buf[4096];
    uint64_t *tmp = (len <= 4096) ? stack_buf : (uint64_t *)malloc((size_t)len * sizeof(uint64_t));
    if (!tmp) { qsort_u64(data, 0, (int64_t)len - 1); return; }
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
    if (tmp != stack_buf) free(tmp);
}

bool ferro_rt_validate_utf8(const uint8_t *s, uint64_t len64) {
    size_t len = (size_t)len64, i = 0;
    while (i + 8U <= len) {
        uint64_t w;
        memcpy(&w, s + i, 8);
        if ((w & 0x8080808080808080ULL) == 0ULL) { i += 8U; continue; }
        break;
    }
    while (i < len) {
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
            if ((b1 & 0xC0U) != 0x80U || (b2 & 0xC0U) != 0x80U) return false;
            if ((b0 == 0xE0U && b1 < 0xA0U) || (b0 == 0xEDU && b1 >= 0xA0U)) return false;
            i += 3; continue;
        }
        if (b0 <= 0xF4U) {
            if (i + 3 >= len) return false;
            uint8_t b1 = s[i + 1], b2 = s[i + 2], b3 = s[i + 3];
            if ((b1 & 0xC0U) != 0x80U || (b2 & 0xC0U) != 0x80U || (b3 & 0xC0U) != 0x80U) return false;
            if ((b0 == 0xF0U && b1 < 0x90U) || (b0 == 0xF4U && b1 >= 0x90U)) return false;
            i += 4; continue;
        }
        return false;
    }
    return true;
}
