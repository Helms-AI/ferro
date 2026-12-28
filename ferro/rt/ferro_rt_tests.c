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

static uint64_t rt_mix(uint64_t x) {
    x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ULL;
    x = (x ^ (x >> 27)) * 0x94d049bb133111ebULL;
    return x ^ (x >> 31);
}

static void test_f64_shortest_roundtrip_100k_golden(void) {
    FerroStr buf = ferro_str_from_bytes(NULL, 0);
    uint64_t acc = 0xcbf29ce484222325ULL;
    for (uint64_t i = 0; i < 100000ULL; i++) {
        uint64_t h = rt_mix(i + 0x9e3779b97f4a7c15ULL);
        uint64_t kind = i & 3ULL;
        bool neg = ((h >> 63) & 1ULL) != 0ULL;
        double v;
        if (kind == 0ULL) {
            double mag = (double)(h % 1000001ULL);
            v = neg ? -mag : mag;
        } else if (kind == 1ULL) {
            double raw = (double)(h % 100000000ULL);
            uint64_t sel = (h >> 28) & 3ULL;
            double scale = sel == 0ULL ? 10.0 : (sel == 1ULL ? 100.0 : (sel == 2ULL ? 1000.0 : 10000.0));
            double mag = raw / scale;
            v = neg ? -mag : mag;
        } else if (kind == 2ULL) {
            uint64_t bits = (neg ? (1ULL << 63) : 0ULL) | ((980ULL + ((h >> 52) % 41ULL)) << 52) | (h & 0x000FFFFFFFFFFFFFULL);
            memcpy(&v, &bits, 8);
        } else {
            uint64_t bits = (neg ? (1ULL << 63) : 0ULL) | ((1040ULL + ((h >> 52) % 51ULL)) << 52) | (h & 0x000FFFFFFFFFFFFFULL);
            memcpy(&v, &bits, 8);
        }
        ferro_rt_str_reset_empty(&buf);
        ferro_rt_push_f64_shortest(&buf, v);
        double parsed = 0.0;
        assert(ferro_rt_parse_f64(&buf, &parsed));
        uint64_t want_b, got_b;
        memcpy(&want_b, &v, 8);
        memcpy(&got_b, &parsed, 8);
        assert(want_b == got_b);
        acc = (acc ^ got_b) * 0x100000001b3ULL;
    }
    ferro_str_drop(&buf);
    assert(acc == 12830139582734319371ULL);
}

static void test_swar_varint_roundtrip(void) {
    struct { uint8_t *ptr; int64_t len; int64_t cap; } b = { NULL, 0, 0 };
    ferro_rt_vec_with_cap(&b, 1, 4096);
    uint64_t vals[140];
    size_t nv = 0;
    vals[nv++] = 0ULL;
    vals[nv++] = UINT64_MAX;
    for (unsigned sh = 0; sh < 64; sh++) {
        vals[nv++] = (1ULL << sh) - 1ULL;
        vals[nv++] = (1ULL << sh);
    }
    for (size_t i = 0; i < nv; i++) ferro_rt_pack_varint(&b, vals[i]);
    uint64_t at = 0;
    for (size_t i = 0; i < nv; i++) {
        uint64_t got = ferro_rt_unpack_varint(b.ptr, (uint64_t)b.len, &at);
        assert(got == vals[i]);
    }
    assert(at == (uint64_t)b.len);
    ferro_rt_vec_drop(&b, 1);
}

