// Link this test with -Wl,--wrap=sched_yield to observe yields without
// exposing a scheduler counter in the production ABI. No sleeps or I/O.
#include <pthread.h>
#include <stdio.h>
extern void __builtin_safepoint_check(void);
extern void __builtin_safepoint_clear(void);
extern void __builtin_safepoint_request(void);
static _Thread_local unsigned calls;
int __wrap_sched_yield(void) { ++calls; return 0; }
static int exercise(void) {
    __builtin_safepoint_check();
    if (calls != 0) return 1;
    __builtin_safepoint_request();
    __builtin_safepoint_clear();
    __builtin_safepoint_check();
    if (calls != 0) return 2;
    __builtin_safepoint_request();
    __builtin_safepoint_request();
    __builtin_safepoint_check();
    __builtin_safepoint_check();
    return calls == 1 ? 0 : 3;
}
static void *child(void *p) { *(int *)p = exercise(); return NULL; }
int main(void) {
    pthread_t tid;
    int rc = -1;
    __builtin_safepoint_request();
    if (pthread_create(&tid, NULL, child, &rc)) return 4;
    if (pthread_join(tid, NULL) || rc != 0 || calls != 0) return 5;
    __builtin_safepoint_check();
    if (calls != 1) return 6;
    puts("PASS: isolated pending flag, clear, coalescing, consume once");
    return 0;
}
