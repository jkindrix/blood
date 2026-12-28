// Untimed fixture generator. Ignore any previous answers after the four inputs.
#include <algorithm>
#include <cstdint>
#include <iostream>
#include <random>
#include <sstream>
#include <string>
#include <vector>

using i64 = std::int64_t;

int main() {
    std::string line, profile, task;
    i64 n, seed;
    while (std::getline(std::cin, line)) {
        std::istringstream row(line);
        if (!(row >> profile >> task >> n >> seed) || n < 1 || n > 999999999 ||
            seed < 1 || seed > 999999999) return 1;
        std::minstd_rand draw(seed);
        std::cout << profile << ' ' << task << ' ' << n << ' ' << seed << ' ';
        if (task == "sort") {
            i64 sum = 0, weighted = 0, p95 = 0;
            for (i64 offset = 0; offset < n; offset += 1024) {
                const auto len = std::min<i64>(1024, n - offset);
                std::vector<i64> batch(len);
                for (auto &x : batch) x = draw() % 10000;
                std::sort(batch.begin(), batch.end());
                i64 prefix = 0;
                for (auto it = batch.rbegin(); it != batch.rend(); ++it) {
                    prefix += *it;
                    weighted += prefix;
                }
                sum += prefix;
                p95 += batch[len - 1 - len / 20];
            }
            std::cout << sum << ' ' << weighted << ' ' << p95 << '\n';
        } else if (task == "queue") {
            i64 arrival = 0, free_at = 0, drops = 0, wait = 0;
            for (i64 i = 0; i < n; ++i) {
                const i64 x = draw();
                arrival += x % 16;
                const i64 start = std::max(arrival, free_at);
                const i64 finish = start + 1 + (x / 16) % 14;
                if (finish > arrival + 64) {
                    ++drops;
                } else {
                    wait += start - arrival;
                    free_at = finish;
                }
            }
            std::cout << drops << ' ' << wait << ' ' << free_at - arrival << '\n';
        } else {
            return 1;
        }
    }
}
