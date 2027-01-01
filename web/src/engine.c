/*
 * The web engine in a Saule app: WPE WebKit, its pages drawn for Shine.
 *
 * WPE WebKit draws a page into buffers and hands each finished frame to a
 * "platform", which shows it and says when it was shown. This is that
 * platform for Saule (SauleDisplay, SauleToplevel, SauleView: one
 * toplevel and one view a page), and the few calls lib.rs makes of it:
 * a flat API, the GObject side kept here.
 *
 * Frames reach the app one of two ways:
 *
 *   - GPU buffers (dma-bufs), where the app draws on a graphics chip that
 *     WebKit can draw on too: the page's buffers are made into images
 *     once (Shine's Graphics.newImageFromBuffers) and the frame to show is
 *     which of them it is. Nothing is copied.
 *   - Shared memory otherwise: WebKit draws on the processor, and the part
 *     of each frame that changed is copied into memory of the page's own
 *     (a memfd), which the app's image is made from
 *     (Graphics.newImageFromMemory) and reloads from.
 *
 * A frame is shown when the app says so (sw_page_presented): only then
 * is WebKit told it was rendered, so a page draws no faster than the app
 * shows it, and the buffer shown before is given back.
 *
 * Everything runs on the app's thread, in GLib's default main context,
 * which the app runs a turn of on each of its own (sw_pump) and waits on
 * as it waits for input (sw_wait).
 *
 * What a page says that the app has to act on (a new tab wanted, an alert,
 * a <select>'s list, a download that finished) is queued as text, one
 * event a line, tab-separated, and taken with sw_page_next_event.
 */

#define _GNU_SOURCE
#include "drag.h"
#include "engine.h"
#include "extensions.h"
#include "memory.h"
#include "video.h"

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <dirent.h>
#include <dlfcn.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#include <epoxy/egl.h>
#include <gbm.h>
#include <glib/gstdio.h>
#include <libsoup/soup.h>
#include <wpe/webkit.h>
#include <wpe/wpe-platform.h>

/* ---------------------------------------------------------------------- */
/* The display                                                              */
/* ---------------------------------------------------------------------- */

#define SAULE_TYPE_DISPLAY (saule_display_get_type())
G_DECLARE_FINAL_TYPE(SauleDisplay, saule_display, SAULE, DISPLAY, WPEDisplay)

struct _SauleDisplay {
    WPEDisplay parent;
    gboolean gpu;
    char *render_node;
    int gbm_fd;
    struct gbm_device *gbm;
    EGLDisplay egl;
    WPEDRMDevice *drm;
    WPEKeymap *keymap;
    /* What pages are drawn in (see display_get_preferred_buffer_formats). */
    WPEBufferFormats *formats;
};

G_DEFINE_FINAL_TYPE(SauleDisplay, saule_display, WPE_TYPE_DISPLAY)

#define SAULE_TYPE_TOPLEVEL (saule_toplevel_get_type())
G_DECLARE_FINAL_TYPE(SauleToplevel, saule_toplevel, SAULE, TOPLEVEL, WPEToplevel)

struct _SauleToplevel {
    WPEToplevel parent;
    SwPage *page;
};

G_DEFINE_FINAL_TYPE(SauleToplevel, saule_toplevel, WPE_TYPE_TOPLEVEL)

#define SAULE_TYPE_VIEW (saule_view_get_type())
G_DECLARE_FINAL_TYPE(SauleView, saule_view, SAULE, VIEW, WPEView)

struct _SauleView {
    WPEView parent;
    SwPage *page;
};

G_DEFINE_FINAL_TYPE(SauleView, saule_view, WPE_TYPE_VIEW)

/* The page's text input: only told when a box that takes typing gains
 * or loses the keyboard, which is when the app brings the on-screen
 * keyboard up and puts it away. */
G_DECLARE_FINAL_TYPE(SauleInput, saule_input, SAULE, INPUT, WPEInputMethodContext)

struct _SauleInput {
    WPEInputMethodContext parent;
    /* A box on the page has the input method. */
    gboolean focused;
    /* What the app was last told: the on-screen keyboard is wanted. */
    gboolean said;
};

G_DEFINE_FINAL_TYPE(SauleInput, saule_input, WPE_TYPE_INPUT_METHOD_CONTEXT)

static WPEInputMethodContext *display_create_input(WPEDisplay *display, WPEView *view);

static SauleDisplay *the_display;
/* The pages there are, to tell of a change in what they are drawn in. */
static GPtrArray *the_pages;
/* Pages drawn in linear buffers only (see sw_buffers_linear). */
static gboolean linear_only;
static WebKitNetworkSession *the_session;
static WebKitWebContext *the_context;
static char *downloads_dir;

/* A small computer (see small_computer): pages kept leaner there. */
static gboolean small;
/* Whether pages are painted on the graphics chip (see paints_on_gpu). */
static gboolean gpu_paints;

static gboolean display_connect(WPEDisplay *display, GError **error)
{
    (void)display;
    (void)error;
    return TRUE;
}

static WPEView *display_create_view(WPEDisplay *display)
{
    WPEView *view = WPE_VIEW(g_object_new(SAULE_TYPE_VIEW, "display", display, NULL));
    WPEToplevel *toplevel = WPE_TOPLEVEL(g_object_new(SAULE_TYPE_TOPLEVEL, "display", display, NULL));
    wpe_view_set_toplevel(view, toplevel);
    g_object_unref(toplevel);
    return view;
}

/* Each of GBM_BACKENDS_PATH and LIBGL_DRIVERS_PATH pointed into the
 * system's own Mesa (SHINE_GL_DIR's gbm/ and dri/) where it has them and
 * the variable is not set already: the names of those set, to take away
 * again with drop_own_mesa(). Shine opens that Mesa's libgbm and libEGL in
 * this process, but its GBM backend is looked for by path: without this
 * the system's libgbm loaded the command-line tools' (another Mesa's
 * dri_gbm.so), and eglInitialize called into nothing. Set only while the
 * display starts, as Shine does, so that WebKit's own processes keep the
 * tools' Mesa they were built with. */
static GPtrArray *use_own_mesa(void)
{
    GPtrArray *set = g_ptr_array_new();
    const char *folder = g_getenv("SHINE_GL_DIR");
    if (!folder || !*folder)
        return set;
    const char *names[][2] = {{"GBM_BACKENDS_PATH", "gbm"}, {"LIBGL_DRIVERS_PATH", "dri"}};
    for (gsize i = 0; i < G_N_ELEMENTS(names); i++) {
        char *path = g_build_filename(folder, names[i][1], NULL);
        if (!g_getenv(names[i][0]) && g_file_test(path, G_FILE_TEST_IS_DIR)) {
            g_setenv(names[i][0], path, TRUE);
            g_ptr_array_add(set, (gpointer)names[i][0]);
        }
        g_free(path);
    }
    return set;
}

static void drop_own_mesa(GPtrArray *set)
{
    for (guint i = 0; i < set->len; i++)
        g_unsetenv(g_ptr_array_index(set, i));
    g_ptr_array_free(set, TRUE);
}

/* The chip's EGL display, on GBM over its render node: what WebKit's
 * processes draw with. None when the app draws on the processor. */
static gpointer display_get_egl_display(WPEDisplay *display, GError **error)
{
    SauleDisplay *self = SAULE_DISPLAY(display);
    if (!self->gpu) {
        g_set_error_literal(error, WPE_EGL_ERROR, WPE_EGL_ERROR_NOT_AVAILABLE, "drawing on the processor");
        return NULL;
    }
    if (self->egl)
        return self->egl;
    self->gbm_fd = open(self->render_node, O_RDWR | O_CLOEXEC);
    if (self->gbm_fd < 0) {
        g_set_error(error, WPE_EGL_ERROR, WPE_EGL_ERROR_NOT_AVAILABLE, "can't open %s", self->render_node);
        return NULL;
    }
    GPtrArray *own = use_own_mesa();
    self->gbm = gbm_create_device(self->gbm_fd);
    if (!self->gbm) {
        drop_own_mesa(own);
        g_set_error(error, WPE_EGL_ERROR, WPE_EGL_ERROR_NOT_AVAILABLE, "no GBM device for %s", self->render_node);
        return NULL;
    }
    self->egl = eglGetPlatformDisplayEXT(EGL_PLATFORM_GBM_KHR, self->gbm, NULL);
    /* Started here, while the drivers are looked for in the right place;
     * WebKit's own eglInitialize then finds it started. */
    gboolean started = self->egl != EGL_NO_DISPLAY && eglInitialize(self->egl, NULL, NULL);
    drop_own_mesa(own);
    if (!started) {
        self->egl = NULL;
        g_set_error(error, WPE_EGL_ERROR, WPE_EGL_ERROR_NOT_AVAILABLE, "no EGL display for %s", self->render_node);
        return NULL;
    }
    return self->egl;
}

/* The primary node (/dev/dri/cardN) of the chip `render_node` belongs to,
 * which WPE's DRM device must have: sysfs lists both under the chip's
 * device. The render node itself where there is none to be found. */
/* A computer with less than 3 GB of memory, or two threads or fewer (a
 * netbook's Atom, a Bay Trail tablet): on one, a page's video is asked
 * for in H.264 (see codecs_wanted), its back-and-forward pages are not
 * kept, WebKit gives memory back sooner, and JavaScript is not compiled
 * by its slowest, hungriest compiler (FTL), which on an Atom took a
 * thread of its own for seconds at a time. */
static gboolean small_computer(void)
{
    long pages = sysconf(_SC_PHYS_PAGES);
    long page_size = sysconf(_SC_PAGE_SIZE);
    long threads = sysconf(_SC_NPROCESSORS_ONLN);
    double gb = pages > 0 && page_size > 0 ? (double)pages * (double)page_size / (1024.0 * 1024.0 * 1024.0) : 0.0;
    return (gb > 0.0 && gb < 3.0) || (threads > 0 && threads <= 2);
}

/* Sixteen threads or more: a processor that decodes VP9 and AV1 itself
 * without the page noticing. */
static gboolean big_computer(void)
{
    long threads = sysconf(_SC_NPROCESSORS_ONLN);
    return threads >= 16;
}

/* Memory in MB. */
static unsigned memory_mb(void)
{
    long pages = sysconf(_SC_PHYS_PAGES);
    long page_size = sysconf(_SC_PAGE_SIZE);
    if (pages <= 0 || page_size <= 0)
        return 0;
    return (unsigned)((double)pages * (double)page_size / (1024.0 * 1024.0));
}

/* Whether pages are painted on the graphics chip as well as put
 * together on it: not where the app says the chip can't
 * (SAULE_WEB_PAINT=cpu, for one with only OpenGL ES 2, as the HP Mini's
 * Pineview: four texture lookups a shader). WebKit paints with Skia,
 * whose shaders such a chip fails to compile, every frame. */
/* What every page is given before its own scripts run, one for all the
 * pages. On a tablet (SAULE_WEB_TOUCH, see sw_start) a page is told of
 * five touch points, as an iPad's Safari tells it: WebKit says none on
 * anything but an iPhone or iPad, and a page that looks there took the
 * tablet for a computer with a mouse in one place and for a touchscreen
 * in another (Vimm's Lair's emulator, EmulatorJS, failed to start a game
 * on a menu button it never made). */
/* A page that asks for full screen within a moment of a click or a key
 * (a video's full-screen button) and is refused (by WebKit, for no user
 * activation it saw) is asked again by the engine, whose scripts run as
 * the person's own gesture: YouTube's button did nothing while its F key
 * worked. The original request is kept for that; why it was refused is
 * said on the engine's error output. */
static const char FULLSCREEN_SCRIPT[] =
    "(function () {"
    " var last = 0;"
    " var mark = function (e) { if (e.isTrusted) last = Date.now(); };"
    " ['pointerdown', 'pointerup', 'click', 'keydown'].forEach(function (t) { addEventListener(t, mark, true); });"
    " var asked = null;"
    " var P = Element.prototype, R = P.requestFullscreen, W = P.webkitRequestFullscreen;"
    " var V = window.HTMLVideoElement && HTMLVideoElement.prototype.webkitEnterFullscreen;"
    " if (!R) return;"
    " var ask = function (el, why) {"
    "  if (Date.now() - last > 1500 || document.fullscreenElement) return;"
    "  asked = { el: el, at: Date.now() };"
    "  try { webkit.messageHandlers.sauleFullscreen.postMessage(String(why)); } catch (x) {}"
    " };"
    " Object.defineProperty(window, '__sauleFullscreenAgain', { value: function () {"
    "  var a = asked; asked = null;"
    "  if (a && Date.now() - a.at < 3000 && a.el.isConnected && !document.fullscreenElement) R.call(a.el).catch(function () {});"
    " } });"
    " P.requestFullscreen = function () {"
    "  var el = this, p = R.apply(el, arguments);"
    "  p.catch(function (e) { ask(el, e && e.message); });"
    "  return p;"
    " };"
    " var later = function (el, how) { setTimeout(function () { ask(el, how + ' did nothing'); }, 400); };"
    " if (W) P.webkitRequestFullscreen = P.webkitRequestFullScreen = function () { W.apply(this, arguments); later(this, 'webkitRequestFullscreen'); };"
    " if (V) HTMLVideoElement.prototype.webkitEnterFullscreen = HTMLVideoElement.prototype.webkitEnterFullScreen ="
    "  function () { try { V.apply(this, arguments); } catch (x) {} later(this, 'webkitEnterFullscreen'); };"
    "})();";

static void ask_fullscreen_again(void);

static void fullscreen_refused(WebKitUserContentManager *content, JSCValue *why, gpointer data)
{
    char *text = jsc_value_to_string(why);
    fprintf(stderr, "web: a page's full screen was refused (%s): asked again\n", text ? text : "");
    g_free(text);
    ask_fullscreen_again();
}

/* The page last pressed: what is dragged is dragged out of it. */
static SwPage *pressed;

static WebKitWebView *pressed_view(void);
static void drag_told(WebKitWebView *web, const char *what, const char *first, const char *second);

