/*
 * What is dragged out of a page. WebKit begins the drag itself (with a
 * mouse) and carries it on inside the page; what other apps are given is
 * made here, as a file: a picture as it came from its site, a link as a
 * .webloc, chosen text as a text file. The desktop carries files.
 *
 * They are put in a folder of their own under `saule-dragged`, in the
 * session's own folder (in memory, gone at log-out), and go an hour
 * after they were made.
 */

#include "drag.h"

#include <glib/gstdio.h>
#include <string.h>
#include <sys/stat.h>

/* In a world of its own: the page's scripts reach neither what it defines
 * nor who it tells, so no page can say that something was dragged. */
#define WORLD "sauleDrag"

static const char SCRIPT[] =
    "(function () {"
    " const tell = m => webkit.messageHandlers.sauleDrag.postMessage(m);"
    " const text = (t) => (t || '').replace(/\\s+/g, ' ').trim().slice(0, 200);"
    " const written = el => el && (el.localName === 'textarea' ||"
    "  (el.localName === 'input' && /^(text|search|url|email|tel)$/.test(el.type)));"
    " const picture = el => { const at = el.currentSrc || el.src;"
    "  return at ? {kind: 'picture', at: at, name: text(el.alt || el.title)} : null; };"
    " const link = el => { const a = el.closest('a[href], area[href]');"
    "  return a && /^(https?|ftp|mailto):/i.test(a.href) ? {kind: 'link', at: a.href, name: text(a.innerText || a.title)} : null; };"
    " const chosen = el => {"
    "  if (written(el)) { const t = el.value.slice(el.selectionStart, el.selectionEnd);"
    "   return t ? {kind: 'text', at: t, name: text(t)} : null; }"
    /* A password's field, or another whose text is not to be read. */
    "  if (el.localName === 'input') return null;"
    "  const t = String(getSelection()); return t.trim() ? {kind: 'text', at: t, name: text(t)} : null; };"
    " const send = m => { if (!m) return;"
    "  if (m.kind !== 'picture' || !/^(data|blob):/.test(m.at)) { tell(m); return; }"
    "  fetch(m.at).then(r => r.blob()).then(b => { const f = new FileReader();"
    "   f.onload = () => { m.held = f.result.slice(f.result.indexOf(',') + 1); m.at = ''; tell(m); };"
    "   f.readAsDataURL(b); }).catch(() => {}); };"
    " let took = null;"
    " const takes = on => { if (on !== took) { took = on; tell({kind: 'takes', at: on ? '1' : '0', name: ''}); } };"
    /* After the page's own listeners: one that drags something of its own,
     * or will not have it dragged, stops it (preventDefault). */
    " addEventListener('dragstart', e => { if (!e.isTrusted) return;"
    "  const node = e.target.localName === 'input' ? e.target : e.composedPath()[0]; took = null;"
    "  setTimeout(() => { if (e.defaultPrevented || !node) return;"
    "   const el = node.nodeType === 1 ? node : node.parentElement; if (!el) return;"
    "   send(el.localName === 'img' ? picture(el) : node.nodeType === 1 && link(el) || chosen(el)); }, 0); }, true);"
    " addEventListener('dragover', e => { if (!e.isTrusted) return;"
    "  const el = e.target.localName === 'input' ? e.target : e.composedPath()[0];"
    "  setTimeout(() => takes(e.defaultPrevented || written(el) || !!(el && el.isContentEditable)), 0); }, true);"
    " globalThis.sauleLift = (x, y) => {"
    "  const v = visualViewport; x = x / v.scale + v.offsetLeft; y = y / v.scale + v.offsetTop;"
    "  let el = document.elementFromPoint(x, y);"
    "  while (el && el.shadowRoot && el.shadowRoot.elementFromPoint(x, y) && el.shadowRoot.elementFromPoint(x, y) !== el)"
    "   el = el.shadowRoot.elementFromPoint(x, y);"
    "  if (!el) return;"
    "  const s = getSelection();"
    "  if (s.rangeCount && !s.isCollapsed)"
    "   for (const r of s.getRangeAt(0).getClientRects())"
    "    if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) { send(chosen(el)); return; }"
    "  send(el.localName === 'img' ? picture(el) : link(el)); };"
    "})();";

