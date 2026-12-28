#include <algorithm>
#include <array>
#include <cstdint>
#include <iostream>
#include <string_view>

using i64 = std::int64_t;

static i64 number(std::string_view s) {
    if (s.empty() || s.size() > 9 || s.front() == '0') return 0;
    i64 n = 0;
    for (char b : s) {
        if (b < '0' || b > '9') return 0;
        n = n * 10 + (b - '0');
    }
    return n;
}

static int sort_windows(std::array<i64, 1024> &values, i64 remaining, i64 state) {
    i64 sum = 0, weighted = 0, p95 = 0;
    while (remaining > 0) {
        const auto len = std::min<i64>(remaining, values.size());
        i64 before = 0;
        for (i64 i = 0; i < len; ++i) {
            state = state * 48271 % 2147483647;
            values[i] = state % 10000;
            before += values[i];
        }
        for (i64 gap = len / 2; gap > 0; gap /= 2) {
            for (i64 i = gap; i < len; ++i) {
                const auto key = values[i];
                auto j = i;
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
    std::cout << sum << std::endl << weighted << std::endl << p95 << std::endl;
    return 0;
}

static int simulate(i64 count, i64 state) {
    i64 pending = 0, served = 0, admitted = 0, drops = 0, wait = 0;
    for (i64 i = 0; i < count; ++i) {
        state = state * 48271 % 2147483647;
        const auto gap = state % 16, service = (state / 16) % 14 + 1;
        const auto drained = std::min(pending, gap);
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
    std::cout << drops << std::endl << wait << std::endl << pending << std::endl;
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 4) {
        const auto count = number(argv[2]), seed = number(argv[3]);
        const std::string_view task(argv[1]);
        if (count > 0 && seed > 0) {
            if (task == "sort") {
                std::array<i64, 1024> values{};
                return sort_windows(values, count, seed);
            }
            if (task == "queue") return simulate(count, seed);
        }
    }
    std::cerr << "usage: workload {sort|queue} count seed\n";
    return 2;
}