static void test_stage0_host_intrinsics(void) {
    char *fake_argv[] = { "ferro_rt_tests", "--flag", "val" };
    ferro_rt_init_args(3, fake_argv);
    assert(ferro_rt_env_argc() == 3ULL);
    FerroStr a1 = ferro_str_from_bytes(NULL, 0);
    ferro_rt_env_arg(&a1, 1);
    assert(ferro_str_len(&a1) == 6 && memcmp(ferro_str_data(&a1), "--flag", 6) == 0);
    FerroStr a_oob = ferro_str_from_bytes(NULL, 0);
    ferro_rt_env_arg(&a_oob, 99);
    assert(ferro_str_len(&a_oob) == 0);
    ferro_str_drop(&a1);
    ferro_str_drop(&a_oob);

    FerroStr env_name = ferro_str_from_static((const uint8_t *)"PATH", 4);
    FerroStr env_val = ferro_str_from_bytes(NULL, 0);
    ferro_rt_env_var(&env_val, &env_name);
    assert(ferro_str_len(&env_val) > 0);
    ferro_str_drop(&env_val);

    FerroStr missing_name = ferro_str_from_static((const uint8_t *)"FERRO_DEFINITELY_UNSET_987654", 29);
    FerroStr missing_val = ferro_str_from_bytes(NULL, 0);
    ferro_rt_env_var(&missing_val, &missing_name);
    assert(ferro_str_len(&missing_val) == 0);
    ferro_str_drop(&missing_val);

    FerroStr cwd = ferro_str_from_bytes(NULL, 0);
    ferro_rt_env_cwd(&cwd);
    assert(ferro_str_len(&cwd) > 0);
    ferro_str_drop(&cwd);

    FerroStr base = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_test", 21);
    FerroStr nested = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_test/a/b", 25);
    FerroStr f_b = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_test/b.txt", 27);
    FerroStr f_a = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_test/a.txt", 27);
    FerroStr content = ferro_str_from_static((const uint8_t *)"hello stage0", 12);

    assert(ferro_rt_fs_mkdir_all(&nested));
    assert(ferro_rt_fs_exists(&nested));
    assert(ferro_rt_fs_is_dir(&nested));
    assert(ferro_rt_fs_write_str(&f_b, &content));
    assert(ferro_rt_fs_write_str(&f_a, &content));
    assert(ferro_rt_fs_exists(&f_a));
    assert(!ferro_rt_fs_is_dir(&f_a));

    FerroStr read_back = ferro_str_from_bytes(NULL, 0);
    ferro_rt_fs_read_str(&read_back, &f_a);
    assert(ferro_str_eq(&read_back, &content));
    ferro_str_drop(&read_back);

    FerroStr listed = ferro_str_from_bytes(NULL, 0);
    ferro_rt_fs_list_dir(&listed, &base);
    FerroStr want_list = ferro_str_from_static((const uint8_t *)"a\na.txt\nb.txt", 13);
    assert(ferro_str_eq(&listed, &want_list));
    ferro_str_drop(&listed);

    assert(ferro_rt_fs_remove(&f_a));
    assert(ferro_rt_fs_remove(&f_b));
    assert(ferro_rt_fs_remove(&nested));
    FerroStr mid = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_test/a", 23);
    assert(ferro_rt_fs_remove(&mid));
    assert(ferro_rt_fs_remove(&base));
    assert(!ferro_rt_fs_exists(&base));

    FerroStr cmd_ok = ferro_str_from_static((const uint8_t *)"true", 4);
    FerroStr cmd_fail = ferro_str_from_static((const uint8_t *)"exit 7", 6);
    assert(ferro_rt_process_exec_sh(&cmd_ok) == 0);
    assert(ferro_rt_process_exec_sh(&cmd_fail) == 7);

    FerroStr cmd_echo = ferro_str_from_static((const uint8_t *)"printf 'abc'", 12);
    FerroStr cap = ferro_str_from_bytes(NULL, 0);
    ferro_rt_process_capture_sh(&cap, &cmd_echo);
    assert(ferro_str_len(&cap) == 3 && memcmp(ferro_str_data(&cap), "abc", 3) == 0);
    ferro_str_drop(&cap);

    FerroStr pb = ferro_str_from_bytes(NULL, 0);
    ferro_rt_str_push_byte(&pb, 'X');
    ferro_rt_str_push_byte(&pb, 'Y');
    assert(ferro_str_len(&pb) == 2 && memcmp(ferro_str_data(&pb), "XY", 2) == 0);
    for (int i = 0; i < 30; i++) ferro_rt_str_push_byte(&pb, 'Z');
    assert(ferro_str_len(&pb) == 32);
    ferro_str_drop(&pb);

    FerroStr bts = ferro_str_from_bytes(NULL, 0);
    ferro_rt_bytes_to_str(&bts, (const uint8_t *)"slice", 5);
    assert(ferro_str_len(&bts) == 5 && memcmp(ferro_str_data(&bts), "slice", 5) == 0);
    ferro_str_drop(&bts);

    // init_args consistency when argv is NULL
    ferro_rt_init_args(3, NULL);
    assert(ferro_rt_env_argc() == 0ULL);
    ferro_rt_init_args(3, fake_argv);
    assert(ferro_rt_env_argc() == 3ULL);

    // Embedded NUL bytes must fail cleanly instead of silently truncating
    FerroStr nul_env = ferro_str_from_static((const uint8_t *)"PATH\0IGNORED", 12);
    FerroStr nul_out = ferro_str_from_bytes(NULL, 0);
    ferro_rt_env_var(&nul_out, &nul_env);
    assert(ferro_str_len(&nul_out) == 0);
    ferro_str_drop(&nul_out);

    FerroStr nul_path = ferro_str_from_static((const uint8_t *)"/tmp\0/evil", 10);
    assert(!ferro_rt_fs_exists(&nul_path));
    assert(!ferro_rt_fs_is_dir(&nul_path));
    assert(!ferro_rt_fs_write_str(&nul_path, &content));
    assert(!ferro_rt_fs_mkdir_all(&nul_path));
    assert(!ferro_rt_fs_remove(&nul_path));
    FerroStr nul_read = ferro_str_from_bytes(NULL, 0);
    ferro_rt_fs_read_str(&nul_read, &nul_path);
    assert(ferro_str_len(&nul_read) == 0);
    ferro_str_drop(&nul_read);
    FerroStr nul_list = ferro_str_from_bytes(NULL, 0);
    ferro_rt_fs_list_dir(&nul_list, &nul_path);
    assert(ferro_str_len(&nul_list) == 0);
    ferro_str_drop(&nul_list);

    FerroStr nul_cmd = ferro_str_from_static((const uint8_t *)"true\0; exit 9", 13);
    assert(ferro_rt_process_exec_sh(&nul_cmd) == -1);
    FerroStr nul_cap = ferro_str_from_bytes(NULL, 0);
    ferro_rt_process_capture_sh(&nul_cap, &nul_cmd);
    assert(ferro_str_len(&nul_cap) == 0);
    ferro_str_drop(&nul_cap);

    // mkdir_all trailing slash, file-as-parent rejection, and list_dir on regular file
    FerroStr trail_dir = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_trail/x/y/", 27);
    FerroStr trail_y = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_trail/x/y", 26);
    FerroStr trail_x = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_trail/x", 24);
    FerroStr trail_root = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_trail", 22);
    FerroStr block_file = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_trail/blocker", 30);
    FerroStr blocked_sub = ferro_str_from_static((const uint8_t *)"/tmp/ferro_rt_s0_trail/blocker/sub", 34);
    assert(ferro_rt_fs_mkdir_all(&trail_dir));
    assert(ferro_rt_fs_is_dir(&trail_y));
    assert(ferro_rt_fs_write_str(&block_file, &content));
    assert(!ferro_rt_fs_mkdir_all(&blocked_sub));
    FerroStr file_list = ferro_str_from_bytes(NULL, 0);
    ferro_rt_fs_list_dir(&file_list, &block_file);
    assert(ferro_str_len(&file_list) == 0);
    ferro_str_drop(&file_list);
    assert(ferro_rt_fs_remove(&block_file));
    assert(ferro_rt_fs_remove(&trail_y));
    assert(ferro_rt_fs_remove(&trail_x));
    assert(ferro_rt_fs_remove(&trail_root));

    // capture_sh with nonzero exit and >8 KiB output
    FerroStr cmd_nz = ferro_str_from_static((const uint8_t *)"printf 'partial'; exit 3", 24);
    FerroStr cap_nz = ferro_str_from_bytes(NULL, 0);
    ferro_rt_process_capture_sh(&cap_nz, &cmd_nz);
    assert(ferro_str_len(&cap_nz) == 7 && memcmp(ferro_str_data(&cap_nz), "partial", 7) == 0);
    ferro_str_drop(&cap_nz);

    FerroStr cmd_big = ferro_str_from_static((const uint8_t *)"yes A | head -n 5000", 20);
    FerroStr cap_big = ferro_str_from_bytes(NULL, 0);
    ferro_rt_process_capture_sh(&cap_big, &cmd_big);
    assert(ferro_str_len(&cap_big) == 10000);
    ferro_str_drop(&cap_big);

    // str_push_byte on static literal (cap == 0) must promote cleanly
    FerroStr static_s = ferro_str_from_static((const uint8_t *)"hi", 2);
    ferro_rt_str_push_byte(&static_s, '!');
    assert(ferro_str_len(&static_s) == 3 && memcmp(ferro_str_data(&static_s), "hi!", 3) == 0);
    ferro_str_drop(&static_s);
}

int main(void) {
    ferro_rt_init();
    test_buf_guard_and_box_niche();
    test_arena_zero_heap_charge();
    test_sso_str_and_niches();
    test_scope_pool_and_cancellation();
    test_traps_and_telemetry();
    test_f64_shortest_roundtrip_100k_golden();
    test_swar_varint_roundtrip();
    test_stage0_host_intrinsics();
    ferro_pool_shutdown();
    printf("ferro_rt_tests: ALL PASSED (mimalloc=%d, peak_rss=%llu)\n",
           ferro_rt_using_mimalloc() ? 1 : 0,
           (unsigned long long)ferro_peak_rss_bytes());
    return 0;
}