/* Where the page is scrolled to: said by the page itself as it scrolls, a
 * frame at a time, and told the app when it changed ("scrolled\t<y>"): the
 * window fades the page out under its bar once it is scrolled, as every
 * other list. Said from a world of its own, which the page's scripts don't
 * see.
 *
 * It was asked of the page after every press, and WebKit takes back what a
 * press allows a page (full screen, a window, the clipboard) after a
 * script run from outside: by the click it was gone, and a video's own
 * full-screen button did nothing. So nothing is run on a page as it is
 * pressed: only once it has come, its number, as all pages share what
 * hears them. */
#define SCROLL_WORLD "sauleScroll"

static const char SCROLL_SCRIPT[] =
    "(function () {"
    " var number = 0, last = -1, due = false;"
    " var tell = function () {"
    "  due = false;"
    "  var y = Math.max(0, Math.round(window.scrollY));"
    "  if (!number || y === last) return;"
    "  last = y;"
    "  webkit.messageHandlers.sauleScroll.postMessage(number + ' ' + y);"
    " };"
    " addEventListener('scroll', function () {"
    "  if (!due) { due = true; requestAnimationFrame(tell); }"
    " }, { passive: true });"
    " globalThis.sauleScrolls = function (n) { number = n; last = -1; tell(); };"
    "})();";

static void scroll_told(WebKitUserContentManager *content, JSCValue *said, gpointer data);

static WebKitUserContentManager *page_content(void)
{
    static WebKitUserContentManager *content;
    if (content)
        return content;
    /* Shared with the extensions (extensions.c): blockers, scripts and
     * style sheets. */
    content = extensions_content();
    WebKitUserScript *fullscreen = webkit_user_script_new(FULLSCREEN_SCRIPT,
        WEBKIT_USER_CONTENT_INJECT_TOP_FRAME, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, NULL, NULL);
    webkit_user_content_manager_add_script(content, fullscreen);
    webkit_user_script_unref(fullscreen);
    webkit_user_content_manager_register_script_message_handler(content, "sauleFullscreen", NULL);
    g_signal_connect(content, "script-message-received::sauleFullscreen", G_CALLBACK(fullscreen_refused), NULL);
    drag_content(content, pressed_view, drag_told);
    webkit_user_content_manager_register_script_message_handler(content, "sauleScroll", SCROLL_WORLD);
    g_signal_connect(content, "script-message-received::sauleScroll", G_CALLBACK(scroll_told), NULL);
    WebKitUserScript *scrolls = webkit_user_script_new_for_world(SCROLL_SCRIPT, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, SCROLL_WORLD, NULL, NULL);
    webkit_user_content_manager_add_script(content, scrolls);
    webkit_user_script_unref(scrolls);
    if (g_strcmp0(g_getenv("SAULE_WEB_TOUCH"), "1") == 0) {
        WebKitUserScript *script = webkit_user_script_new(
            "Object.defineProperty(Navigator.prototype, 'maxTouchPoints',"
            " {get: function () { return 5; }, configurable: true});",
            WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, NULL, NULL);
        webkit_user_content_manager_add_script(content, script);
        webkit_user_script_unref(script);
    }
    return content;
}

/* A setting of WebKit's that is not in its API, by name, turned off. */
static void feature_off(WebKitSettings *settings, const char *name)
{
    WebKitFeatureList *all = webkit_settings_get_all_features();
    for (gsize i = 0; i < webkit_feature_list_get_length(all); i++) {
        WebKitFeature *feature = webkit_feature_list_get(all, i);
        if (g_strcmp0(webkit_feature_get_identifier(feature), name) == 0) {
            webkit_settings_set_feature_enabled(settings, feature, FALSE);
            break;
        }
    }
    webkit_feature_list_unref(all);
}

static gboolean paints_on_gpu(void)
{
    const char *paint = g_getenv("SAULE_WEB_PAINT");
    return !(paint && strcmp(paint, "cpu") == 0);
}

/* What a page's video is asked in (WebKit's
 * media-content-types-requiring-hardware-support, globs split by
 * colons): VP9 and AV1 only where the chip decodes them, so YouTube and
 * the like send H.264 elsewhere, which most chips decode and a processor
 * decodes for a fraction of what VP9 takes (libvpx kept an Atom N450
 * busy on its own, and four threads of a Skylake i7, whose chip decodes
 * H.264 but not VP9). Not on a big desktop (see big_computer), whose
 * processor takes VP9 at sizes H.264 isn't sent in. */
static const char *codecs_wanted =
    "video/*; codecs=\"vp09*\":video/*; codecs=\"vp9*\":"
    "video/*; codecs=\"av01*\":video/*; codecs=\"av1*\"";

static char *primary_node_of(const char *render_node)
{
    const char *name = strrchr(render_node, '/');
    name = name ? name + 1 : render_node;
    char *dir = g_strdup_printf("/sys/class/drm/%s/device/drm", name);
    char *primary = NULL;
    DIR *nodes = opendir(dir);
    if (nodes) {
        struct dirent *node;
        while (!primary && (node = readdir(nodes))) {
            if (g_str_has_prefix(node->d_name, "card"))
                primary = g_strdup_printf("/dev/dri/%s", node->d_name);
        }
        closedir(nodes);
    }
    g_free(dir);
    return primary ? primary : g_strdup(render_node);
}

static WPEDRMDevice *display_get_drm_device(WPEDisplay *display)
{
    SauleDisplay *self = SAULE_DISPLAY(display);
    return self->gpu ? self->drm : NULL;
}

/* The buffers WebKit is to draw pages in: XRGB/ARGB 8888 with only the
 * layouts the chip both draws in and the app's window can show, which
 * is one plane apiece. Left to itself WebKit takes any the driver lists,
 * and on Intel that includes compressed ones (Y_TILED_CCS and the like)
 * with a second plane of their own, which the window can't take: the
 * app then drew every page on the processor from its next start on. */
static WPEBufferFormats *display_get_preferred_buffer_formats(WPEDisplay *display)
{
    SauleDisplay *self = SAULE_DISPLAY(display);
    if (!self->gpu || !self->drm)
        return NULL;
    if (self->formats)
        return self->formats;
    GError *error = NULL;
    EGLDisplay egl = display_get_egl_display(display, &error);
    g_clear_error(&error);
    WPEBufferFormatsBuilder *builder = wpe_buffer_formats_builder_new(self->drm);
    wpe_buffer_formats_builder_append_group(builder, NULL, WPE_BUFFER_FORMAT_USAGE_RENDERING);
    static const guint32 fourccs[] = { 0x34325258 /* XR24 */, 0x34325241 /* AR24 */ };
    gboolean queries = egl && epoxy_has_egl_extension(egl, "EGL_EXT_image_dma_buf_import_modifiers");
    for (unsigned f = 0; f < G_N_ELEMENTS(fourccs); f++) {
        gboolean linear = FALSE;
        EGLint count = 0;
        if (queries && !linear_only && eglQueryDmaBufModifiersEXT(egl, (EGLint)fourccs[f], 0, NULL, NULL, &count) && count > 0) {
            EGLuint64KHR *modifiers = g_new0(EGLuint64KHR, count);
            EGLBoolean *external = g_new0(EGLBoolean, count);
            if (eglQueryDmaBufModifiersEXT(egl, (EGLint)fourccs[f], count, modifiers, external, &count)) {
                for (EGLint i = 0; i < count; i++) {
                    if (external[i])
                        continue;
                    if (self->gbm && gbm_device_get_format_modifier_plane_count(self->gbm, fourccs[f], modifiers[i]) != 1)
                        continue;
                    wpe_buffer_formats_builder_append_format(builder, fourccs[f], modifiers[i]);
                    linear = linear || modifiers[i] == 0;
                }
            }
            g_free(modifiers);
            g_free(external);
        }
        /* Linear always, last: what any chip shares. */
        if (!linear)
            wpe_buffer_formats_builder_append_format(builder, fourccs[f], 0);
    }
    self->formats = wpe_buffer_formats_builder_end(builder);
    return self->formats;
}

static WPEKeymap *display_get_keymap(WPEDisplay *display)
{
    return SAULE_DISPLAY(display)->keymap;
}

static void saule_display_finalize(GObject *object)
{
    SauleDisplay *self = SAULE_DISPLAY(object);
    g_clear_object(&self->keymap);
    g_clear_object(&self->formats);
    if (self->drm)
        wpe_drm_device_unref(self->drm);
    if (self->gbm)
        gbm_device_destroy(self->gbm);
    if (self->gbm_fd >= 0)
        close(self->gbm_fd);
    g_free(self->render_node);
    G_OBJECT_CLASS(saule_display_parent_class)->finalize(object);
}

static void saule_display_class_init(SauleDisplayClass *klass)
{
    G_OBJECT_CLASS(klass)->finalize = saule_display_finalize;
    WPEDisplayClass *display = WPE_DISPLAY_CLASS(klass);
    display->connect = display_connect;
    display->create_view = display_create_view;
    display->get_egl_display = display_get_egl_display;
    display->get_drm_device = display_get_drm_device;
    display->get_preferred_buffer_formats = display_get_preferred_buffer_formats;
    display->get_keymap = display_get_keymap;
    display->create_input_method_context = display_create_input;
}

static void saule_display_init(SauleDisplay *self)
{
    self->gbm_fd = -1;
}

/* ---------------------------------------------------------------------- */
/* A page                                                                   */
/* ---------------------------------------------------------------------- */

#define MAX_BUFFERS 8

struct SwPage {
    WebKitWebView *web;
    WPEView *view;
    unsigned version;

    /* The mouse buttons held down, as WPE's modifiers: said with every
       move, or a drag reads as the pointer passing over (no text was
       selected by dragging across it). */
    guint held_buttons;

    /* The frame waiting to be shown, and the one shown. */
    WPEBuffer *pending;
    WPEBuffer *shown;
    unsigned frame;

    /* On a small computer, when WebKit was last told a frame was shown,
     * when the page was last touched (or scrolled, or typed in), and the
     * wait before telling it of the next (see sw_page_presented). In
     * microseconds of g_get_monotonic_time. */
    gint64 told_at;
    gint64 touched_at;
    guint pace;
    /* When a pinch last moved: a step after a while is a new pinch's. */
    gint64 pinched_at;

    /* The page's own scale before it was first pinched (its fit on the
     * screen): a pinch does not take it smaller than that. 0 until then;
     * a new page starts again. */
    double rest_scale;

    /* Shared memory: the frames' pixels, copied. */
    int memory_fd;
    uint8_t *memory;
    size_t memory_size;
    int memory_w, memory_h, memory_stride;
    unsigned memory_version;
    int damage[4]; /* x0, y0, x1, y1 of what changed since the app looked */

    /* GPU buffers: the set WebKit draws in, in a stable order. */
    WPEBuffer *buffers[MAX_BUFFERS];
    int n_buffers;
    unsigned buffer_set;

    GQueue events;
    WebKitScriptDialog *dialog;
    WebKitOptionMenu *options;
    /* A file field clicked: the request, answered with
       sw_page_choose_files. */
    WebKitFileChooserRequest *files;
    gboolean fullscreen;
    /* A box on the page has the keyboard (what the app was told last). */
    gboolean editing;

    /* How far down the page is scrolled, in its points, as last told the
     * app (-1 before it is), and the number it says so by. */
    int scrolled;
    unsigned number;
};

static void page_event(SwPage *page, const char *format, ...) G_GNUC_PRINTF(2, 3);
static void listen_scroll(SwPage *page);

static void page_event(SwPage *page, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    g_queue_push_tail(&page->events, g_strdup_vprintf(format, args));
    va_end(args);
}


/* Tell the app whether the page wants the on-screen keyboard: a box has
   the input method, and WebKit does not hold the keyboard back for it.
   It does for a box a script focused with no tap or key behind it (a
   page's search box, focused as it loads; YouTube's), as iPadOS does,
   and lifts that when the box is tapped: the hints change then, with no
   new focus. */
static void input_tell(SauleInput *self)
{
    WPEInputMethodContext *context = WPE_INPUT_METHOD_CONTEXT(self);
    WPEInputHints hints = wpe_input_method_context_get_input_hints(context);
    gboolean wanted = self->focused && !(hints & WPE_INPUT_HINT_INHIBIT_OSK);
    if (wanted == self->said)
        return;
    self->said = wanted;
    WPEView *view = wpe_input_method_context_get_view(context);
    SwPage *page = view ? SAULE_VIEW(view)->page : NULL;
    if (page) {
        page->editing = wanted;
        page_event(page, "editing\t%d", wanted ? 1 : 0);
    }
}

/* Tell the app a box has the input method, or no longer has it, held
   back or not: a box a script focused takes a hardware keyboard's text
   once it is typed into, the on-screen keyboard staying down. */
static void input_box(SauleInput *self)
{
    WPEView *view = wpe_input_method_context_get_view(WPE_INPUT_METHOD_CONTEXT(self));
    SwPage *page = view ? SAULE_VIEW(view)->page : NULL;
    if (page)
        page_event(page, "box\t%d", self->focused ? 1 : 0);
}

static void input_focus_in(WPEInputMethodContext *context)
{
    SAULE_INPUT(context)->focused = TRUE;
    input_box(SAULE_INPUT(context));
    input_tell(SAULE_INPUT(context));
}

static void input_focus_out(WPEInputMethodContext *context)
{
    SAULE_INPUT(context)->focused = FALSE;
    input_box(SAULE_INPUT(context));
    input_tell(SAULE_INPUT(context));
}

static void input_hints_changed(GObject *object, GParamSpec *spec, gpointer data)
{
    (void)spec;
    (void)data;
    input_tell(SAULE_INPUT(object));
}

static void input_preedit(WPEInputMethodContext *context, gchar **text, GList **underlines, guint *cursor)
{
    (void)context;
    if (text)
        *text = g_strdup("");
    if (underlines)
        *underlines = NULL;
    if (cursor)
        *cursor = 0;
}

static gboolean input_filter(WPEInputMethodContext *context, WPEEvent *event)
{
    (void)context;
    (void)event;
    return FALSE;
}

