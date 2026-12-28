#include <inttypes.h>
#include <stdio.h>
#include <string.h>

typedef int64_t i64;

static void println_i64(i64 value) {
    printf("%" PRId64 "\n", value);
    fflush(stdout);
}

static i64 number(const char *s) {
    size_t len = strlen(s);
    if (!len || len > 9 || *s == '0') return 0;
    i64 n = 0;
    for (; *s; ++s) {
        if (*s < '0' || *s > '9') return 0;
        n = n * 10 + (*s - '0');
    }
    return n;
}

static int sort_windows(i64 values[static 1024], i64 remaining, i64 state) {
    i64 sum = 0, weighted = 0, p95 = 0;
    while (remaining > 0) {
        i64 len = remaining < 1024 ? remaining : 1024;
        i64 before = 0;
        for (i64 i = 0; i < len; ++i) {
            state = state * 48271 % 2147483647;
            values[i] = state % 10000;
            before += values[i];
        }
        for (i64 gap = len / 2; gap > 0; gap /= 2) {
            for (i64 i = gap; i < len; ++i) {
                i64 key = values[i], j = i;
                while (j >= gap && values[j - gap] > key) {
                    values[j] = values[j - gap];
                    j -= gap;
                }
                values[j] = key;
            }
        }
        i64 after = 0;
        for (i64 i = 0; i < len; ++i) {
            if (i > 0 && values[i - 1] > values[i]) return 1;
            after += values[i];
            weighted += (i + 1) * values[i];
        }
        if (before != after) return 1;
        sum += after;
        p95 += values[(95 * len - 1) / 100];
        remaining -= len;
    }
    println_i64(sum);
    println_i64(weighted);
    println_i64(p95);
    return 0;
}

static int simulate(i64 count, i64 state) {
    i64 pending = 0, served = 0, admitted = 0, drops = 0, wait = 0;
    for (i64 i = 0; i < count; ++i) {
        state = state * 48271 % 2147483647;
        i64 gap = state % 16, service = (state / 16) % 14 + 1;
        i64 drained = pending < gap ? pending : gap;
        served += drained;
        pending -= drained;
        if (pending + service > 64) {
            ++drops;
        } else {
            wait += pending;
            pending += service;
            admitted += service;
        }
    }
    if (admitted != served + pending || pending > 64) return 1;
    println_i64(drops);
    println_i64(wait);
    println_i64(pending);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 4) {
        i64 count = number(argv[2]), seed = number(argv[3]);
        if (count > 0 && seed > 0) {
            if (!strcmp(argv[1], "sort")) {
                i64 values[1024] = {0};
                return sort_windows(values, count, seed);
            }
            if (!strcmp(argv[1], "queue")) return simulate(count, seed);
        }
    }
    fputs("usage: workload {sort|queue} count seed\n", stderr);
    return 2;
}
