// C11 unit test harness for rt/ferro_rt.c (compiled with clang -O3 -Wall -Wextra -Werror).
#include "ferro_rt.h"

#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

static uint32_t g_last_trap_code = 0;
static const char *g_last_trap_site = NULL;

static void capture_trap(uint32_t code, const char *site) {
    g_last_trap_code = code;
    g_last_trap_site = site;
}

typedef struct {
    _Atomic uint64_t *sum;
    uint64_t val;
    FerroScopeFrame *scope;
} JobCtx;

static void add_job(void *env) {
    JobCtx *ctx = (JobCtx *)env;
    // Allocate inside worker's thread-local arena to verify auto watermark cleanup.
    uint8_t *scratch = (uint8_t *)ferro_arena_alloc(256, 16);
    scratch[0] = (uint8_t)(ctx->val & 0xFF);
    if (!ferro_scope_is_cancelled(ctx->scope)) {
        atomic_fetch_add_explicit(ctx->sum, ctx->val + scratch[0] - (ctx->val & 0xFF), memory_order_relaxed);
    }
}

static void test_buf_guard_and_box_niche(void) {
    uint64_t a0 = ferro_heap_allocs();
    uint8_t *buf = (uint8_t *)ferro_buf_alloc(1, 24);
    // Verify 8 trailing guard bytes are zeroed.
    for (size_t i = 24; i < 32; i++) assert(buf[i] == 0);
    memset(buf, 0xAB, 24);
    uint8_t *grown = (uint8_t *)ferro_buf_realloc(buf, 1, 24, 64);
    for (size_t i = 0; i < 24; i++) assert(grown[i] == 0xAB);
    for (size_t i = 64; i < 72; i++) assert(grown[i] == 0);
    assert(ferro_heap_allocs() >= a0 + 2);
    assert(ferro_buffer_copies() >= 1);
    ferro_buf_free(grown, 1, 64);

    void *b = ferro_box_alloc(16, 16);
    assert((uintptr_t)b >= 16U && (((uintptr_t)b) & 1U) == 0U);
    void *taken = (void *)((uintptr_t)b | 1U);
    ferro_box_free(taken, 16);
}

static void test_arena_zero_heap_charge(void) {
    FerroArenaMark mark;
    ferro_arena_enter(&mark);
    uint64_t before = ferro_heap_allocs();
    for (int i = 0; i < 2000; i++) {
        uint64_t *slot = (uint64_t *)ferro_arena_alloc(64, 64);
        assert(((uintptr_t)slot & 63U) == 0U);
        *slot = (uint64_t)i;
    }
    assert(ferro_heap_allocs() == before);
    ferro_arena_leave(&mark);
}

static void test_sso_str_and_niches(void) {
    // 1. Inline SSO (0..=23 bytes) = 0 heap allocations.
    uint64_t h0 = ferro_heap_allocs();
    FerroStr s = ferro_str_from_bytes((const uint8_t *)"hello ferro!", 12);
    assert(ferro_str_is_sso(&s));
    assert(ferro_str_len(&s) == 12);
    assert(memcmp(ferro_str_data(&s), "hello ferro!", 12) == 0);
    assert(ferro_heap_allocs() == h0);

    // 2. Push up to 23 bytes stays inline SSO.
    ferro_str_push_bytes(&s, (const uint8_t *)"0123456789a", 11);
    assert(ferro_str_is_sso(&s));
    assert(ferro_str_len(&s) == 23);
    assert(ferro_heap_allocs() == h0);

    // 3. Pushing 24th byte promotes cleanly to heap with cap > 0.
    ferro_str_push_u64(&s, 42);
    assert(!ferro_str_is_sso(&s));
    assert(s.cap > 0);
    assert(ferro_str_len(&s) == 25);
    assert(memcmp(ferro_str_data(&s), "hello ferro!0123456789a42", 25) == 0);

    // 4. Static & view & clone & niche.
    FerroStr st = ferro_str_from_static((const uint8_t *)"hello ferro!0123456789a42", 25);
    assert(st.cap == 0);
    assert(ferro_str_eq(&s, &st));
    FerroStr vw = ferro_str_view(&s);
    assert((uint64_t)vw.cap == FERRO_STR_CAP_BORROWED);
    assert(ferro_str_eq(&vw, &s));
    FerroStr cl = ferro_str_clone(&s);
    assert(ferro_str_eq(&cl, &s) && cl.ptr != s.ptr);
    FerroStr none = ferro_str_none_niche();
    assert(ferro_str_is_niche(&none));
    ferro_str_drop(&s);
    ferro_str_drop(&cl);
    ferro_str_drop(&vw);
    ferro_str_drop(&st);
}

static void test_scope_pool_and_cancellation(void) {
    FerroScopeFrame parent;
    ferro_scope_enter(&parent);
    _Atomic uint64_t sum = 0;
    enum { NJOBS = 512 };
    JobCtx jobs[NJOBS];
    for (int i = 0; i < NJOBS; i++) {
        jobs[i].sum = &sum;
        jobs[i].val = (uint64_t)(i + 1);
        jobs[i].scope = &parent;
        ferro_scope_fork(&parent, add_job, &jobs[i]);
    }
    ferro_scope_exit(&parent);
    uint64_t expected = (uint64_t)NJOBS * (uint64_t)(NJOBS + 1) / 2ULL;
    assert(atomic_load(&sum) == expected);

    // Cancellation propagates down to nested child scopes.
    FerroScopeFrame outer, inner;
    ferro_scope_enter(&outer);
    ferro_scope_enter(&inner);
    assert(!ferro_scope_is_cancelled(&inner));
    ferro_scope_cancel(&outer);
    assert(ferro_scope_is_cancelled(&inner));
    ferro_scope_exit(&inner);
    ferro_scope_exit(&outer);
}

static void test_traps_and_telemetry(void) {
    ferro_set_trap_hook(capture_trap);
    ferro_trap(FERRO_TRAP_BOUNDS, "vec[99]");
    assert(g_last_trap_code == FERRO_TRAP_BOUNDS);
    assert(strcmp(g_last_trap_site, "vec[99]") == 0);
    ferro_set_trap_hook(NULL);

    uint64_t t0 = ferro_now_ns();
    uint64_t t1 = ferro_now_ns();
    assert(t1 >= t0);
    assert(ferro_peak_rss_bytes() > 0);
}

int main(void) {
    ferro_rt_init();
    test_buf_guard_and_box_niche();
    test_arena_zero_heap_charge();
    test_sso_str_and_niches();
    test_scope_pool_and_cancellation();
    test_traps_and_telemetry();
    ferro_pool_shutdown();
    printf("ferro_rt_tests: ALL PASSED (mimalloc=%d, peak_rss=%llu)\n",
           ferro_rt_using_mimalloc() ? 1 : 0,
           (unsigned long long)ferro_peak_rss_bytes());
    return 0;
}
