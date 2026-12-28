// Link against the runtime with -Wl,--wrap=calloc,--wrap=free. Run in a
// temporary directory. Simulate address reuse, not a timing-dependent race.
#define _POSIX_C_SOURCE 200809L
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

struct slice { const char *ptr; int64_t len; };
extern struct slice char_to_string(int32_t);
extern void print_char(int32_t), println_char(int32_t);
extern int32_t read_int(void), file_close(int64_t), file_exists(struct slice);
extern int64_t file_open(struct slice, struct slice), file_size(struct slice);
extern bool file_delete(struct slice);
extern int32_t blood_lazy_register_gen(int64_t), blood_get_generation(int64_t);
extern void blood_unregister_allocation(int64_t), blood_free_simple(int64_t);
extern void *__real_calloc(size_t, size_t);
extern void __real_free(void *);

// A file operation needs at most a C path and a stat buffer. Give each
// address a retired String generation before handing it to the runtime.
static struct { int64_t addr; int32_t gen; } scratch[2];
static int watching, allocations, releases;
void *__wrap_calloc(size_t count, size_t size) {
    void *p = __real_calloc(count, size);
    if (watching) {
        if (!p || allocations == 2) exit(2);
        int64_t addr = (intptr_t)p;
        blood_lazy_register_gen(addr);
        blood_unregister_allocation(addr);
        scratch[allocations].addr = addr;
        scratch[allocations++].gen = blood_get_generation(addr);
    }
    return p;
}
void __wrap_free(void *p) {
    if (watching) ++releases;
    __real_free(p);
}

static int check(const char *op, bool stack_only) {
    int changed = 0;
    for (int i = 0; i < allocations; ++i)
        changed += blood_get_generation(scratch[i].addr) != scratch[i].gen;
    int failed = changed || allocations != releases || (stack_only && allocations);
    if (failed) fprintf(stderr, "%s: allocations=%d frees=%d generation changes=%d\n",
                        op, allocations, releases, changed);
    allocations = releases = 0;
    return failed;
}

int main(void) {
    // Positive control: an escaping string still needs normal invalidation.
    struct slice s = char_to_string(0x1F31F);
    if (s.len != 4 || memcmp(s.ptr, "🌟", 4)) return 3;
    int64_t addr = (intptr_t)s.ptr;
    int32_t gen = blood_lazy_register_gen(addr);
    blood_free_simple(addr);
    if (!gen || blood_get_generation(addr) == gen) return 4;

    char name[] = "io-scratch-XXXXXX";
    int fd = mkstemp(name);
    if (fd < 0 || close(fd)) return 5;
    struct slice path = {name, (int64_t)strlen(name)};
    watching = 1;
    int64_t reader = file_open(path, (struct slice){"r", 1});
    if (reader < 0 || file_close(reader)) return 6;
    int failed = check("file_open", false);
    if (file_size(path) != 0) return 7;
    failed |= check("file_size", false);
    if (!file_exists(path)) return 8;
    failed |= check("file_exists", false);
    if (!file_delete(path)) return 9;
    failed |= check("file_delete", false);
    if (file_size(path) != -1) return 10;
    failed |= check("failed stat", false);
    print_char('A');
    println_char(0x1F31F);
    failed |= check("scalar output", true);
    close(STDIN_FILENO);
    if (read_int() != 0) return 11;
    failed |= check("failed read", true);
    return failed;
}
