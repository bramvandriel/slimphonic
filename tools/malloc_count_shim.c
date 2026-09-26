/* A test-only LD_PRELOAD shim that counts heap calls per thread, for
 * finding allocations inside a hosted plugin's process(). Never a runtime
 * dependency: build it into target/live/ and preload it for one test run.
 *
 *   gcc -O2 -shared -fPIC -o target/live/malloc_count_shim.so \
 *       tools/malloc_count_shim.c
 *   LD_PRELOAD=$PWD/target/live/malloc_count_shim.so cargo test --release \
 *       vital_audio_thread_allocations -- --ignored --nocapture
 *
 * Counting is off until a thread calls slim_shim_arm(1), and only counts
 * that thread's own calls. The test looks the slim_shim_* symbols up with
 * dlsym and skips itself when the shim isn't preloaded. glibc's
 * __libc_* entry points do the real work, so no dlsym bootstrap is needed.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <execinfo.h>
#include <stddef.h>
#include <string.h>

extern void *__libc_malloc(size_t);
extern void __libc_free(void *);
extern void *__libc_realloc(void *, size_t);
extern void *__libc_calloc(size_t, size_t);
extern void *__libc_memalign(size_t, size_t);

/* Static TLS (the shim is preloaded, never dlopen'd), so reading these
 * never allocates. */
#define TLS static __thread __attribute__((tls_model("initial-exec")))
TLS int armed;
TLS unsigned long allocs, frees, reallocs, bytes, largest;

/* The first TRACES allocation call stacks (DEPTH frames each) since the
 * last reset, for finding who allocated. `in_hook` stops `backtrace`'s own
 * allocations from recursing. */
#define TRACES 8
#define DEPTH 12
TLS void *traces[TRACES][DEPTH];
TLS int trace_len[TRACES];
TLS int trace_count;
TLS int in_hook;
TLS int warmed;

static void trace(void) {
    if (trace_count >= TRACES || in_hook) return;
    in_hook = 1;
    trace_len[trace_count] = backtrace(traces[trace_count], DEPTH);
    trace_count++;
    in_hook = 0;
}

static void count_alloc(size_t n) {
    if (!armed || in_hook) return;
    allocs++;
    bytes += n;
    if (n > largest) largest = n;
    trace();
}

/* Copies trace `i` (if recorded) into `out` and returns its length, or
 * returns 0. */
int slim_shim_trace(int i, void *out[DEPTH]) {
    if (i < 0 || i >= trace_count) return 0;
    memcpy(out, traces[i], sizeof(void *) * trace_len[i]);
    return trace_len[i];
}

void slim_shim_arm(int on) {
    if (on && !warmed) {
        /* `backtrace` loads libgcc on first use: do that unarmed. */
        void *warm[2];
        in_hook = 1;
        backtrace(warm, 2);
        in_hook = 0;
        warmed = 1;
    }
    armed = on;
}

void slim_shim_reset(void) {
    allocs = frees = reallocs = bytes = largest = 0;
    trace_count = 0;
}

/* allocs (malloc, calloc, aligned), frees (non-null), reallocs, bytes
 * requested, largest single request: this thread's, while armed. */
void slim_shim_read(unsigned long out[5]) {
    out[0] = allocs;
    out[1] = frees;
    out[2] = reallocs;
    out[3] = bytes;
    out[4] = largest;
}

void *malloc(size_t n) {
    count_alloc(n);
    return __libc_malloc(n);
}

void free(void *p) {
    if (armed && !in_hook && p) frees++;
    __libc_free(p);
}

void *calloc(size_t a, size_t b) {
    count_alloc(a * b);
    return __libc_calloc(a, b);
}

void *realloc(void *p, size_t n) {
    if (armed && !in_hook) {
        reallocs++;
        bytes += n;
        if (n > largest) largest = n;
        trace();
    }
    return __libc_realloc(p, n);
}

void *memalign(size_t align, size_t n) {
    count_alloc(n);
    return __libc_memalign(align, n);
}

void *aligned_alloc(size_t align, size_t n) {
    count_alloc(n);
    return __libc_memalign(align, n);
}

int posix_memalign(void **out, size_t align, size_t n) {
    count_alloc(n);
    void *p = __libc_memalign(align, n);
    if (!p) return ENOMEM;
    *out = p;
    return 0;
}
