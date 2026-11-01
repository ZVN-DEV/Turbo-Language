/* Dedicated engine/allocator tests, also runnable without the Rust compiler. */
#include "../turbo_unicode.h"
#include "../turbo_alloc_profile.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

extern const char *rt_str_upper(const char *);
extern const char *rt_str_lower(const char *);
extern const char *rt_str_trim(const char *);
extern const char *rt_str_char_at(const char *, long long);
extern void *rt_str_split(const char *, const char *);
extern void rt_release(void *);
extern void rt_arena_begin(void);
extern void rt_arena_end(void);

static void check_string(const char *got, const char *expected) {
    assert(strcmp(got, expected) == 0);
    rt_release((void *)got);
}

static void native_operations(void) {
    check_string(rt_str_upper("Straße ﬃ 𐐨"), "STRASSE FFI 𐐀");
    check_string(rt_str_lower("İ ΟΣ ΟΣ́ ΟΣ'A 漢Σ A漢Σ AΣ漢 AΣͅ AͅΣ ͅΣ"),
                 "i̇ ος ος́ οσ'a 漢σ a漢σ aς漢 aςͅ aͅς ͅσ");
    check_string(rt_str_trim("\t\v\f\r\n \u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200A\u2028\u2029\u202F\u205F\u3000"), "");
    check_string(rt_str_trim("  x   "), "x");
    check_string(rt_str_trim("\u200Bx\uFEFF"), "\u200Bx\uFEFF");
    check_string(rt_str_char_at("é𐐀é", 0), "é");
    check_string(rt_str_char_at("é𐐀é", 1), "𐐀");
    check_string(rt_str_char_at("é𐐀é", 3), "́");
    const char *inputs[] = {"é𐐀é", "", "é||𐐀|"};
    const char *separators[] = {"", "", "|"};
    const char *parts[][6] = {{"", "é", "𐐀", "e", "́", ""}, {"", ""}, {"é", "", "𐐀", ""}};
    const size_t counts[] = {6, 2, 4};
    for (size_t k = 0; k < 3; k++) {
        long long *array = rt_str_split(inputs[k], separators[k]);
        assert(array[0] == (long long)counts[k]);
        for (size_t i = 0; i < counts[k]; i++) check_string((const char *)(uintptr_t)array[i + 1], parts[k][i]);
        rt_release(array);
    }
    /* Expansion growth well beyond input size; caller-owned capacity exact. */
    char many[8193];
    for (size_t i = 0; i < sizeof(many) - 1; i += 2) { many[i] = (char)0xC3; many[i + 1] = (char)0x9F; }
    many[sizeof(many) - 1] = 0;
    const char *expanded = rt_str_upper(many);
    assert(strlen(expanded) == 8192);
    for (size_t i = 0; i < 8192; i++) assert(expanded[i] == 'S');
    rt_release((void *)expanded);
}

static void invalid_and_overflow(void) {
    static const unsigned char invalid[][5] = {
        {0}, {0x80}, {0xC0,0xAF}, {0xC1,0xBF}, {0xC2}, {0xE0,0x80,0xAF},
        {0xED,0xA0,0x80}, {0xF0,0x80,0x80,0x80}, {0xF4,0x90,0x80,0x80},
        {0xF5,0x80,0x80,0x80}, {0xE2,0x82}, {0xE2,'A',0xAC}, {0xF0,0x9F,0x92},
    };
    static const size_t sizes[] = {1,1,2,2,1,3,3,4,4,4,2,3,3};
    for (size_t k = 0; k < TU_ARRAY_LEN(invalid); k++) {
        size_t count, length, start, end;
        assert(tu_validate(invalid[k], sizes[k], &count) == TU_INVALID);
        assert(tu_case(invalid[k], sizes[k], 1, NULL, 0, &length) == TU_INVALID);
        assert(tu_case(invalid[k], sizes[k], 0, NULL, 0, &length) == TU_INVALID);
        assert(tu_trim(invalid[k], sizes[k], &start, &end) == TU_INVALID);
    }
    size_t len = SIZE_MAX - 1;
    assert(tu_emit(0x10000, NULL, 0, &len) == TU_OVERFLOW);
    unsigned char guard[4] = {0x11,0x22,0x33,0x44};
    len = 0;
    assert(tu_case((const unsigned char *)"ﬃ", 3, 1, guard + 1, 2, &len) == TU_OVERFLOW);
    assert(guard[0] == 0x11 && guard[3] == 0x44);
    size_t offset = SIZE_MAX;
    uint32_t cp;
    assert(tu_next(guard, sizeof(guard), &offset, &cp) == TU_INVALID);
    /* No hidden len+padding reads: exact-size, unterminated scalar buffers. */
    unsigned char *last = malloc(1);
    last[0] = 0xF0;
    offset = 0;
    assert(tu_next(last, 1, &offset, &cp) == TU_INVALID);
    free(last);
}

static void native_rejects_malformed(void) {
    for (int op = 0; op < 6; op++) {
        pid_t pid = fork();
        assert(pid >= 0);
        if (pid == 0) {
            const char bad[] = {(char)0xF0, (char)0x9F, 0};
            if (op == 0) (void)rt_str_upper(bad);
            if (op == 1) (void)rt_str_lower(bad);
            if (op == 2) (void)rt_str_trim(bad);
            if (op == 3) (void)rt_str_split(bad, "");
            if (op == 4) (void)rt_str_split("ok", bad);
            if (op == 5) (void)rt_str_char_at(bad, 0);
            _exit(99);
        }
        int status;
        assert(waitpid(pid, &status, 0) == pid);
        assert(WIFEXITED(status) && WEXITSTATUS(status) == 1);
    }
}

int main(void) {
    invalid_and_overflow();
    native_rejects_malformed();
    assert(turbo_profile_begin());
    for (int i = 0; i < 128; i++) native_operations();
    for (int i = 0; i < 16; i++) {
        rt_arena_begin();
        native_operations();
        rt_arena_end();
    }
    TurboAllocationProfile profile;
    turbo_profile_end(&profile);
    assert(profile.valid && profile.errors == 0 && profile.unknown_frees == 0);
    assert(profile.live_allocations == 0 && profile.live_data_bytes == 0);
    puts("Unicode native/engine tests passed; heap and arena tracked live allocations = 0");
    return 0;
}
