/* Allocation-neutral native Unicode 17.0.0 string engine.
 * All byte spans must point to readable memory. Embedded NUL is rejected;
 * UTF-8 errors are reported, never decoded with unchecked pointer arithmetic.
 * Output sizing and filling use the same algorithm. No locale or host Unicode
 * tables, normalization, case folding, grapheme segmentation, or UTF-16 units. */
#ifndef TURBO_UNICODE_H
#define TURBO_UNICODE_H
#include <stdint.h>
#include <stddef.h>
#include "turbo_unicode_data.h"

#define TU_OK 0
#define TU_INVALID 1
#define TU_OVERFLOW 2
#define TU_ARRAY_LEN(a) (sizeof(a) / sizeof((a)[0]))

/* Decode exactly one scalar, bounded by n. Reject overlongs, surrogates,
 * truncation, NUL, lone continuations, and code points above U+10FFFF. */
static int tu_next(const unsigned char *s, size_t n, size_t *offset, uint32_t *cp) {
    size_t i = *offset;
    if (i >= n) return TU_INVALID;
    uint32_t c = s[i++];
    if (c > 0 && c < 0x80) { *cp = c; *offset = i; return TU_OK; }
    size_t extra;
    uint32_t min;
    if (c >= 0xC2 && c <= 0xDF) { extra = 1; min = 0x80; c &= 0x1F; }
    else if (c >= 0xE0 && c <= 0xEF) { extra = 2; min = 0x800; c &= 0x0F; }
    else if (c >= 0xF0 && c <= 0xF4) { extra = 3; min = 0x10000; c &= 7; }
    else return TU_INVALID;
    if (extra > n - i) return TU_INVALID;
    for (size_t k = 0; k < extra; k++) {
        unsigned char b = s[i++];
        if ((b & 0xC0) != 0x80) return TU_INVALID;
        c = (c << 6) | (b & 0x3F);
    }
    if (c < min || c > 0x10FFFF || (c >= 0xD800 && c <= 0xDFFF)) return TU_INVALID;
    *cp = c; *offset = i; return TU_OK;
}

static int tu_property(uint32_t cp, const tu_range *ranges, size_t len) {
    size_t lo = 0, hi = len;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (cp < ranges[mid].first) hi = mid;
        else if (cp > ranges[mid].last) lo = mid + 1;
        else return 1;
    }
    return 0;
}
#define TU_PROP(cp, name) tu_property(cp, tu_##name, TU_ARRAY_LEN(tu_##name))

static const tu_mapping *tu_lookup(uint32_t cp, int upper) {
    const tu_mapping *map = upper ? tu_upper : tu_lower;
    size_t lo = 0, hi = upper ? TU_ARRAY_LEN(tu_upper) : TU_ARRAY_LEN(tu_lower);
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (cp < map[mid].cp) hi = mid;
        else if (cp > map[mid].cp) lo = mid + 1;
        else return &map[mid];
    }
    return NULL;
}

static int tu_emit(uint32_t cp, unsigned char *out, size_t capacity, size_t *length) {
    size_t width = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    if (*length > SIZE_MAX - width) return TU_OVERFLOW;
    if (out) {
        if (*length > capacity || width > capacity - *length) return TU_OVERFLOW;
        unsigned char *p = out + *length;
        if (width == 1) p[0] = (unsigned char)cp;
        else {
            for (size_t k = width - 1; k > 0; k--) { p[k] = 0x80 | (cp & 0x3F); cp >>= 6; }
            p[0] = (unsigned char)((width == 2 ? 0xC0 : width == 3 ? 0xE0 : 0xF0) | cp);
        }
    }
    *length += width;
    return TU_OK;
}

static int tu_validate(const unsigned char *s, size_t n, size_t *count) {
    size_t i = 0, total = 0;
    uint32_t cp;
    while (i < n) {
        if (tu_next(s, n, &i, &cp)) return TU_INVALID;
        if (total == SIZE_MAX) return TU_OVERFLOW;
        total++;
    }
    *count = total;
    return TU_OK;
}

/* Unicode 3.13 Final_Sigma: Case_Ignorable is skipped before Cased is
 * inspected, including the intersection (e.g. U+0345). Context is original
 * input, not mapped output. Each forward scan ends at the next non-ignorable
 * character; Sigma itself is non-ignorable, so total work remains linear. */
static int tu_case(const unsigned char *s, size_t n, int upper, unsigned char *out,
                   size_t capacity, size_t *length) {
    size_t i = 0, used = 0;
    int preceding_cased = 0;
    while (i < n) {
        uint32_t cp;
        if (tu_next(s, n, &i, &cp)) return TU_INVALID;
        int ignorable = cp < 0x80 ? cp == '\'' || cp == ':' || cp == '.' || cp == '^' || cp == '`' : TU_PROP(cp, Case_Ignorable);
        int cased = cp < 0x80 ? (cp >= 'A' && cp <= 'Z') || (cp >= 'a' && cp <= 'z') : TU_PROP(cp, Cased);
        uint32_t scalar = cp;
        const tu_mapping *mapping = NULL;
        if (cp < 0x80) {
            if (upper && cp >= 'a' && cp <= 'z') scalar = cp - 32;
            if (!upper && cp >= 'A' && cp <= 'Z') scalar = cp + 32;
        } else if (!upper && cp == 0x3A3 && preceding_cased) {
            size_t look = i;
            int following_cased = 0;
            while (look < n) {
                uint32_t next;
                if (tu_next(s, n, &look, &next)) return TU_INVALID;
                if (!TU_PROP(next, Case_Ignorable)) { following_cased = TU_PROP(next, Cased); break; }
            }
            scalar = following_cased ? 0x3C3 : 0x3C2;
        } else mapping = tu_lookup(cp, upper);
        if (mapping) {
            for (size_t k = 0; k < mapping->len; k++)
                if (tu_emit(mapping->mapped[k], out, capacity, &used)) return TU_OVERFLOW;
        } else if (tu_emit(scalar, out, capacity, &used)) return TU_OVERFLOW;
        if (!ignorable) preceding_cased = cased;
    }
    *length = used;
    return TU_OK;
}

static int tu_trim(const unsigned char *s, size_t n, size_t *start, size_t *end) {
    size_t i = 0, first = n, last = n;
    while (i < n) {
        size_t before = i;
        uint32_t cp;
        if (tu_next(s, n, &i, &cp)) return TU_INVALID;
        int space = cp < 0x80 ? cp == 0x20 || (cp >= 9 && cp <= 13) : TU_PROP(cp, White_Space);
        if (!space) { if (first == n) first = before; last = i; }
    }
    *start = first; *end = last;
    return TU_OK;
}
#endif