static void saule_input_class_init(SauleInputClass *klass)
{
    WPEInputMethodContextClass *input = WPE_INPUT_METHOD_CONTEXT_CLASS(klass);
    input->get_preedit_string = input_preedit;
    input->filter_key_event = input_filter;
    input->focus_in = input_focus_in;
    input->focus_out = input_focus_out;
}

static void saule_input_init(SauleInput *self)
{
    g_signal_connect(self, "notify::input-hints", G_CALLBACK(input_hints_changed), NULL);
}

static WPEInputMethodContext *display_create_input(WPEDisplay *display, WPEView *view)
{
    (void)display;
    return WPE_INPUT_METHOD_CONTEXT(g_object_new(saule_input_get_type(), "view", view, NULL));
}

/* Text an event carries with no tab or line break in it. */
static char *one_line(const char *text)
{
    char *out = g_strdup(text ? text : "");
    for (char *c = out; *c; c++) {
        if (*c == '\t' || *c == '\n' || *c == '\r')
            *c = ' ';
    }
    return out;
}

static void damage_add(SwPage *page, int x0, int y0, int x1, int y1)
{
    if (page->damage[2] <= page->damage[0] || page->damage[3] <= page->damage[1]) {
        page->damage[0] = x0;
        page->damage[1] = y0;
        page->damage[2] = x1;
        page->damage[3] = y1;
        return;
    }
    page->damage[0] = MIN(page->damage[0], x0);
    page->damage[1] = MIN(page->damage[1], y0);
    page->damage[2] = MAX(page->damage[2], x1);
    page->damage[3] = MAX(page->damage[3], y1);
}

/* Memory for `w` × `h` pixels: kept while the size is, made anew when it
 * changes (and the app makes its image anew, seeing memory_version). */
static gboolean memory_for(SwPage *page, int w, int h)
{
    if (page->memory && page->memory_w == w && page->memory_h == h)
        return TRUE;
    if (page->memory) {
        munmap(page->memory, page->memory_size);
        page->memory = NULL;
    }
    if (page->memory_fd >= 0) {
        close(page->memory_fd);
        page->memory_fd = -1;
    }
    size_t size = (size_t)w * 4 * h;
    int fd = memfd_create("saule-web-page", MFD_CLOEXEC);
    if (fd < 0)
        return FALSE;
    if (ftruncate(fd, size) < 0) {
        close(fd);
        return FALSE;
    }
    void *map = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (map == MAP_FAILED) {
        close(fd);
        return FALSE;
    }
    page->memory_fd = fd;
    page->memory = map;
    page->memory_size = size;
    page->memory_w = w;
    page->memory_h = h;
    page->memory_stride = w * 4;
    page->memory_version++;
    damage_add(page, 0, 0, w, h);
    return TRUE;
}

/* A frame in shared memory: the rectangles that changed copied over. */
static void copy_frame(SwPage *page, WPEBufferSHM *buffer, const WPERectangle *damage, guint n_damage)
{
    int w = wpe_buffer_get_width(WPE_BUFFER(buffer));
    int h = wpe_buffer_get_height(WPE_BUFFER(buffer));
    gboolean fresh = !page->memory || page->memory_w != w || page->memory_h != h;
    if (!memory_for(page, w, h))
        return;
    gsize size = 0;
    const uint8_t *from = g_bytes_get_data(wpe_buffer_shm_get_data(buffer), &size);
    guint stride = wpe_buffer_shm_get_stride(buffer);
    WPERectangle whole = { 0, 0, w, h };
    if (fresh || !n_damage) {
        damage = &whole;
        n_damage = 1;
    }
    /* Damage is in the view's units; the buffer is that times its scale. */
    double scale = wpe_view_get_scale(page->view);
    for (guint i = 0; i < n_damage; i++) {
        const WPERectangle *r = &damage[i];
        int x0 = damage == &whole ? 0 : (int)(r->x * scale);
        int y0 = damage == &whole ? 0 : (int)(r->y * scale);
        int x1 = damage == &whole ? w : (int)((r->x + r->width) * scale + 0.999);
        int y1 = damage == &whole ? h : (int)((r->y + r->height) * scale + 0.999);
        x0 = CLAMP(x0, 0, w);
        x1 = CLAMP(x1, 0, w);
        y0 = CLAMP(y0, 0, h);
        y1 = CLAMP(y1, 0, h);
        if (x0 >= x1 || y0 >= y1)
            continue;
        for (int y = y0; y < y1; y++) {
            size_t at = (size_t)y * stride + (size_t)x0 * 4;
            size_t length = (size_t)(x1 - x0) * 4;
            if (at + length > size)
                break;
            memcpy(page->memory + (size_t)y * page->memory_stride + (size_t)x0 * 4, from + at, length);
        }
        damage_add(page, x0, y0, x1, y1);
    }
}

static int buffer_index(SwPage *page, WPEBuffer *buffer)
{
    for (int i = 0; i < page->n_buffers; i++) {
        if (page->buffers[i] == buffer)
            return i;
    }
    return -1;
}

static void forget_buffers(SwPage *page)
{
    for (int i = 0; i < page->n_buffers; i++)
        g_object_unref(page->buffers[i]);
    page->n_buffers = 0;
}

static void view_buffers_changed(WPEView *view, WPEBuffer **buffers, guint n_buffers)
{
    SwPage *page = SAULE_VIEW(view)->page;
    if (!page)
        return;
    forget_buffers(page);
    for (gsize i = 0; i < n_buffers && i < MAX_BUFFERS; i++) {
        if (!WPE_IS_BUFFER_DMA_BUF(buffers[i]))
            continue;
        page->buffers[page->n_buffers++] = g_object_ref(buffers[i]);
    }
    page->buffer_set++;
}

static gboolean view_render_buffer(WPEView *view, WPEBuffer *buffer, const WPERectangle *damage, guint n_damage, GError **error)
{
    (void)error;
    SwPage *page = SAULE_VIEW(view)->page;
    if (!page)
        return FALSE;
    if (WPE_IS_BUFFER_SHM(buffer)) {
        copy_frame(page, WPE_BUFFER_SHM(buffer), damage, n_damage);
    } else if (WPE_IS_BUFFER_DMA_BUF(buffer) && buffer_index(page, buffer) < 0) {
        /* Drawn in a buffer not announced: the set is what it is now. */
        if (page->n_buffers == MAX_BUFFERS)
            forget_buffers(page);
        page->buffers[page->n_buffers++] = g_object_ref(buffer);
        page->buffer_set++;
    }
    /* A frame not yet shown is overtaken: it was never on the screen. */
    if (page->pending && page->pending != buffer && page->pending != page->shown)
        wpe_view_buffer_released(view, page->pending);
    g_set_object(&page->pending, buffer);
    page->frame++;
    return TRUE;
}

static void view_set_cursor_from_name(WPEView *view, const char *name)
{
    SwPage *page = SAULE_VIEW(view)->page;
    if (page)
        page_event(page, "cursor\t%s", name);
}

static void saule_view_class_init(SauleViewClass *klass)
{
    WPEViewClass *view = WPE_VIEW_CLASS(klass);
    view->buffers_changed = view_buffers_changed;
    view->render_buffer = view_render_buffer;
    view->set_cursor_from_name = view_set_cursor_from_name;
}

static void saule_view_init(SauleView *self)
{
    (void)self;
}

static gboolean resize_view(WPEToplevel *toplevel, WPEView *view, gpointer data)
{
    (void)data;
    int width, height;
    wpe_toplevel_get_size(toplevel, &width, &height);
    wpe_view_resized(view, width, height);
    return FALSE;
}

static gboolean toplevel_resize_views(WPEToplevel *toplevel, int width, int height)
{
    wpe_toplevel_resized(toplevel, width, height);
    wpe_toplevel_foreach_view(toplevel, resize_view, NULL);
    return TRUE;
}

/* The page asked to go full screen, or to leave it (a video's button):
 * the app is told, and covers its window with the page. */
static gboolean toplevel_set_fullscreen(WPEToplevel *toplevel, gboolean fullscreen)
{
    SauleToplevel *self = SAULE_TOPLEVEL(toplevel);
    WPEToplevelState state = wpe_toplevel_get_state(toplevel);
    /* Said in the session's log, so a report shows whether a page's
       full-screen button reached this far. */
    fprintf(stderr, "web: the page %s full screen\n", fullscreen ? "goes" : "leaves");
    if (fullscreen)
        state |= WPE_TOPLEVEL_STATE_FULLSCREEN;
    else
        state &= ~WPE_TOPLEVEL_STATE_FULLSCREEN;
    wpe_toplevel_state_changed(toplevel, state);
    if (self->page) {
        self->page->fullscreen = fullscreen;
        self->page->version++;
        page_event(self->page, "fullscreen\t%d", fullscreen ? 1 : 0);
    }
    return TRUE;
}

static void saule_toplevel_class_init(SauleToplevelClass *klass)
{
    WPEToplevelClass *toplevel = WPE_TOPLEVEL_CLASS(klass);
    toplevel->resize = toplevel_resize_views;
    toplevel->set_fullscreen = toplevel_set_fullscreen;
}

static void saule_toplevel_init(SauleToplevel *self)
{
    (void)self;
}

/* ---------------------------------------------------------------------- */
/* What a page says                                                         */
/* ---------------------------------------------------------------------- */

static void changed(GObject *object, GParamSpec *spec, gpointer data)
{
    (void)object;
    (void)spec;
    ((SwPage *)data)->version++;
}

static void load_changed(WebKitWebView *web, WebKitLoadEvent event, gpointer data)
{
    (void)web;
    SwPage *page = data;
    page->version++;
    if (event == WEBKIT_LOAD_COMMITTED) {
        page->rest_scale = 0;
        listen_scroll(page);
    }
    if (event == WEBKIT_LOAD_FINISHED) {
        page_event(page, "loaded");
        /* A page opens where it was left (back, a reload) or at its top. */
        page->touched_at = g_get_monotonic_time();
        listen_scroll(page);
    }
}

static gboolean load_failed(WebKitWebView *web, WebKitLoadEvent event, const char *uri, GError *error, gpointer data)
{
    (void)web;
    (void)event;
    SwPage *page = data;
    if (g_error_matches(error, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED)
        || g_error_matches(error, WEBKIT_POLICY_ERROR, WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE))
        return FALSE;
    char *where = one_line(uri);
    char *why = one_line(error ? error->message : "");
    page_event(page, "failed\t%s\t%s", where, why);
    g_free(where);
    g_free(why);
    page->version++;
    return FALSE;
}

static const char TLS_PAGE[] =
    "<!DOCTYPE html><html><head><meta name=viewport content='width=device-width'>"
    "<style>body{font:17px system-ui,sans-serif;color:#1d1d1f;background:#f5f5f7;"
    "display:flex;align-items:center;justify-content:center;min-height:90vh;margin:0}"
    "div{max-width:30em;padding:2em;text-align:center}h1{font-size:28px}"
    "@media(prefers-color-scheme:dark){body{color:#f5f5f7;background:#1c1c1e}}</style></head>"
    "<body><div><h1>This Connection Is Not Private</h1>"
    "<p>This website may be impersonating “%s” to steal personal or financial information."
    " Go back to the previous page.</p></div></body></html>";

static gboolean load_failed_tls(WebKitWebView *web, const char *uri, GTlsCertificate *certificate, GTlsCertificateFlags errors, gpointer data)
{
    (void)certificate;
    (void)errors;
    SwPage *page = data;
    GUri *parsed = g_uri_parse(uri, G_URI_FLAGS_NONE, NULL);
    const char *host = parsed && g_uri_get_host(parsed) ? g_uri_get_host(parsed) : uri;
    char *escaped = g_markup_escape_text(host, -1);
    char *html = g_strdup_printf(TLS_PAGE, escaped);
    webkit_web_view_load_alternate_html(web, html, uri, NULL);
    g_free(html);
    g_free(escaped);
    if (parsed)
        g_uri_unref(parsed);
    char *where = one_line(uri);
    page_event(page, "tls\t%s", where);
    g_free(where);
    return TRUE;
}

/* A link or a script wants a new window: a new tab, which the app opens
 * with that address, or holds back as a pop-up. The page that asked gets
 * no handle to it. Said as "open ADDRESS HOW": "link" for a link the
 * person clicked that opens in a new window, "script" for a window a
 * page's script opened (`window.open`), as ad pop-ups are, on a click or
 * without one. */
static WebKitWebView *create(WebKitWebView *web, WebKitNavigationAction *action, gpointer data)
{
    (void)web;
    SwPage *page = data;
    WebKitURIRequest *request = webkit_navigation_action_get_request(action);
    char *where = one_line(request ? webkit_uri_request_get_uri(request) : "");
    int link = webkit_navigation_action_get_navigation_type(action) == WEBKIT_NAVIGATION_TYPE_LINK_CLICKED;
    page_event(page, "open\t%s\t%s", where, link ? "link" : "script");
    g_free(where);
    return NULL;
}

static void close_requested(WebKitWebView *web, gpointer data)
{
    (void)web;
    page_event(data, "close");
}

static gboolean script_dialog(WebKitWebView *web, WebKitScriptDialog *dialog, gpointer data)
{
    (void)web;
    SwPage *page = data;
    if (page->dialog) {
        webkit_script_dialog_close(page->dialog);
        webkit_script_dialog_unref(page->dialog);
    }
    page->dialog = webkit_script_dialog_ref(dialog);
    const char *kind = "alert";
    switch (webkit_script_dialog_get_dialog_type(dialog)) {
    case WEBKIT_SCRIPT_DIALOG_CONFIRM: kind = "confirm"; break;
    case WEBKIT_SCRIPT_DIALOG_PROMPT: kind = "prompt"; break;
    case WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM: kind = "leave"; break;
    default: break;
    }
    char *message = one_line(webkit_script_dialog_get_message(dialog));
    char *text = one_line(webkit_script_dialog_get_dialog_type(dialog) == WEBKIT_SCRIPT_DIALOG_PROMPT
        ? webkit_script_dialog_prompt_get_default_text(dialog) : "");
    page_event(page, "dialog\t%s\t%s\t%s", kind, message, text);
    g_free(message);
    g_free(text);
    return TRUE;
}