/* The most of a picture that is carried. */
#define MOST (64 * 1024 * 1024)
/* How many of a page's pictures are remembered: the newest. */
#define REMEMBERED 200
/* How long a file made for a drag is kept, in seconds: what took it has
 * copied it by then. */
#define KEPT (60 * 60)

static WebKitWebView *(*pressed_page)(void);
static DragTold told_app;

/* --- The files ------------------------------------------------------- */

static void forget_old(const char *folder)
{
    GDir *all = g_dir_open(folder, 0, NULL);
    if (!all)
        return;
    const char *each;
    while ((each = g_dir_read_name(all))) {
        char *one = g_build_filename(folder, each, NULL);
        struct stat info;
        if (lstat(one, &info) == 0 && S_ISDIR(info.st_mode) && info.st_mtime + KEPT < g_get_real_time() / G_USEC_PER_SEC) {
            GDir *inside = g_dir_open(one, 0, NULL);
            const char *file;
            while (inside && (file = g_dir_read_name(inside))) {
                char *path = g_build_filename(one, file, NULL);
                g_unlink(path);
                g_free(path);
            }
            if (inside)
                g_dir_close(inside);
            g_rmdir(one);
        }
        g_free(one);
    }
    g_dir_close(all);
}

/* A new folder for one drag's file; NULL where none can be made. */
static char *new_folder(void)
{
    char *all = g_build_filename(g_get_user_runtime_dir(), "saule-dragged", NULL);
    char *made = NULL;
    if (g_mkdir_with_parents(all, 0700) == 0) {
        forget_old(all);
        made = g_build_filename(all, "XXXXXX", NULL);
        if (!g_mkdtemp(made))
            g_clear_pointer(&made, g_free);
    }
    g_free(all);
    return made;
}

/* What a page called something, as a file's name: one line, no slash, not
 * hidden, and not longer than a name in a window is. */
static char *file_name(const char *said, const char *otherwise)
{
    GString *name = g_string_new(NULL);
    int count = 0;
    if (said && g_utf8_validate(said, -1, NULL)) {
        for (const char *at = said; *at && count < 60; at = g_utf8_next_char(at)) {
            gunichar c = g_utf8_get_char(at);
            if (!g_unichar_isprint(c) || g_unichar_type(c) == G_UNICODE_FORMAT)
                continue;
            if (c == '/' || c == '\\' || c == ':')
                c = '-';
            if (count == 0 && (c == '.' || c == '-' || g_unichar_isspace(c)))
                continue;
            g_string_append_unichar(name, c);
            count++;
        }
    }
    g_strchomp(name->str);
    name->len = strlen(name->str);
    if (name->len == 0)
        g_string_assign(name, otherwise);
    return g_string_free(name, FALSE);
}

/* `bytes` as `name` in a folder of its own, and told. */
static void give(WebKitWebView *web, const char *name, const char *bytes, gsize length)
{
    char *folder = new_folder();
    if (!folder)
        return;
    char *path = g_build_filename(folder, name, NULL);
    GError *error = NULL;
    if (g_file_set_contents_full(path, bytes, (gssize)length, G_FILE_SET_CONTENTS_NONE, 0600, &error)) {
        told_app(web, "dragged", path, name);
    } else {
        g_printerr("saule-web: a drag: %s\n", error->message);
        g_error_free(error);
    }
    g_free(path);
    g_free(folder);
}

/* --- Pictures -------------------------------------------------------- */

/* Its extension, by what is in it; NULL for what is no picture, whatever
 * the page called it. */
