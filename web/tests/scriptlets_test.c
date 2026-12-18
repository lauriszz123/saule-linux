/*
 * Scriptlets (scriptlets.rs's table, run by webprocess.c as scriptlets.js
 * has them): a site's scriptlets change what its page's own scripts see,
 * before they run; with the blocker off, nothing is changed. Run by
 * scripts/build-wpe.sh test, on WPE WebKit itself and its process
 * extension, against slow_server.py's /scriptlets on this computer.
 */

#include "../src/engine.h"

#include <glib.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* extensions.c's, as the engine's library has them. */
void sw_scriptlets_save(const char *id, const char *table);
void sw_rules_off(const char *id);
void sw_rules_load(const char *id);

static int failed = 0;

static void check(int ok, const char *what, const char *saw)
{
    if (!ok) {
        fprintf(stderr, "scriptlets_test: failed: %s (saw %s)\n", what, saw);
        failed = 1;
    }
}

static char *wait_for(SwPage *page, const char *prefix, double seconds)
{
    gint64 until = g_get_monotonic_time() + (gint64)(seconds * G_USEC_PER_SEC);
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (g_str_has_prefix(event, prefix))
                return event;
            sw_free(event);
        }
        g_usleep(10000);
    }
    return NULL;
}

/* The page loaded anew, a moment for its timers, and what it saw; and
 * whether it asked for a window (an "open" event: a page's window.open
 * with no click is refused by WebKit itself, null to the page). */
static char *seen(SwPage *page, const char *address, int *opened)
{
    sw_page_load(page, address);
    char *loaded = wait_for(page, "loaded", 20);
    sw_free(loaded);
    *opened = 0;
    gint64 until = g_get_monotonic_time() + G_USEC_PER_SEC / 2;
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (g_str_has_prefix(event, "open"))
                *opened = 1;
            sw_free(event);
        }
        g_usleep(10000);
    }
    sw_page_ask(page, "t", "JSON.stringify(window.seen) + ' disabled=' + document.getElementById('b').hasAttribute('disabled')");
    char *event = wait_for(page, "answer\tt\t", 10.0);
    char *text = g_strdup(event ? event + strlen("answer\tt\t") : "(no answer)");
    sw_free(event);
    return text;
}

int main(void)
{
    gchar *argv[] = { "python3", "/web/tests/slow_server.py", NULL };
    gint out_fd;
    GPid server;
    if (!g_spawn_async_with_pipes(NULL, argv, NULL, G_SPAWN_SEARCH_PATH, NULL, NULL, &server, NULL, &out_fd, NULL, NULL))
        return 1;
    char port[16] = { 0 };
    for (size_t at = 0; at < sizeof port - 1 && read(out_fd, port + at, 1) == 1 && port[at] != '\n'; at++) { }
    g_strchomp(port);

    if (!sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp", NULL))
        return 1;
    SwPage *page = sw_page_new(800, 600, 1.0);
    sw_page_show(page, 1);
    char *address = g_strdup_printf("http://127.0.0.1:%s/scriptlets", port);

    /* As scriptlets.rs makes a list's: in order of their sites. */
    sw_scriptlets_save("ads",
        "127.0.0.1\tset-constant\tadBlock\tfalse\n"
        "127.0.0.1\tabort-on-property-read\tadProbe\n"
        "127.0.0.1\tabort-current-script\tString.fromCharCode\tatob\n"
        "127.0.0.1\tno-window-open-if\tads.example\n"
        "127.0.0.1\taddEventListener-defuser\tclick\tpop\n"
        "127.0.0.1\tno-setTimeout-if\tadCheck\n"
        "127.0.0.1\tjson-prune\tads\n"
        "127.0.0.1\tno-fetch-if\tad-beacon\n"
        "127.0.0.1\tremove-attr\tdisabled\t.dl\n"
        "other.example\tset-constant\tadBlock\tfalse\n");
    int opened;
    char *saw = seen(page, address, &opened);
    printf("scriptlets_test: on: %s opened=%d\n", saw, opened);
    check(strstr(saw, "\"set\":\"false\"") != NULL, "set-constant", saw);
    check(strstr(saw, "\"aopr\":\"ran\"") != NULL, "abort-on-property-read stops the script", saw);
    check(strstr(saw, "\"acs\":\"ran\"") != NULL, "abort-current-script stops the script", saw);
    check(strstr(saw, "\"nowoif\":\"object\"") != NULL && !opened, "no-window-open-if gives a window that is not", saw);
    check(strstr(saw, "\"aeld\":\"defused\"") != NULL, "addEventListener-defuser", saw);
    check(strstr(saw, "\"nostif\"") == NULL, "no-setTimeout-if", saw);
    check(strstr(saw, "\"json\":\"keep\"") != NULL, "json-prune", saw);
    check(strstr(saw, "\"fetch\":\"got 0\"") != NULL, "no-fetch-if", saw);
    check(strstr(saw, "disabled=false") != NULL, "remove-attr", saw);
    g_free(saw);

    /* The blocker off: the page as it is. */
    sw_rules_off("ads");
    saw = seen(page, address, &opened);
    printf("scriptlets_test: off: %s opened=%d\n", saw, opened);
    check(strstr(saw, "\"set\":\"true\"") != NULL && strstr(saw, "\"aopr\":\"not stopped\"") != NULL
        && strstr(saw, "\"fetch\":\"got 6\"") != NULL && strstr(saw, "\"nostif\":\"ran\"") != NULL
        && strstr(saw, "\"nowoif\":\"null\"") != NULL && strstr(saw, "disabled=true") != NULL,
        "nothing changed with the blocker off", saw);
    g_free(saw);

    /* On again; and a site's exception lets it alone. */
    sw_rules_load("ads");
    sw_scriptlets_save("exceptions", "-127.0.0.1\tset-constant\n");
    saw = seen(page, address, &opened);
    check(strstr(saw, "\"set\":\"true\"") != NULL && strstr(saw, "\"aopr\":\"ran\"") != NULL,
        "an exception lets that scriptlet alone, and the rest run", saw);
    g_free(saw);

    g_free(address);
    sw_page_free(page);
    kill(server, SIGTERM);
    if (failed)
        return 1;
    printf("scriptlets_test: ok\n");
    return 0;
}
