/*
 * Things dragged out of a page (drag.c): a picture, a link and chosen
 * text, dragged with a mouse or held by a finger, become files the app
 * is told of; nothing does where the page will not have it dragged. And
 * files let go on a page that has no place for them are handed back.
 * Run by scripts/build-wpe.sh test.
 */

#include "../src/engine.h"

#include <arpa/inet.h>
#include <fcntl.h>
#include <glib.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static int failed = 0;

static void check(int ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "drag_test: failed: %s\n", what);
        failed = 1;
    }
}

/* A picture of one pixel, as a site sends it. */
static const char DOT[] = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

static int pictures_asked;
static char *the_page;

/* The pictures' own site, another than the page's: what the page's own
 * scripts could not read. */
static gpointer send_picture(gpointer data)
{
    gsize length = 0;
    guchar *dot = g_base64_decode(DOT, &length);
    for (;;) {
        int at = accept(GPOINTER_TO_INT(data), NULL, NULL);
        char asked[4096] = "";
        if (at < 0 || read(at, asked, sizeof asked - 1) <= 0)
            return NULL;
        if (g_str_has_prefix(asked, "GET / ")) {
            char *whole = g_strdup_printf("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n"
                "Content-Length: %zu\r\nConnection: close\r\n\r\n%s", strlen(the_page), the_page);
            if (write(at, whole, strlen(whole)) < 0)
                return NULL;
            g_free(whole);
            close(at);
            continue;
        }
        g_atomic_int_inc(&pictures_asked);
        gboolean false_one = strstr(asked, "false.png") != NULL;
        char *head = g_strdup_printf("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: no-store\r\n"
            "Content-Length: %zu\r\nConnection: close\r\n\r\n", false_one ? (gsize)5 : length);
        if (write(at, head, strlen(head)) < 0 || write(at, false_one ? (const guchar *)"MZ..." : dot, false_one ? 5 : length) < 0)
            return NULL;
        g_free(head);
        close(at);
    }
}

static int start_server(void)
{
    struct sockaddr_in where = { .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK) };
    socklen_t size = sizeof where;
    int listening = socket(AF_INET, SOCK_STREAM, 0);
    if (bind(listening, (struct sockaddr *)&where, size) || listen(listening, 4)
        || getsockname(listening, (struct sockaddr *)&where, &size))
        return 0;
    g_thread_unref(g_thread_new("server", send_picture, GINT_TO_POINTER(listening)));
    return ntohs(where.sin_port);
}

/* The last thing dragged that was said while something else was waited
 * for. */
static char *last_dragged;

static char *wait_for(SwPage *page, const char *prefix, double seconds)
{
    gint64 until = g_get_monotonic_time() + (gint64)(seconds * G_USEC_PER_SEC);
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (g_getenv("SAY"))
                fprintf(stderr, "event: %.200s\n", event);
            if (g_str_has_prefix(event, prefix))
                return event;
            if (g_str_has_prefix(event, "dragged\t")) {
                g_free(last_dragged);
                last_dragged = g_strdup(event);
            }
            sw_free(event);
        }
        g_usleep(5000);
    }
    return NULL;
}

static void pass(SwPage *page, double seconds)
{
    sw_free(wait_for(page, "nothing", seconds));
}

static char *ask(SwPage *page, const char *script)
{
    sw_page_ask(page, "t", script);
    char *event = wait_for(page, "answer\tt\t", 10.0);
    char *text = g_strdup(event ? event + strlen("answer\tt\t") : "(no answer)");
    sw_free(event);
    return text;
}

static void press(SwPage *page, double x, double y)
{
    sw_page_pointer(page, SW_MOVE, x, y, 0, 0);
    pass(page, 0.05);
    sw_page_pointer(page, SW_DOWN, x, y, 1, 0);
    pass(page, 0.3);
}

/* What is dragged from (x, y), as "NAME|what is in it", or "" where
 * nothing is; let go again far off the page. */