static const char *picture_extension(const char *bytes, gsize length)
{
    static const struct { const char *type, *extension; } KNOWN[] = {
        {"image/png", "png"}, {"image/apng", "png"}, {"image/jpeg", "jpg"}, {"image/gif", "gif"},
        {"image/webp", "webp"}, {"image/avif", "avif"}, {"image/svg+xml", "svg"}, {"image/bmp", "bmp"},
        {"image/x-ms-bmp", "bmp"}, {"image/vnd.microsoft.icon", "ico"}, {"image/x-icon", "ico"},
        {"image/heif", "heic"}, {"image/tiff", "tiff"}, {"image/jxl", "jxl"},
    };
    /* The kinds pages use most, by their first bytes: the computer's list
     * of kinds may not be installed. */
    if (length >= 12) {
        if (memcmp(bytes, "\x89PNG", 4) == 0)
            return "png";
        if (memcmp(bytes, "\xff\xd8\xff", 3) == 0)
            return "jpg";
        if (memcmp(bytes, "GIF8", 4) == 0)
            return "gif";
        if (memcmp(bytes, "RIFF", 4) == 0 && memcmp(bytes + 8, "WEBP", 4) == 0)
            return "webp";
        if (memcmp(bytes + 4, "ftypavif", 8) == 0)
            return "avif";
    }
    const char *found = NULL;
    char *kind = g_content_type_guess(NULL, (const guchar *)bytes, MIN(length, 4096), NULL);
    char *type = kind ? g_content_type_get_mime_type(kind) : NULL;
    for (gsize i = 0; type && !found && i < G_N_ELEMENTS(KNOWN); i++)
        if (strcmp(type, KNOWN[i].type) == 0)
            found = KNOWN[i].extension;
    g_free(type);
    g_free(kind);
    if (!found && g_strstr_len(bytes, (gssize)MIN(length, 1024), "<svg"))
        found = "svg";
    return found;
}

/* Called as its address ends ("cat.jpg", without the extension), else as
 * the page describes it. */
static char *picture_name(const char *uri, const char *said)
{
    char *base = NULL;
    GUri *parsed = uri && *uri ? g_uri_parse(uri, G_URI_FLAGS_NONE, NULL) : NULL;
    if (parsed) {
        const char *path = g_uri_get_path(parsed);
        const char *last = path ? strrchr(path, '/') : NULL;
        if (last && last[1]) {
            base = g_strdup(last + 1);
            char *dot = strrchr(base, '.');
            if (dot && dot != base)
                *dot = '\0';
        }
        g_uri_unref(parsed);
    }
    char *name = file_name(base && *base ? base : said, "Picture");
    g_free(base);
    return name;
}

static void give_picture(WebKitWebView *web, const char *uri, const char *said, const char *bytes, gsize length)
{
    const char *extension = length <= MOST ? picture_extension(bytes, length) : NULL;
    if (!extension)
        return;
    char *base = picture_name(uri, said);
    char *name = g_strdup_printf("%s.%s", base, extension);
    give(web, name, bytes, length);
    g_free(name);
    g_free(base);
}

/* A picture on its way: which page's, where from, what it said of it. */
typedef struct {
    WebKitWebView *web;
    char *uri;
    char *said;
    char *path;
    /* Which drag it is for. */
    guint number;
} Wanted;

static void wanted_free(Wanted *wanted)
{
    g_object_unref(wanted->web);
    g_free(wanted->uri);
    g_free(wanted->said);
    if (wanted->path) {
        g_unlink(wanted->path);
        g_free(wanted->path);
    }
    g_free(wanted);
}

/* The newest one dragged: an older picture that comes late is not told. */
static guint newest;

gboolean drag_download(WebKitDownload *download)
{
    return g_object_get_data(G_OBJECT(download), "saule-drag") != NULL;
}

static gboolean fetched_to(WebKitDownload *download, const char *suggested, gpointer data)
{
    (void)suggested;
    Wanted *wanted = data;
    char *name = NULL;
    int fd = g_file_open_tmp("saule-drag-XXXXXX", &name, NULL);
    if (fd < 0) {
        webkit_download_cancel(download);
        return TRUE;
    }
    g_close(fd, NULL);
    wanted->path = name;
    webkit_download_set_allow_overwrite(download, TRUE);
    webkit_download_set_destination(download, name);
    return TRUE;
}

static void fetched_some(WebKitDownload *download, guint64 length, gpointer data)
{
    (void)length;
    (void)data;
    if (webkit_download_get_received_data_length(download) > MOST)
        webkit_download_cancel(download);
}

static void fetched(WebKitDownload *download, gpointer data)
{
    Wanted *wanted = data;
    char *bytes = NULL;
    gsize length = 0;
    if (wanted->number == newest && !g_object_get_data(G_OBJECT(download), "saule-drag-failed")
        && wanted->path && g_file_get_contents(wanted->path, &bytes, &length, NULL))
        give_picture(wanted->web, wanted->uri, wanted->said, bytes, length);
    g_free(bytes);
    wanted_free(wanted);
    g_object_unref(download);
}

