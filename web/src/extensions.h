/*
 * Content blockers, user scripts and user style sheets (extensions.c).
 */

#ifndef SAULE_WEB_EXTENSIONS_H
#define SAULE_WEB_EXTENSIONS_H

#include <stdio.h>
#include <wpe/webkit.h>

/* The content manager every page shares, made the first time. */
WebKitUserContentManager *extensions_content(void);
/* Where compiled blockers are kept: in `data_dir`. */
void extensions_start(const char *data_dir);
/* The folder of blockers' scriptlet tables (scriptlets.rs) that Web's
 * process extension (webprocess.c) reads; NULL before the start. */
const char *extensions_scriptlets(void);

void sw_rules_load(const char *id);
void sw_rules_save(const char *id, const char *json);
void sw_rules_off(const char *id);
void sw_rules_remove(const char *id);
char *sw_rules_state(const char *id);
void sw_scriptlets_save(const char *id, const char *table);
void sw_user_content_reset(void);
void sw_user_script(const char *source, const char *pages, const char *except, int at_end);
void sw_user_style(const char *css, const char *pages, const char *except);

#endif