static char *dragged(SwPage *page, double x, double y)
{
    g_clear_pointer(&last_dragged, g_free);
    press(page, x, y);
    /* WebKit takes a link along only once it has gone 40 points: short of
     * that it may be a click by an unsteady hand. */
    for (int i = 1; i <= 10; i++) {
        sw_page_pointer(page, SW_MOVE, x + 5 * i, y + i, 0, 0);
        pass(page, 0.02);
    }
    if (!last_dragged)
        last_dragged = wait_for(page, "dragged\t", 1.0);
    char *event = g_steal_pointer(&last_dragged);
    sw_page_pointer(page, SW_MOVE, -10, -10, 0, 0);
    sw_page_pointer(page, SW_UP, -10, -10, 1, 0);
    pass(page, 0.1);
    if (!event)
        return g_strdup("");
    char **parts = g_strsplit(event, "\t", -1);
    char *held = NULL;
    gsize length = 0;
    g_file_get_contents(parts[1], &held, &length, NULL);
    char *said = g_strdup_printf("%s|%s", parts[2], held && length > 4 && held[1] == 'P' ? "PNG" : held ? held : "(no file)");
    g_free(held);
    g_strfreev(parts);
    sw_free(event);
    return said;
}

static void is(char *had, const char *wanted, const char *what)
{
    if (strcmp(had, wanted) != 0)
        fprintf(stderr, "drag_test: had \"%s\"\n", had);
    check(strcmp(had, wanted) == 0, what);
    g_free(had);
}