static void not_fetched(WebKitDownload *download, GError *error, gpointer data)
{
    (void)error;
    (void)data;
    /* `finished` comes after it. */
    g_object_set_data(G_OBJECT(download), "saule-drag-failed", GINT_TO_POINTER(1));
}

/* Asked of its site again: WebKit no longer has it as it came. */
static void fetch(Wanted *wanted)
{
    WebKitDownload *download = webkit_web_view_download_uri(wanted->web, wanted->uri);
    g_object_set_data(G_OBJECT(download), "saule-drag", GINT_TO_POINTER(1));
    g_signal_connect(download, "decide-destination", G_CALLBACK(fetched_to), wanted);
    g_signal_connect(download, "received-data", G_CALLBACK(fetched_some), NULL);
    g_signal_connect(download, "failed", G_CALLBACK(not_fetched), NULL);
    g_signal_connect(download, "finished", G_CALLBACK(fetched), wanted);
}

static void had(GObject *resource, GAsyncResult *result, gpointer data)
{
    Wanted *wanted = data;
    gsize length = 0;
    guchar *bytes = webkit_web_resource_get_data_finish(WEBKIT_WEB_RESOURCE(resource), result, &length, NULL);
    if (bytes && length) {
        if (wanted->number == newest)
            give_picture(wanted->web, wanted->uri, wanted->said, (const char *)bytes, length);
        wanted_free(wanted);
    } else {
        fetch(wanted);
    }
    g_free(bytes);
}

/* The pictures a page has had, by address, the newest `REMEMBERED`: what
 * WebKit needs to give one back as it came. */
typedef struct {
    GHashTable *by_uri;
    GQueue order;
} Pictures;

static void pictures_free(Pictures *pictures)
{
    g_hash_table_destroy(pictures->by_uri);
    g_queue_clear_full(&pictures->order, g_free);
    g_free(pictures);
}

static Pictures *pictures_of(WebKitWebView *web)
{
    return g_object_get_data(G_OBJECT(web), "saule-pictures");
}

static void answered(WebKitWebResource *resource, GParamSpec *spec, gpointer data)
{
    (void)spec;
    WebKitWebView *web = data;
    WebKitURIResponse *response = webkit_web_resource_get_response(resource);
    const char *type = response ? webkit_uri_response_get_mime_type(response) : NULL;
    const char *uri = g_object_get_data(G_OBJECT(resource), "saule-asked");
    Pictures *pictures = pictures_of(web);
    if (!pictures || !uri || !type || !g_str_has_prefix(type, "image/"))
        return;
    if (!g_hash_table_contains(pictures->by_uri, uri)) {
        g_queue_push_tail(&pictures->order, g_strdup(uri));
        while (g_queue_get_length(&pictures->order) > REMEMBERED) {
            char *oldest = g_queue_pop_head(&pictures->order);
            g_hash_table_remove(pictures->by_uri, oldest);
            g_free(oldest);
        }
    }
    g_hash_table_replace(pictures->by_uri, g_strdup(uri), g_object_ref(resource));
}

static void resource_started(WebKitWebView *web, WebKitWebResource *resource, WebKitURIRequest *request, gpointer data)
{
    (void)data;
    /* As the page asked for it: its address changes where it is sent on
     * to another. */
    g_object_set_data_full(G_OBJECT(resource), "saule-asked", g_strdup(webkit_uri_request_get_uri(request)), g_free);
    g_signal_connect_object(resource, "notify::response", G_CALLBACK(answered), web, 0);
}

static void another_page(WebKitWebView *web, WebKitLoadEvent event, gpointer data)
{
    (void)data;
    Pictures *pictures = pictures_of(web);
    if (event != WEBKIT_LOAD_COMMITTED || !pictures)
        return;
    g_hash_table_remove_all(pictures->by_uri);
    g_queue_clear_full(&pictures->order, g_free);
}

