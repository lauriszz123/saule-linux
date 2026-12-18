/*
 * Extensions, as Safari has them: content blockers (rules in WebKit's
 * own JSON form, which block what a page loads or hide parts of it), and
 * scripts and style sheets run on the pages they name.
 *
 * Every page shares one content manager (extensions_content), so what is
 * added here is on every page, open or opened later. A blocker's rules are
 * compiled once into a store in the data folder (WebKit's
 * WebKitUserContentFilterStore), and loaded from there at each start
 * after: compiling a list as long as EasyList takes seconds.
 *
 * A blocker's scriptlets (scriptlets.rs's table) are a file of their own
 * in the data folder's "scriptlets", ID.tsv while the blocker is on and
 * ID.tsv.off while it is off, which every page's process reads
 * (webprocess.c).
 */

#include "extensions.h"

#include <glib/gstdio.h>
#include <string.h>

static WebKitUserContentManager *content;
static WebKitUserContentFilterStore *store;
static char *scriptlets;

/* What each blocker is doing, by its id: "compiling", "on", "missing"
 * (not in the store) or "failed WHY". */
static GHashTable *states;
/* The scripts and style sheets added here, removed at a reset. */
static GPtrArray *scripts;
static GPtrArray *styles;

WebKitUserContentManager *extensions_content(void)
{
    if (!content)
        content = webkit_user_content_manager_new();
    return content;
}

void extensions_start(const char *data_dir)
{
    if (store)
        return;
    char *folder = g_build_filename(data_dir, "content-blockers", NULL);
    store = webkit_user_content_filter_store_new(folder);
    g_free(folder);
    scriptlets = g_build_filename(data_dir, "scriptlets", NULL);
    g_mkdir_with_parents(scriptlets, 0700);
}

const char *extensions_scriptlets(void)
{
    return scriptlets;
}

/* The blocker `id`'s scriptlet table, on (`ending` "") or off (".off"). */
static char *scriptlets_file(const char *id, const char *ending)
{
    char *name = g_strdup_printf("%s.tsv%s", id, ending);
    char *path = g_build_filename(scriptlets, name, NULL);
    g_free(name);
    return path;
}

/* The blocker `id`'s scriptlets on or off: its table moved to the name
 * pages read, or away from it. A move, so a page's process never reads
 * half a table, and the folder's time changes, by which they know to
 * read it again. */
static void scriptlets_on(const char *id, int on)
{
    if (!scriptlets)
        return;
    char *read = scriptlets_file(id, ""), *kept = scriptlets_file(id, ".off");
    if (on)
        g_rename(kept, read);
    else
        g_rename(read, kept);
    g_free(read);
    g_free(kept);
}

void sw_scriptlets_save(const char *id, const char *table)
{
    if (!scriptlets)
        return;
    char *path = scriptlets_file(id, ""), *off = scriptlets_file(id, ".off");
    char *part = g_strdup_printf("%s.part", path);
    g_unlink(off);
    if (!*table)
        g_unlink(path);
    else if (g_file_set_contents(part, table, -1, NULL))
        g_rename(part, path);
    g_free(part);
    g_free(off);
    g_free(path);
}

static void set_state(const char *id, const char *state)
{
    if (!states)
        states = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, g_free);
    g_hash_table_replace(states, g_strdup(id), g_strdup(state));
}

static void failed(const char *id, const char *how, GError *error)
{
    char *state = g_strdup_printf("failed %s", error ? error->message : how);
    fprintf(stderr, "web: content blocker %s: %s\n", id, state + strlen("failed "));
    set_state(id, state);
    g_free(state);
}

/* A blocker compiled or loaded: on every page from now. */
static void rules_ready(const char *id, WebKitUserContentFilter *filter)
{
    webkit_user_content_manager_remove_filter_by_id(extensions_content(), id);
    webkit_user_content_manager_add_filter(extensions_content(), filter);
    webkit_user_content_filter_unref(filter);
    set_state(id, "on");
}

static void rules_loaded(GObject *source, GAsyncResult *result, gpointer data)
{
    char *id = data;
    GError *error = NULL;
    WebKitUserContentFilter *filter = webkit_user_content_filter_store_load_finish(store, result, &error);
    if (filter)
        rules_ready(id, filter);
    else
        set_state(id, "missing");
    g_clear_error(&error);
    g_free(id);
}

