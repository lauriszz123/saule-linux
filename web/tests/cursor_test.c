/*
 * The pointer a page asks for: an area with `cursor: none` (YouTube's
 * player once the pointer rests on a playing video) says "none", so the
 * pointer hides there. Run by scripts/build-wpe.sh test.
 */

#include "../src/engine.h"

#include <glib.h>
#include <stdio.h>
#include <string.h>

/* The last pointer the page asked for within `seconds`. */
static char *last_cursor(SwPage *page, double seconds)
{
    char *last = NULL;
    gint64 until = g_get_monotonic_time() + (gint64)(seconds * G_USEC_PER_SEC);
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (g_str_has_prefix(event, "cursor\t")) {
                g_free(last);
                last = g_strdup(event + strlen("cursor\t"));
            }
            sw_free(event);
        }
        g_usleep(10000);
    }
    return last ? last : g_strdup("(none asked)");
}

int main(void)
{
    if (!sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp", NULL))
        return 1;
    SwPage *page = sw_page_new(800, 600, 1.0);
    sw_page_load(page, "data:text/html,<body style='margin:0'>"
        "<div style='cursor:none;width:400px;height:600px'></div>"
        "<a href='#' style='position:absolute;left:500px;top:100px'>link</a></body>");
    last_cursor(page, 3.0);
    int failed = 0;

    sw_page_pointer(page, SW_MOVE, 200, 300, 0, 0);
    char *over_video = last_cursor(page, 1.0);
    printf("cursor_test: over cursor:none: %s\n", over_video);
    if (strcmp(over_video, "none") != 0)
        failed = 1;
    g_free(over_video);

    sw_page_pointer(page, SW_MOVE, 700, 500, 0, 0);
    char *outside = last_cursor(page, 1.0);
    printf("cursor_test: outside: %s\n", outside);
    if (strcmp(outside, "none") == 0)
        failed = 1;
    g_free(outside);

    sw_page_free(page);
    if (failed) {
        fprintf(stderr, "cursor_test: failed\n");
        return 1;
    }
    printf("cursor_test: ok\n");
    return 0;
}
