/*
 * Downloads (engine.c): one paused goes on, once resumed, from where it
 * was, and is the whole file in the end; one cancelled leaves nothing.
 * Run by scripts/build-wpe.sh test, on WPE WebKit itself, against
 * slow_server.py on this computer.
 */

#include "../src/engine.h"

#include <glib.h>
#include <glib/gstdio.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int failed = 0;

static void check(int ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "downloads_test: failed: %s\n", what);
        failed = 1;
    }
}

/* The engine's next event that starts with `prefix`, waiting up to
 * `seconds`; NULL when none came. The caller frees it. */
static char *wait_for(SwPage *page, const char *prefix, double seconds)
{
    gint64 until = g_get_monotonic_time() + (gint64)(seconds * G_USEC_PER_SEC);
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (getenv("SHOW") && !g_str_has_prefix(event, "downloading"))
                fprintf(stderr, "event: %s\n", event);
            if (g_str_has_prefix(event, prefix))
                return event;
            sw_free(event);
        }
        g_usleep(10000);
    }
    return NULL;
}

/* Keep the engine going for `seconds`, its events let go of. */
static void pump_for(SwPage *page, double seconds)
{
    char *none = wait_for(page, "\x01", seconds);
    sw_free(none);
}

/* The download's number and how far it has come, from a "downloading"
 * event, once it is past `bytes`. */
static int going_past(SwPage *page, guint64 bytes, guint64 *received)
{
    for (int tries = 0; tries < 400; tries++) {
        char *event = wait_for(page, "downloading\t", 10.0);
        if (!event)
            return 0;
        gchar **parts = g_strsplit(event, "\t", -1);
        int id = atoi(parts[1]);
        *received = g_ascii_strtoull(parts[3], NULL, 10);
        g_strfreev(parts);
        sw_free(event);
        if (*received > bytes)
            return id;
    }
    return 0;
}

#define SIZE (3 * 1024 * 1024)

int main(void)
{
    gchar *argv[] = { "python3", "/web/tests/slow_server.py", NULL };
    gint out_fd;
    GPid server;
    if (!g_spawn_async_with_pipes(NULL, argv, NULL, G_SPAWN_SEARCH_PATH, NULL, NULL, &server, NULL, &out_fd, NULL, NULL)) {
        fprintf(stderr, "downloads_test: no server\n");
        return 1;
    }
    char port[16] = { 0 };
    for (size_t at = 0; at < sizeof port - 1 && read(out_fd, port + at, 1) == 1 && port[at] != '\n'; at++) { }
    g_strchomp(port);

    g_mkdir_with_parents("/tmp/downloads", 0755);
    if (!sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp/downloads", NULL)) {
        fprintf(stderr, "downloads_test: the engine did not start\n");
        return 1;
    }
    SwPage *page = sw_page_new(800, 600, 1.0);
    char *address = g_strdup_printf("http://127.0.0.1:%s/file.bin", port);

    /* Paused a megabyte in, resumed, and whole. */
    sw_page_load(page, address);
    guint64 before = 0;
    int id = going_past(page, 1024 * 1024, &before);
    check(id > 0, "the download goes");
    sw_download_pause(id);
    char *paused = wait_for(page, "download-paused\t", 5.0);
    check(paused != NULL, "it says it is paused");
    sw_free(paused);
    pump_for(page, 1.0);
    check(!g_file_test("/tmp/downloads/file.bin", G_FILE_TEST_EXISTS), "no file while paused");
    GStatBuf part;
    check(g_stat("/tmp/downloads/.file.bin.part", &part) == 0 && part.st_size >= (goffset)before,
        "what came so far is kept while paused");
    guint64 kept = part.st_size;

    sw_download_resume(id);
    guint64 after = 0;
    check(going_past(page, kept, &after) == id, "resumed, it goes on from where it was");
    char *done = wait_for(page, "downloaded\t", 60.0);
    check(done != NULL && strstr(done, "/tmp/downloads/file.bin") != NULL, "it is downloaded");
    sw_free(done);
    gchar *body = NULL;
    gsize length = 0;
    check(g_file_get_contents("/tmp/downloads/file.bin", &body, &length, NULL) && length == SIZE, "the whole file");
    int same = body && length == SIZE;
    for (gsize i = 0; same && i < length; i++)
        same = (unsigned char)body[i] == (i & 0xFF);
    check(same, "every byte where it belongs");
    g_free(body);
    check(!g_file_test("/tmp/downloads/.file.bin.part", G_FILE_TEST_EXISTS), "no part left");

    /* Cancelled while going, and again once paused and resumed. */
    for (int round = 0; round < 2; round++) {
        sw_page_load(page, address);
        guint64 some = 0;
        int other = going_past(page, 256 * 1024, &some);
        check(other > 0, "the second download goes");
        if (round == 1) {
            sw_download_pause(other);
            pump_for(page, 0.5);
            sw_download_resume(other);
            going_past(page, some, &some);
        }
        sw_download_cancel(other);
        char *cancelled = wait_for(page, "download-cancelled\t", 5.0);
        check(cancelled != NULL, "it says it is cancelled");
        sw_free(cancelled);
        pump_for(page, 1.5);
        check(!g_file_test("/tmp/downloads/file 2.bin", G_FILE_TEST_EXISTS), "no file once cancelled");
        check(!g_file_test("/tmp/downloads/.file 2.bin.part", G_FILE_TEST_EXISTS), "no part once cancelled");
        check(!g_file_test("/tmp/downloads/file 2.bin.wkdownload", G_FILE_TEST_EXISTS), "nothing of WebKit's left");
    }

    g_free(address);
    sw_page_free(page);
    kill(server, SIGTERM);
    if (failed)
        return 1;
    printf("downloads_test: ok\n");
    return 0;
}
