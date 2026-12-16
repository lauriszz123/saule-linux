/*
 * Content blockers (extensions.c, rules made by filters.rs): a rule for
 * a whole domain, as ad lists have them for file hosts and link
 * shorteners, blocks what a page loads from there, never the page
 * opened. Rules in the form made before blocked the page itself ("content
 * blocked" in its place). Run by scripts/build-wpe.sh test, on WPE WebKit
 * itself, against slow_server.py on this computer.
 */

#include "../src/engine.h"

#include <glib.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* extensions.c's, as the engine's library has them (its header needs
 * WebKit's). */
void sw_rules_save(const char *id, const char *json);
void sw_rules_remove(const char *id);
char *sw_rules_state(const char *id);

static int failed = 0;

static void check(int ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "blockers_test: failed: %s\n", what);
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

/* The first of "loaded" or "failed" the page says. */
static char *outcome(SwPage *page)
{
    gint64 until = g_get_monotonic_time() + 20 * G_USEC_PER_SEC;
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (g_str_has_prefix(event, "loaded") || g_str_has_prefix(event, "failed"))
                return event;
            sw_free(event);
        }
        g_usleep(10000);
    }
    return g_strdup("(nothing)");
}

static char *ask(SwPage *page, const char *script)
{
    sw_page_ask(page, "t", script);
    char *event = wait_for(page, "answer\tt\t", 10.0);
    if (!event)
        return g_strdup("(no answer)");
    char *text = g_strdup(event + strlen("answer\tt\t"));
    sw_free(event);
    return text;
}

static void rules_on(const char *id, const char *json)
{
    sw_rules_save(id, json);
    for (int tries = 0; tries < 2000; tries++) {
        sw_pump();
        char *state = sw_rules_state(id);
        int on = state && strcmp(state, "on") == 0;
        sw_free(state);
        if (on)
            return;
        g_usleep(10000);
    }
    check(0, "the rules compile");
}

#define DOMAIN "\"url-filter\":\"^[^:]+://+([^:/]+\\\\.)?127\\\\.0\\\\.0\\\\.1[^a-zA-Z0-9_.%-]\""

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
    char *address = g_strdup_printf("http://127.0.0.1:%s/picture", port);

    /* As filters.rs makes `||127.0.0.1^` now. */
    rules_on("now", "[{\"trigger\":{" DOMAIN ",\"resource-type\":[\"child-document\",\"fetch\",\"font\",\"image\","
        "\"media\",\"other\",\"ping\",\"script\",\"style-sheet\",\"svg-document\",\"websocket\"]},"
        "\"action\":{\"type\":\"block\"}}]");
    sw_page_load(page, address);
    char *said = outcome(page);
    check(g_str_has_prefix(said, "loaded"), "the page opened from a domain a list names opens");
    sw_free(said);
    char *picture = ask(page, "String(window.pic)");
    check(strcmp(picture, "blocked") == 0, "what it loads from there is blocked");
    g_free(picture);
    sw_rules_remove("now");

    /* As it made it before: the page itself blocked. */
    rules_on("before", "[{\"trigger\":{" DOMAIN "},\"action\":{\"type\":\"block\"}}]");
    sw_page_load(page, address);
    said = outcome(page);
    check(g_str_has_prefix(said, "failed"), "the rules of before blocked the page itself");
    sw_free(said);

    g_free(address);
    sw_page_free(page);
    kill(server, SIGTERM);
    if (failed)
        return 1;
    printf("blockers_test: ok\n");
    return 0;
}
