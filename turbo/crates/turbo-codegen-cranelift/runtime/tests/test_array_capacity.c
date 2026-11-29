#include "../turbo_alloc_profile.h"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

extern void *rt_array_alloc(long long);
extern void *rt_array_push(void *, long long);
extern long long rt_array_len(const void *);
extern long long rt_array_get(const void *, long long);
extern void rt_retain(void *);
extern void rt_release(void *);

int main(void) {
    assert(turbo_profile_begin());
    void *empty = rt_array_alloc(0);
    void *array = rt_array_push(empty, 7);
    rt_release(empty);
    assert(((long long *)array)[-2] == 4);
    for (long long value = 1; value <= 512; value++) {
        rt_retain(array);
        long long old_len = rt_array_len(array);
        long long old_cap = ((long long *)array)[-2];
        void *next = rt_array_push(array, value);
        assert(next != array);
        assert(((long long *)array)[-1] == 2);
        assert(rt_array_len(array) == old_len);
        long long new_cap = ((long long *)next)[-2];
        assert(new_cap == (old_cap > old_len ? old_cap : old_cap * 2));
        assert(new_cap <= 2 * (old_len + 1 < 2 ? 2 : old_len + 1));
        assert(rt_array_get(next, old_len) == value);
        rt_release(array);
        rt_release(array);
        array = next;
    }
    rt_release(array);
    TurboAllocationProfile profile;
    turbo_profile_end(&profile);
    assert(profile.valid && !profile.errors && !profile.unknown_frees);
    assert(!profile.live_allocations && !profile.live_data_bytes);
    assert(profile.peak_live_data_bytes <= 2 * (8 + 1024 * 8));
    puts("shared array pushes retain spare capacity; 512 copies bounded and zero-live");
}