/* A <select> opened: its items for the app to show as a list, the one
 * chosen given back with sw_page_choose_option. */
static gboolean show_option_menu(WebKitWebView *web, WebKitOptionMenu *menu, WebKitRectangle *rect, gpointer data)
{
    (void)web;
    SwPage *page = data;
    if (page->options) {
        webkit_option_menu_close(page->options);
        g_object_unref(page->options);
    }
    page->options = g_object_ref(menu);
    GString *text = g_string_new(NULL);
    g_string_printf(text, "options\t%d\t%d\t%d\t%d", rect->x, rect->y, rect->width, rect->height);
    guint n = webkit_option_menu_get_n_items(menu);
    for (guint i = 0; i < n; i++) {
        WebKitOptionMenuItem *item = webkit_option_menu_get_item(menu, i);
        char *label = one_line(webkit_option_menu_item_get_label(item));
        /* Each item: whether it is a group's heading (h), off (d),
         * chosen (s) or an ordinary one (-), then its label. */
        char mark = webkit_option_menu_item_is_group_label(item) ? 'h'
            : !webkit_option_menu_item_is_enabled(item) ? 'd'
            : webkit_option_menu_item_is_selected(item) ? 's' : '-';
        g_string_append_printf(text, "\t%c%s", mark, label);
        g_free(label);
    }
    g_queue_push_tail(&page->events, g_string_free(text, FALSE));
    return TRUE;
}

/* A page's file field clicked (an <input type=file>): the app asks which
 * files, as "files MULTIPLE TYPES" (1 for more than one; the field's MIME
 * types, commas between), and gives them with sw_page_choose_files. With
 * nothing handling it WPE cancels it, and the click did nothing. */
static gboolean run_file_chooser(WebKitWebView *web, WebKitFileChooserRequest *request, gpointer data)
{
    (void)web;
    SwPage *page = data;
    if (page->files) {
        webkit_file_chooser_request_cancel(page->files);
        g_object_unref(page->files);
    }
    page->files = g_object_ref(request);
    const gchar *const *types = webkit_file_chooser_request_get_mime_types(request);
    char *joined = types ? g_strjoinv(",", (gchar **)types) : g_strdup("");
    page_event(page, "files\t%d\t%s", webkit_file_chooser_request_get_select_multiple(request) ? 1 : 0, joined);
    g_free(joined);
    return TRUE;
}

/* The files chosen for the field asked about, a path a line; "" for none
 * (cancelled). */
void sw_page_choose_files(SwPage *page, const char *paths)
{
    if (!page->files)
        return;
    if (!paths || !*paths) {
        webkit_file_chooser_request_cancel(page->files);
    } else {
        gchar **list = g_strsplit(paths, "\n", -1);
        webkit_file_chooser_request_select_files(page->files, (const gchar *const *)list);
        g_strfreev(list);
    }
    g_clear_object(&page->files);
}

/* The most of a file dropped that is handed to the page: it goes over in
 * the page's own script, as text. */
#define MAX_DROPPED (64 * 1024 * 1024)

static WebKitWebView *pressed_view(void)
{
    return pressed ? pressed->web : NULL;
}

/* "dragged PATH NAME": something is dragged out of the page, or a finger
 * held on it has it ready; "takes 1" and "takes 0": whether the page
 * takes it itself where the pointer is. */
static void drag_told(WebKitWebView *web, const char *what, const char *first, const char *second)
{
    SwPage *page = g_object_get_data(G_OBJECT(web), "saule-page");
    if (page)
        page_event(page, "%s\t%s\t%s", what, first, second);
}

void sw_page_lift(SwPage *page, double x, double y)
{
    double zoom = webkit_web_view_get_zoom_level(page->web);
    if (zoom <= 0.0)
        zoom = 1.0;
    pressed = page;
    drag_lift(page->web, x / zoom, y / zoom);
}

/* What the page is given for files dropped on it, at (x, y) in its CSS
 * pixels: as a browser gives files dragged from the desktop, a drag over
 * what is there and, where that takes it (it stops the browser's own way
 * with a drag, as every place for files does), a drop with the files. A
 * file field there has them chosen instead, as dropping on one does. A
 * place that takes none is said to, and the app opens them as Safari
 * does. */
static const char DROP_SCRIPT[] =
    "const dt = new DataTransfer();\n"
    "const named = names.split('\\n'), typed = types.split('\\n'), held = contents.split('\\n');\n"
    "for (let n = 0; n < count; n++) {\n"
    "  const raw = atob(held[n]);\n"
    "  const bytes = new Uint8Array(raw.length);\n"
    "  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);\n"
    "  dt.items.add(new File([bytes], named[n], {type: typed[n]}));\n"
    "}\n"
    "const seen = window.visualViewport;\n"
    "if (seen) { x = x / seen.scale + seen.offsetLeft; y = y / seen.scale + seen.offsetTop; }\n"
    "let at = document.elementFromPoint(x, y) || document.body;\n"
    /* Into a frame of the page's own site, and what a component holds. */
    "for (let deeper = true; deeper;) {\n"
    "  deeper = false;\n"
    "  let held = null;\n"
    "  try { held = at.localName === 'iframe' ? at.contentDocument : null; } catch (e) {}\n"
    "  if (held) { const box = at.getBoundingClientRect(); x -= box.left + at.clientLeft; y -= box.top + at.clientTop; }\n"
    "  const inner = (held || at.shadowRoot)?.elementFromPoint(x, y);\n"
    "  if (inner && inner !== at) { at = inner; deeper = true; }\n"
    "}\n"
    "const label = at.closest('label');\n"
    "const field = at.localName === 'input' ? at : label && label.control;\n"
    "if (field && field.type === 'file' && !field.disabled) {\n"
    "  if (!count) return 'large';\n"
    "  at = field;\n"
    "  const first = new DataTransfer();\n"
    "  for (const file of dt.files) if (at.multiple || !first.files.length) first.items.add(file);\n"
    "  at.files = first.files;\n"
    "  at.dispatchEvent(new Event('input', {bubbles: true}));\n"
    "  at.dispatchEvent(new Event('change', {bubbles: true}));\n"
    "  return 'field';\n"
    "}\n"
    "const said = {bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, dataTransfer: dt};\n"
    "at.dispatchEvent(new DragEvent('dragenter', said));\n"
    "const takes = !at.dispatchEvent(new DragEvent('dragover', said));\n"
    "if (!takes || !count) {\n"
    "  at.dispatchEvent(new DragEvent('dragleave', said));\n"
    "  return takes ? 'large' : 'left';\n"
    "}\n"
    "at.dispatchEvent(new DragEvent('drop', said));\n"
    "return 'dropped';\n";

/* A drop's script done. Where the page has no place for the files:
 * "undropped left PATH..."; where it has one and they are more than it can
 * be given, "undropped large PATH...". What went wrong is said on the
 * engine's error output. */
static void dropped(GObject *web, GAsyncResult *result, gpointer data)
{
    char *paths = data;
    GError *error = NULL;
    JSCValue *value = webkit_web_view_call_async_javascript_function_finish(WEBKIT_WEB_VIEW(web), result, &error);
    if (error) {
        g_printerr("saule-web: a drop: %s\n", error->message);
        g_error_free(error);
    }
    char *what = value && jsc_value_is_string(value) ? jsc_value_to_string(value) : NULL;
    SwPage *page = g_object_get_data(web, "saule-page");
    if (page && (g_strcmp0(what, "left") == 0 || g_strcmp0(what, "large") == 0)) {
        g_strdelimit(paths, "\n", '\t');
        page_event(page, "undropped\t%s\t%s", what, paths);
    }
    g_free(what);
    g_free(paths);
    g_clear_object(&value);
}

/* Files dropped on the page at (x, y), in its points: a path a line. */
void sw_page_drop_files(SwPage *page, double x, double y, const char *paths)
{
    if (!paths || !*paths)
        return;
    /* Each file's name, MIME type and contents (base64), a line each: a
     * script is given strings, not lists. */
    GString *names = g_string_new(NULL), *types = g_string_new(NULL), *contents = g_string_new(NULL);
    int count = 0;
    gchar **list = g_strsplit(paths, "\n", -1);
    for (gchar **path = list; *path; path++) {
        if (!**path)
            continue;
        gchar *bytes = NULL;
        gsize length = 0;
        struct stat info;
        if (stat(*path, &info) != 0 || !S_ISREG(info.st_mode) || info.st_size > MAX_DROPPED
            || !g_file_get_contents(*path, &bytes, &length, NULL))
            continue;
        gchar *kind = g_content_type_guess(*path, (const guchar *)bytes, MIN(length, 4096), NULL);
        gchar *type = g_content_type_get_mime_type(kind);
        gchar *name = g_path_get_basename(*path);
        /* A name has no line break in it that survives: one would split it. */
        g_strdelimit(name, "\r\n", ' ');
        gchar *data = g_base64_encode((const guchar *)bytes, length);
        const char *between = count ? "\n" : "";
        g_string_append_printf(names, "%s%s", between, name);
        g_string_append_printf(types, "%s%s", between, type ? type : "");
        g_string_append_printf(contents, "%s%s", between, data);
        g_free(data);
        count++;
        g_free(bytes);
        g_free(kind);
        g_free(type);
        g_free(name);
    }
    g_strfreev(list);
    /* The page's points, as CSS pixels: its zoom taken off. */
    double zoom = webkit_web_view_get_zoom_level(page->web);
    if (zoom <= 0.0)
        zoom = 1.0;
    GVariantBuilder arguments;
    g_variant_builder_init(&arguments, G_VARIANT_TYPE("a{sv}"));
    g_variant_builder_add(&arguments, "{sv}", "count", g_variant_new_int32(count));
    g_variant_builder_add(&arguments, "{sv}", "names", g_variant_new_take_string(g_string_free(names, FALSE)));
    g_variant_builder_add(&arguments, "{sv}", "types", g_variant_new_take_string(g_string_free(types, FALSE)));
    g_variant_builder_add(&arguments, "{sv}", "contents", g_variant_new_take_string(g_string_free(contents, FALSE)));
    g_variant_builder_add(&arguments, "{sv}", "x", g_variant_new_double(x / zoom));
    g_variant_builder_add(&arguments, "{sv}", "y", g_variant_new_double(y / zoom));
    webkit_web_view_call_async_javascript_function(page->web, DROP_SCRIPT, -1,
        g_variant_builder_end(&arguments), NULL, NULL, NULL, dropped, g_strdup(paths));
}

static gboolean permission_request(WebKitWebView *web, WebKitPermissionRequest *request, gpointer data)
{
    (void)web;
    (void)data;
    /* Location, the camera, notifications: none of them yet. */
    webkit_permission_request_deny(request);
    return TRUE;
}

static gboolean context_menu(WebKitWebView *web, WebKitContextMenu *menu, WebKitHitTestResult *hit, gpointer data)
{
    (void)web;
    (void)menu;
    SwPage *page = data;
    if (webkit_hit_test_result_context_is_link(hit)) {
        char *where = one_line(webkit_hit_test_result_get_link_uri(hit));
        page_event(page, "link\t%s", where);
        g_free(where);
    }
    return TRUE;
}

static void process_terminated(WebKitWebView *web, WebKitWebProcessTerminationReason reason, gpointer data)
{
    (void)web;
    page_event(data, "crashed\t%s", reason == WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT ? "memory" : "crash");
}

/* Whether WebKit itself has something to show at `uri`; else it is an
 * app's own link (claude://…, mailto:…). */
static gboolean is_for_pages(const char *uri)
{
    static const char *const SCHEMES[] = { "http", "https", "about", "data", "blob", "file", "javascript" };
    char *scheme = g_uri_parse_scheme(uri);
    gboolean ours = !scheme;
    for (guint i = 0; scheme && i < G_N_ELEMENTS(SCHEMES); i++)
        ours = ours || g_ascii_strcasecmp(scheme, SCHEMES[i]) == 0;
    g_free(scheme);
    return ours;
}

static gboolean decide_policy(WebKitWebView *web, WebKitPolicyDecision *decision, WebKitPolicyDecisionType type, gpointer data)
{
    (void)web;
    if (type == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
        /* An app's link, followed or gone to by a script or a server:
         * the page stays, and the app asks whether to open it. */
        WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(WEBKIT_NAVIGATION_POLICY_DECISION(decision));
        const char *uri = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
        if (!uri || is_for_pages(uri))
            return FALSE;
        char *where = one_line(uri);
        page_event(data, "app\t%s", where);
        g_free(where);
        webkit_policy_decision_ignore(decision);
        return TRUE;
    }
    if (type != WEBKIT_POLICY_DECISION_TYPE_RESPONSE)
        return FALSE;
    WebKitResponsePolicyDecision *response = WEBKIT_RESPONSE_POLICY_DECISION(decision);
    if (!webkit_response_policy_decision_is_main_frame_main_resource(response))
        return FALSE;
    if (webkit_response_policy_decision_is_mime_type_supported(response))
        return FALSE;
    webkit_policy_decision_download(decision);
    return TRUE;
}

static void found(WebKitFindController *finder, guint count, gpointer data)
{
    (void)finder;
    page_event(data, "found\t%u", count);
}

static void not_found(WebKitFindController *finder, gpointer data)
{
    (void)finder;
    page_event(data, "found\t0");
}

/* ---------------------------------------------------------------------- */
/* Downloads                                                                */
/* ---------------------------------------------------------------------- */

/* A free name in `folder` for `name`: "file.zip", then "file 2.zip", as
 * a Mac's Downloads does. */
static char *free_path(const char *folder, const char *name)
{
    char *path = g_build_filename(folder, name, NULL);
    for (int n = 2; g_file_test(path, G_FILE_TEST_EXISTS) && n < 1000; n++) {
        g_free(path);
        const char *dot = strrchr(name, '.');
        char *stem = dot && dot != name ? g_strndup(name, dot - name) : g_strdup(name);
        char *numbered = g_strdup_printf("%s %d%s", stem, n, dot && dot != name ? dot : "");
        path = g_build_filename(folder, numbered, NULL);
        g_free(stem);
        g_free(numbered);
    }
    return path;
}

