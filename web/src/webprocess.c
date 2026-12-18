/*
 * Web's process extension, which WebKit loads into each page's process
 * (its WebKitWebProcessExtension): the content blockers' scriptlets.
 *
 * As a frame begins a document (`window-object-cleared`, before any of
 * the page's own scripts), its site is looked up in the blockers' tables
 * (scriptlets.rs's, one a blocker on, in the folder the engine names),
 * and the scriptlets found run in it, as scriptlets.js has them. A page
 * of a site no list names costs a lookup.
 *
 * The tables are read where they lie (mapped): every page's process
 * shares one copy of them. Each lists its sites in order, so a site is
 * found by halving. The folder's time says a table was added, taken
 * away, or made again, and they are read anew.
 */

#define _GNU_SOURCE
#include <dirent.h>
#include <fcntl.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#include <wpe/webkit-web-process-extension.h>

struct table {
    const char *text;
    size_t size;
};

static char *folder;
static char *library;
static GArray *tables;
static struct timespec seen;
static int looked;

static void let_go(void)
{
    for (guint i = 0; tables && i < tables->len; i++) {
        struct table *table = &g_array_index(tables, struct table, i);
        munmap((void *)table->text, table->size);
    }
    if (tables)
        g_array_set_size(tables, 0);
}

/* The tables as the folder has them now. */
static void refresh(void)
{
    struct stat about;
    if (!folder || !*folder || stat(folder, &about) != 0) {
        let_go();
        return;
    }
    if (looked && about.st_mtim.tv_sec == seen.tv_sec && about.st_mtim.tv_nsec == seen.tv_nsec)
        return;
    looked = 1;
    seen = about.st_mtim;
    let_go();
    if (!tables)
        tables = g_array_new(FALSE, FALSE, sizeof(struct table));
    DIR *dir = opendir(folder);
    struct dirent *entry;
    while (dir && (entry = readdir(dir))) {
        if (!g_str_has_suffix(entry->d_name, ".tsv"))
            continue;
        int fd = openat(dirfd(dir), entry->d_name, O_RDONLY | O_CLOEXEC);
        struct stat file;
        if (fd >= 0 && fstat(fd, &file) == 0 && file.st_size > 0) {
            void *text = mmap(NULL, file.st_size, PROT_READ, MAP_SHARED, fd, 0);
            if (text != MAP_FAILED) {
                struct table table = { text, file.st_size };
                g_array_append_val(tables, table);
            }
        }
        if (fd >= 0)
            close(fd);
    }
    if (dir)
        closedir(dir);
}

static size_t line_start(const char *text, size_t at)
{
    while (at > 0 && text[at - 1] != '\n')
        at--;
    return at;
}

static size_t next_line(const struct table *table, size_t at)
{
    const char *end = memchr(table->text + at, '\n', table->size - at);
    return end ? (size_t)(end - table->text) + 1 : table->size;
}

/* The site of the line at `at` (an exception's without its "-"). */
static const char *site_at(const struct table *table, size_t at, size_t *length)
{
    const char *line = table->text + at;
    if (at < table->size && *line == '-')
        line++;
    size_t n = 0;
    while (line + n < table->text + table->size && line[n] != '\t' && line[n] != '\n')
        n++;
    *length = n;
    return line;
}

static int compare(const struct table *table, size_t at, const char *key, size_t length)
{
    size_t n;
    const char *site = site_at(table, at, &n);
    int order = memcmp(site, key, n < length ? n : length);
    if (order)
        return order;
    return (n > length) - (n < length);
}

/* The first line of `table` whose site is `key` or after it. */
static size_t first_of(const struct table *table, const char *key, size_t length)
{
    size_t low = 0, high = table->size;
    while (low < high) {
        size_t mid = line_start(table->text, low + (high - low) / 2);
        if (compare(table, mid, key, length) < 0)
            low = next_line(table, mid);
        else
            high = mid;
    }
    return low;
}

/* Every line for the site `key`: its calls into `calls`, its exceptions'
 * names into `off` ("" for all). */
static void look_up(const char *key, GPtrArray *calls, GPtrArray *off)
{
    size_t length = strlen(key);
    for (guint i = 0; i < tables->len; i++) {
        const struct table *table = &g_array_index(tables, struct table, i);
        for (size_t at = first_of(table, key, length); at < table->size && compare(table, at, key, length) == 0;
             at = next_line(table, at)) {
            size_t end = next_line(table, at);
            size_t n = end - at - (table->text[end - 1] == '\n');
            if (table->text[at] == '-') {
                size_t site;
                site_at(table, at, &site);
                const char *name = table->text + at + 1 + site;
                size_t left = n - 1 - site;
                g_ptr_array_add(off, left > 0 ? g_strndup(name + 1, left - 1) : g_strdup(""));
            } else {
                g_ptr_array_add(calls, g_strndup(table->text + at + length + 1, n > length ? n - length - 1 : 0));
            }
        }
    }
}

/* What `host` is looked up as: itself and each site it is under
 * ("a.b.example.com", "b.example.com", "example.com"), and each of
 * those by its name under any ending ("example.*"). */
static GPtrArray *keys_of(const char *host)
{
    GPtrArray *keys = g_ptr_array_new_with_free_func(g_free);
    for (const char *at = host; at && *at;) {
        const char *dot = strchr(at, '.');
        if (!dot)
            break;
        g_ptr_array_add(keys, g_strdup(at));
        /* The ending: the last label, or the last two where the last is
         * a country's and the one before it short ("co.uk"). */
        char **labels = g_strsplit(at, ".", -1);
        guint n = g_strv_length(labels);
        guint ending = n >= 3 && strlen(labels[n - 1]) == 2 && strlen(labels[n - 2]) <= 3 ? 2 : 1;
        if (n > ending) {
            char *saved = labels[n - ending];
            labels[n - ending] = NULL;
            char *name = g_strjoinv(".", labels);
            labels[n - ending] = saved;
            g_ptr_array_add(keys, g_strdup_printf("%s.*", name));
            g_free(name);
        }
        g_strfreev(labels);
        at = dot + 1;
    }
    return keys;
}