void drag_page(WebKitWebView *web)
{
    Pictures *pictures = g_new0(Pictures, 1);
    pictures->by_uri = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, g_object_unref);
    g_queue_init(&pictures->order);
    g_object_set_data_full(G_OBJECT(web), "saule-pictures", pictures, (GDestroyNotify)pictures_free);
    g_signal_connect(web, "resource-load-started", G_CALLBACK(resource_started), NULL);
    g_signal_connect(web, "load-changed", G_CALLBACK(another_page), NULL);
}

/* --- What the page's script tells ------------------------------------ */

static char *said_of(JSCValue *message, const char *name)
{
    JSCValue *value = jsc_value_object_get_property(message, name);
    char *text = value && jsc_value_is_string(value) ? jsc_value_to_string(value) : NULL;
    g_clear_object(&value);
    return text;
}

static void give_link(WebKitWebView *web, const char *uri, const char *said)
{
    char *name = file_name(said, "Link");
    char *file = g_strdup_printf("%s.webloc", name);
    char *safe = g_markup_escape_text(uri, -1);
    char *held = g_strdup_printf(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n"
        "<plist version=\"1.0\">\n<dict>\n\t<key>URL</key>\n\t<string>%s</string>\n</dict>\n</plist>\n", safe);
    give(web, file, held, strlen(held));
    g_free(held);
    g_free(safe);
    g_free(file);
    g_free(name);
}

static void heard(WebKitUserContentManager *content, JSCValue *message, gpointer data)
{
    (void)content;
    (void)data;
    WebKitWebView *web = pressed_page();
    if (!web || !jsc_value_is_object(message))
        return;
    char *kind = said_of(message, "kind");
    char *at = said_of(message, "at");
    char *said = said_of(message, "name");
    if (kind && at) {
        if (strcmp(kind, "takes") == 0) {
            told_app(web, "takes", at, "");
        } else {
            newest++;
            if (strcmp(kind, "link") == 0) {
                give_link(web, at, said);
            } else if (strcmp(kind, "text") == 0) {
                char *name = file_name(said, "Text");
                char *file = g_strdup_printf("%s.txt", name);
                give(web, file, at, strlen(at));
                g_free(file);
                g_free(name);
            } else if (strcmp(kind, "picture") == 0) {
                char *held = said_of(message, "held");
                WebKitWebResource *known = *at && pictures_of(web) ? g_hash_table_lookup(pictures_of(web)->by_uri, at) : NULL;
                if (held) {
                    gsize length = 0;
                    guchar *bytes = g_base64_decode(held, &length);
                    give_picture(web, NULL, said, (const char *)bytes, length);
                    g_free(bytes);
                } else if (g_str_has_prefix(at, "http://") || g_str_has_prefix(at, "https://")) {
                    Wanted *wanted = g_new0(Wanted, 1);
                    wanted->web = g_object_ref(web);
                    wanted->uri = g_strdup(at);
                    wanted->said = g_strdup(said);
                    wanted->number = newest;
                    if (known)
                        webkit_web_resource_get_data(known, NULL, had, wanted);
                    else
                        fetch(wanted);
                }
                g_free(held);
            }
        }
    }
    g_free(kind);
    g_free(at);
    g_free(said);
}

void drag_content(WebKitUserContentManager *content, WebKitWebView *(*pressed)(void), DragTold told)
{
    pressed_page = pressed;
    told_app = told;
    webkit_user_content_manager_register_script_message_handler(content, "sauleDrag", WORLD);
    g_signal_connect(content, "script-message-received::sauleDrag", G_CALLBACK(heard), NULL);
    WebKitUserScript *script = webkit_user_script_new_for_world(SCRIPT, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, WORLD, NULL, NULL);
    webkit_user_content_manager_add_script(content, script);
    webkit_user_script_unref(script);
}

void drag_lift(WebKitWebView *web, double x, double y)
{
    char across[G_ASCII_DTOSTR_BUF_SIZE], down[G_ASCII_DTOSTR_BUF_SIZE];
    char *script = g_strdup_printf("globalThis.sauleLift && sauleLift(%s, %s)",
        g_ascii_dtostr(across, sizeof across, x), g_ascii_dtostr(down, sizeof down, y));
    webkit_web_view_evaluate_javascript(web, script, -1, WORLD, NULL, NULL, NULL, NULL);
    g_free(script);
}