static gboolean download_destination(WebKitDownload *download, const char *suggested, gpointer data)
{
    (void)data;
    char *name = g_path_get_basename(suggested && *suggested ? suggested : "Download");
    g_mkdir_with_parents(downloads_dir, 0755);
    char *path = free_path(downloads_dir, name);
    webkit_download_set_destination(download, path);
    g_free(path);
    g_free(name);
    return TRUE;
}

/* A download, from its start until it is over or cancelled: WebKit's
 * while WebKit fetches it; once paused, what came so far kept in `part`
 * (WebKit deletes what it fetched when a download is cancelled, which is
 * all it can do: a second link to the file keeps it); once resumed, the
 * rest asked of the server here (`Range`), with the page's cookies, and
 * added to `part`, which becomes the file once it is all there. */
typedef struct {
    int id;
    WebKitDownload *download;
    WebKitWebView *web;
    char *uri;
    char *path;
    char *part;
    char *validator;
    char *agent;
    guint64 received;
    guint64 total;
    gboolean paused;
    gboolean cancelled;
    GCancellable *rest;
    SoupMessage *message;
    GInputStream *in;
    GOutputStream *out;
    gint64 told;
} Held;

static GHashTable *held_downloads;
static SoupSession *rest_session;

/* Each download by a number of its own, for the app to tell them apart
 * as they go: from 1. */
static int downloads_made;

static void held_free(Held *held)
{
    if (held->web)
        g_object_remove_weak_pointer(G_OBJECT(held->web), (gpointer *)&held->web);
    g_clear_object(&held->download);
    g_clear_object(&held->rest);
    g_clear_object(&held->message);
    g_clear_object(&held->in);
    g_clear_object(&held->out);
    g_free(held->uri);
    g_free(held->path);
    g_free(held->part);
    g_free(held->validator);
    g_free(held->agent);
    g_free(held);
}

static Held *held_of(int id)
{
    return held_downloads ? g_hash_table_lookup(held_downloads, GINT_TO_POINTER(id)) : NULL;
}

static void held_drop(Held *held)
{
    g_hash_table_remove(held_downloads, GINT_TO_POINTER(held->id));
}

static SwPage *held_page(Held *held)
{
    return held->web ? g_object_get_data(G_OBJECT(held->web), "saule-page") : NULL;
}

static SwPage *download_page(WebKitDownload *download)
{
    WebKitWebView *web = webkit_download_get_web_view(download);
    return web ? g_object_get_data(G_OBJECT(web), "saule-page") : NULL;
}

static int download_id(WebKitDownload *download)
{
    return GPOINTER_TO_INT(g_object_get_data(G_OBJECT(download), "saule-id"));
}

/* How far a download has come, told the app as it goes
 * ("downloading\t<id>\t<0 to 1>\t<bytes so far>\t<bytes in all, 0 not
 * known>\t<file's name>"): each thousandth of the way, and every tenth
 * of a second between, not each block. Told as the bytes come
 * (`received-data`), not as WebKit's estimate moves: that stays at 0 for
 * a file whose size the server does not say, and such a download was
 * heard of only once it was over. */
#define DOWNLOAD_TOLD_EVERY (G_USEC_PER_SEC / 10)

static void tell_progress(SwPage *page, int id, double done, guint64 received, guint64 total, const char *where)
{
    char *name = where ? g_path_get_basename(where) : g_strdup("");
    char *shown = one_line(name);
    char ratio[G_ASCII_DTOSTR_BUF_SIZE];
    g_ascii_formatd(ratio, sizeof ratio, "%.4f", done);
    page_event(page, "downloading\t%d\t%s\t%" G_GUINT64_FORMAT "\t%" G_GUINT64_FORMAT "\t%s", id, ratio, received, total, shown);
    g_free(shown);
    g_free(name);
}

static void download_progress(WebKitDownload *download, guint64 length, gpointer data)
{
    (void)length;
    (void)data;
    SwPage *page = download_page(download);
    if (!page)
        return;
    double done = webkit_download_get_estimated_progress(download);
    int step = (int)(done * 1000.0) + 1;
    gint64 now = g_get_monotonic_time();
    gint64 *told = g_object_get_data(G_OBJECT(download), "saule-told");
    if (!told) {
        told = g_new0(gint64, 1);
        g_object_set_data_full(G_OBJECT(download), "saule-told", told, g_free);
    }
    if (step == GPOINTER_TO_INT(g_object_get_data(G_OBJECT(download), "saule-step"))
        && now - *told < DOWNLOAD_TOLD_EVERY)
        return;
    *told = now;
    g_object_set_data(G_OBJECT(download), "saule-step", GINT_TO_POINTER(step));
    WebKitURIResponse *response = webkit_download_get_response(download);
    guint64 total = response ? webkit_uri_response_get_content_length(response) : 0;
    tell_progress(page, download_id(download), done, webkit_download_get_received_data_length(download), total,
        webkit_download_get_destination(download));
}

static void download_finished(WebKitDownload *download, gpointer data)
{
    (void)data;
    if (g_object_get_data(G_OBJECT(download), "saule-stopped"))
        return;
    SwPage *page = download_page(download);
    const char *where = webkit_download_get_destination(download);
    if (page && where && !g_object_get_data(G_OBJECT(download), "saule-failed")) {
        char *path = one_line(where);
        page_event(page, "downloaded\t%s\t%d", path, download_id(download));
        g_free(path);
    }
    Held *held = held_of(download_id(download));
    if (held && held->download == download)
        held_drop(held);
}

static void download_failed(WebKitDownload *download, GError *error, gpointer data)
{
    (void)data;
    g_object_set_data(G_OBJECT(download), "saule-failed", GINT_TO_POINTER(1));
    if (g_object_get_data(G_OBJECT(download), "saule-stopped"))
        return;
    SwPage *page = download_page(download);
    if (page && !g_error_matches(error, WEBKIT_DOWNLOAD_ERROR, WEBKIT_DOWNLOAD_ERROR_CANCELLED_BY_USER)) {
        char *why = one_line(error->message);
        page_event(page, "download-failed\t%s\t%d", why, download_id(download));
        g_free(why);
    }
}

static void download_started(WebKitNetworkSession *session, WebKitDownload *download, gpointer data)
{
    (void)session;
    (void)data;
    if (drag_download(download))
        return;
    g_signal_connect(download, "decide-destination", G_CALLBACK(download_destination), NULL);
    g_signal_connect(download, "finished", G_CALLBACK(download_finished), NULL);
    g_signal_connect(download, "failed", G_CALLBACK(download_failed), NULL);
    int id = ++downloads_made;
    g_object_set_data(G_OBJECT(download), "saule-id", GINT_TO_POINTER(id));
    g_signal_connect(download, "received-data", G_CALLBACK(download_progress), NULL);

    if (!held_downloads)
        held_downloads = g_hash_table_new_full(NULL, NULL, NULL, (GDestroyNotify)held_free);
    Held *held = g_new0(Held, 1);
    held->id = id;
    held->download = g_object_ref(download);
    held->web = webkit_download_get_web_view(download);
    if (held->web)
        g_object_add_weak_pointer(G_OBJECT(held->web), (gpointer *)&held->web);
    g_hash_table_replace(held_downloads, GINT_TO_POINTER(id), held);
}

/* Where what came of `path` so far is kept while it is paused: beside
 * it, hidden. */
static char *part_path(const char *path)
{
    char *folder = g_path_get_dirname(path);
    char *name = g_path_get_basename(path);
    char *hidden = g_strdup_printf(".%s.part", name);
    char *part = g_build_filename(folder, hidden, NULL);
    g_free(hidden);
    g_free(name);
    g_free(folder);
    return part;
}

static void rest_start(Held *held);

/* The rest has stopped coming: paused, cancelled, failed or all there.
 * Resumed again meanwhile, it is asked for again. */
static void rest_stopped(Held *held, const char *failure)
{
    SwPage *page = held_page(held);
    if (held->out)
        g_output_stream_close(held->out, NULL, NULL);
    g_clear_object(&held->out);
    g_clear_object(&held->in);
    g_clear_object(&held->message);
    g_clear_object(&held->rest);
    if (held->cancelled) {
        g_unlink(held->part);
        held_drop(held);
    } else if (failure) {
        if (page) {
            char *why = one_line(failure);
            page_event(page, "download-failed\t%s\t%d", why, held->id);
            g_free(why);
        }
        g_unlink(held->part);
        held_drop(held);
    } else if (!held->paused) {
        rest_start(held);
    }
}

static void rest_read(GObject *source, GAsyncResult *result, gpointer data)
{
    Held *held = data;
    GError *error = NULL;
    GBytes *bytes = g_input_stream_read_bytes_finish(G_INPUT_STREAM(source), result, &error);
    if (!bytes) {
        gboolean stopped = g_error_matches(error, G_IO_ERROR, G_IO_ERROR_CANCELLED);
        rest_stopped(held, stopped ? NULL : error->message);
        g_error_free(error);
        return;
    }
    gsize size = g_bytes_get_size(bytes);
    if (size == 0) {
        g_bytes_unref(bytes);
        g_output_stream_close(held->out, NULL, NULL);
        g_clear_object(&held->out);
        char *folder = g_path_get_dirname(held->path);
        char *name = g_path_get_basename(held->path);
        char *path = free_path(folder, name);
        g_free(folder);
        g_free(name);
        SwPage *page = held_page(held);
        if (g_rename(held->part, path) == 0) {
            if (page) {
                char *said = one_line(path);
                page_event(page, "downloaded\t%s\t%d", said, held->id);
                g_free(said);
            }
            g_free(path);
            g_clear_object(&held->rest);
            held_drop(held);
            return;
        }
        g_free(path);
        rest_stopped(held, g_strerror(errno));
        return;
    }
    gboolean written = g_output_stream_write_all(held->out, g_bytes_get_data(bytes, NULL), size, NULL, held->rest, &error);
    g_bytes_unref(bytes);
    if (!written) {
        gboolean stopped = g_error_matches(error, G_IO_ERROR, G_IO_ERROR_CANCELLED);
        rest_stopped(held, stopped ? NULL : error->message);
        g_error_free(error);
        return;
    }
    held->received += size;
    gint64 now = g_get_monotonic_time();
    SwPage *page = held_page(held);
    if (page && now - held->told >= DOWNLOAD_TOLD_EVERY) {
        held->told = now;
        double done = held->total ? (double)held->received / (double)held->total : 0.0;
        tell_progress(page, held->id, done, held->received, held->total, held->path);
    }
    g_input_stream_read_bytes_async(held->in, 64 * 1024, G_PRIORITY_DEFAULT, held->rest, rest_read, held);
}

/* The size the server says a part of a file is part of: "bytes
 * A-B/TOTAL". */
static guint64 range_total(const char *range)
{
    const char *slash = range ? strrchr(range, '/') : NULL;
    return slash && slash[1] != '*' ? g_ascii_strtoull(slash + 1, NULL, 10) : 0;
}

static void rest_sent(GObject *source, GAsyncResult *result, gpointer data)
{
    Held *held = data;
    GError *error = NULL;
    held->in = soup_session_send_finish(SOUP_SESSION(source), result, &error);
    if (!held->in) {
        gboolean stopped = g_error_matches(error, G_IO_ERROR, G_IO_ERROR_CANCELLED);
        rest_stopped(held, stopped ? NULL : error->message);
        g_error_free(error);
        return;
    }
    if (held->paused || held->cancelled) {
        rest_stopped(held, NULL);
        return;
    }
    guint status = soup_message_get_status(held->message);
    SoupMessageHeaders *headers = soup_message_get_response_headers(held->message);
    GFile *part = g_file_new_for_path(held->part);
    if (status == SOUP_STATUS_PARTIAL_CONTENT) {
        guint64 total = range_total(soup_message_headers_get_one(headers, "Content-Range"));
        if (total)
            held->total = total;
        held->out = G_OUTPUT_STREAM(g_file_append_to(part, G_FILE_CREATE_NONE, held->rest, &error));
    } else if (status == SOUP_STATUS_OK) {
        /* The server sends it all again: from the start. */
        held->received = 0;
        goffset length = soup_message_headers_get_content_length(headers);
        held->total = length > 0 ? (guint64)length : 0;
        held->out = G_OUTPUT_STREAM(g_file_replace(part, NULL, FALSE, G_FILE_CREATE_NONE, held->rest, &error));
    } else {
        char *why = g_strdup_printf("The server answered %u %s", status, soup_message_get_reason_phrase(held->message));
        rest_stopped(held, why);
        g_free(why);
        g_object_unref(part);
        return;
    }
    g_object_unref(part);
    if (!held->out) {
        rest_stopped(held, error->message);
        g_error_free(error);
        return;
    }
    g_input_stream_read_bytes_async(held->in, 64 * 1024, G_PRIORITY_DEFAULT, held->rest, rest_read, held);
}

static void rest_cookies(GObject *source, GAsyncResult *result, gpointer data)
{
    Held *held = data;
    GList *cookies = webkit_cookie_manager_get_cookies_finish(WEBKIT_COOKIE_MANAGER(source), result, NULL);
    if (held->paused || held->cancelled) {
        g_list_free_full(cookies, (GDestroyNotify)soup_cookie_free);
        rest_stopped(held, NULL);
        return;
    }
    if (!rest_session)
        rest_session = soup_session_new();
    held->message = soup_message_new("GET", held->uri);
    if (!held->message) {
        g_list_free_full(cookies, (GDestroyNotify)soup_cookie_free);
        rest_stopped(held, "The address can't be fetched again");
        return;
    }
    SoupMessageHeaders *headers = soup_message_get_request_headers(held->message);
    if (cookies) {
        GSList *each = NULL;
        for (GList *cookie = cookies; cookie; cookie = cookie->next)
            each = g_slist_append(each, cookie->data);
        char *header = soup_cookies_to_cookie_header(each);
        g_slist_free(each);
        soup_message_headers_replace(headers, "Cookie", header);
        g_free(header);
    }
    g_list_free_full(cookies, (GDestroyNotify)soup_cookie_free);
    if (held->agent)
        soup_message_headers_replace(headers, "User-Agent", held->agent);
    GStatBuf there;
    guint64 have = g_stat(held->part, &there) == 0 ? (guint64)there.st_size : 0;
    held->received = have;
    if (have > 0) {
        char *range = g_strdup_printf("bytes=%" G_GUINT64_FORMAT "-", have);
        soup_message_headers_replace(headers, "Range", range);
        g_free(range);
        if (held->validator)
            soup_message_headers_replace(headers, "If-Range", held->validator);
    }
    soup_session_send_async(rest_session, held->message, G_PRIORITY_DEFAULT, held->rest, rest_sent, held);
}

