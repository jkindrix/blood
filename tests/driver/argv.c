// Native ABI test: two views should reference one immutable argument buffer.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
struct slice { const unsigned char *ptr; uint64_t len; };
extern void blood_init_args(int argc, char **argv);
extern struct slice args_join(void);
int main(int argc, char **argv) {
    if (argc != 4) return 1;
    blood_init_args(argc, argv);
    struct slice a = args_join(), b = args_join();
    if (a.len != b.len || a.ptr != b.ptr) return 2;
    if (a.len != strlen(argv[0]) + strlen(" one two  λ")) return 3;
    if (memcmp(a.ptr, argv[0], strlen(argv[0]))) return 4;
    if (memcmp(a.ptr + strlen(argv[0]), " one two  λ", strlen(" one two  λ"))) return 5;
    puts("PASS: stable joined argv, including spaces, empty fields and Unicode");
    return 0;
}
