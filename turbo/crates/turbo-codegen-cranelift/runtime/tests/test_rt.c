/*
 * Minimal C-runtime test harness for turbo_rt.c.
 *
 * No external test framework. Each test is a numbered case that uses
 * assert() (from <assert.h>) and prints a one-line result. The runner
 * (tests.sh) compiles this file together with turbo_rt.c and runs it;
 * a non-zero exit (from a failed assertion or `exit(1)`) is a failure.
 *
 * The functions tested here are the *public* runtime symbols. Internal
 * helpers (e.g. `rt_url_is_http`) are file-static and intentionally
 * not exposed.
 *
 * NOTE: We compile turbo_rt.c with -DRT_TEST_BUILD so it won't try to
 * pull in `main` or anything else that conflicts with this file. (At
 * the time of writing turbo_rt.c does not define a main, so this is
 * just a forward-compat guard.)
 */

#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <signal.h>
#include <time.h>
#include <limits.h>
#include <unistd.h>
#include <sys/wait.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#ifdef TURBO_ALLOCATION_PROFILE
#include "../turbo_alloc_profile.h"
#endif

/* Forward declarations of the runtime functions we exercise. We don't
 * include turbo_rt.c via a header — the runtime intentionally has no
 * .h file (it is consumed via include_str! in the codegen crate). */
extern const char *rt_str_repeat(const char *s, long long count);
extern const char *rt_json_quote(const char *s);
extern const char *rt_json_get(const char *json, const char *key);
extern const char *rt_json_root(const char *json);
extern const char *rt_json_stringify(const char *key, const char *value);
extern const char *rt_request_body(const char *req);
extern const char *rt_str_concat(const char *a, const char *b);
extern const char *rt_str_concat_inplace(const char *a, const char *b);
extern const char *rt_str_replace(const char *s, const char *from, const char *to);
extern const char *rt_str_upper(const char *s);
extern void *rt_str_split(const char *s, const char *sep);
extern const char *rt_http_get(const char *url);
extern const char *rt_http_post(const char *url, const char *body);
extern void rt_arena_begin(void);
extern void rt_arena_end(void);
extern const char *rt_str_join(const char *arr_ptr, const char *sep);
extern const char *rt_f64_to_str(double n);
extern void *rt_array_alloc(long long len);
extern long long rt_array_len(const void *arr);
extern long long rt_array_get(const void *arr, long long index);
extern void *rt_array_push(void *arr, long long value);
extern void *rt_buffer_alloc(double length);
extern long long rt_buffer_get(const void *buffer, double index);
extern void *rt_buffer_set(void *buffer, double index, long long value);
extern void *rt_buffer_reserve(void *buffer, double capacity);
extern void *rt_buffer_push(void *buffer, long long value);
extern void *rt_buffer_unique_for_view(void *buffer);
extern void rt_release(void *data_ptr);
extern void rt_retain(void *data_ptr);
extern void *rt_struct_alloc(long long num_fields);
extern const char *rt_respond_typed(long long status, const char *content_type, const char *body);
extern long long rt_http_server(long long port);
extern void rt_http_route(long long server_id, const char *method, const char *path, const void *closure_record);
extern void rt_http_listen(long long server_id);
extern void *rt_hashmap_new(void);
extern void rt_hashmap_set(void *map, const char *key, const char *value);
extern const char *rt_hashmap_get(const void *map, const char *key);
extern void *rt_hashmap_set_int(void *map, const char *key, long long value);
/* SQLite shim (turbo_rt_sqlite.c, pulled into turbo_rt.c under
 * -DTURBO_WITH_SQLITE). Fallible functions return a Result object we inspect
 * with rt_result_tag / rt_result_value. */
extern void *rt_sqlite_open(const char *path);
extern void *rt_sqlite_exec(long long h, const char *sql);
extern void *rt_sqlite_prepare(long long h, const char *sql);
extern long long rt_sqlite_bind_int(long long stmt, long long idx, long long v);
extern long long rt_sqlite_bind_str(long long stmt, long long idx, const char *s);
extern long long rt_sqlite_bind_float(long long stmt, long long idx, double f);
extern long long rt_sqlite_step(long long stmt);
extern long long rt_sqlite_column_int(long long stmt, long long i);
extern const char *rt_sqlite_column_str(long long stmt, long long i);
extern double rt_sqlite_column_float(long long stmt, long long i);
extern long long rt_sqlite_column_count(long long stmt);
extern long long rt_sqlite_finalize(long long stmt);
extern const char *rt_sqlite_error(long long h);
extern long long rt_sqlite_close(long long h);
extern long long rt_result_tag(const void *res);
extern long long rt_result_value(const void *res);
extern long long rt_hashmap_get_int(const void *map, const char *key);
extern long long rt_hashmap_inc(void *map, const char *key, long long delta);
extern int rt_write_all(int fd, const char *buf, size_t len);
extern long long rt_http_config(const char *key, long long value);
extern void *rt_spawn_with_args(long long (*thunk)(void *), void *args_ptr,
                                long long ptr_mask, long long fn_mask, long long num_args);
extern long long rt_await_handle(void *handle_ptr);
/* Generic HashMap<K,V> descriptor-based core (Tier 1.2). */
extern void *rt_hashmap_new_typed(long long key_kind, long long val_is_rc,
                                  void *value_release_fn, void *value_retain_fn);
extern void rt_hashmap_gretain(void *map);
extern void rt_hashmap_grelease(void *map);
extern void rt_hashmap_gset(void *map, long long key, long long value);
extern void *rt_hashmap_gget(void *map, long long key);
extern char rt_hashmap_ghas(const void *map, long long key);
extern long long rt_hashmap_glen(const void *map);
extern void rt_hashmap_gremove(void *map, long long key);
extern void *rt_hashmap_gkeys(const void *map);
extern long long rt_option_tag(const void *opt);

/* Refcount of an rc-heap pointer (header sits 8 bytes below the data). */
#define RT_RC(p) (((const long long *)(p))[-1])

static int g_failures = 0;

static void check(const char *name, int ok) {
    if (ok) {
        printf("  [PASS] %s\n", name);
    } else {
        printf("  [FAIL] %s\n", name);
        g_failures++;
    }
}

static void release_str_array(void *arr) {
    if (!arr) return;
    long long len = rt_array_len(arr);
    for (long long i = 0; i < len; i++) {
        const char *part = (const char *)(size_t)rt_array_get(arr, i);
        rt_release((void *)part);
    }
    rt_release(arr);
}

static long long reserve_loopback_port(void) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return 0;

    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = 0;
    addr.sin_addr.s_addr = htonl(0x7f000001UL); /* 127.0.0.1 */

    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        close(fd);
        return 0;
    }

    socklen_t len = sizeof(addr);
    if (getsockname(fd, (struct sockaddr *)&addr, &len) != 0) {
        close(fd);
        return 0;
    }

    long long port = ntohs(addr.sin_port);
    close(fd);
    return port;
}

/* ── 1: rt_str_repeat overflow ─────────────────────────────────────── */
static void test_compact_buffer_arc_capacity(void) {
    void *original = rt_buffer_alloc(3);
    check("compact Buffer starts zeroed", rt_buffer_get(original, 0) == 0 && rt_buffer_get(original, 2) == 0);
    check("compact Buffer payload is byte-strided", ((unsigned char *)original)[8] == 0 && ((unsigned char *)original)[10] == 0);
    original = rt_buffer_set(original, 1, 255);
    check("compact Buffer writes one byte", ((unsigned char *)original)[9] == 255);
    void *reserved = rt_buffer_reserve(original, 64);
    rt_release(original);
    check("Buffer reserve does not change length", *(long long *)reserved == 3);
    void *appended = rt_buffer_push(reserved, 7);
    check("Buffer uses reserved capacity", appended == reserved && *(long long *)appended == 4);
    rt_retain(appended);
    void *private = rt_buffer_set(appended, 1, 42);
    check("Buffer COW preserves aliases and capacity", private != appended && rt_buffer_get(appended, 1) == 255 && rt_buffer_get(private, 1) == 42 && ((long long *)private)[-2] == 64);
    rt_release(appended);
    rt_release(appended);
    rt_release(private);

    void *owner = rt_buffer_alloc(4);
    check("mutable-view unique barrier reuses heap backing", rt_buffer_unique_for_view(owner) == owner);
    rt_retain(owner);
    void *unique = rt_buffer_unique_for_view(owner);
    check("mutable-view barrier borrows shared input", unique != owner && ((long long *)owner)[-1] == 2 && ((long long *)unique)[-1] == 1);
    ((unsigned char *)unique)[8] = 9;
    check("mutable-view writes preserve owning snapshot", rt_buffer_get(owner, 0) == 0 && rt_buffer_get(unique, 0) == 9);
    rt_release(owner);
    rt_release(owner);
    rt_release(unique);

    rt_arena_begin();
    void *arena_owner = rt_buffer_alloc(3);
    ((unsigned char *)arena_owner)[8] = 7;
    void *arena_unique = rt_buffer_unique_for_view(arena_owner);
    check("mutable-view barrier copies arena headers without pretending rc1", arena_unique != arena_owner && ((long long *)arena_unique)[-1] == LLONG_MAX - 1);
    ((unsigned char *)arena_unique)[8] = 11;
    check("fresh arena mutable backing remains independent", rt_buffer_get(arena_owner, 0) == 7 && rt_buffer_get(arena_unique, 0) == 11);
    rt_release(arena_owner);
    rt_release(arena_unique);
    rt_arena_end();
}

