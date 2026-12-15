/*
 * A page's memory on a small computer. WebKit looks at a page's resident
 * memory every `poll` seconds and, above `strict`, throws away every
 * decoded image, compiled script and cache it has, collecting all its
 * garbage: the page decodes and compiles them again as it is used, so a
 * page that stays above it is slow all the time. Its own settings are
 * from a third and from half of all memory, looked at every 30 s, and a
 * page of 850 MB on 1 GB had the computer swapping.
 *
 * Under 1.5 GB (a tablet of 900 MB, where the window manager and an app
 * already hold a fifth of it) a page has half of memory (460 MB) and is
 * ended beyond it, as Safari on an iPad does: the app says it was
 * reloaded for using too much memory. It gives caches back from 70% of
 * that (320 MB) and all it can from 85% (390 MB), looked at every 15 s:
 * an ordinary page of 300 MB is left alone. (From a third and half of
 * 400 MB, every 5 s, a page of 300 MB gave everything back 40 times in
 * four minutes and freed nothing each time.)
 *
 * Up to 4 GB, 60% of memory, from 45% and 70% of that, every 10 s.
 */

#include "memory.h"

struct web_memory web_memory_plan(unsigned mb, int small)
{
    struct web_memory plan = {0};
    if (!small || mb == 0)
        return plan;
    plan.set = 1;
    if (mb < 1536) {
        plan.limit_mb = mb / 2;
        plan.conservative = 0.7;
        plan.strict = 0.85;
        plan.kill = 1.0;
        plan.poll = 15.0;
    } else {
        plan.limit_mb = mb * 6 / 10;
        plan.conservative = 0.45;
        plan.strict = 0.7;
        plan.kill = 0.0;
        plan.poll = 10.0;
    }
    if (plan.limit_mb < 256)
        plan.limit_mb = 256;
    return plan;
}
