/*
 * Content blockers (extensions.c, rules made by filters.rs): a rule for
 * a whole domain, as ad lists have them for file hosts and link
 * shorteners, blocks what a page loads from there, never the page
 * opened. Rules in the form made before blocked the page itself ("content
 * blocked" in its place). And a site a list lets alone
 * (`@@||site^$generichide`) has nothing hidden that is hidden on every
 * other site: a file host's download button was hidden with the rest.
 * Run by scripts/build-wpe.sh test, on WPE WebKit itself, against
 * slow_server.py on this computer; with LISTS=folder, each list's rules
 * made by filters.rs (*.json in it) compiled and a page opened with them.
 */

#include "../src/engine.h"

#include <glib.h>
#include <glib/gstdio.h>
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

/* What the page said before, let go of: a load's outcome is its own. */
static void drain(SwPage *page)
{
    for (int i = 0; i < 20; i++) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page)))
            sw_free(event);
        g_usleep(5000);
    }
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
    for (int tries = 0; tries < 12000; tries++) {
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
    drain(page);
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
    drain(page);
    sw_page_load(page, address);
    said = outcome(page);
    check(g_str_has_prefix(said, "failed"), "the rules of before blocked the page itself");
    sw_free(said);
    sw_rules_remove("before");

    /* Hidden everywhere, then let alone on this site. */
    const char *made = "(function(){var d=document.createElement('div');d.className='dl';"
        "d.textContent='Download';document.body.appendChild(d);return getComputedStyle(d).display})()";
    rules_on("hidden", "[{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"css-display-none\",\"selector\":\".dl\"}}]");
    drain(page);
    sw_page_load(page, address);
    sw_free(outcome(page));
    char *shown = ask(page, made);
    check(strcmp(shown, "none") == 0, "a part hidden everywhere is hidden");
    g_free(shown);
    sw_rules_remove("hidden");
    rules_on("alone", "[{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"css-display-none\",\"selector\":\".dl\"}},"
        "{\"trigger\":{\"url-filter\":\".*\",\"if-domain\":[\"*127.0.0.1\"]},\"action\":{\"type\":\"ignore-previous-rules\"}},"
        "{\"trigger\":{" DOMAIN ",\"resource-type\":[\"image\"]},\"action\":{\"type\":\"block\"}}]");
    drain(page);
    sw_page_load(page, address);
    sw_free(outcome(page));
    shown = ask(page, made);
    check(strcmp(shown, "none") != 0, "a site let alone has it shown");
    g_free(shown);
    picture = ask(page, "String(window.pic)");
    check(strcmp(picture, "blocked") == 0, "and what it loads is still blocked");
    g_free(picture);
    sw_rules_remove("alone");

    /* A window a link opens is told from one a script opens (popups.rs
     * and Web's pop-up blocking go by it). */
    char *popups = g_strdup_printf("http://127.0.0.1:%s/popups", port);
    sw_page_show(page, 1);
    sw_page_load(page, popups);
    sw_free(outcome(page));
    double xs[] = { 200, 600 };
    const char *hows[] = { "\tlink", "\tscript" };
    for (int i = 0; i < 2; i++) {
        sw_page_pointer(page, SW_MOVE, xs[i], 300, 0, 0);
        sw_page_pointer(page, SW_DOWN, xs[i], 300, 1, 0);
        sw_page_pointer(page, SW_UP, xs[i], 300, 1, 0);
        char *opened = wait_for(page, "open\t", 10);
        check(opened && g_str_has_suffix(opened, hows[i]), i == 0 ? "a link's new window says link" : "a script's window says script");
        if (opened)
            printf("blockers_test: %s\n", opened);
        sw_free(opened);
    }
    g_free(popups);

    /* The real lists, as filters.rs makes them. */
    GDir *lists = g_dir_open("/lists", 0, NULL);
    const char *name;
    while (lists && (name = g_dir_read_name(lists))) {
        if (!g_str_has_suffix(name, ".json"))
            continue;
        char *path = g_build_filename("/lists", name, NULL), *json = NULL;
        if (g_file_get_contents(path, &json, NULL, NULL)) {
            rules_on(name, json);
            drain(page);
    sw_page_load(page, address);
            said = outcome(page);
            check(g_str_has_prefix(said, "loaded"), name);
            printf("blockers_test: %s compiles, a page opens with it\n", name);
            sw_free(said);
            sw_rules_remove(name);
        }
        g_free(json);
        g_free(path);
    }
    if (lists)
        g_dir_close(lists);

    g_free(address);
    sw_page_free(page);
    kill(server, SIGTERM);
    if (failed)
        return 1;
    printf("blockers_test: ok\n");
    return 0;
}