int main(void)
{
    g_setenv("XDG_RUNTIME_DIR", "/tmp/run", TRUE);
    g_mkdir_with_parents("/tmp/run", 0700);
    g_mkdir_with_parents("/tmp/web-data", 0700);
    g_mkdir_with_parents("/tmp/web-cache", 0700);
    int port = start_server();
    if (!port || !sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp", NULL)) {
        fprintf(stderr, "drag_test: the engine did not start\n");
        return 1;
    }
    the_page = g_strdup_printf(
        "<body style='margin:0'><style>body>*{position:absolute;left:0;width:200px;height:50px;overflow:hidden}</style>"
        "<img id=a style='top:0' src='http://localhost:%d/some/red%%20cat.png?w=20'>"
        "<img style='top:60px' alt='../.b: one' src='data:image/png;base64,%s'>"
        "<a style='top:120px;font:30px serif' href='https://example.org/a?b=1&c=2'>A place</a>"
        "<p id=p style='top:180px;margin:0;font:30px serif'>Some words</p>"
        "<img style='top:240px' ondragstart='event.preventDefault()' src='data:image/png;base64,%s'>"
        "<div draggable=true style='top:300px'>of its own</div>"
        "<input type=password id=w value=secret style='top:360px;font:30px serif'>"
        "<img style='top:420px' src='http://localhost:%d/false.png'>"
        "<div id=zone style='left:300px;top:0' ondragover='event.preventDefault()' ondrop='event.preventDefault();window.got=event.dataTransfer.files[0].name'></div>"
        "<input id=box style='left:300px;top:100px'>"
        "<script>window.heard=[];addEventListener('message',e=>heard.push(e.data))</script>",
        port, DOT, DOT, port);
    g_file_set_contents("/tmp/page.html", the_page, -1, NULL);
    SwPage *page = sw_page_new(800, 600, 1.0);
    sw_page_show(page, 1);
    char *where = g_strdup_printf("http://127.0.0.1:%d/", port);
    sw_page_load(page, where);
    g_free(where);
    sw_free(wait_for(page, "loaded", 30.0));
    pass(page, 0.5);

    int asked = g_atomic_int_get(&pictures_asked);
    is(dragged(page, 20, 20), "red cat.png|PNG", "a picture is dragged as it came, by the name in its address");
    check(g_atomic_int_get(&pictures_asked) == asked, "its site is not asked for it again");
    is(dragged(page, 20, 80), "b- one.png|PNG", "one held in the page, by what the page says of it");
    char *link = dragged(page, 20, 140);
    check(g_str_has_prefix(link, "A place.webloc|") && strstr(link, "<string>https://example.org/a?b=1&amp;c=2</string>"),
        "a link is dragged as a file that opens it");
    if (failed)
        fprintf(stderr, "drag_test: had \"%s\"\n", link);
    g_free(link);
    is(dragged(page, 20, 260), "", "nothing where the page prevents it");
    is(dragged(page, 20, 320), "", "nor of a thing the page drags for itself");
    is(dragged(page, 20, 440), "", "nor what is no picture, whatever its site says");

    g_free(ask(page, "getSelection().selectAllChildren(p); ''"));
    is(dragged(page, 20, 200), "Some words.txt|Some words", "chosen text is dragged as text");
    g_free(ask(page, "getSelection().removeAllRanges(); w.focus(); w.select(); ''"));
    is(dragged(page, 20, 380), "", "a password is not");

    /* Held by a finger. */
    sw_page_lift(page, 20, 140);
    char *event = wait_for(page, "dragged\t", 2.0);
    check(event && g_str_has_suffix(event, "\tA place.webloc"), "a link held by a finger is ready");
    sw_free(event);
    sw_page_lift(page, 600, 500);
    event = wait_for(page, "dragged\t", 0.5);
    check(!event, "and nothing where there is nothing");

    /* The page's own scripts reach none of it. */
    is(ask(page, "typeof sauleLift + (window.webkit && webkit.messageHandlers && webkit.messageHandlers.sauleDrag ? ' heard' : '')"),
        "undefined", "a page cannot say that something is dragged");

    /* Whether the page takes what is dragged inside it. */
    press(page, 20, 140);
    for (int i = 1; i <= 10; i++) {
        sw_page_pointer(page, SW_MOVE, 20 + 5 * i, 140, 0, 0);
        pass(page, 0.02);
    }
    /* It is told of one place it is over and then the next: a drag moves
     * all the time. */
    sw_page_pointer(page, SW_MOVE, 350, 20, 0, 0);
    sw_page_pointer(page, SW_MOVE, 351, 20, 0, 0);
    event = wait_for(page, "takes\t1", 2.0);
    check(event != NULL, "over a place of the page's that takes it, that is said");
    sw_free(event);
    sw_page_pointer(page, SW_MOVE, 600, 400, 0, 0);
    sw_page_pointer(page, SW_MOVE, 601, 400, 0, 0);
    event = wait_for(page, "takes\t0", 2.0);
    check(event != NULL, "and that it is not over the rest");
    sw_free(event);
    sw_page_pointer(page, SW_UP, -10, -10, 1, 0);
    pass(page, 0.1);

    /* Files let go on the page. */
    g_file_set_contents("/tmp/one.txt", "one", -1, NULL);
    sw_page_drop_files(page, 600, 500, "/tmp/one.txt\n/tmp/page.html");
    event = wait_for(page, "undropped\t", 5.0);
    check(event && strcmp(event, "undropped\tleft\t/tmp/one.txt\t/tmp/page.html") == 0, "files with no place there are handed back");
    sw_free(event);
    sw_page_drop_files(page, 350, 20, "/tmp/one.txt");
    event = wait_for(page, "undropped\t", 0.7);
    check(!event, "those the page takes are not");
    is(ask(page, "window.got || ''"), "one.txt", "and it has them");
    int large = open("/tmp/large.bin", O_CREAT | O_WRONLY, 0600);
    check(large >= 0 && ftruncate(large, 65L * 1024 * 1024) == 0, "a large file");
    close(large);
    sw_page_drop_files(page, 350, 20, "/tmp/large.bin");
    event = wait_for(page, "undropped\t", 5.0);
    check(event && strcmp(event, "undropped\tlarge\t/tmp/large.bin") == 0, "one too large for the page is said to be");
    sw_free(event);

    sw_page_free(page);
    if (failed)
        return 1;
    printf("drag_test: passed\n");
    return 0;
}