static void test_str_repeat_overflow(void) {
    /* 10-byte string * very large count would wrap size_t. The hardened
     * implementation must reject the overflow and return an empty string. */
    const char *s = "0123456789";
    const char *r = rt_str_repeat(s, (long long)((unsigned long long)-1 / 4));
    check("test_str_repeat_overflow returns empty on overflow",
          r != NULL && r[0] == '\0');
}

/* ── 2: rt_str_repeat normal case ──────────────────────────────────── */
static void test_str_repeat_normal(void) {
    const char *r = rt_str_repeat("ab", 3);
    check("test_str_repeat_normal == ababab",
          r != NULL && strcmp(r, "ababab") == 0);
}

/* ── 3: rt_str_repeat zero count ───────────────────────────────────── */
static void test_str_repeat_zero(void) {
    const char *r = rt_str_repeat("hello", 0);
    check("test_str_repeat_zero returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 4: rt_str_repeat negative count ───────────────────────────────── */
static void test_str_repeat_negative(void) {
    const char *r = rt_str_repeat("hello", -1);
    check("test_str_repeat_negative returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 5: http_get rejects file:// scheme ────────────────────────────── */
static void test_http_get_rejects_file_scheme(void) {
    const char *r = rt_http_get("file:///etc/hosts");
    check("test_http_get_rejects_file_scheme returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 6: http_get rejects flag-shaped URL ───────────────────────────── */
static void test_http_get_rejects_flag_injection(void) {
    const char *r = rt_http_get("--help");
    check("test_http_get_rejects_flag_injection returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 7: http_get rejects gopher:// ─────────────────────────────────── */
static void test_http_get_rejects_gopher(void) {
    const char *r = rt_http_get("gopher://example.com/");
    check("test_http_get_rejects_gopher returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 8: http_get rejects NULL ──────────────────────────────────────── */
static void test_http_get_rejects_null(void) {
    const char *r = rt_http_get(NULL);
    check("test_http_get_rejects_null returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 9: http_get rejects empty string ──────────────────────────────── */
static void test_http_get_rejects_empty(void) {
    const char *r = rt_http_get("");
    check("test_http_get_rejects_empty returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 10: http_post rejects file:// ─────────────────────────────────── */
static void test_http_post_rejects_file_scheme(void) {
    const char *r = rt_http_post("file:///tmp/x", "body");
    check("test_http_post_rejects_file_scheme returns empty",
          r != NULL && r[0] == '\0');
}

/* ── 11: rt_str_concat basic ───────────────────────────────────────── */
static void test_str_concat_basic(void) {
    const char *r = rt_str_concat("foo", "bar");
    check("test_str_concat_basic == foobar",
          r != NULL && strcmp(r, "foobar") == 0);
}

/* ── 12: arena reclaims allocations on rt_arena_end ────────────────── */
static void test_arena_reclaims_memory(void) {
    /* Run the same allocation pattern many times. Without an arena
     * this would steadily grow RSS (the v0.5.0 leak). With the arena,
     * each iteration's allocations are reclaimed at rt_arena_end and
     * memory should plateau quickly. We can't easily measure RSS from
     * inside the test process, so instead we sanity-check that:
     *  (a) the arena doesn't crash under repeated begin/end cycles,
     *  (b) the resulting strings are valid each iteration,
     *  (c) the arena hard cap kicks in instead of unbounded growth. */
    int iterations = 5000;
    int ok = 1;
    for (int i = 0; i < iterations; i++) {
        rt_arena_begin();
        /* Allocate ~3KB of strings inside the arena, similar to a
         * typical request handler producing JSON. */
        const char *a = rt_str_concat("hello, ", "world");
        const char *b = rt_str_repeat("xy", 64);
        const char *c = rt_str_concat(a, b);
        if (!a || !b || !c) { ok = 0; break; }
        if (strncmp(a, "hello, world", 12) != 0) { ok = 0; break; }
        if (strlen(b) != 128) { ok = 0; break; }
        rt_arena_end();
    }
    check("test_arena_reclaims_memory survives 5000 begin/end cycles", ok);
}

/* ── 13: arena tolerates nested begin (resets instead of stacking) ──── */
static void test_arena_nested_begin_resets(void) {
    rt_arena_begin();
    const char *a = rt_str_concat("first", "alloc");
    /* Stale a pointer; the inner begin should reset the arena. */
    rt_arena_begin();
    const char *b = rt_str_concat("second", "alloc");
    rt_arena_end();
    /* `a` is now reclaimed (don't dereference it). `b` is also gone
     * after the end above. */
    (void)a;
    check("test_arena_nested_begin_resets does not crash",
          b != NULL);
}

/* ── 14: rt_arena_end with no active arena is a safe no-op ─────────── */
static void test_arena_end_without_begin(void) {
    rt_arena_end();
    rt_arena_end();
    check("test_arena_end_without_begin is a no-op", 1);
}

/* ── rt_str_join helpers ───────────────────────────────────────────── */
/* Build a Turbo string array: raw allocation big enough for
 * [cap][refcount][len][ptr0][ptr1]…, returning the data pointer that
 * points at len (same ABI rt_array_alloc produces). We allocate
 * through rt_array_alloc so the shared header layout stays in sync. */
static void *make_str_array(const char **strs, long long count) {
    void *arr = rt_array_alloc(count);
    long long *slots = (long long *)arr;
    for (long long i = 0; i < count; i++) {
        slots[1 + i] = (long long)(size_t)strs[i];
    }
    return arr;
}

/* ── 15: rt_str_join on zero-element array ─────────────────────────── */
static void test_str_join_empty(void) {
    void *arr = rt_array_alloc(0);
    const char *r = rt_str_join((const char *)arr, ",");
    check("test_str_join_empty returns empty string",
          r != NULL && r[0] == '\0');
    rt_release(arr);
}

/* ── 16: rt_str_join on single element ─────────────────────────────── */
static void test_str_join_one(void) {
    const char *strs[] = {"solo"};
    void *arr = make_str_array(strs, 1);
    const char *r = rt_str_join((const char *)arr, ", ");
    check("test_str_join_one == 'solo'",
          r != NULL && strcmp(r, "solo") == 0);
    rt_release(arr);
}

/* ── 17: rt_str_join on many elements ──────────────────────────────── */
static void test_str_join_many(void) {
    const char *strs[] = {"a", "bb", "ccc", "dddd"};
    void *arr = make_str_array(strs, 4);
    const char *r = rt_str_join((const char *)arr, "-");
    check("test_str_join_many == 'a-bb-ccc-dddd'",
          r != NULL && strcmp(r, "a-bb-ccc-dddd") == 0);
    rt_release(arr);
}

/* ── 18: rt_str_join with NULL separator treats it as empty ────────── */
static void test_str_join_null_sep(void) {
    const char *strs[] = {"hello", "world"};
    void *arr = make_str_array(strs, 2);
    const char *r = rt_str_join((const char *)arr, NULL);
    check("test_str_join_null_sep == 'helloworld'",
          r != NULL && strcmp(r, "helloworld") == 0);
    rt_release(arr);
}

/* ── 19: canonical float formatting ───────────────────────────────── */
static void test_f64_to_str_canonical_edges(void) {
    check("test_f64_to_str_canonical_pi",
          strcmp(rt_f64_to_str(3.14159 * 5.0 * 5.0), "78.53975") == 0);
    check("test_f64_to_str_canonical_decimal_noise",
          strcmp(rt_f64_to_str(0.1 + 0.2), "0.3") == 0);
    check("test_f64_to_str_canonical_negative_zero",
          strcmp(rt_f64_to_str(-0.0), "0.0") == 0);
    check("test_f64_to_str_canonical_repeating",
          strcmp(rt_f64_to_str(1.0 / 3.0), "0.333333333333333") == 0);
}

/* ── 20: rt_array_push on an empty array grows correctly ───────────── */
static void test_array_push_empty(void) {
    void *arr = rt_array_alloc(0);
    arr = rt_array_push(arr, 42);
    int ok = (rt_array_len(arr) == 1 && rt_array_get(arr, 0) == 42);
    check("test_array_push_empty [42]", ok);
    rt_release(arr);
}

/* ── 20: rt_array_push 1000 times stays fast (amortised O(1)) ─────────
 * We can't portably measure wall time here, so we assert correctness
 * and rely on the unit test completing in well under a second. With
 * the old O(n) per push, 1000 pushes cost ~500k element copies; with
 * capacity doubling it costs ~2000. Either finishes quickly in CI,
 * but only the new path keeps the allocation count logarithmic. */
static void test_array_push_1000(void) {
    void *arr = rt_array_alloc(0);
    int ok = 1;
    for (long long i = 0; i < 1000; i++) {
        arr = rt_array_push(arr, i * 7);
    }
    if (rt_array_len(arr) != 1000) ok = 0;
    for (long long i = 0; i < 1000 && ok; i++) {
        if (rt_array_get(arr, i) != i * 7) ok = 0;
    }
    check("test_array_push_1000 keeps every element", ok);
    rt_release(arr);
}

/* ── 21: rt_array_push reuses the buffer when cap > len and rc == 1 ──
 * This is a behavioural test for the amortised-O(1) path. The second
 * push after the first growth must not move the data pointer. */
static void test_array_push_reuses_buffer(void) {
    void *arr = rt_array_alloc(0);
    /* First push allocates an initial capacity > 1. */
    arr = rt_array_push(arr, 10);
    void *after_first = arr;
    /* The next two pushes should fit in the spare capacity. */
    arr = rt_array_push(arr, 20);
    int second_reused = (arr == after_first);
    arr = rt_array_push(arr, 30);
    int third_reused = (arr == after_first);
    check("test_array_push_reuses_buffer keeps the pointer on growth",
          second_reused && third_reused &&
          rt_array_len(arr) == 3 &&
          rt_array_get(arr, 0) == 10 &&
          rt_array_get(arr, 1) == 20 &&
          rt_array_get(arr, 2) == 30);
    rt_release(arr);
}

/* ── 22: rt_array_push overflow guard aborts cleanly ──────────────────
 * We can't actually allocate a 2e18-element array, but we can spawn a
 * child process, forge an array header claiming it already has
 * (SIZE_MAX / 8) elements, and observe that the next push exits with
 * the expected error message. The forged header lives on the stack in
 * the child; the child never reaches the allocation call because the
 * overflow check fires first. */
static void test_array_push_overflow_guard(void) {
    int pipefd[2];
    if (pipe(pipefd) != 0) {
        check("test_array_push_overflow_guard pipe", 0);
        return;
    }
    /* Flush stdio before fork so both processes don't later re-emit
     * buffered output. The guard calls exit(1) which flushes libc
     * buffers — if we leave the parent's test log queued, the child
     * would print it again. */
    fflush(stdout);
    fflush(stderr);
    pid_t pid = fork();
    if (pid < 0) {
        check("test_array_push_overflow_guard fork", 0);
        close(pipefd[0]); close(pipefd[1]);
        return;
    }
    if (pid == 0) {
        /* Child: redirect stderr into the pipe, forge an oversized len. */
        close(pipefd[0]);
        dup2(pipefd[1], 2);
        close(pipefd[1]);

        /* Header layout mirrors rt_rc_alloc: [cap][refcount][len][...]
         * We only need len to be large enough that new_len = len + 1
         * trips the overflow guard. SIZE_MAX / 8 comfortably does. */
        static long long fake[4];
        fake[0] = 0;                   /* cap */
        fake[1] = 1;                   /* refcount */
        fake[2] = (long long)(SIZE_MAX / 8); /* len — triggers guard on +1 */
        fake[3] = 0;                   /* one element slot (never read) */
        void *data_ptr = &fake[2];
        (void)rt_array_push(data_ptr, 999);
        /* The guard calls exit(1); reaching here is a test failure. */
        _exit(0);
    }
    /* Parent: read child's stderr, wait, check. */
    close(pipefd[1]);
    char buf[256];
    ssize_t n = read(pipefd[0], buf, sizeof(buf) - 1);
    close(pipefd[0]);
    if (n < 0) n = 0;
    buf[n] = '\0';
    int status = 0;
    waitpid(pid, &status, 0);
    int exited_with_one =
        WIFEXITED(status) && WEXITSTATUS(status) == 1;
    int said_overflow = strstr(buf, "array push size overflow") != NULL;
    check("test_array_push_overflow_guard aborts with runtime error",
          exited_with_one && said_overflow);
}

/* ── 23: turbo_calloc overflow aborts cleanly ─────────────────────────
 * We forge a call with SIZE_MAX-sized arguments that would overflow
 * the count * size multiplication. The hardened turbo_calloc must
 * abort() rather than silently wrapping and under-allocating.
 *
 * We test this in a child process because the expected behaviour is
 * abort() (SIGABRT). */
static void test_turbo_calloc_overflow(void) {
    fflush(stdout);
    fflush(stderr);
    pid_t pid = fork();
    if (pid < 0) {
        check("test_turbo_calloc_overflow fork", 0);
        return;
    }
    if (pid == 0) {
        /* Child: call rt_struct_alloc which routes through turbo_calloc
         * via rt_rc_alloc. Pass a field count large enough that
         * num_fields * 8 overflows size_t. */
        (void)rt_struct_alloc((long long)(SIZE_MAX / 4));
        /* If we reach here, the overflow was not caught. */
        _exit(0);
    }
    int status = 0;
    waitpid(pid, &status, 0);
    /* The child should have been killed by SIGABRT or exited non-zero. */
    int died = WIFSIGNALED(status) ||
               (WIFEXITED(status) && WEXITSTATUS(status) != 0);
    check("test_turbo_calloc_overflow aborts on overflow", died);
}

/* ── 24: rt_struct_alloc negative num_fields aborts ──────────────────── */
static void test_struct_alloc_negative(void) {
    int pipefd[2];
    if (pipe(pipefd) != 0) {
        check("test_struct_alloc_negative pipe", 0);
        return;
    }
    fflush(stdout);
    fflush(stderr);
    pid_t pid = fork();
    if (pid < 0) {
        check("test_struct_alloc_negative fork", 0);
        close(pipefd[0]); close(pipefd[1]);
        return;
    }
    if (pid == 0) {
        close(pipefd[0]);
        dup2(pipefd[1], 2);
        close(pipefd[1]);
        (void)rt_struct_alloc(-1);
        _exit(0);
    }
    close(pipefd[1]);
    char buf[256];
    ssize_t n = read(pipefd[0], buf, sizeof(buf) - 1);
    close(pipefd[0]);
    if (n < 0) n = 0;
    buf[n] = '\0';
    int status = 0;
    waitpid(pid, &status, 0);
    int died = WIFSIGNALED(status) ||
               (WIFEXITED(status) && WEXITSTATUS(status) != 0);
    int said_negative = strstr(buf, "negative num_fields") != NULL;
    check("test_struct_alloc_negative aborts with message",
          died && said_negative);
}

/* ── 25: turbo_strdup basic correctness ──────────────────────────────── */
static void test_turbo_strdup_basic(void) {
    /* Exercise turbo_strdup indirectly through rt_str_concat, which
     * allocates through turbo_alloc, and through rt_respond_typed
     * which builds a string via turbo_alloc. We can also test via
     * arena: allocations inside an arena survive until rt_arena_end. */
    rt_arena_begin();
    const char *a = rt_str_concat("hello", " world");
    int ok = (a != NULL && strcmp(a, "hello world") == 0);
    /* Also exercise the env_get path which uses turbo_strdup internally;
     * we just verify it doesn't crash. */
    rt_arena_end();
    check("test_turbo_strdup_basic via arena concat", ok);
}

/* ── 26: turbo_free on both arena and malloc pointers ────────────────── */
static void test_turbo_free_mixed(void) {
    /* Outside arena: allocate via rt_array_alloc (which uses turbo_calloc
     * -> malloc path), then release. Should not crash. */
    void *arr = rt_array_alloc(3);
    rt_release(arr); /* Uses free() internally on the malloc-backed ptr */

    /* Inside arena: allocations should survive until rt_arena_end,
     * and rt_release should be a no-op. */
    rt_arena_begin();
    void *arr2 = rt_array_alloc(5);
    rt_release(arr2); /* Should be a no-op (arena-backed) */
    /* Verify we can still read the array (arena didn't free it) */
    int ok = (rt_array_len(arr2) == 5);
    rt_arena_end();
    check("test_turbo_free_mixed no crash on mixed paths", ok);
}

/* ── 27: header injection sanitized in rt_respond_typed ──────────────── */
static void test_header_injection_sanitized(void) {
    /* content_type with \r\n should be replaced with "text/plain" */
    const char *resp = rt_respond_typed(200, "text/html\r\nX-Injected: evil", "body");
    /* The response format is "STATUS\x1fCONTENT_TYPE\x1fBODY".
     * If sanitization worked, content_type should be "text/plain". */
    int ok = 0;
    if (resp) {
        /* Find first separator */
        const char *sep1 = strchr(resp, '\x1f');
        if (sep1) {
            const char *sep2 = strchr(sep1 + 1, '\x1f');
            if (sep2) {
                size_t ct_len = (size_t)(sep2 - (sep1 + 1));
                ok = (ct_len == 10 && strncmp(sep1 + 1, "text/plain", 10) == 0);
            }
        }
    }
    check("test_header_injection_sanitized replaces evil content_type", ok);
}

static const char *typed_cors_test_handler(const void *env, const char *req) {
    (void)env;
    (void)req;
    return rt_respond_typed(201, "application/json", "{\"ok\":true}");
}

/* ── 28: typed HTTP responses do not add wildcard CORS by default ───── */
static void test_typed_http_response_no_default_cors(void) {
    long long port = reserve_loopback_port();
    if (port <= 0) {
        port = 49152 + ((long long)getpid() % 16000);
    }
    fflush(stdout);
    fflush(stderr);
    pid_t pid = fork();
    if (pid < 0) {
        check("test_typed_http_response_no_default_cors fork", 0);
        return;
    }
    if (pid == 0) {
        long long server = rt_http_server(port);
        void **handler_record = (void **)rt_struct_alloc(3);
        handler_record[0] = (void *)typed_cors_test_handler;
        handler_record[1] = NULL;
        handler_record[2] = NULL;
        rt_http_route(server, "GET", "/typed", handler_record);
        rt_release(handler_record);
        rt_http_listen(server);
        _exit(0);
    }

    int fd = -1;
    for (int attempt = 0; attempt < 100; attempt++) {
        fd = socket(AF_INET, SOCK_STREAM, 0);
        if (fd < 0) break;
        struct sockaddr_in addr;
        memset(&addr, 0, sizeof(addr));
        addr.sin_family = AF_INET;
        addr.sin_port = htons((unsigned short)port);
        addr.sin_addr.s_addr = htonl(0x7f000001UL); /* 127.0.0.1 */
        if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0) {
            break;
        }
        close(fd);
        fd = -1;
        struct timespec ts = {0, 10 * 1000 * 1000};
        nanosleep(&ts, NULL);
    }

    int ok = 0;
    if (fd >= 0) {
        const char *request =
            "GET /typed HTTP/1.1\r\n"
            "Host: localhost\r\n"
            "Connection: close\r\n\r\n";
        write(fd, request, strlen(request));
        shutdown(fd, SHUT_WR);
        char buf[4096];
        size_t used = 0;
        while (used < sizeof(buf) - 1) {
            ssize_t n = read(fd, buf + used, sizeof(buf) - 1 - used);
            if (n <= 0) break;
            used += (size_t)n;
        }
        buf[used] = '\0';
        ok = strstr(buf, "HTTP/1.1 201 OK\r\n") != NULL &&
             strstr(buf, "Content-Type: application/json\r\n") != NULL &&
             strstr(buf, "Access-Control-Allow-Origin") == NULL &&
             strstr(buf, "{\"ok\":true}") != NULL;
        close(fd);
    }

    if (fd < 0) {
        int status = 0;
        pid_t done = waitpid(pid, &status, WNOHANG);
        if (done == pid) {
            check("test_typed_http_response_no_default_cors skipped when bind is unavailable", 1);
            return;
        }
    }

    kill(pid, SIGTERM);
    waitpid(pid, NULL, 0);
    check("test_typed_http_response_no_default_cors omits wildcard CORS", ok);
}

/* ── BL-25 A2: stateful-server hashmap survives the per-request arena ──
 *
 * Regression for the use-after-free where a hashmap created at startup
 * (server state, no arena active) was mutated inside a request handler
 * (arena active): its keys/values were strdup'd into the per-request bump
 * arena, so rt_arena_end() freed them and the next request read dangling
 * pointers. This reproduces the exact HTTP-server lifecycle — create the map
 * outside any arena, then for each "request" begin an arena, mutate + read
 * the persistent map, and end the arena — and asserts the counter accumulates
 * correctly across requests. Before the fix this fails (corrupt counts) or
 * traps under AddressSanitizer; after it, the persistent map's storage is
 * malloc-backed and survives. */
static void test_hashmap_persists_across_request_arenas(void) {
    void *state = rt_hashmap_new(); /* created at startup: no arena active */
    int ok = 1;
    const int requests = 64;
    for (int i = 1; i <= requests; i++) {
        rt_arena_begin();                      /* per-request arena installed */
        /* hashmap_inc is the hot counter path: new key strdup'd on first hit */
        long long n = rt_hashmap_inc(state, "hits", 1);
        long long readback = rt_hashmap_get_int(state, "hits");
        /* set_int + get on a second persistent key exercise key + string
         * value storage as well, all mutated while the arena is live. */
        rt_hashmap_set_int(state, "last", n);
        const char *via_str = rt_hashmap_get(state, "last"); /* arena copy */
        long long last = via_str ? strtoll(via_str, NULL, 10) : -1;
        rt_arena_end();                        /* frees arena; map must survive */
        if (n != i || readback != i || last != i) {
            ok = 0;
        }
    }
    /* Final read happens with no arena active, after 64 arena teardowns. */
    ok = ok && rt_hashmap_get_int(state, "hits") == requests;
    check("test_hashmap_persists_across_request_arenas counts correctly", ok);
}

/* A map created and dropped *inside* one request's arena must not require
 * malloc bookkeeping — its storage rides the arena and is reclaimed at
 * rt_arena_end. This guards the request-local branch of the BL-25 A2 fix:
 * the value is observable within the request, and tearing the arena down
 * does not crash. */
static void test_hashmap_request_local_in_arena(void) {
    int ok = 1;
    for (int i = 0; i < 256; i++) {
        rt_arena_begin();
        void *local = rt_hashmap_new(); /* created with arena active */
        rt_hashmap_set(local, "k", "v");
        const char *got = rt_hashmap_get(local, "k");
        if (!got || strcmp(got, "v") != 0) {
            ok = 0;
        }
        rt_arena_end();
    }
    check("test_hashmap_request_local_in_arena reclaims via arena", ok);
}

/* ── 31: string ARC allocation sites release under ASan ───────────────── */
static void test_string_arc_loop_releases(void) {
    int ok = 1;
    for (int i = 0; i < 20000; i++) {
        const char *s = rt_str_concat("seed", "x");
        const char *replaced = rt_str_replace(s, "x", "y");
        const char *upper = rt_str_upper(replaced);
        void *parts = rt_str_split(upper, "Y");

        ok = ok && s && replaced && upper && parts;
        ok = ok && strcmp(s, "seedx") == 0;
        ok = ok && strcmp(replaced, "seedy") == 0;
        ok = ok && strcmp(upper, "SEEDY") == 0;
        ok = ok && rt_array_len(parts) == 2;

        rt_release((void *)s);
        rt_release((void *)replaced);
        rt_release((void *)upper);
        release_str_array(parts);
        if (!ok) break;
    }
    check("test_string_arc_loop_releases concat/split/replace/upper", ok);
}

/* ── 32: alias remains valid after reassignment-style concat ───────────── */
static void test_string_arc_alias_then_reassign(void) {
    const char *s = rt_str_concat("ab", "");
    rt_retain((void *)s);
    const char *alias = s;
    const char *new_s = rt_str_concat_inplace(s, "x");
    rt_release((void *)s);

    int ok = strcmp(alias, "ab") == 0 && strcmp(new_s, "abx") == 0;
    rt_release((void *)alias);
    rt_release((void *)new_s);
    check("test_string_arc_alias_then_reassign keeps alias stable", ok);
}

/* ── 33: header-backed literals with immortal refcount are no-op retained ─ */
static void test_string_arc_literal_never_freed(void) {
    static struct {
        long long cap;
        long long refcount;
        char data[8];
    } literal = {0, LLONG_MAX, "literal"};

    rt_retain(literal.data);
    rt_release(literal.data);
    rt_release(literal.data);

    check("test_string_arc_literal_never_freed survives release",
          strcmp(literal.data, "literal") == 0 && literal.refcount == LLONG_MAX);
}

static const char *string_arc_returned_value(void) {
    return rt_str_concat("esc", "ape");
}

/* ── 34: returned strings escape callee scope and can be released by caller ─ */
static void test_string_arc_return_escape(void) {
    const char *s = string_arc_returned_value();
    int ok = s && strcmp(s, "escape") == 0;
    rt_release((void *)s);
    check("test_string_arc_return_escape caller owns returned string", ok);
}

/* ── 35: string slots in array/struct-shaped storage can own references ─── */
static void test_string_arc_array_struct_slots(void) {
    const char *array_s = rt_str_concat("array", "-value");
    void *arr = rt_array_alloc(1);
    rt_retain((void *)array_s);
    ((long long *)arr)[1] = (long long)(size_t)array_s;
    rt_release((void *)array_s);
    const char *from_arr = (const char *)(size_t)rt_array_get(arr, 0);
    int ok = from_arr && strcmp(from_arr, "array-value") == 0;
    rt_release((void *)from_arr);
    rt_release(arr);

    const char *struct_s = rt_str_concat("struct", "-value");
    void *st = rt_struct_alloc(1);
    rt_retain((void *)struct_s);
    ((long long *)st)[0] = (long long)(size_t)struct_s;
    rt_release((void *)struct_s);
    const char *from_struct = (const char *)(size_t)((long long *)st)[0];
    ok = ok && from_struct && strcmp(from_struct, "struct-value") == 0;
    rt_release((void *)from_struct);
    rt_release(st);

    check("test_string_arc_array_struct_slots keep stored strings alive", ok);
}

/* ── 36: arena-backed ARC ops are sentinel no-ops inside the window ────── */
static void test_arena_arc_sentinel_noop_in_window(void) {
    rt_arena_begin();
    const char *arena_s = rt_str_concat("arena", "-value");
    long long *rc = (long long *)((char *)arena_s - 8);
    long long rc_before = *rc;
    /* retain/release must leave the RT_RC_ARENA sentinel untouched and
     * must not free arena memory. */
    rt_retain((void *)arena_s);
    rt_release((void *)arena_s);
    long long rc_after = *rc;
    int ok = arena_s && strcmp(arena_s, "arena-value") == 0
        && rc_before == (LLONG_MAX - 1)
        && rc_after == rc_before;
    rt_arena_end();
    /* INVARIANT (documented in turbo_rt.c): arena pointers must never be
     * retained or released after rt_arena_end() — the memory is gone.
     * Every persistent escape route copies, so no post-end release exists. */
    check("test_arena_arc_sentinel_noop_in_window", ok);
}

/* ── 37: heap ARC releases still run while an arena is active ──────────── */
static void test_heap_arc_release_during_active_arena_decrements(void) {
    const char *heap_s = rt_str_concat("heap", "-value");
    rt_retain((void *)heap_s);
    long long *rc = (long long *)((char *)heap_s - 8);

    rt_arena_begin();
    rt_release((void *)heap_s);
    long long rc_during_arena = *rc;
    rt_arena_end();

    int ok = heap_s && strcmp(heap_s, "heap-value") == 0 && rc_during_arena == 1;
    rt_release((void *)heap_s);
    check("test_heap_arc_release_during_active_arena_decrements", ok);
}

/* ── 38: rt_write_all completes a small write and reports EPIPE ─────────
 *
 * Guards the partial-write robustness on the response path. A small write to
 * a pipe with a live reader must fully succeed (returns 0) and deliver the
 * exact bytes. A write to a pipe whose read end is closed must return -1
 * (EPIPE) rather than blocking or crashing — the server uses this to tear a
 * dead connection down instead of looping on a broken socket. */
static void test_write_all_partial_and_epipe(void) {
    int ok = 1;

    int fds[2];
    if (pipe(fds) != 0) {
        check("test_write_all_partial_and_epipe pipe", 0);
        return;
    }
    const char *msg = "hello world";
    int r1 = rt_write_all(fds[1], msg, strlen(msg));
    char buf[32] = {0};
    ssize_t n = read(fds[0], buf, sizeof(buf) - 1);
    ok = ok && r1 == 0 && n == (ssize_t)strlen(msg) && strcmp(buf, msg) == 0;
    close(fds[0]);
    close(fds[1]);

    /* EPIPE path: close the read end, then write. SIGPIPE must be ignored so
     * the write returns -1 (EPIPE) instead of killing the process. */
    signal(SIGPIPE, SIG_IGN);
    int fds2[2];
    if (pipe(fds2) != 0) {
        check("test_write_all_partial_and_epipe pipe2", 0);
        return;
    }
    close(fds2[0]);
    int r2 = rt_write_all(fds2[1], msg, strlen(msg));
    ok = ok && r2 == -1;
    close(fds2[1]);

    check("test_write_all_partial_and_epipe", ok);
}

/* Spawn thunk that reads the string argument at slot 1 and returns a simple
 * additive checksum of its bytes, so the caller can verify the bytes are
 * intact after the request arena has been torn down. */
static long long spawn_read_str_thunk(void *args_ptr) {
    long long *slots = (long long *)args_ptr;
    const char *s = (const char *)(size_t)slots[1];
    if (!s) return -1;
    long long sum = 0;
    for (const char *p = s; *p; p++) sum += (unsigned char)*p;
    return sum;
}

/* ── 39: rt_spawn_with_args deep-copies arena-backed string args (issue #56) ─
 *
 * Reproduces the dangling-pointer hazard: build a request-arena string and a
 * spawn args struct (both RT_RC_ARENA), spawn a thread that reads the string,
 * then end the arena BEFORE joining. The fix deep-copies the string (and the
 * args struct) into malloc'd storage synchronously inside rt_spawn_with_args,
 * so the thread reads intact bytes. Without the fix the thread would read
 * freed arena memory — an ASan use-after-free / wrong checksum. */
static void test_spawn_copies_arena_string(void) {
    rt_arena_begin();
    const char *s = rt_str_concat("request-", "payload"); /* RT_RC_ARENA string */
    long long expected = 0;
    for (const char *p = s; *p; p++) expected += (unsigned char)*p;

    void *args = rt_struct_alloc(2); /* [fn_ptr, str] — arena-backed */
    ((long long *)args)[0] = (long long)(size_t)spawn_read_str_thunk;
    ((long long *)args)[1] = (long long)(size_t)s;

    /* ptr_mask bit 0 marks arg slot 0 as a string; num_args = 1. */
    void *h = rt_spawn_with_args(spawn_read_str_thunk, args, 1, 0, 1);

    /* Tear down the request arena — the deep-copy already happened
     * synchronously inside rt_spawn_with_args, so the thread is safe. */
    rt_arena_end();

    long long got = rt_await_handle(h);
    check("test_spawn_copies_arena_string reads intact string after arena end",
          got == expected);
}

static void test_spawn_masks_ignore_args_past_i64_width(void) {
    size_t slots = 66; /* [fn_ptr, 65 args] */
    long long *args = (long long *)calloc(slots, sizeof(long long));
    assert(args);
    args[0] = (long long)(size_t)spawn_read_str_thunk;

    void *h = rt_spawn_with_args(spawn_read_str_thunk, args, -1, -1, 65);
    long long got = rt_await_handle(h);
    free(args);

    check("test_spawn_masks_ignore_args_past_i64_width no overshift", got == -1);
}

/* ── 40: rt_http_config validates keys and values ───────────────────────── */
static void test_http_config_validation(void) {
    int ok = 1;
    ok = ok && rt_http_config("max_body_bytes", 1024) == 1;
    ok = ok && rt_http_config("bogus_key", 5) == 0;         /* unknown key */
    ok = ok && rt_http_config("max_body_bytes", 0) == 0;    /* value < 1 */
    ok = ok && rt_http_config("max_body_bytes", -1) == 0;   /* negative */
    ok = ok && rt_http_config(NULL, 5) == 0;                /* null key */
    ok = ok && rt_http_config("max_header_bytes", 100) == 0; /* below 256 min */
    ok = ok && rt_http_config("max_header_bytes", 8192) == 1;
    ok = ok && rt_http_config("max_connections", 128) == 1;
    ok = ok && rt_http_config("read_timeout_ms", 5000) == 1;
    ok = ok && rt_http_config("write_timeout_ms", 5000) == 1;
    ok = ok && rt_http_config("keepalive_max_requests", 50) == 1;
    ok = ok && rt_http_config("idle_timeout_ms", 3000) == 1;
    check("test_http_config_validation accepts valid, rejects bad", ok);
}

/* ── Generic HashMap<K,V> (Tier 1.2): value retain/release discipline ── */
static void test_hashmap_generic_value_refcounts(void) {
    void *m = rt_hashmap_new_typed(1, 1, NULL, NULL); /* int keys, rc-heap values */
    const char *a = rt_str_concat("val", "-a"); /* fresh rc string, rc 1 */
    long long base_a = RT_RC(a);
    rt_hashmap_gset(m, 7, (long long)a); /* map retains -> base_a + 1 */
    int ok = RT_RC(a) == base_a + 1;
    ok = ok && rt_hashmap_ghas(m, 7) == 1 && rt_hashmap_glen(m) == 1;

    /* Overwrite releases the previous value and retains the new one. */
    const char *b = rt_str_concat("val", "-b");
    long long base_b = RT_RC(b);
    rt_hashmap_gset(m, 7, (long long)b);
    ok = ok && RT_RC(a) == base_a;     /* a released by the map */
    ok = ok && RT_RC(b) == base_b + 1; /* b retained by the map */
    ok = ok && rt_hashmap_glen(m) == 1;

    /* Remove releases the stored value. */
    rt_hashmap_gremove(m, 7);
    ok = ok && RT_RC(b) == base_b && rt_hashmap_glen(m) == 0
        && rt_hashmap_ghas(m, 7) == 0;

    rt_release((void *)a);
    rt_release((void *)b);
    rt_hashmap_grelease(m);
    check("test_hashmap_generic_value_refcounts set/overwrite/remove retain-release",
          ok);
}

static void test_hashmap_generic_resize_and_drop(void) {
    void *m = rt_hashmap_new_typed(1, 1, NULL, NULL); /* int keys, rc-heap values */
    enum { N = 100 };
    const char *vals[N];
    int ok = 1;
    for (int i = 0; i < N; i++) {
        char vbuf[16];
        snprintf(vbuf, sizeof(vbuf), "v%d", i);
        const char *v = rt_str_concat("k", vbuf); /* fresh rc string, rc 1 */
        vals[i] = v;
        rt_hashmap_gset(m, i, (long long)v); /* retained through resizes -> rc 2 */
    }
    ok = ok && rt_hashmap_glen(m) == N;
    for (int i = 0; i < N; i++) {
        ok = ok && rt_hashmap_ghas(m, i) == 1 && RT_RC(vals[i]) == 2;
    }
    /* Removing every key releases each stored value back to the caller's ref. */
    for (int i = 0; i < N; i++) {
        rt_hashmap_gremove(m, i);
    }
    ok = ok && rt_hashmap_glen(m) == 0;
    for (int i = 0; i < N; i++) {
        ok = ok && RT_RC(vals[i]) == 1;
        rt_release((void *)vals[i]); /* frees, ASan verifies no double-free */
    }
    rt_hashmap_grelease(m);
    check("test_hashmap_generic_resize_and_drop retains through resize, frees on remove",
          ok);
}

static void test_hashmap_generic_str_keys_get(void) {
    void *m = rt_hashmap_new_typed(0, 0, NULL, NULL); /* str keys, non-rc int values */
    rt_hashmap_gset(m, (long long)"alpha", 11);
    rt_hashmap_gset(m, (long long)"beta", 22);
    rt_hashmap_gset(m, (long long)"alpha", 111); /* overwrite */

    void *hit = rt_hashmap_gget(m, (long long)"alpha");
    void *miss = rt_hashmap_gget(m, (long long)"gamma");
    int ok = rt_option_tag(hit) == 1 && ((const long long *)hit)[1] == 111;
    ok = ok && rt_option_tag(miss) == 0;
    ok = ok && rt_hashmap_ghas(m, (long long)"beta") == 1;
    ok = ok && rt_hashmap_ghas(m, (long long)"zeta") == 0;
    ok = ok && rt_hashmap_glen(m) == 2;

    void *keys = rt_hashmap_gkeys(m); /* sorted [str] */
    long long klen = ((const long long *)keys)[0];
    ok = ok && klen == 2;

    rt_release(hit);
    rt_release(miss);
    rt_release(keys);
    rt_hashmap_grelease(m);
    check("test_hashmap_generic_str_keys_get get/has/keys/overwrite with string keys",
          ok);
}

static int g_hashmap_release_thunk_calls = 0;

static void release_struct_with_child(void *value) {
    if (!value) return;
    long long *fields = (long long *)value;
    rt_release((void *)(size_t)fields[0]);
    rt_release(value);
    g_hashmap_release_thunk_calls++;
}

static void *make_child_struct(const char *prefix, const char *suffix) {
    long long *s = (long long *)rt_struct_alloc(1);
    s[0] = (long long)(size_t)rt_str_concat(prefix, suffix);
    return s;
}

static void test_hashmap_generic_value_release_fn(void) {
    g_hashmap_release_thunk_calls = 0;
    void *m = rt_hashmap_new_typed(0, 1, (void *)release_struct_with_child, NULL);

    void *a = make_child_struct("child", "-a");
    rt_hashmap_gset(m, (long long)(size_t)"k", (long long)(size_t)a);
    rt_release(a); /* codegen balances the map retain at top level only */

    void *b = make_child_struct("child", "-b");
    rt_hashmap_gset(m, (long long)(size_t)"k", (long long)(size_t)b);
    rt_release(b);
    int ok = g_hashmap_release_thunk_calls == 1;

    void *c = make_child_struct("child", "-c");
    rt_hashmap_gset(m, (long long)(size_t)"k", (long long)(size_t)c);
    rt_release(c);
    ok = ok && g_hashmap_release_thunk_calls == 2;

    rt_hashmap_gremove(m, (long long)(size_t)"k");
    ok = ok && g_hashmap_release_thunk_calls == 3;

    void *d = make_child_struct("child", "-d");
    rt_hashmap_gset(m, (long long)(size_t)"k", (long long)(size_t)d);
    rt_release(d);
    rt_hashmap_grelease(m);
    ok = ok && g_hashmap_release_thunk_calls == 4;

    check("test_hashmap_generic_value_release_fn overwrite/remove/free callbacks",
          ok);
}

/* ── SQLite shim: full open/exec/prepare/step/finalize/close cycle ──── */
static void test_sqlite_cycle(void) {
    void *ro = rt_sqlite_open(":memory:");
    check("sqlite_open :memory: -> ok", rt_result_tag(ro) == 0);
    long long db = rt_result_value(ro);

    check("sqlite_exec create -> ok",
          rt_result_tag(rt_sqlite_exec(
              db, "CREATE TABLE t (id INTEGER, name TEXT, price REAL)")) == 0);
    check("sqlite_exec insert1 -> ok",
          rt_result_tag(rt_sqlite_exec(
              db, "INSERT INTO t VALUES (1, 'alpha', 1.5)")) == 0);
    check("sqlite_exec insert2 -> ok",
          rt_result_tag(rt_sqlite_exec(
              db, "INSERT INTO t VALUES (2, 'beta', 2.5)")) == 0);

    void *rp = rt_sqlite_prepare(db, "SELECT id, name, price FROM t ORDER BY id");
    check("sqlite_prepare -> ok", rt_result_tag(rp) == 0);
    long long stmt = rt_result_value(rp);
    check("sqlite_column_count == 3", rt_sqlite_column_count(stmt) == 3);

    /* Row 1. Capture the string, then advance to row 2 and confirm the
     * captured pointer still reads "alpha" — this proves rt_sqlite_column_str
     * returned a private copy rather than sqlite's internal buffer (which the
     * next step() invalidates). Under ASan this catches use-after-free. */
    check("row1 step -> 1", rt_sqlite_step(stmt) == 1);
    check("row1 col_int == 1", rt_sqlite_column_int(stmt, 0) == 1);
    const char *name0 = rt_sqlite_column_str(stmt, 1);
    check("row1 col_str == alpha", strcmp(name0, "alpha") == 0);
    check("row1 col_float == 1.5", rt_sqlite_column_float(stmt, 2) == 1.5);

    check("row2 step -> 1", rt_sqlite_step(stmt) == 1);
    check("row1 col_str copy survives next step", strcmp(name0, "alpha") == 0);
    check("row2 col_int == 2", rt_sqlite_column_int(stmt, 0) == 2);
    check("row2 col_str == beta",
          strcmp(rt_sqlite_column_str(stmt, 1), "beta") == 0);

    check("step -> done (0)", rt_sqlite_step(stmt) == 0);
    check("finalize -> 0", rt_sqlite_finalize(stmt) == 0);
    check("close -> 0", rt_sqlite_close(db) == 0);
}

/* ── SQLite shim: bound int/str/float parameters roundtrip ──────────── */
static void test_sqlite_bind_params(void) {
    long long db = rt_result_value(rt_sqlite_open(":memory:"));
    rt_sqlite_exec(db, "CREATE TABLE b (n INTEGER, s TEXT, f REAL)");
    long long ins = rt_result_value(rt_sqlite_prepare(db, "INSERT INTO b VALUES (?, ?, ?)"));
    rt_sqlite_bind_int(ins, 1, 99);
    rt_sqlite_bind_str(ins, 2, "bound");
    rt_sqlite_bind_float(ins, 3, 4.25);
    check("bound insert step -> done", rt_sqlite_step(ins) == 0);
    rt_sqlite_finalize(ins);

    long long sel = rt_result_value(rt_sqlite_prepare(db, "SELECT n, s, f FROM b"));
    check("bound select step -> row", rt_sqlite_step(sel) == 1);
    check("bound n == 99", rt_sqlite_column_int(sel, 0) == 99);
    check("bound s == bound", strcmp(rt_sqlite_column_str(sel, 1), "bound") == 0);
    check("bound f == 4.25", rt_sqlite_column_float(sel, 2) == 4.25);
    rt_sqlite_finalize(sel);
    rt_sqlite_close(db);
}

/* ── SQLite shim: error path returns err() with a non-empty message ─── */
static void test_sqlite_error_path(void) {
    long long db = rt_result_value(rt_sqlite_open(":memory:"));
    void *bad = rt_sqlite_exec(db, "THIS IS NOT SQL");
    check("bad SQL -> err", rt_result_tag(bad) == 1);
    const char *msg = (const char *)(intptr_t)rt_result_value(bad);
    check("err message non-empty", msg != NULL && strlen(msg) > 0);
    const char *live = rt_sqlite_error(db);
    check("sqlite_error(handle) non-null", live != NULL);
    const char *invalid = rt_sqlite_error(0);
    check("sqlite_error(0) is a copy", invalid != NULL && strlen(invalid) > 0);
    rt_sqlite_close(db);
}

/* ── SQLite shim: column_str strings are rc-headed and safely releasable ──
 * Post-ARC, codegen releases owned string temporaries at their consumption
 * site. rt_sqlite_column_str must therefore return an rc-headed string (via
 * turbo_strdup), NOT a bare malloc'd buffer — otherwise rt_release corrupts
 * the heap. Simulate codegen: query the column many times and rt_release each
 * result. Under ASan a bare-malloc'd (non-rc) string would trip here, and a
 * leak would show flat only if release truly frees. */
static void test_sqlite_column_str_release_loop(void) {
    long long db = rt_result_value(rt_sqlite_open(":memory:"));
    rt_sqlite_exec(db, "CREATE TABLE t (label TEXT)");
    rt_sqlite_exec(db, "INSERT INTO t VALUES ('a moderately sized label value')");
    long long stmt = rt_result_value(rt_sqlite_prepare(db, "SELECT label FROM t"));
    rt_sqlite_step(stmt);

    int ok = 1;
    long long total = 0;
    for (int i = 0; i < 100000; i++) {
        const char *s = rt_sqlite_column_str(stmt, 0);
        if (!s || strcmp(s, "a moderately sized label value") != 0) {
            ok = 0;
            break;
        }
        total += (long long)strlen(s);
        /* Release the owned temporary exactly as codegen would. If `s` were a
         * bare malloc (no rc header), this decrements a bogus refcount and
         * frees the wrong base pointer — ASan catches it immediately. */
        rt_release((void *)(size_t)s);
    }
    rt_sqlite_finalize(stmt);
    rt_sqlite_close(db);
    check("test_sqlite_column_str_release_loop: 100k rc strings alloc+release",
          ok && total == 100000LL * 30);
}

static void test_json_control_encoding(void) {
    char controls[32];
    for (int i = 1; i < 32; i++) controls[i - 1] = (char)i;
    controls[31] = '\0';
    const char *expected = "\"\\u0001\\u0002\\u0003\\u0004\\u0005\\u0006\\u0007"
        "\\b\\t\\n\\u000b\\f\\r\\u000e\\u000f\\u0010\\u0011\\u0012"
        "\\u0013\\u0014\\u0015\\u0016\\u0017\\u0018\\u0019\\u001a"
        "\\u001b\\u001c\\u001d\\u001e\\u001f\"";
    const char *encoded = rt_json_quote(controls);
    assert(strcmp(encoded, expected) == 0);
    rt_release((void *)encoded);
    encoded = rt_json_quote("café 🌍 \\\"");
    assert(strcmp(encoded, "\"café 🌍 \\\\\\\"\"") == 0);
    rt_release((void *)encoded);
    encoded = rt_json_quote(NULL);
    assert(strcmp(encoded, "\"\"") == 0);
    rt_release((void *)encoded);
    encoded = rt_json_stringify("\002", "\003");
    assert(strcmp(encoded, "{\"\\u0002\":\"\\u0003\"}") == 0);
    rt_release((void *)encoded);
}

static void expect_json_get(const char *name, const char *json, const char *key,
                            const char *expected) {
    const char *got = rt_json_get(json, key);
    check(name, got && strcmp(got, expected) == 0);
    rt_release((void *)got);
}

static void test_json_get_decodes_unicode_strings(void) {
    expect_json_get("test_json_get_decodes_unicode_strings surrogate pair",
                    "{\"emoji\":\"\\uD83C\\uDF0D\",\"accent\":\"caf\\u00e9\"}",
                    "emoji", "\xF0\x9F\x8C\x8D");
    expect_json_get("test_json_get_decodes_unicode_strings bmp",
                    "{\"emoji\":\"\\uD83C\\uDF0D\",\"accent\":\"caf\\u00e9\"}",
                    "accent", "caf\xC3\xA9");
}

static void test_json_get_escaped_keys_and_duplicates(void) {
    expect_json_get("test_json_get_escaped_keys_and_duplicates last top-level wins",
                    "{\"a\\u002eb\":1,\"nested\":{\"a.b\":2},\"a.b\":\"last\"}",
                    "a.b", "last");
    expect_json_get("test_json_get_escaped_keys_and_duplicates nul key does not truncate",
                    "{\"a\\u0000b\":\"bad\",\"a\":\"good\"}",
                    "a", "good");
}

static void test_json_get_validates_malformed_input(void) {
    expect_json_get("test_json_get_validates_malformed_input trailing data",
                    "{\"a\":1} true", "a", "");
    expect_json_get("test_json_get_validates_malformed_input unescaped control",
                    "{\"a\":\"bad\001\"}", "a", "");
    expect_json_get("test_json_get_validates_malformed_input truncated unicode escape",
                    "{\"a\":\"\\u12\"}", "a", "");
    expect_json_get("test_json_get_validates_malformed_input invalid high surrogate",
                    "{\"a\":\"\\uD800x\"}", "a", "");
    expect_json_get("test_json_get_validates_malformed_input lone low surrogate",
                    "{\"a\":\"\\uDC00\"}", "a", "");
    expect_json_get("test_json_get_validates_malformed_input nonfinite_number",
                    "{\"target\":\"ok\",\"broken\":1e9999}", "target", "");
    expect_json_get("test_json_get_validates_malformed_input underflow_number_ok",
                    "{\"target\":\"ok\",\"small\":1e-9999}", "target", "ok");
}

static void test_json_get_accepts_long_finite_numbers(void) {
    char long_fraction[260];
    strcpy(long_fraction, "{\"target\":\"ok\",\"n\":0.");
    size_t pos = strlen(long_fraction);
    for (int i = 0; i < 200; i++) long_fraction[pos++] = '0';
    long_fraction[pos++] = '1';
    strcpy(long_fraction + pos, "}");
    expect_json_get("test_json_get_accepts_long_finite_numbers long fraction",
                    long_fraction, "target", "ok");

    char long_underflow[260];
    strcpy(long_underflow, "{\"target\":\"ok\",\"n\":1e-");
    pos = strlen(long_underflow);
    for (int i = 0; i < 200; i++) long_underflow[pos++] = '0';
    long_underflow[pos++] = '2';
    strcpy(long_underflow + pos, "}");
    expect_json_get("test_json_get_accepts_long_finite_numbers long exponent",
                    long_underflow, "target", "ok");

    char long_mantissa[720];
    strcpy(long_mantissa, "{\"target\":\"ok\",\"n\":0.");
    pos = strlen(long_mantissa);
    for (int i = 0; i < 600; i++) long_mantissa[pos++] = '0';
    strcpy(long_mantissa + pos, "1e600}");
    expect_json_get("test_json_get_accepts_long_finite_numbers long mantissa positive exponent",
                    long_mantissa, "target", "ok");
}

static void test_json_get_rejects_nonfinite_numbers_precisely(void) {
    expect_json_get("test_json_get_rejects_nonfinite_numbers_precisely 1e309",
                    "{\"target\":\"ok\",\"n\":1e309}", "target", "");

    char huge_integer[460];
    strcpy(huge_integer, "{\"target\":\"ok\",\"n\":");
    size_t pos = strlen(huge_integer);
    for (int i = 0; i < 400; i++) huge_integer[pos++] = '9';
    strcpy(huge_integer + pos, "}");
    expect_json_get("test_json_get_rejects_nonfinite_numbers_precisely huge integer",
                    huge_integer, "target", "");
}

static void test_json_get_depth_counts_empty_containers(void) {
    char nested[420];
    size_t pos = 0;
    pos += (size_t)sprintf(nested + pos, "{\"target\":\"ok\",\"d\":");
    for (int i = 0; i < 126; i++) nested[pos++] = '[';
    for (int i = 0; i < 126; i++) nested[pos++] = ']';
    nested[pos++] = '}';
    nested[pos] = '\0';
    expect_json_get("test_json_get_depth_counts_empty_containers depth126 empty ok",
                    nested, "target", "ok");

    pos = 0;
    pos += (size_t)sprintf(nested + pos, "{\"target\":\"ok\",\"d\":");
    for (int i = 0; i < 127; i++) nested[pos++] = '[';
    for (int i = 0; i < 127; i++) nested[pos++] = ']';
    nested[pos++] = '}';
    nested[pos] = '\0';
    expect_json_get("test_json_get_depth_counts_empty_containers depth127 empty rejects",
                    nested, "target", "");

    pos = 0;
    pos += (size_t)sprintf(nested + pos, "{\"target\":\"ok\",\"d\":");
    for (int i = 0; i < 127; i++) nested[pos++] = '[';
    strcpy(nested + pos, "0");
    pos++;
    for (int i = 0; i < 127; i++) nested[pos++] = ']';
    nested[pos++] = '}';
    nested[pos] = '\0';
    expect_json_get("test_json_get_depth_counts_empty_containers depth127 nonempty rejects",
                    nested, "target", "");
}

static void test_json_get_rejects_invalid_utf8(void) {
    expect_json_get("test_json_get_rejects_invalid_utf8 lone ff in selected field",
                    "{\"a\":\"\xFF\"}", "a", "");
    expect_json_get("test_json_get_rejects_invalid_utf8 overlong slash in selected field",
                    "{\"a\":\"\xC0\xAF\"}", "a", "");
    expect_json_get("test_json_get_rejects_invalid_utf8 raw surrogate bytes in ignored field",
                    "{\"ignored\":\"\xED\xA0\x80\",\"a\":\"ok\"}", "a", "");
}

static void test_json_get_selected_value_shapes(void) {
    expect_json_get("test_json_get_selected_value_shapes raw structured value",
                    "{\"a\":{\"b\":[true,false,null]},\"c\":0}",
                    "a", "{\"b\":[true,false,null]}");
    expect_json_get("test_json_get_selected_value_shapes nul decoded string empty",
                    "{\"a\":\"x\\u0000y\"}", "a", "");
}

static void test_json_root_shared_string_decoder(void) {
    const char *root = rt_json_root("  \"\\uD83C\\uDF0D\"  ");
    check("test_json_root_shared_string_decoder valid surrogate pair",
          root && strcmp(root, "\xF0\x9F\x8C\x8D") == 0);
    rt_release((void *)root);
    root = rt_json_root("  \"\\uD800\"  ");
    check("test_json_root_shared_string_decoder invalid keeps trimmed input",
          root && strcmp(root, "\"\\uD800\"") == 0);
    rt_release((void *)root);
}

static void test_request_body_preserves_separator(void) {
    const char *body = rt_request_body("POST\001/todos\001\001\001left\001right");
    assert(strcmp(body, "left\001right") == 0);
    rt_release((void *)body);
}

int main(void) {
    printf("== turbo_rt C runtime tests ==\n");
#ifdef TURBO_ALLOCATION_PROFILE
    TurboAllocationProfile profile;
    assert(turbo_profile_begin());
    void *profile_arr = rt_array_alloc(3);
    rt_retain(profile_arr);
    rt_release(profile_arr);
    rt_release(profile_arr);
    turbo_profile_end(&profile);
    assert(profile.valid && profile.allocations == 1 && profile.heap_frees == 1);
    assert(profile.total_data_bytes == 32 && profile.total_header_bytes == 16);
    assert(profile.retain_ops == 1 && profile.release_ops == 2);
    assert(profile.live_allocations == 0);
    assert(turbo_profile_begin());
    rt_arena_begin();
    profile_arr = rt_array_alloc(3);
    rt_retain(profile_arr);
    rt_release(profile_arr);
    rt_arena_end();
    turbo_profile_end(&profile);
    assert(profile.valid && profile.arena_allocations == 1 && profile.arena_reclaims == 1);
    assert(profile.live_allocations == 0 && profile.heap_frees == 0);
    assert(profile.retain_calls == 1 && profile.release_calls == 1);
    assert(profile.retain_ops == 0 && profile.release_ops == 0);
    printf("  [PASS] shared-header profile calibration and arena reclamation\n");
#endif
    test_json_control_encoding();
    test_json_get_decodes_unicode_strings();
    test_json_get_escaped_keys_and_duplicates();
    test_json_get_validates_malformed_input();
    test_json_get_accepts_long_finite_numbers();
    test_json_get_rejects_nonfinite_numbers_precisely();
    test_json_get_depth_counts_empty_containers();
    test_json_get_rejects_invalid_utf8();
    test_json_get_selected_value_shapes();
    test_json_root_shared_string_decoder();
    test_request_body_preserves_separator();

    test_str_repeat_overflow();
    test_str_repeat_normal();
    test_str_repeat_zero();
    test_str_repeat_negative();
    test_compact_buffer_arc_capacity();
    test_http_get_rejects_file_scheme();
    test_http_get_rejects_flag_injection();
    test_http_get_rejects_gopher();
    test_http_get_rejects_null();
    test_http_get_rejects_empty();
    test_http_post_rejects_file_scheme();
    test_str_concat_basic();
    test_arena_reclaims_memory();
    test_arena_nested_begin_resets();
    test_arena_end_without_begin();
    test_str_join_empty();
    test_str_join_one();
    test_str_join_many();
    test_str_join_null_sep();
    test_f64_to_str_canonical_edges();
    test_array_push_empty();
    test_array_push_1000();
    test_array_push_reuses_buffer();
    test_array_push_overflow_guard();
    test_turbo_calloc_overflow();
    test_struct_alloc_negative();
    test_turbo_strdup_basic();
    test_turbo_free_mixed();
    test_header_injection_sanitized();
    test_typed_http_response_no_default_cors();
    test_hashmap_persists_across_request_arenas();
    test_hashmap_request_local_in_arena();
    test_hashmap_generic_value_refcounts();
    test_hashmap_generic_resize_and_drop();
    test_hashmap_generic_str_keys_get();
    test_hashmap_generic_value_release_fn();
    test_string_arc_loop_releases();
    test_string_arc_alias_then_reassign();
    test_string_arc_literal_never_freed();
    test_string_arc_return_escape();
    test_string_arc_array_struct_slots();
    test_arena_arc_sentinel_noop_in_window();
    test_heap_arc_release_during_active_arena_decrements();
    test_write_all_partial_and_epipe();
    test_spawn_copies_arena_string();
    test_spawn_masks_ignore_args_past_i64_width();
    test_http_config_validation();
    test_sqlite_cycle();
    test_sqlite_bind_params();
    test_sqlite_error_path();
    test_sqlite_column_str_release_loop();

    if (g_failures == 0) {
        printf("\nAll tests passed.\n");
        return 0;
    }
    printf("\n%d test(s) failed.\n", g_failures);
    return 1;
}
