// Ferro Native Runtime PAL Header (C11, bit-compatible with Blood zero-GC layouts).
#ifndef FERRO_RT_H
#define FERRO_RT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define FERRO_CAP_LIMIT        (1ULL << 48)
#define FERRO_BUF_GUARD_BYTES  8U
#define FERRO_STR_SSO_MAX      23U
#define FERRO_STR_SSO_TAG      0x80U
#define FERRO_STR_CAP_BORROWED 0xB000000000000000ULL
#define FERRO_STR_NICHE_FIRST  0xC000000000000000ULL

typedef enum {
    FERRO_TRAP_OVERFLOW = 1,
    FERRO_TRAP_DIV_ZERO = 2,
    FERRO_TRAP_SHIFT_OOB = 3,
    FERRO_TRAP_BOUNDS = 4,
    FERRO_TRAP_UTF8 = 5,
    FERRO_TRAP_REQUIRES = 6,
    FERRO_TRAP_ENSURES = 7,
    FERRO_TRAP_ASSERT = 8,
    FERRO_TRAP_USE_AFTER_FREE = 18,
    FERRO_TRAP_DOUBLE_FREE = 19,
} FerroTrapCode;

typedef struct {
    uint8_t *ptr;
    int64_t len;
    int64_t cap;
} FerroStr;

_Static_assert(sizeof(FerroStr) == 24, "FerroStr must be exactly 24 bytes");

typedef struct {
    void *slab;
    size_t offset;
} FerroArenaMark;

typedef struct FerroScopeFrame FerroScopeFrame;
typedef void (*FerroJobFn)(void *env);
typedef void (*FerroTrapHook)(uint32_t code, const char *site);

struct FerroScopeFrame {
    FerroScopeFrame *parent;
    _Atomic uint32_t cancelled;
    _Atomic int64_t live;
};

void ferro_rt_init(void);
bool ferro_rt_using_mimalloc(void);
void *ferro_alloc(size_t size, size_t align);
void ferro_free(void *ptr, size_t size);
void *ferro_buf_alloc(size_t elem_size, size_t cap);
void *ferro_buf_realloc(void *ptr, size_t elem_size, size_t old_cap, size_t new_cap);
void ferro_buf_free(void *ptr, size_t elem_size, size_t cap);
void *ferro_box_alloc(size_t size, size_t align);
void ferro_box_free(void *ptr, size_t size);

void ferro_arena_enter(FerroArenaMark *mark);
void *ferro_arena_alloc(size_t size, size_t align);
void ferro_arena_leave(const FerroArenaMark *mark);

FerroStr ferro_str_from_bytes(const uint8_t *data, size_t len);
FerroStr ferro_str_from_static(const uint8_t *data, size_t len);
FerroStr ferro_str_view(const FerroStr *s);
FerroStr ferro_str_none_niche(void);
bool ferro_str_is_sso(const FerroStr *s);
bool ferro_str_is_niche(const FerroStr *s);
const uint8_t *ferro_str_data(const FerroStr *s);
size_t ferro_str_len(const FerroStr *s);
void ferro_str_push_bytes(FerroStr *s, const uint8_t *data, size_t len);
void ferro_str_push_u64(FerroStr *s, uint64_t val);
FerroStr ferro_str_clone(const FerroStr *s);
bool ferro_str_eq(const FerroStr *a, const FerroStr *b);
void ferro_str_drop(FerroStr *s);

void ferro_scope_enter(FerroScopeFrame *frame);
void ferro_scope_fork(FerroScopeFrame *frame, FerroJobFn fn, void *env);
void ferro_scope_cancel(FerroScopeFrame *frame);
bool ferro_scope_is_cancelled(const FerroScopeFrame *frame);
void ferro_scope_exit(FerroScopeFrame *frame);
void ferro_pool_shutdown(void);

void ferro_set_trap_hook(FerroTrapHook hook);
void ferro_trap(uint32_t code, const char *site);
uint64_t ferro_now_ns(void);
uint64_t ferro_peak_rss_bytes(void);
uint64_t ferro_heap_allocs(void);
uint64_t ferro_heap_bytes(void);
uint64_t ferro_buffer_copies(void);

void ferro_rt_write_stdout(const FerroStr *s);
void ferro_rt_str_concat(FerroStr *out, const FerroStr *a, const FerroStr *b);
void ferro_rt_str_push_str(FerroStr *dst, const FerroStr *rhs);
void ferro_rt_str_reset_empty(FerroStr *s);
uint8_t ferro_rt_str_byte(const FerroStr *s, uint64_t idx);
uint64_t ferro_rt_str_len(const FerroStr *s);
void ferro_rt_vec_grow(void *vec_slot, uint64_t elem_size);
void ferro_rt_vec_with_cap(void *vec_slot, uint64_t elem_size, uint64_t cap);
void ferro_rt_vec_drop(void *vec_slot, uint64_t elem_size);
void ferro_rt_vec_filled_zero(void *vec_slot, uint64_t elem_size, uint64_t n);
bool ferro_rt_parse_u64(const FerroStr *s, uint64_t *out);
void ferro_rt_sort_u64(uint64_t *data, uint64_t len);
bool ferro_rt_validate_utf8(const uint8_t *data, uint64_t len);
void ferro_rt_bytes_from_str(void *bytes_slot, const FerroStr *s);
void ferro_rt_push_f64_shortest(FerroStr *s, double val);
bool ferro_rt_parse_f64(const FerroStr *s, double *out);
void ferro_rt_read_file(void *bytes_slot, const FerroStr *path);
void ferro_rt_zstd_decompress(void *bytes_slot, const uint8_t *comp, uint64_t comp_len, uint64_t max_out);
void ferro_rt_pack_varint(void *bytes_slot, uint64_t x);
uint64_t ferro_rt_unpack_varint(const uint8_t *p, uint64_t len, uint64_t *at);
void ferro_rt_bytes_push_slice(void *bytes_slot, const uint8_t *src, uint64_t n);
uint64_t ferro_rt_str_hash_fast(const FerroStr *s);
void ferro_rt_str_join_into(void *bytes_slot, const FerroStr *parts, uint64_t nparts, const FerroStr *sep);
void ferro_rt_blake3(const uint8_t *data, uint64_t len, uint8_t out32[32]);
void ferro_rt_sha256(const uint8_t *data, uint64_t len, uint8_t out32[32]);

void ferro_rt_init_args(int argc, char **argv);
uint64_t ferro_rt_env_argc(void);
void ferro_rt_env_arg(FerroStr *out, uint64_t idx);
void ferro_rt_env_var(FerroStr *out, const FerroStr *name);
void ferro_rt_env_cwd(FerroStr *out);
void ferro_rt_write_stderr(const FerroStr *s);
bool ferro_rt_fs_exists(const FerroStr *path);
bool ferro_rt_fs_is_dir(const FerroStr *path);
void ferro_rt_fs_read_str(FerroStr *out, const FerroStr *path);
bool ferro_rt_fs_write_str(const FerroStr *path, const FerroStr *content);
bool ferro_rt_fs_mkdir_all(const FerroStr *path);
bool ferro_rt_fs_remove(const FerroStr *path);
void ferro_rt_fs_list_dir(FerroStr *out, const FerroStr *path);
int32_t ferro_rt_process_exec_sh(const FerroStr *cmd);
void ferro_rt_process_capture_sh(FerroStr *out, const FerroStr *cmd);
void ferro_rt_str_push_byte(FerroStr *dst, uint8_t b);
void ferro_rt_bytes_to_str(FerroStr *out, const uint8_t *ptr, uint64_t len);

#endif
