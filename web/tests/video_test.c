/*
 * video.c: GStreamer made ready on a thread of its own, its list kept in
 * the cache under a name of the plugins' and drivers' times, older lists
 * gone. Built and run by `scripts/build-wpe.sh test`, in the tree the
 * engine is built in.
 */

#include "../src/video.h"

#include <glib.h>
#include <glib/gstdio.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failed;

#define CHECK(what) do { \
    if (!(what)) { \
        fprintf(stderr, "video_test: %s:%d: %s\n", __FILE__, __LINE__, #what); \
        failed = 1; \
    } \
} while (0)

int main(void)
{
    g_unsetenv("GST_REGISTRY");
    char *cache = g_dir_make_tmp("video-test-XXXXXX", NULL);
    CHECK(cache != NULL);
    char *dir = g_build_filename(cache, "gstreamer", NULL);
    g_mkdir_with_parents(dir, 0700);
    char *old = g_build_filename(dir, "registry-1-1.bin", NULL);
    g_file_set_contents(old, "old", -1, NULL);

    /* Asked, it is begun and the asker goes on: the list is made on
     * another thread. */
    video_prepare(cache);
    const char *registry = video_registry();
    CHECK(g_str_has_prefix(registry, dir));
    CHECK(strcmp(g_getenv("GST_REGISTRY"), registry) == 0);
    CHECK(strcmp(g_getenv("GST_PLUGIN_FEATURE_RANK") ? g_getenv("GST_PLUGIN_FEATURE_RANK") : "", "") != 0);
    /* An older list went. */
    CHECK(!g_file_test(old, G_FILE_TEST_EXISTS));

    /* Asked again, until it says it is ready. */
    gint64 until = g_get_monotonic_time() + 60 * G_USEC_PER_SEC;
    while (!video_prepare(cache) && g_get_monotonic_time() < until)
        g_usleep(1000);
    CHECK(video_prepare(cache) == 1);
    CHECK(video_made_elsewhere());
    CHECK(g_file_test(registry, G_FILE_TEST_EXISTS));

    /* Waited for once ready: back at once, and it is not made again. */
    video_wait(cache);
    CHECK(video_prepare(cache) == 1);
    CHECK(strcmp(video_registry(), registry) == 0);

    if (failed)
        return 1;
    printf("video_test: passed\n");
    return 0;
}
