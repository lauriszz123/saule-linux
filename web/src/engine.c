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
#include "engine.h"

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <dirent.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include <epoxy/egl.h>
#include <gbm.h>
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
static WebKitNetworkSession *the_session;
static WebKitWebContext *the_context;
static char *downloads_dir;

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

static WPEKeymap *display_get_keymap(WPEDisplay *display)
{
    return SAULE_DISPLAY(display)->keymap;
}

static void saule_display_finalize(GObject *object)
{
    SauleDisplay *self = SAULE_DISPLAY(object);
    g_clear_object(&self->keymap);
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

    /* The frame waiting to be shown, and the one shown. */
    WPEBuffer *pending;
    WPEBuffer *shown;
    unsigned frame;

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
    gboolean fullscreen;
    /* A box on the page has the keyboard (what the app was told last). */
    gboolean editing;
};

static void page_event(SwPage *page, const char *format, ...) G_GNUC_PRINTF(2, 3);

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
    if (event == WEBKIT_LOAD_FINISHED)
        page_event(page, "loaded");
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
 * with that address. The page that asked gets no handle to it. */
static WebKitWebView *create(WebKitWebView *web, WebKitNavigationAction *action, gpointer data)
{
    (void)web;
    SwPage *page = data;
    WebKitURIRequest *request = webkit_navigation_action_get_request(action);
    char *where = one_line(request ? webkit_uri_request_get_uri(request) : "");
    page_event(page, "open\t%s", where);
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

static gboolean decide_policy(WebKitWebView *web, WebKitPolicyDecision *decision, WebKitPolicyDecisionType type, gpointer data)
{
    (void)web;
    (void)data;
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

static gboolean download_destination(WebKitDownload *download, const char *suggested, gpointer data)
{
    (void)data;
    char *name = g_path_get_basename(suggested && *suggested ? suggested : "Download");
    g_mkdir_with_parents(downloads_dir, 0755);
    char *path = g_build_filename(downloads_dir, name, NULL);
    /* "file.zip", then "file 2.zip", as a Mac's Downloads does. */
    for (int n = 2; g_file_test(path, G_FILE_TEST_EXISTS) && n < 1000; n++) {
        g_free(path);
        const char *dot = strrchr(name, '.');
        char *stem = dot && dot != name ? g_strndup(name, dot - name) : g_strdup(name);
        char *numbered = g_strdup_printf("%s %d%s", stem, n, dot && dot != name ? dot : "");
        path = g_build_filename(downloads_dir, numbered, NULL);
        g_free(stem);
        g_free(numbered);
    }
    webkit_download_set_destination(download, path);
    g_free(path);
    g_free(name);
    return TRUE;
}

static SwPage *download_page(WebKitDownload *download)
{
    WebKitWebView *web = webkit_download_get_web_view(download);
    return web ? g_object_get_data(G_OBJECT(web), "saule-page") : NULL;
}

static void download_finished(WebKitDownload *download, gpointer data)
{
    (void)data;
    SwPage *page = download_page(download);
    const char *where = webkit_download_get_destination(download);
    if (page && where && !g_object_get_data(G_OBJECT(download), "saule-failed")) {
        char *path = one_line(where);
        page_event(page, "downloaded\t%s", path);
        g_free(path);
    }
}

static void download_failed(WebKitDownload *download, GError *error, gpointer data)
{
    (void)data;
    g_object_set_data(G_OBJECT(download), "saule-failed", GINT_TO_POINTER(1));
    SwPage *page = download_page(download);
    if (page && !g_error_matches(error, WEBKIT_DOWNLOAD_ERROR, WEBKIT_DOWNLOAD_ERROR_CANCELLED_BY_USER)) {
        char *why = one_line(error->message);
        page_event(page, "download-failed\t%s", why);
        g_free(why);
    }
}

static void download_started(WebKitNetworkSession *session, WebKitDownload *download, gpointer data)
{
    (void)session;
    (void)data;
    g_signal_connect(download, "decide-destination", G_CALLBACK(download_destination), NULL);
    g_signal_connect(download, "finished", G_CALLBACK(download_finished), NULL);
    g_signal_connect(download, "failed", G_CALLBACK(download_failed), NULL);
}

/* ---------------------------------------------------------------------- */
/* The API                                                                  */
/* ---------------------------------------------------------------------- */

int sw_start(const char *data_dir, const char *cache_dir, const char *downloads, const char *render_node)
{
    if (the_display)
        return 1;
    gboolean gpu = render_node && *render_node;
    if (!gpu)
        g_setenv("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1", TRUE);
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
    wpe_display_set_available_input_devices(WPE_DISPLAY(display),
        WPE_AVAILABLE_INPUT_DEVICE_TOUCHSCREEN | WPE_AVAILABLE_INPUT_DEVICE_KEYBOARD | WPE_AVAILABLE_INPUT_DEVICE_MOUSE);
    the_display = display;

    the_session = webkit_network_session_new(data_dir, cache_dir);
    webkit_network_session_set_itp_enabled(the_session, TRUE);
    WebKitCookieManager *cookies = webkit_network_session_get_cookie_manager(the_session);
    char *cookie_file = g_build_filename(data_dir, "cookies.sqlite", NULL);
    webkit_cookie_manager_set_persistent_storage(cookies, cookie_file, WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE);
    webkit_cookie_manager_set_accept_policy(cookies, WEBKIT_COOKIE_POLICY_ACCEPT_NO_THIRD_PARTY);
    g_free(cookie_file);
    g_signal_connect(the_session, "download-started", G_CALLBACK(download_started), NULL);
    downloads_dir = g_strdup(downloads && *downloads ? downloads : g_get_home_dir());

    the_context = webkit_web_context_new();
    webkit_web_context_set_cache_model(the_context, WEBKIT_CACHE_MODEL_WEB_BROWSER);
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
    page->memory_fd = -1;
    g_queue_init(&page->events);

    WebKitSettings *settings = webkit_settings_new_with_settings(
        "enable-developer-extras", FALSE,
        "enable-smooth-scrolling", TRUE,
        "enable-fullscreen", TRUE,
        "enable-media", TRUE,
        "enable-mediasource", TRUE,
        "enable-webaudio", TRUE,
        "enable-webgl", the_display->gpu,
        "media-playback-requires-user-gesture", TRUE,
        "javascript-can-open-windows-automatically", FALSE,
        NULL);
    page->web = WEBKIT_WEB_VIEW(g_object_new(WEBKIT_TYPE_WEB_VIEW,
        "display", the_display,
        "network-session", the_session,
        "web-context", the_context,
        "settings", settings,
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
    g_signal_connect(page->web, "permission-request", G_CALLBACK(permission_request), page);
    g_signal_connect(page->web, "context-menu", G_CALLBACK(context_menu), page);
    g_signal_connect(page->web, "web-process-terminated", G_CALLBACK(process_terminated), page);
    g_signal_connect(page->web, "decide-policy", G_CALLBACK(decide_policy), page);
    WebKitFindController *finder = webkit_web_view_get_find_controller(page->web);
    g_signal_connect(finder, "found-text", G_CALLBACK(found), page);
    g_signal_connect(finder, "failed-to-find-text", G_CALLBACK(not_found), page);

    sw_page_resize(page, width, height, scale);
    wpe_view_map(page->view);
    wpe_view_set_visible(page->view, TRUE);
    return page;
}

void sw_page_free(SwPage *page)
{
    if (!page)
        return;
    if (page->dialog) {
        webkit_script_dialog_close(page->dialog);
        webkit_script_dialog_unref(page->dialog);
    }
    if (page->options) {
        webkit_option_menu_close(page->options);
        g_object_unref(page->options);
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

void sw_page_presented(SwPage *page)
{
    if (!page->pending)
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
    wpe_view_buffer_rendered(page->view, page->shown);
}

static guint32 now_ms(void)
{
    return (guint32)(g_get_monotonic_time() / 1000);
}

static void send(SwPage *page, WPEEvent *event)
{
    wpe_view_event(page->view, event);
    wpe_event_unref(event);
}

void sw_page_pointer(SwPage *page, int kind, double x, double y, int button, int modifiers)
{
    guint32 time = now_ms();
    WPEModifiers mods = (WPEModifiers)modifiers;
    if (kind == SW_MOVE) {
        send(page, wpe_event_pointer_move_new(WPE_EVENT_POINTER_MOVE, page->view, WPE_INPUT_SOURCE_MOUSE, time, mods, x, y, 0, 0));
        return;
    }
    guint which = button == 2 ? WPE_BUTTON_SECONDARY : button == 3 ? WPE_BUTTON_MIDDLE : WPE_BUTTON_PRIMARY;
    if (kind == SW_DOWN) {
        guint count = wpe_view_compute_press_count(page->view, x, y, which, time);
        send(page, wpe_event_pointer_button_new(WPE_EVENT_POINTER_DOWN, page->view, WPE_INPUT_SOURCE_MOUSE, time,
            mods | (which == WPE_BUTTON_PRIMARY ? WPE_MODIFIER_POINTER_BUTTON1 : WPE_MODIFIER_POINTER_BUTTON3), which, x, y, count));
    } else {
        send(page, wpe_event_pointer_button_new(WPE_EVENT_POINTER_UP, page->view, WPE_INPUT_SOURCE_MOUSE, time, mods, which, x, y, 0));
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
    if (on)
        wpe_view_focus_in(page->view);
    else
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
    webkit_web_view_set_zoom_level(page->web, level);
}

double sw_page_zoom_level(SwPage *page)
{
    return webkit_web_view_get_zoom_level(page->web);
}

void sw_free(void *pointer)
{
    g_free(pointer);
}
