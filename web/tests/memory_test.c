/*
 * The memory plan (memory.c): run by scripts/build-wpe.sh test.
 */

#include "../src/memory.h"

#include <stdio.h>
#include <stdlib.h>

static int failed = 0;

static void check(int ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "memory_test: failed: %s\n", what);
        failed = 1;
    }
}

int main(void)
{
    /* The tablet: 924 MB. */
    struct web_memory tablet = web_memory_plan(924, 1);
    double limit = tablet.limit_mb;
    check(tablet.set, "a tablet's is set");
    check(limit * tablet.conservative > 300.0, "a page of 300 MB gives nothing back");
    check(limit * tablet.strict > 350.0, "a page of 350 MB keeps its images and scripts");
    check(tablet.kill > 0.0 && limit * tablet.kill <= 924.0 / 2.0 + 1.0, "a page is ended at half of memory");
    check(tablet.strict < tablet.kill && tablet.conservative < tablet.strict, "the steps come in order");
    check(tablet.poll >= 15.0, "looked at no more often than every 15 s");

    /* A 2 GB netbook: given back sooner, never ended. */
    struct web_memory netbook = web_memory_plan(2048, 1);
    check(netbook.set && netbook.kill == 0.0, "a netbook's page is not ended");

    /* A big computer, and one whose memory is not known: WebKit's own. */
    check(!web_memory_plan(16384, 0).set, "a big computer has WebKit's own");
    check(!web_memory_plan(0, 1).set, "unknown memory has WebKit's own");

    /* Never below 256 MB. */
    check(web_memory_plan(400, 1).limit_mb == 256, "at least 256 MB");

    if (failed)
        return 1;
    printf("memory_test: passed\n");
    return 0;
}
