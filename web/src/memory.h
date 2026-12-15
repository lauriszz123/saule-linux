/*
 * How much memory a page has before it gives some back, and before it is
 * ended (memory.c): WebKit's memory pressure settings for a computer of
 * `mb` MB.
 */

#ifndef SAULE_WEB_MEMORY_H
#define SAULE_WEB_MEMORY_H

struct web_memory {
    /* 0: WebKit's own settings. */
    int set;
    unsigned limit_mb;
    /* Fractions of the limit: caches given back from `conservative`, all
     * that can be (decoded images, compiled scripts, a full collection)
     * from `strict`, the page ended from `kill` (0: never). */
    double conservative;
    double strict;
    double kill;
    /* How often it is looked at, in seconds. */
    double poll;
};

/* For a computer of `mb` MB (0: not known); `small`, one WebKit's
 * defaults are too much for. */
struct web_memory web_memory_plan(unsigned mb, int small);

#endif