/* A text as a JSON string. */
static void quoted(GString *out, const char *text, size_t length)
{
    g_string_append_c(out, '"');
    for (size_t i = 0; i < length; i++) {
        unsigned char c = text[i];
        if (c == '"' || c == '\\')
            g_string_append_printf(out, "\\%c", c);
        else if (c < 0x20)
            g_string_append_printf(out, "\\u%04x", c);
        else if (c == 0xE2 && i + 2 < length && (unsigned char)text[i + 1] == 0x80
                 && ((unsigned char)text[i + 2] == 0xA8 || (unsigned char)text[i + 2] == 0xA9)) {
            /* Line and paragraph separators, which end a line in a script. */
            g_string_append_printf(out, "\\u%04x", (unsigned char)text[i + 2] == 0xA8 ? 0x2028 : 0x2029);
            i += 2;
        } else
            g_string_append_c(out, c);
    }
    g_string_append_c(out, '"');
}

/* The script that runs `host`'s scriptlets, or NULL for none. */
static char *script_for(const char *host)
{
    refresh();
    if (!library || !tables || tables->len == 0)
        return NULL;
    GPtrArray *keys = keys_of(host);
    GPtrArray *calls = g_ptr_array_new_with_free_func(g_free);
    GPtrArray *off = g_ptr_array_new_with_free_func(g_free);
    for (guint i = 0; i < keys->len; i++)
        look_up(g_ptr_array_index(keys, i), calls, off);
    GString *out = NULL;
    GHashTable *done = g_hash_table_new(g_str_hash, g_str_equal);
    for (guint i = 0; i < calls->len; i++) {
        const char *call = g_ptr_array_index(calls, i);
        const char *tab = strchr(call, '\t');
        size_t name = tab ? (size_t)(tab - call) : strlen(call);
        int skipped = !g_hash_table_add(done, (gpointer)call);
        for (guint j = 0; j < off->len && !skipped; j++) {
            const char *not = g_ptr_array_index(off, j);
            skipped = !*not || (strlen(not) == name && strncmp(not, call, name) == 0);
        }
        if (skipped)
            continue;
        if (!out) {
            out = g_string_new(library);
            g_string_append(out, "([");
        } else
            g_string_append_c(out, ',');
        g_string_append_c(out, '[');
        for (const char *part = call;;) {
            const char *end = strchr(part, '\t');
            quoted(out, part, end ? (size_t)(end - part) : strlen(part));
            if (!end)
                break;
            g_string_append_c(out, ',');
            part = end + 1;
        }
        g_string_append_c(out, ']');
    }
    g_hash_table_unref(done);
    g_ptr_array_unref(off);
    g_ptr_array_unref(calls);
    g_ptr_array_unref(keys);
    if (!out)
        return NULL;
    g_string_append(out, "]);");
    return g_string_free(out, FALSE);
}

static void cleared(WebKitScriptWorld *world, WebKitWebPage *page, WebKitFrame *frame, gpointer data)
{
    (void)data;
    /* A frame of no address of its own (about:blank) is its page's. */
    const char *address = webkit_frame_get_uri(frame);
    GUri *uri = address ? g_uri_parse(address, G_URI_FLAGS_NONE, NULL) : NULL;
    if ((!uri || !g_uri_get_host(uri)) && !webkit_frame_is_main_frame(frame)) {
        g_clear_pointer(&uri, g_uri_unref);
        address = webkit_web_page_get_uri(page);
        uri = address ? g_uri_parse(address, G_URI_FLAGS_NONE, NULL) : NULL;
    }
    const char *host = uri ? g_uri_get_host(uri) : NULL;
    char *lower = host && *host ? g_ascii_strdown(host, -1) : NULL;
    char *script = lower ? script_for(lower) : NULL;
    /* SAULE_WEB_SCRIPTLETS_TRACE=1: each frame's site, and whether it
     * had scriptlets. */
    if (g_getenv("SAULE_WEB_SCRIPTLETS_TRACE"))
        g_printerr("web: scriptlets: %s %s %s\n", lower ? lower : "-", address ? address : "-", script ? "ran" : "none");
    if (script) {
        JSCContext *js = webkit_frame_get_js_context_for_script_world(frame, world);
        JSCValue *result = jsc_context_evaluate(js, script, -1);
        if (jsc_context_get_exception(js)) {
            g_printerr("web: scriptlets on %s: %s\n", lower, jsc_exception_get_message(jsc_context_get_exception(js)));
            jsc_context_clear_exception(js);
        }
        g_clear_object(&result);
        g_object_unref(js);
    }
    g_free(script);
    g_free(lower);
    g_clear_pointer(&uri, g_uri_unref);
}

G_MODULE_EXPORT void webkit_web_process_extension_initialize_with_user_data(WebKitWebProcessExtension *extension,
    const GVariant *data)
{
    (void)extension;
    const char *tables_at = NULL, *library_at = NULL;
    g_variant_get((GVariant *)data, "(&s&s)", &tables_at, &library_at);
    folder = g_strdup(tables_at);
    if (!g_file_get_contents(library_at, &library, NULL, NULL))
        library = NULL;
    g_signal_connect(webkit_script_world_get_default(), "window-object-cleared", G_CALLBACK(cleared), NULL);
}
