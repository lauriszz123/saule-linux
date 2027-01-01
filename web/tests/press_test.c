/*
 * What a press lets a page do: by its click the page may still do what
 * only a person's press allows (WebKit takes that back after a script run
 * from outside), so a video's full-screen button works. And the page says
 * itself how far it is scrolled. Run by scripts/build-wpe.sh test.
 */

#include "../src/engine.h"

#include <glib.h>
#include <stdio.h>
#include <string.h>

/* Whether the page says `wanted` within `seconds`. */
static int says(SwPage *page, const char *wanted, double seconds)
{
    gint64 until = g_get_monotonic_time() + (gint64)(seconds * G_USEC_PER_SEC);
    int said = 0;
    while (!said && g_get_monotonic_time() < until) {
        sw_pump();
        /* Shown, as the app does: a page's next frame waits for that. */
        sw_page_presented(page);
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (strcmp(event, wanted) == 0)
                said = 1;
            sw_free(event);
        }
        g_usleep(5000);
    }
    return said;
}

static int failed;

static void check(int ok, const char *what)
{
    printf("press_test: %s: %s\n", what, ok ? "yes" : "NO");
    failed |= !ok;
}

int main(void)
{
    if (!sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp", NULL))
        return 1;
    SwPage *page = sw_page_new(800, 600, 1.0);
    sw_page_show(page, 1);
    /* Told through how far it scrolls itself: 111 where the click found
     * the press still good, 222 where not. */
    sw_page_load(page, "data:text/html,<body style='margin:0;height:5000px'>"
        "<button style='position:fixed;width:300px;height:200px' "
        "onclick='window.scrollTo(0, navigator.userActivation.isActive ? 111 : 222)'>press</button></body>");
    check(says(page, "scrolled\t0", 10.0), "a page that has come says it is at its top");

    sw_page_pointer(page, SW_MOVE, 100, 100, 0, 0);
    says(page, "", 0.3);
    sw_page_pointer(page, SW_DOWN, 100, 100, 1, 0);
    /* As long as a finger takes. */
    says(page, "", 0.1);
    sw_page_pointer(page, SW_UP, 100, 100, 1, 0);
    check(says(page, "scrolled\t111", 3.0), "a click is a person's to the page");

    sw_page_load(page, "data:text/html,<title>again</title><body style='height:5000px'><script>"
        "setTimeout(function () { scrollTo(0, 70) }, 500)</script>");
    check(says(page, "scrolled\t0", 10.0), "the next page says it is at its top");
    check(says(page, "scrolled\t70", 5.0), "and how far it is scrolled, with nothing touched");

    sw_page_free(page);
    if (failed) {
        fprintf(stderr, "press_test: failed\n");
        return 1;
    }
    printf("press_test: ok\n");
    return 0;
}