static void rest_start(Held *held)
{
    held->rest = g_cancellable_new();
    WebKitCookieManager *cookies = webkit_network_session_get_cookie_manager(the_session);
    webkit_cookie_manager_get_cookies(cookies, held->uri, held->rest, rest_cookies, held);
}

/* Pause download `id`: what came so far kept. */
void sw_download_pause(int id)
{
    Held *held = held_of(id);
    if (!held || held->paused)
        return;
    if (held->download) {
        WebKitDownload *download = held->download;
        const char *where = webkit_download_get_destination(download);
        if (!where)
            return;
        held->path = g_strdup(where);
        held->part = part_path(where);
        held->uri = g_strdup(webkit_uri_request_get_uri(webkit_download_get_request(download)));
        WebKitURIResponse *response = webkit_download_get_response(download);
        SoupMessageHeaders *headers = response ? webkit_uri_response_get_http_headers(response) : NULL;
        const char *tag = headers ? soup_message_headers_get_one(headers, "ETag") : NULL;
        const char *modified = headers ? soup_message_headers_get_one(headers, "Last-Modified") : NULL;
        /* A weak ETag can't say the part is of the same file. */
        if (tag && !g_str_has_prefix(tag, "W/"))
            held->validator = g_strdup(tag);
        else if (modified)
            held->validator = g_strdup(modified);
        held->total = response ? webkit_uri_response_get_content_length(response) : 0;
        if (held->web)
            held->agent = g_strdup(webkit_settings_get_user_agent(webkit_web_view_get_settings(held->web)));
        char *fetching = g_strdup_printf("%s.wkdownload", where);
        g_unlink(held->part);
        if (link(fetching, held->part) != 0) {
            /* Nothing kept: resumed, it starts again. */
            g_unlink(held->part);
        }
        g_free(fetching);
        g_object_set_data(G_OBJECT(download), "saule-stopped", GINT_TO_POINTER(1));
        webkit_download_cancel(download);
        g_clear_object(&held->download);
    } else if (held->rest) {
        g_cancellable_cancel(held->rest);
    }
    held->paused = TRUE;
    SwPage *page = held_page(held);
    if (page)
        page_event(page, "download-paused\t%d", id);
}

/* Go on with download `id` where it was paused. */
void sw_download_resume(int id)
{
    Held *held = held_of(id);
    if (!held || !held->paused || held->cancelled)
        return;
    held->paused = FALSE;
    /* Still stopping: it is asked for again once it has. */
    if (!held->rest)
        rest_start(held);
}

/* Cancel download `id`, and delete what came of it. */
void sw_download_cancel(int id)
{
    Held *held = held_of(id);
    if (!held || held->cancelled)
        return;
    SwPage *page = held_page(held);
    if (page)
        page_event(page, "download-cancelled\t%d", id);
    if (held->download) {
        g_object_set_data(G_OBJECT(held->download), "saule-stopped", GINT_TO_POINTER(1));
        webkit_download_cancel(held->download);
        held_drop(held);
    } else if (held->rest) {
        held->cancelled = TRUE;
        g_cancellable_cancel(held->rest);
    } else {
        g_unlink(held->part);
        held_drop(held);
    }
}

/* ---------------------------------------------------------------------- */
/* The API                                                                  */
/* ---------------------------------------------------------------------- */

/* What sw_start needs that takes long, begun on a thread of its own so
 * that the app's window goes on meanwhile: GStreamer's list of what it
 * has, made again after an update (video.c). Asked again until it says
 * 1; then sw_start goes on at once. */
int sw_prepare(const char *cache_dir, const char *render_node)
{
    if (the_display || !(render_node && *render_node) || !paints_on_gpu())
        return 1;
    return video_prepare(cache_dir);
}

int sw_start(const char *data_dir, const char *cache_dir, const char *downloads, const char *render_node)
{
    if (the_display)
        return 1;
    gboolean gpu = render_node && *render_node;
    gpu_paints = gpu && paints_on_gpu();
    if (!gpu_paints) {
        g_setenv("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1", TRUE);
        /* A video's frames too: GStreamer's GL sink hands them to Skia
         * on the chip, whose colour conversion an ES 2 chip can't
         * compile (the HP Mini's GMA 3150 showed a white video and green
         * buttons). In memory, they are converted and painted with the
         * rest of the page. */
        g_setenv("WEBKIT_GST_DISABLE_GL_SINK", "1", TRUE);
    }
    /* What the page processes start with, read as they start: set before
     * the first. Not where they are set already, to try another. */
    small = small_computer();
    /* GStreamer ready for video on the chip (video.c): made already by
     * sw_prepare, or now, before the pages that read its list. */
    if (gpu_paints)
        video_wait(cache_dir);
    if (small) {
        g_setenv("JSC_useFTLJIT", "false", FALSE);
        /* A video's data kept ahead and behind: WebKit's own is 300 MB,
         * as much as such a computer has free. */
        g_setenv("MSE_MAX_BUFFER_SIZE", "video:40M,audio:6M,text:1M", FALSE);
    }
    SauleDisplay *display = g_object_new(SAULE_TYPE_DISPLAY, NULL);
    display->gpu = gpu;
    display->render_node = g_strdup(render_node ? render_node : "");
    if (gpu) {
        char *primary = primary_node_of(render_node);
        display->drm = wpe_drm_device_new(primary, render_node);
        g_free(primary);
    }
    display->keymap = wpe_keymap_xkb_new();
    GError *error = NULL;
    if (!wpe_display_connect(WPE_DISPLAY(display), &error)) {
        g_clear_error(&error);
        g_object_unref(display);
        return 0;
    }
    wpe_display_set_primary(WPE_DISPLAY(display));
    /* What a page is told it is used with (CSS's `pointer` and `hover`):
     * WebKit takes a mouse, where there is one, for the pointer that
     * matters. On a tablet that was a page's mouse ways for a finger:
     * YouTube paused at a tap on the video, where a finger has its
     * controls shown, and a double tap at either side stopped it rather
     * than going back or on 10 seconds. There, a touchscreen only, as an
     * iPad's Safari says (SAULE_WEB_TOUCH, from the app). */
    const char *touch = g_getenv("SAULE_WEB_TOUCH");
    WPEAvailableInputDevices devices = WPE_AVAILABLE_INPUT_DEVICE_KEYBOARD
        | (touch && strcmp(touch, "1") == 0 ? WPE_AVAILABLE_INPUT_DEVICE_TOUCHSCREEN : WPE_AVAILABLE_INPUT_DEVICE_MOUSE);
    wpe_display_set_available_input_devices(WPE_DISPLAY(display), devices);
    the_display = display;

    extensions_start(data_dir);
    the_session = webkit_network_session_new(data_dir, cache_dir);
    webkit_network_session_set_itp_enabled(the_session, TRUE);
    WebKitCookieManager *cookies = webkit_network_session_get_cookie_manager(the_session);
    char *cookie_file = g_build_filename(data_dir, "cookies.sqlite", NULL);
    webkit_cookie_manager_set_persistent_storage(cookies, cookie_file, WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE);
    webkit_cookie_manager_set_accept_policy(cookies, WEBKIT_COOKIE_POLICY_ACCEPT_NO_THIRD_PARTY);
    g_free(cookie_file);
    g_signal_connect(the_session, "download-started", G_CALLBACK(download_started), NULL);
    downloads_dir = g_strdup(downloads && *downloads ? downloads : g_get_home_dir());

    /* How much memory a page has (memory.c). */
    WebKitMemoryPressureSettings *pressure = NULL;
    unsigned mb = memory_mb();
    struct web_memory plan = web_memory_plan(mb, small);
    if (plan.set) {
        pressure = webkit_memory_pressure_settings_new();
        webkit_memory_pressure_settings_set_memory_limit(pressure, plan.limit_mb);
        webkit_memory_pressure_settings_set_conservative_threshold(pressure, plan.conservative);
        webkit_memory_pressure_settings_set_strict_threshold(pressure, plan.strict);
        if (plan.kill > 0.0)
            webkit_memory_pressure_settings_set_kill_threshold(pressure, plan.kill);
        webkit_memory_pressure_settings_set_poll_interval(pressure, plan.poll);
    }
    the_context = WEBKIT_WEB_CONTEXT(g_object_new(WEBKIT_TYPE_WEB_CONTEXT,
        "memory-pressure-settings", pressure,
        NULL));
    if (pressure)
        webkit_memory_pressure_settings_free(pressure);
    /* Web's process extension (webprocess.c) in "extensions" beside this
     * library, and its scriptlets (scriptlets.js): it runs the blockers'
     * scriptlets on the sites they name. */
    Dl_info self;
    if (dladdr((void *)sw_start, &self) && self.dli_fname) {
        char *here = g_path_get_dirname(self.dli_fname);
        char *extensions = g_build_filename(here, "extensions", NULL);
        char *library = g_build_filename(here, "scriptlets.js", NULL);
        const char *tables = extensions_scriptlets();
        webkit_web_context_set_web_process_extensions_directory(the_context, extensions);
        webkit_web_context_set_web_process_extensions_initialization_user_data(the_context,
            g_variant_new("(ss)", tables ? tables : "", library));
        g_free(library);
        g_free(extensions);
        g_free(here);
    }
    /* Under 1.5 GB, no pages kept whole for Back and a small memory cache:
     * a page kept for Back is a whole page's memory more. */
    webkit_web_context_set_cache_model(the_context,
        small && mb > 0 && mb < 1536 ? WEBKIT_CACHE_MODEL_DOCUMENT_BROWSER : WEBKIT_CACHE_MODEL_WEB_BROWSER);
    return 1;
}

int sw_gpu(void)
{
    return the_display && the_display->gpu;
}

void sw_pump(void)
{
    GMainContext *context = g_main_context_default();
    /* A turn's worth: what is ready now, not what becomes ready while it
     * runs (a page that keeps its loop busy would hold the app's). */
    for (int i = 0; i < 64 && g_main_context_iteration(context, FALSE); i++) {
    }
}

int sw_wait(int *fds, int cap, int *timeout_ms)
{
    GMainContext *context = g_main_context_default();
    *timeout_ms = -1;
    if (!g_main_context_acquire(context))
        return 0;
    gint priority = 0;
    gboolean ready = g_main_context_prepare(context, &priority);
    GPollFD polls[64];
    gint timeout = -1;
    gint n = g_main_context_query(context, priority, &timeout, polls, G_N_ELEMENTS(polls));
    n = MIN(n, (gint)G_N_ELEMENTS(polls));
    int out = 0;
    for (gint i = 0; i < n && out < cap; i++) {
        if (polls[i].events)
            fds[out++] = polls[i].fd;
        polls[i].revents = 0;
    }
    g_main_context_check(context, priority, polls, n);
    g_main_context_release(context);
    *timeout_ms = ready ? 0 : timeout;
    return out;
}

