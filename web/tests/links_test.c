/*
 * An app's own link (claude://…), which no page is behind: said to the
 * app as "app ADDRESS", and the page left as it was. A sign-in in Web
 * for an app ends with one (saule-linux#166). Run by
 * scripts/build-wpe.sh test.
 */

#include "../src/engine.h"

#include <arpa/inet.h>
#include <glib.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

/* A server that answers everything by sending the page to an app's link,
 * as a sign-in's last step may. */
static gpointer send_on(gpointer data)
{
    static const char ANSWER[] = "HTTP/1.1 302 Found\r\nLocation: claude://login?code=2\r\n"
        "Content-Length: 0\r\nConnection: close\r\n\r\n";
    for (;;) {
        int at = accept(GPOINTER_TO_INT(data), NULL, NULL);
        char asked[4096];
        if (at < 0 || read(at, asked, sizeof asked) < 0 || write(at, ANSWER, sizeof ANSWER - 1) < 0)
            return NULL;
        close(at);
    }
}

/* The address of one, started. */
static char *start_server(void)
{
    struct sockaddr_in where = { .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK) };
    socklen_t size = sizeof where;
    int listening = socket(AF_INET, SOCK_STREAM, 0);
    if (bind(listening, (struct sockaddr *)&where, size) || listen(listening, 4)
        || getsockname(listening, (struct sockaddr *)&where, &size))
        return NULL;
    g_thread_unref(g_thread_new("server", send_on, GINT_TO_POINTER(listening)));
    return g_strdup_printf("http://127.0.0.1:%d/", ntohs(where.sin_port));
}

/* The links and the failures `page` says within `seconds`, a line each. */
static char *said(SwPage *page, double seconds)
{
    GString *all = g_string_new(NULL);
    gint64 until = g_get_monotonic_time() + (gint64)(seconds * G_USEC_PER_SEC);
    while (g_get_monotonic_time() < until) {
        sw_pump();
        char *event;
        while ((event = sw_page_next_event(page))) {
            if (g_str_has_prefix(event, "app\t") || g_str_has_prefix(event, "failed\t"))
                g_string_append_printf(all, "%s\n", event);
            sw_free(event);
        }
        g_usleep(10000);
    }
    return g_string_free(all, FALSE);
}

static int check(const char *what, SwPage *page, const char *html, const char *wanted)
{
    sw_page_load(page, html);
    char *got = said(page, 2.0);
    int wrong = strcmp(got, wanted) != 0;
    printf("links_test: %s: %s\n", what, wrong ? got : "as it should be");
    g_free(got);
    return wrong;
}

int main(void)
{
    if (!sw_start("/tmp/web-data", "/tmp/web-cache", "/tmp", NULL))
        return 1;
    SwPage *page = sw_page_new(800, 600, 1.0);
    int failed = 0;
    failed |= check("a page that goes to an app's link", page,
        "data:text/html,<body><script>location.href='claude://login/google-auth?code=a%2520b'</script>",
        "app\tclaude://login/google-auth?code=a%20b\n");
    char *server = start_server();
    failed |= !server || check("a server that sends the page to one", page, server, "app\tclaude://login?code=2\n");
    g_free(server);
    failed |= check("a frame in a page that does", page,
        "data:text/html,<body><iframe src='zoommtg://join?n=1'></iframe>",
        "app\tzoommtg://join?n=1\n");
    failed |= check("pages of the web and of its own", page,
        "data:text/html,<body><iframe src='about:blank'></iframe><iframe src='data:text/html,x'></iframe>"
        "<script>document.body.append(Object.assign(document.createElement('iframe'),"
        "{src:URL.createObjectURL(new Blob(['x'],{type:'text/html'}))}))</script>",
        "");
    sw_page_free(page);
    if (failed) {
        fprintf(stderr, "links_test: failed\n");
        return 1;
    }
    printf("links_test: ok\n");
    return 0;
}