static void rules_saved(GObject *source, GAsyncResult *result, gpointer data)
{
    char *id = data;
    GError *error = NULL;
    WebKitUserContentFilter *filter = webkit_user_content_filter_store_save_finish(store, result, &error);
    if (filter)
        rules_ready(id, filter);
    else
        failed(id, "the rules could not be compiled", error);
    g_clear_error(&error);
    g_free(id);
}

void sw_rules_load(const char *id)
{
    if (!store) {
        set_state(id, "missing");
        return;
    }
    set_state(id, "compiling");
    scriptlets_on(id, 1);
    webkit_user_content_filter_store_load(store, id, NULL, rules_loaded, g_strdup(id));
}

void sw_rules_save(const char *id, const char *json)
{
    if (!store) {
        failed(id, "the engine is not started", NULL);
        return;
    }
    set_state(id, "compiling");
    GBytes *rules = g_bytes_new(json, strlen(json));
    webkit_user_content_filter_store_save(store, id, rules, NULL, rules_saved, g_strdup(id));
    g_bytes_unref(rules);
}

static void rules_removed(GObject *source, GAsyncResult *result, gpointer data)
{
    webkit_user_content_filter_store_remove_finish(store, result, NULL);
}

void sw_rules_remove(const char *id)
{
    webkit_user_content_manager_remove_filter_by_id(extensions_content(), id);
    sw_scriptlets_save(id, "");
    if (states)
        g_hash_table_remove(states, id);
    if (store)
        webkit_user_content_filter_store_remove(store, id, NULL, rules_removed, NULL);
}

void sw_rules_off(const char *id)
{
    webkit_user_content_manager_remove_filter_by_id(extensions_content(), id);
    scriptlets_on(id, 0);
    if (states)
        g_hash_table_remove(states, id);
}

char *sw_rules_state(const char *id)
{
    const char *state = states ? g_hash_table_lookup(states, id) : NULL;
    return strdup(state ? state : "");
}

/* Page patterns, one a line, as a NULL-ended list (WebKit's form:
 * scheme, host with an optional leading star, path); NULL for none, which
 * is every page. */
static char **pages_of(const char *pages)
{
    if (!pages || !*pages)
        return NULL;
    return g_strsplit(pages, "\n", -1);
}

void sw_user_content_reset(void)
{
    WebKitUserContentManager *manager = extensions_content();
    if (scripts) {
        for (guint i = 0; i < scripts->len; i++)
            webkit_user_content_manager_remove_script(manager, g_ptr_array_index(scripts, i));
        g_ptr_array_set_size(scripts, 0);
    }
    if (styles) {
        for (guint i = 0; i < styles->len; i++)
            webkit_user_content_manager_remove_style_sheet(manager, g_ptr_array_index(styles, i));
        g_ptr_array_set_size(styles, 0);
    }
}

void sw_user_script(const char *source, const char *pages, const char *except, int at_end)
{
    if (!scripts)
        scripts = g_ptr_array_new_with_free_func((GDestroyNotify)webkit_user_script_unref);
    char **allow = pages_of(pages);
    char **block = pages_of(except);
    WebKitUserScript *script = webkit_user_script_new(source, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        at_end ? WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END : WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START,
        (const char *const *)allow, (const char *const *)block);
    g_strfreev(allow);
    g_strfreev(block);
    webkit_user_content_manager_add_script(extensions_content(), script);
    g_ptr_array_add(scripts, script);
}

void sw_user_style(const char *css, const char *pages, const char *except)
{
    if (!styles)
        styles = g_ptr_array_new_with_free_func((GDestroyNotify)webkit_user_style_sheet_unref);
    char **allow = pages_of(pages);
    char **block = pages_of(except);
    WebKitUserStyleSheet *sheet = webkit_user_style_sheet_new(css, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
        WEBKIT_USER_STYLE_LEVEL_USER, (const char *const *)allow, (const char *const *)block);
    g_strfreev(allow);
    g_strfreev(block);
    webkit_user_content_manager_add_style_sheet(extensions_content(), sheet);
    g_ptr_array_add(styles, sheet);
}
