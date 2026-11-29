/* Small JIT FFI bridge. AOT includes the exact same allocation-neutral engine. */
#include "turbo_unicode.h"
const char *turbo_ascii_string(unsigned char ascii) {
    return tu_ascii_string(ascii);
}
int turbo_unicode_case(const unsigned char *s, size_t n, int upper,
                       unsigned char *out, size_t capacity, size_t *length) {
    return tu_case(s, n, upper, out, capacity, length);
}
int turbo_unicode_trim(const unsigned char *s, size_t n, size_t *start, size_t *end) {
    return tu_trim(s, n, start, end);
}
int turbo_unicode_validate(const unsigned char *s, size_t n, size_t *count) {
    return tu_validate(s, n, count);
}
int turbo_unicode_cstr_scalar_width(const unsigned char *s, size_t *width) {
    return tu_cstr_scalar_width(s, width);
}
