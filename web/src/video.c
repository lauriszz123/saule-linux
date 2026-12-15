/*
 * GStreamer made ready for the pages' video.
 *
 * Its list of what it has (the registry) is kept in the app's cache under
 * a name of when the system's plugins and graphics drivers last changed,
 * and made in the app's own process, which sees the graphics chip: a list
 * made where VA-API found no chip, or before its driver was installed,
 * was kept and read by every page after, which then decoded all video on
 * the processor. Which of VA-API's decoders there are is said where a
 * report finds it.
 *
 * Made on a thread of its own: after an update, when every plugin is
 * looked at again, it took 6 s on a tablet's Atom, and the window stood
 * still for all of it. The pages are not started until it is done (they
 * read the same list).
 */

#define _GNU_SOURCE
#include "video.h"

#include <glib.h>
#include <glib/gstdio.h>
#include <gst/gst.h>
#include <string.h>

static gboolean started;
static GThread *worker;
static gint ready;
static GThread *asker;
static GThread *maker;
static char *registry;

/* Where the list is kept, set for GStreamer and for the pages started
 * after (they inherit it); older lists go. On the thread that asks: the
 * environment is not changed while another thread reads it. */
static void video_env(const char *cache_dir)
{
    /* A video decoded on the chip where it can be: VA-API's decoders
     * before the processor's (an absent one is passed over). */
    g_setenv("GST_PLUGIN_FEATURE_RANK",
        "vah264dec:MAX,vah265dec:MAX,vavp8dec:MAX,vavp9dec:MAX,vaav1dec:MAX,vampeg2dec:MAX", FALSE);
    if (g_getenv("GST_REGISTRY") || !cache_dir || !*cache_dir) {
        registry = g_strdup(g_getenv("GST_REGISTRY") ? g_getenv("GST_REGISTRY") : "");
        return;
    }
    GStatBuf plugins = { 0 }, drivers = { 0 };
    g_stat("/usr/lib/x86_64-linux-gnu/gstreamer-1.0", &plugins);
    g_stat("/usr/lib/x86_64-linux-gnu/dri", &drivers);
    char *dir = g_build_filename(cache_dir, "gstreamer", NULL);
    g_mkdir_with_parents(dir, 0700);
    char *name = g_strdup_printf("registry-%ld-%ld.bin", (long)plugins.st_mtime, (long)drivers.st_mtime);
    GDir *folder = g_dir_open(dir, 0, NULL);
    if (folder) {
        const char *entry;
        while ((entry = g_dir_read_name(folder))) {
            if (g_str_has_prefix(entry, "registry-") && strcmp(entry, name) != 0) {
                char *old = g_build_filename(dir, entry, NULL);
                g_unlink(old);
                g_free(old);
            }
        }
        g_dir_close(folder);
    }
    registry = g_build_filename(dir, name, NULL);
    g_setenv("GST_REGISTRY", registry, TRUE);
    g_free(name);
    g_free(dir);
}

static gpointer video_make(gpointer data)
{
    gint64 began = g_get_monotonic_time();
    maker = g_thread_self();
    gst_init(NULL, NULL);
    static const char *decoders[] = { "vah264dec", "vah265dec", "vavp8dec", "vavp9dec", "vaav1dec" };
    GString *found = g_string_new(NULL);
    for (unsigned i = 0; i < G_N_ELEMENTS(decoders); i++) {
        GstElementFactory *factory = gst_element_factory_find(decoders[i]);
        if (factory) {
            g_string_append_printf(found, "%s%s", found->len ? " " : "", decoders[i]);
            gst_object_unref(factory);
        }
    }
    g_printerr("web: video decoded on the graphics chip: %s (GStreamer ready in %.1f s)\n",
        found->len ? found->str : "none (no VA-API decoder: the processor decodes)",
        (double)(g_get_monotonic_time() - began) / G_USEC_PER_SEC);
    g_string_free(found, TRUE);
    g_atomic_int_set(&ready, 1);
    return NULL;
}

int video_prepare(const char *cache_dir)
{
    if (!started) {
        started = TRUE;
        asker = g_thread_self();
        video_env(cache_dir);
        worker = g_thread_new("saule-video", video_make, NULL);
    }
    return g_atomic_int_get(&ready);
}

void video_wait(const char *cache_dir)
{
    video_prepare(cache_dir);
    if (worker) {
        g_thread_join(worker);
        worker = NULL;
    }
}

int video_made_elsewhere(void)
{
    return g_atomic_int_get(&ready) && maker != asker;
}

const char *video_registry(void)
{
    return registry ? registry : "";
}