SwPage *sw_page_new(int width, int height, double scale)
{
    if (!the_display)
        return NULL;
    SwPage *page = g_new0(SwPage, 1);
    static unsigned pages;
    page->number = ++pages;
    page->scrolled = -1;
    page->memory_fd = -1;
    g_queue_init(&page->events);

    WebKitSettings *settings = webkit_settings_new_with_settings(
        "enable-developer-extras", FALSE,
        "enable-smooth-scrolling", TRUE,
        "enable-fullscreen", TRUE,
        "enable-media", TRUE,
        "enable-mediasource", TRUE,
        "enable-webaudio", TRUE,
        "enable-webgl", gpu_paints,
        /* A page's console (its scripts' errors), printed where the app's
         * output goes, with SAULE_WEB_CONSOLE=1: what broke on a page that
         * won't run, for a report. */
        "enable-write-console-messages-to-stdout", g_strcmp0(g_getenv("SAULE_WEB_CONSOLE"), "1") == 0,
        /* WebKit puts a page's canvases on the graphics chip even when
         * it paints everything else on the processor; where it doesn't
         * paint on the chip (an ES 2 chip, whose few dozen instructions a
         * shader Skia's don't fit in, or none), the canvases are painted
         * with the rest. */
        "enable-2d-canvas-acceleration", gpu_paints,
        "enable-page-cache", !small,
        "media-content-types-requiring-hardware-support", big_computer() ? NULL : codecs_wanted,
        "media-playback-requires-user-gesture", TRUE,
        "javascript-can-open-windows-automatically", FALSE,
        NULL);
    /* Each frame composited whole, not only where WebKit thinks it
     * changed: on YouTube a video that moved with its card was left
     * where it was, and the card's old picture around it. */
    feature_off(settings, "UseDamagingInformationForCompositing");
    /* Said to sites as a desktop Safari on Linux, as GNOME Web says it:
     * WPE's own ("Mozilla/5.0 (Linux; x86_64) AppleWebKit/605.1.15
     * (KHTML, like Gecko)") names no browser, and sites that know only
     * the browsers they test on served it a page for phones, an old
     * one, or none (SAULE_WEB_AGENT for another, to try a site with). */
    const char *agent = g_getenv("SAULE_WEB_AGENT");
    webkit_settings_set_user_agent(settings, agent && *agent ? agent :
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15");
    page->web = WEBKIT_WEB_VIEW(g_object_new(WEBKIT_TYPE_WEB_VIEW,
        "display", the_display,
        "network-session", the_session,
        "web-context", the_context,
        "settings", settings,
        "user-content-manager", page_content(),
        NULL));
    g_object_unref(settings);
    g_object_set_data(G_OBJECT(page->web), "saule-page", page);
    page->view = webkit_web_view_get_wpe_view(page->web);
    SAULE_VIEW(page->view)->page = page;
    WPEToplevel *toplevel = wpe_view_get_toplevel(page->view);
    SAULE_TOPLEVEL(toplevel)->page = page;

    g_signal_connect(page->web, "notify::title", G_CALLBACK(changed), page);
    g_signal_connect(page->web, "notify::uri", G_CALLBACK(changed), page);
    g_signal_connect(page->web, "notify::estimated-load-progress", G_CALLBACK(changed), page);
    g_signal_connect(page->web, "notify::is-loading", G_CALLBACK(changed), page);
    g_signal_connect(page->web, "load-changed", G_CALLBACK(load_changed), page);
    g_signal_connect(page->web, "load-failed", G_CALLBACK(load_failed), page);
    g_signal_connect(page->web, "load-failed-with-tls-errors", G_CALLBACK(load_failed_tls), page);
    g_signal_connect(page->web, "create", G_CALLBACK(create), page);
    g_signal_connect(page->web, "close", G_CALLBACK(close_requested), page);
    g_signal_connect(page->web, "script-dialog", G_CALLBACK(script_dialog), page);
    g_signal_connect(page->web, "show-option-menu", G_CALLBACK(show_option_menu), page);
    g_signal_connect(page->web, "run-file-chooser", G_CALLBACK(run_file_chooser), page);
    g_signal_connect(page->web, "permission-request", G_CALLBACK(permission_request), page);
    g_signal_connect(page->web, "context-menu", G_CALLBACK(context_menu), page);
    g_signal_connect(page->web, "web-process-terminated", G_CALLBACK(process_terminated), page);
    g_signal_connect(page->web, "decide-policy", G_CALLBACK(decide_policy), page);
    drag_page(page->web);
    WebKitFindController *finder = webkit_web_view_get_find_controller(page->web);
    g_signal_connect(finder, "found-text", G_CALLBACK(found), page);
    g_signal_connect(finder, "failed-to-find-text", G_CALLBACK(not_found), page);

    sw_page_resize(page, width, height, scale);
    wpe_view_map(page->view);
    wpe_view_set_visible(page->view, TRUE);
    if (!the_pages)
        the_pages = g_ptr_array_new();
    g_ptr_array_add(the_pages, page);
    return page;
}

/* The app's window could not show the buffers pages were drawn in: from
 * now on they are drawn in linear ones, which any chip shares, and each
 * page is told to make new ones. 0 where that was so already. */
int sw_buffers_linear(void)
{
    if (!the_display || !the_display->gpu || linear_only)
        return 0;
    linear_only = TRUE;
    g_clear_object(&the_display->formats);
    for (guint i = 0; the_pages && i < the_pages->len; i++) {
        SwPage *page = g_ptr_array_index(the_pages, i);
        WPEToplevel *toplevel = page->view ? wpe_view_get_toplevel(page->view) : NULL;
        if (toplevel)
            wpe_toplevel_preferred_buffer_formats_changed(toplevel);
    }
    return 1;
}

void sw_page_free(SwPage *page)
{
    if (!page)
        return;
    if (pressed == page)
        pressed = NULL;
    if (the_pages)
        g_ptr_array_remove(the_pages, page);
    if (page->pace)
        g_source_remove(page->pace);
    if (page->dialog) {
        webkit_script_dialog_close(page->dialog);
        webkit_script_dialog_unref(page->dialog);
    }
    if (page->options) {
        webkit_option_menu_close(page->options);
        g_object_unref(page->options);
    }
    if (page->files) {
        webkit_file_chooser_request_cancel(page->files);
        g_object_unref(page->files);
    }
    SAULE_VIEW(page->view)->page = NULL;
    SAULE_TOPLEVEL(wpe_view_get_toplevel(page->view))->page = NULL;
    g_object_set_data(G_OBJECT(page->web), "saule-page", NULL);
    g_signal_handlers_disconnect_by_data(page->web, page);
    g_signal_handlers_disconnect_by_data(webkit_web_view_get_find_controller(page->web), page);
    g_clear_object(&page->pending);
    g_clear_object(&page->shown);
    forget_buffers(page);
    webkit_web_view_try_close(page->web);
    g_object_unref(page->web);
    if (page->memory)
        munmap(page->memory, page->memory_size);
    if (page->memory_fd >= 0)
        close(page->memory_fd);
    g_queue_clear_full(&page->events, g_free);
    g_free(page);
}

/* The box with the keyboard brought into view where it is not: now,
   and again once the page has been laid out at a new size. */
static const char SHOW_FOCUSED[] =
    "(function () {"
    "  var box = document.activeElement;"
    "  if (!box || box === document.body) return;"
    "  var show = function () {"
    "    var r = box.getBoundingClientRect();"
    "    if (r.top < 0 || r.bottom > window.innerHeight - 8)"
    "      box.scrollIntoView({block: 'center', behavior: 'smooth'});"
    "  };"
    "  requestAnimationFrame(show);"
    "  setTimeout(show, 250);"
    "})();";

void sw_page_resize(SwPage *page, int width, int height, double scale)
{
    WPEToplevel *toplevel = wpe_view_get_toplevel(page->view);
    if (scale > 0 && wpe_toplevel_get_scale(toplevel) != scale)
        wpe_toplevel_scale_changed(toplevel, scale);
    int w, h;
    wpe_toplevel_get_size(toplevel, &w, &h);
    if (w != width || h != height)
        wpe_toplevel_resize(toplevel, width, height);
    /* Made shorter while a box has the keyboard: the on-screen keyboard
       came up under it. The box is brought into what is left, as
       Safari does, once the page has been laid out at its new size. */
    if (page->editing && height < h)
        webkit_web_view_evaluate_javascript(page->web, SHOW_FOCUSED, -1, NULL, NULL, NULL, NULL, NULL);
}

void sw_page_show(SwPage *page, int visible)
{
    if (visible) {
        wpe_view_map(page->view);
        wpe_view_set_visible(page->view, TRUE);
    } else {
        wpe_view_set_visible(page->view, FALSE);
        wpe_view_unmap(page->view);
    }
}

void sw_page_load(SwPage *page, const char *uri)
{
    webkit_web_view_load_uri(page->web, uri);
}

void sw_page_back(SwPage *page) { webkit_web_view_go_back(page->web); }
void sw_page_forward(SwPage *page) { webkit_web_view_go_forward(page->web); }
void sw_page_reload(SwPage *page) { webkit_web_view_reload(page->web); }
void sw_page_stop(SwPage *page) { webkit_web_view_stop_loading(page->web); }

/* Escape in a page shown full screen: its window leaves full screen, as
 * a system's own way out does, and WebKit takes the page out after it
 * (a video back in its place), whatever the page's scripts do. */
/* Each page asked again for the full screen it was refused, if it was. */
static void ask_fullscreen_again(void)
{
    for (guint i = 0; the_pages && i < the_pages->len; i++) {
        SwPage *page = g_ptr_array_index(the_pages, i);
        webkit_web_view_evaluate_javascript(page->web,
            "window.__sauleFullscreenAgain && window.__sauleFullscreenAgain()", -1, NULL, NULL, NULL, NULL, NULL);
    }
}

void sw_page_leave_fullscreen(SwPage *page)
{
    WPEToplevel *toplevel = page->view ? wpe_view_get_toplevel(page->view) : NULL;
    if (!toplevel)
        return;
    WPEToplevelState state = wpe_toplevel_get_state(toplevel);
    if (!(state & WPE_TOPLEVEL_STATE_FULLSCREEN))
        return;
    fprintf(stderr, "web: Escape takes the page out of full screen\n");
    wpe_toplevel_state_changed(toplevel, state & ~WPE_TOPLEVEL_STATE_FULLSCREEN);
    /* WebKit finds the window already out of full screen and does not ask
       for it again (`toplevel_set_fullscreen`): the app is told here. */
    page->fullscreen = FALSE;
    page->version++;
    page_event(page, "fullscreen\t%d", 0);
}

unsigned sw_page_version(SwPage *page) { return page->version; }

char *sw_page_uri(SwPage *page)
{
    return g_strdup(webkit_web_view_get_uri(page->web) ? webkit_web_view_get_uri(page->web) : "");
}

char *sw_page_title(SwPage *page)
{
    return g_strdup(webkit_web_view_get_title(page->web) ? webkit_web_view_get_title(page->web) : "");
}

double sw_page_progress(SwPage *page)
{
    return webkit_web_view_get_estimated_load_progress(page->web);
}

int sw_page_flags(SwPage *page)
{
    int flags = 0;
    if (webkit_web_view_is_loading(page->web))
        flags |= SW_LOADING;
    if (webkit_web_view_can_go_back(page->web))
        flags |= SW_CAN_GO_BACK;
    if (webkit_web_view_can_go_forward(page->web))
        flags |= SW_CAN_GO_FORWARD;
    GTlsCertificate *certificate = NULL;
    GTlsCertificateFlags errors = 0;
    if (webkit_web_view_get_tls_info(page->web, &certificate, &errors) && certificate && !errors)
        flags |= SW_SECURE;
    if (page->fullscreen)
        flags |= SW_FULLSCREEN;
    if (webkit_web_view_is_playing_audio(page->web))
        flags |= SW_PLAYING_AUDIO;
    return flags;
}

unsigned sw_page_frame(SwPage *page) { return page->frame; }

int sw_page_memory(SwPage *page, int *fd, int *width, int *height, int *stride, int damage[4])
{
    if (!page->memory)
        return 0;
    *fd = page->memory_fd;
    *width = page->memory_w;
    *height = page->memory_h;
    *stride = page->memory_stride;
    memcpy(damage, page->damage, sizeof page->damage);
    memset(page->damage, 0, sizeof page->damage);
    return (int)page->memory_version;
}

int sw_page_buffers(SwPage *page, int64_t *out, int cap, int *width, int *height, unsigned *set)
{
    *set = page->buffer_set;
    *width = *height = 0;
    int n = 0;
    for (int i = 0; i < page->n_buffers && n < cap; i++) {
        WPEBufferDMABuf *buffer = WPE_BUFFER_DMA_BUF(page->buffers[i]);
        *width = wpe_buffer_get_width(page->buffers[i]);
        *height = wpe_buffer_get_height(page->buffers[i]);
        out[n * 5 + 0] = wpe_buffer_dma_buf_get_fd(buffer, 0);
        out[n * 5 + 1] = wpe_buffer_dma_buf_get_format(buffer);
        out[n * 5 + 2] = wpe_buffer_dma_buf_get_stride(buffer, 0);
        out[n * 5 + 3] = wpe_buffer_dma_buf_get_offset(buffer, 0);
        out[n * 5 + 4] = (int64_t)wpe_buffer_dma_buf_get_modifier(buffer);
        n++;
    }
    return n;
}

int sw_page_buffer_index(SwPage *page)
{
    WPEBuffer *buffer = page->pending ? page->pending : page->shown;
    return buffer ? buffer_index(page, buffer) : -1;
}

/* How often a page on a small computer goes on to its next frame when
 * nothing touches it: 30 times a second, and as often as it is shown
 * for `lively` after a touch, a scroll or a key, so a finger's scroll
 * and the glide after it keep every frame. A page that animates on its
 * own (an advert, a carousel, a spinner, a video's controls) has its
 * scripts, layout and painting run half as often as WebKit's 60 a
 * second, which on an Atom took a core of its own. */
#define CALM_FRAME_US (G_USEC_PER_SEC / 30)
#define LIVELY_US (2 * G_USEC_PER_SEC)

static void tell_shown(SwPage *page)
{
    page->told_at = g_get_monotonic_time();
    wpe_view_buffer_rendered(page->view, page->shown);
}

static gboolean paced(gpointer data)
{
    SwPage *page = data;
    page->pace = 0;
    if (page->shown)
        tell_shown(page);
    return G_SOURCE_REMOVE;
}

void sw_page_presented(SwPage *page)
{
    if (!page->pending || page->pace)
        return;
    WPEBuffer *before = page->shown;
    page->shown = page->pending;
    page->pending = NULL;
    if (before && before != page->shown) {
        wpe_view_buffer_released(page->view, before);
        g_object_unref(before);
    } else if (before) {
        g_object_unref(before);
    }
    gint64 now = g_get_monotonic_time();
    gint64 next = page->told_at + CALM_FRAME_US;
    if (small && now - page->touched_at > LIVELY_US && now < next) {
        page->pace = g_timeout_add_full(G_PRIORITY_HIGH, (guint)((next - now + 999) / 1000), paced, page, NULL);
        return;
    }
    tell_shown(page);
}

static void listen_scroll(SwPage *page)
{
    char *script = g_strdup_printf("globalThis.sauleScrolls && sauleScrolls(%u)", page->number);
    webkit_web_view_evaluate_javascript(page->web, script, -1, SCROLL_WORLD, NULL, NULL, NULL, NULL);
    g_free(script);
}

static void scroll_told(WebKitUserContentManager *content, JSCValue *said, gpointer data)
{
    (void)content;
    (void)data;
    char *text = jsc_value_to_string(said);
    unsigned number = 0;
    int y = 0;
    if (text && sscanf(text, "%u %d", &number, &y) == 2) {
        for (guint i = 0; the_pages && i < the_pages->len; i++) {
            SwPage *page = g_ptr_array_index(the_pages, i);
            if (page->number == number && page->scrolled != y) {
                page->scrolled = y;
                page_event(page, "scrolled\t%d", y);
            }
        }
    }
    g_free(text);
}

static guint32 now_ms(void)
{
    return (guint32)(g_get_monotonic_time() / 1000);
}

static void send(SwPage *page, WPEEvent *event)
{
    page->touched_at = g_get_monotonic_time();
    /* A frame held back goes on at once: the page answers the finger. */
    if (page->pace) {
        g_source_remove(page->pace);
        page->pace = 0;
        if (page->shown)
            tell_shown(page);
    }
    wpe_view_event(page->view, event);
    wpe_event_unref(event);
}

void sw_page_pointer(SwPage *page, int kind, double x, double y, int button, int modifiers)
{
    guint32 time = now_ms();
    WPEModifiers mods = (WPEModifiers)modifiers;
    if (kind == SW_MOVE) {
        send(page, wpe_event_pointer_move_new(WPE_EVENT_POINTER_MOVE, page->view, WPE_INPUT_SOURCE_MOUSE, time,
            mods | page->held_buttons, x, y, 0, 0));
        return;
    }
    guint which = button == 2 ? WPE_BUTTON_SECONDARY : button == 3 ? WPE_BUTTON_MIDDLE : WPE_BUTTON_PRIMARY;
    guint bit = which == WPE_BUTTON_PRIMARY ? WPE_MODIFIER_POINTER_BUTTON1
        : which == WPE_BUTTON_MIDDLE ? WPE_MODIFIER_POINTER_BUTTON2 : WPE_MODIFIER_POINTER_BUTTON3;
    if (kind == SW_DOWN) {
        pressed = page;
        page->held_buttons |= bit;
        guint count = wpe_view_compute_press_count(page->view, x, y, which, time);
        send(page, wpe_event_pointer_button_new(WPE_EVENT_POINTER_DOWN, page->view, WPE_INPUT_SOURCE_MOUSE, time,
            mods | page->held_buttons, which, x, y, count));
    } else {
        page->held_buttons &= ~bit;
        send(page, wpe_event_pointer_button_new(WPE_EVENT_POINTER_UP, page->view, WPE_INPUT_SOURCE_MOUSE, time,
            mods | page->held_buttons, which, x, y, 0));
    }
}

void sw_page_scroll(SwPage *page, double dx, double dy, double x, double y, int precise)
{
    send(page, wpe_event_scroll_new(page->view, precise ? WPE_INPUT_SOURCE_TOUCHPAD : WPE_INPUT_SOURCE_MOUSE, now_ms(), 0,
        dx, dy, precise, FALSE, x, y));
}

void sw_page_touch(SwPage *page, int kind, int id, double x, double y)
{
    WPEEventType type = kind == SW_DOWN ? WPE_EVENT_TOUCH_DOWN
        : kind == SW_UP ? WPE_EVENT_TOUCH_UP
        : kind == SW_CANCEL ? WPE_EVENT_TOUCH_CANCEL
        : WPE_EVENT_TOUCH_MOVE;
    send(page, wpe_event_touch_new(type, page->view, WPE_INPUT_SOURCE_TOUCHSCREEN, now_ms(), 0, (guint32)id, x, y));
}

void sw_page_key(SwPage *page, unsigned keyval, int down, int modifiers)
{
    send(page, wpe_event_keyboard_new(down ? WPE_EVENT_KEYBOARD_KEY_DOWN : WPE_EVENT_KEYBOARD_KEY_UP, page->view,
        WPE_INPUT_SOURCE_KEYBOARD, now_ms(), (WPEModifiers)modifiers, 0, keyval));
}

void sw_page_text(SwPage *page, const char *text)
{
    for (const char *c = text; c && *c; c = g_utf8_next_char(c)) {
        guint keyval = wpe_unicode_to_keyval(g_utf8_get_char(c));
        sw_page_key(page, keyval, 1, 0);
        sw_page_key(page, keyval, 0, 0);
    }
}

void sw_page_focus(SwPage *page, int on)
{
    /* The window is the one in front once its page has the keyboard:
     * WebKit blinks the insertion point, and shows a selection in the
     * accent colour rather than grey, only in an active window. */
    if (on) {
        WPEToplevel *toplevel = wpe_view_get_toplevel(page->view);
        WPEToplevelState state = wpe_toplevel_get_state(toplevel);
        if (!(state & WPE_TOPLEVEL_STATE_ACTIVE))
            wpe_toplevel_state_changed(toplevel, state | WPE_TOPLEVEL_STATE_ACTIVE);
        wpe_view_focus_in(page->view);
    } else
        wpe_view_focus_out(page->view);
}

char *sw_page_next_event(SwPage *page)
{
    return g_queue_pop_head(&page->events);
}

void sw_page_answer_dialog(SwPage *page, int ok, const char *text)
{
    if (!page->dialog)
        return;
    switch (webkit_script_dialog_get_dialog_type(page->dialog)) {
    case WEBKIT_SCRIPT_DIALOG_CONFIRM:
    case WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM:
        webkit_script_dialog_confirm_set_confirmed(page->dialog, ok);
        break;
    case WEBKIT_SCRIPT_DIALOG_PROMPT:
        if (ok)
            webkit_script_dialog_prompt_set_text(page->dialog, text ? text : "");
        break;
    default:
        break;
    }
    webkit_script_dialog_close(page->dialog);
    webkit_script_dialog_unref(page->dialog);
    page->dialog = NULL;
}

void sw_page_choose_option(SwPage *page, int index)
{
    if (!page->options)
        return;
    if (index >= 0 && (guint)index < webkit_option_menu_get_n_items(page->options))
        webkit_option_menu_activate_item(page->options, (guint)index);
    webkit_option_menu_close(page->options);
    g_object_unref(page->options);
    page->options = NULL;
}

/* A script run in the page, its answer not wanted. */
void sw_page_run(SwPage *page, const char *script)
{
    webkit_web_view_evaluate_javascript(page->web, script, -1, NULL, NULL, NULL, NULL, NULL);
}

/* A script's answer, as text: said as the event "answer TAG TEXT" once
   the page has given it ("" for none, or an error). */
static void asked_told(GObject *web, GAsyncResult *result, gpointer data)
{
    char *tag = data;
    JSCValue *value = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(web), result, NULL);
    SwPage *page = g_object_get_data(web, "saule-page");
    if (page) {
        char *text = NULL;
        if (value && jsc_value_is_string(value))
            text = jsc_value_to_string(value);
        /* One line: the events are a line each. */
        if (text)
            g_strdelimit(text, "\r\n", ' ');
        page_event(page, "answer\t%s\t%s", tag, text ? text : "");
        g_free(text);
    }
    g_clear_object(&value);
    g_free(tag);
}

