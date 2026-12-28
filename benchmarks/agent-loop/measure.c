// Linux: keep program output on stdout/stderr and write one sample to fd 3.
#define _DEFAULT_SOURCE
#include <signal.h>
#include <stdio.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static long long micros(struct timeval t) {
    return t.tv_sec * 1000000LL + t.tv_usec;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    struct timespec start, end;
    struct rusage usage;
    int status;
    pid_t supervisor = getpid();
    if (clock_gettime(CLOCK_MONOTONIC, &start) < 0) {
        perror("clock_gettime");
        return 1;
    }
    pid_t child = fork();
    if (child == 0) {
        // timeout can terminate measure before a TERM-ignoring workload.
        // Recheck the parent to cover its death between fork and prctl.
        if (prctl(PR_SET_PDEATHSIG, SIGKILL) < 0) {
            perror("prctl");
            _exit(1);
        }
        if (getppid() != supervisor) _exit(1);
        close(3);
        execv(argv[1], argv + 1);
        perror(argv[1]);
        _exit(127);
    }
    if (child < 0 || wait4(child, &status, 0, &usage) < 0 ||
        clock_gettime(CLOCK_MONOTONIC, &end) < 0) {
        perror("measure");
        return 1;
    }
    if (!WIFEXITED(status)) return 128 + WTERMSIG(status);
    if (WEXITSTATUS(status) != 0) return WEXITSTATUS(status);

    long long ns = (end.tv_sec - start.tv_sec) * 1000000000LL + end.tv_nsec - start.tv_nsec;
    if (dprintf(3, "%lld\t%lld\t%lld\t%ld\n", ns, micros(usage.ru_utime),
                micros(usage.ru_stime), usage.ru_maxrss) < 0) {
        perror("sample");
        return 1;
    }
    return 0;
}
