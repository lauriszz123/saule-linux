/*
 * Files for a page (engine.c): a file field clicked asks the app which
 * files, and is given the ones chosen; files dropped on a page reach
 * what is there, and a file field dropped on has them chosen. Run by
 * scripts/build-wpe.sh test, on WPE WebKit itself, drawing on the CPU.
 */

#include "../src/engine.h"

#include <glib.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failed = 0;

static void check(int ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "files_test: failed: %s\n", what);
        failed = 1;
    }
}

static const char PAGE[] =
    "data:text/html,<body style='margin:0'>"
    "<input type=file id=f style='position:absolute;left:0;top:0;width:200px;height:40px'>"
    "<div id=zone style='position:absolute;left:0;top:100px;width:400px;height:200px'></div>"
    "<script>"
    "window.dropped='none';"
    "zone.addEventListener('dragover',e=>e.preventDefault());"
    "zone.addEventListener('drop',e=>{e.preventDefault();"
    "const f=e.dataTransfer.files[0];f.text().then(t=>{window.dropped=f.name+':'+f.type+':'+t;});});"
    "</script>";

/* The engine's next event that starts with `prefix`, waiting up to
 * `seconds`; NULL when none came. The caller frees it. */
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

/* What `script` gives back, as the engine says it. */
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

static void wait_loaded(SwPage *page)
{
    gint64 until = g_get_monotonic_time() + 30 * G_USEC_PER_SEC;
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *loaded = ask(page, "document.readyState === 'complete' && typeof zone !== 'undefined' ? 'yes' : 'no'");
        gboolean done = strcmp(loaded, "yes") == 0;
        g_free(loaded);
        if (done)
            return;
    }
}

int main(void)
{
    g_file_set_contents("/tmp/chosen.txt", "chosen", -1, NULL);
    g_file_set_contents("/tmp/dropped.txt", "dropped here", -1, NULL);
    g_file_set_contents("/tmp/onfield.txt", "on the field", -1, NULL);
    g_mkdir_with_parents("/tmp/web-data", 0700);
    g_mkdir_with_parents("/tmp/web-cache", 0700);
    if (!sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp", NULL)) {
        fprintf(stderr, "files_test: the engine did not start\n");
        return 1;
    }
    SwPage *page = sw_page_new(800, 600, 1.0);
    sw_page_show(page, 1);
    sw_page_load(page, PAGE);
    wait_loaded(page);

    /* The field clicked: asked which files, then given one. */
    sw_page_pointer(page, SW_MOVE, 50, 20, 0, 0);
    sw_page_pointer(page, SW_DOWN, 50, 20, 1, 0);
    sw_page_pointer(page, SW_UP, 50, 20, 1, 0);
    char *asked = wait_for(page, "files\t", 10.0);
    check(asked != NULL, "a file field clicked asks which files");
    if (asked) {
        check(strcmp(asked, "files\t0\t") == 0, "one file, of any kind");
        sw_free(asked);
    }
    sw_page_choose_files(page, "/tmp/chosen.txt");
    char *field = NULL;
    for (int i = 0; i < 100; i++) {
        g_free(field);
        field = ask(page, "f.files.length + ':' + (f.files[0] ? f.files[0].name : '')");
        if (strcmp(field, "0:") != 0)
            break;
    }
    check(strcmp(field, "1:chosen.txt") == 0, "the file chosen is the field's");
    if (strcmp(field, "1:chosen.txt") != 0)
        fprintf(stderr, "files_test: the field had %s\n", field);
    g_free(field);

    /* Dropped on the page: what is there takes the drop, with the file. */
    sw_page_drop_files(page, 100, 200, "/tmp/dropped.txt");
    char *dropped = NULL;
    for (int i = 0; i < 100; i++) {
        g_free(dropped);
        dropped = ask(page, "window.dropped");
        if (strcmp(dropped, "none") != 0)
            break;
    }
    check(strcmp(dropped, "dropped.txt:text/plain:dropped here") == 0, "a file dropped reaches the page whole");
    if (strcmp(dropped, "dropped.txt:text/plain:dropped here") != 0)
        fprintf(stderr, "files_test: the page had %s\n", dropped);
    g_free(dropped);

    /* Dropped on the file field: chosen in it. */
    sw_page_drop_files(page, 50, 20, "/tmp/onfield.txt");
    char *onfield = NULL;
    for (int i = 0; i < 100; i++) {
        g_free(onfield);
        onfield = ask(page, "f.files[0] ? f.files[0].name : ''");
        if (strcmp(onfield, "onfield.txt") == 0)
            break;
    }
    check(strcmp(onfield, "onfield.txt") == 0, "a file dropped on a file field is chosen in it");
    if (strcmp(onfield, "onfield.txt") != 0)
        fprintf(stderr, "files_test: the field had %s\n", onfield);
    g_free(onfield);

    sw_page_free(page);
    if (failed)
        return 1;
    printf("files_test: passed\n");
    return 0;
}