void sw_page_ask(SwPage *page, const char *tag, const char *script)
{
    webkit_web_view_evaluate_javascript(page->web, script, -1, NULL, NULL, NULL, asked_told, g_strdup(tag));
}

void sw_page_find(SwPage *page, const char *text, int backwards)
{
    WebKitFindController *finder = webkit_web_view_get_find_controller(page->web);
    if (!text || !*text) {
        webkit_find_controller_search_finish(finder);
        return;
    }
    const char *now = webkit_find_controller_get_search_text(finder);
    guint32 options = WEBKIT_FIND_OPTIONS_CASE_INSENSITIVE | WEBKIT_FIND_OPTIONS_WRAP_AROUND;
    if (backwards)
        options |= WEBKIT_FIND_OPTIONS_BACKWARDS;
    if (now && !strcmp(now, text)) {
        if (backwards)
            webkit_find_controller_search_previous(finder);
        else
            webkit_find_controller_search_next(finder);
    } else {
        webkit_find_controller_search(finder, text, options, 1000);
        webkit_find_controller_count_matches(finder, text, options, 1000);
    }
}

void sw_page_zoom(SwPage *page, double level)
{
    if (getenv("SAULE_WEB_ZOOM_TRACE"))
        fprintf(stderr, "web: zoom %.3f -> %.3f (magnified %.3f)\n", webkit_web_view_get_zoom_level(page->web), level, webkit_web_view_get_magnification(page->web));
    webkit_web_view_set_zoom_level(page->web, level);
}

/* A pinch: the page scaled by `by` about `x`, `y` in the view, as a
 * picture is, its layout left as it is (sw_page_zoom lays it out
 * again), as Safari's pinch does. Never smaller than the page's own fit,
 * nor more than 5 times it. WebKit scales it keeping where the page is
 * scrolled to, so it grows from its corner: it is then scrolled on by
 * what keeps the point between the fingers under them, the same however
 * far it was scrolled (in the page's own pixels, x times 1/before less
 * 1/after). */
/* SAULE_WEB_ZOOM_TRACE: where a pinch's step left the page scrolled. */
static void sw_zoom_traced(GObject *web, GAsyncResult *result, gpointer data)
{
    (void)data;
    JSCValue *value = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(web), result, NULL);
    if (!value)
        return;
    char *text = jsc_value_to_string(value);
    fprintf(stderr, "web: scrolled to %s\n", text ? text : "?");
    g_free(text);
    g_object_unref(value);
}

void sw_page_magnify(SwPage *page, double by, double x, double y)
{
    double before = webkit_web_view_get_magnification(page->web);
    if (page->rest_scale <= 0)
        page->rest_scale = before;
    double after = CLAMP(before * by, page->rest_scale, page->rest_scale * 5.0);
    if (getenv("SAULE_WEB_ZOOM_TRACE"))
        fprintf(stderr, "web: magnify %.3f by %.3f -> %.3f (rest %.3f) about %.0f,%.0f\n", before, by, after, page->rest_scale, x, y);
    if (after == before)
        return;
    /* Kept where the fingers are: the point of the page under them noted
     * as a pinch starts (its first step in a while), at the scale then,
     * and each step scrolled so that it is under them again, wherever they
     * have moved to. Noted once, not each step: the page's scroll position
     * is whole pixels, and a step's fraction lost each time had the point
     * a good way off by the end. Absolute, as WebKit's own scaling moves
     * the scroll position as it likes; the scripts and the scaling reach
     * the page in the order they are sent. Written with a point, whatever
     * the locale's decimal mark. */
    gint64 now = g_get_monotonic_time();
    gboolean starting = now - page->pinched_at > 300000;
    page->pinched_at = now;
    page->touched_at = now;
    char x0[G_ASCII_DTOSTR_BUF_SIZE], y0[G_ASCII_DTOSTR_BUF_SIZE];
    char x1[G_ASCII_DTOSTR_BUF_SIZE], y1[G_ASCII_DTOSTR_BUF_SIZE];
    g_ascii_formatd(x0, sizeof x0, "%.3f", x / before);
    g_ascii_formatd(y0, sizeof y0, "%.3f", y / before);
    g_ascii_formatd(x1, sizeof x1, "%.3f", x / after);
    g_ascii_formatd(y1, sizeof y1, "%.3f", y / after);
    char noted[160], placed[256];
    if (starting) {
        g_snprintf(noted, sizeof noted, "window.__sauleAt=[window.scrollX+%s,window.scrollY+%s];0", x0, y0);
        webkit_web_view_evaluate_javascript(page->web, noted, -1, NULL, NULL, NULL, NULL, NULL);
    }
    webkit_web_view_set_magnification(page->web, after);
    /* At once: a page whose scrolling glides (CSS `scroll-behavior`) had
     * each step's glide cut short by the next, and the point drifted. */
    g_snprintf(placed, sizeof placed,
        "(function(a){if(a)window.scrollTo({left:a[0]-%s,top:a[1]-%s,behavior:'instant'});"
        "return window.scrollX+','+window.scrollY})(window.__sauleAt)", x1, y1);
    webkit_web_view_evaluate_javascript(page->web, placed, -1, NULL, NULL, NULL,
        getenv("SAULE_WEB_ZOOM_TRACE") ? sw_zoom_traced : NULL, NULL);
}

double sw_page_magnification(SwPage *page)
{
    return webkit_web_view_get_magnification(page->web);
}

/* Pages told the system's look is dark (CSS's prefers-color-scheme),
 * or light: the Appearance setting, as Safari follows it. */
void sw_set_dark(int dark)
{
    if (!the_display)
        return;
    WPESettings *settings = wpe_display_get_settings(WPE_DISPLAY(the_display));
    if (settings)
        wpe_settings_set_boolean(settings, WPE_SETTING_DARK_MODE, dark != 0, WPE_SETTINGS_SOURCE_APPLICATION, NULL);
}

double sw_page_zoom_level(SwPage *page)
{
    return webkit_web_view_get_zoom_level(page->web);
}

/* ---------------------------------------------------------------------- */
/* The clipboard. WebKit copies to, and pastes from, the display's
 * clipboard: here one of the engine's own (the display has none), which
 * the app joins to the system's. What a page copied is taken from it
 * (sw_clipboard_take) and put on the system's; before a paste, the
 * system's text is put on it (sw_clipboard_give). */

/* How many times the engine's clipboard had changed when last looked at,
 * counting the app's own changes: a change past it is a page's copy. */
static gint64 clipboard_seen;

static WPEClipboard *engine_clipboard(void)
{
    return the_display ? wpe_display_get_clipboard(WPE_DISPLAY(the_display)) : NULL;
}

char *sw_clipboard_take(void)
{
    WPEClipboard *clipboard = engine_clipboard();
    if (!clipboard)
        return NULL;
    gint64 count = wpe_clipboard_get_change_count(clipboard);
    if (count == clipboard_seen)
        return NULL;
    clipboard_seen = count;
    WPEClipboardContent *content = wpe_clipboard_get_content(clipboard);
    const char *text = content ? wpe_clipboard_content_get_text(content) : NULL;
    return text ? g_strdup(text) : NULL;
}

void sw_clipboard_give(const char *text)
{
    WPEClipboard *clipboard = engine_clipboard();
    if (!clipboard || !text)
        return;
    WPEClipboardContent *now = wpe_clipboard_get_content(clipboard);
    const char *held = now ? wpe_clipboard_content_get_text(now) : NULL;
    if (held && strcmp(held, text) == 0)
        return;
    WPEClipboardContent *content = wpe_clipboard_content_new();
    wpe_clipboard_content_set_text(content, text);
    wpe_clipboard_set_content(clipboard, content);
    wpe_clipboard_content_unref(content);
    clipboard_seen = wpe_clipboard_get_change_count(clipboard);
}

void sw_free(void *pointer)
{
    g_free(pointer);
}
