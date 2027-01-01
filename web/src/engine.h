/*
 * The web engine's calls, as lib.rs makes them (engine.c says what each
 * does). Strings returned are the caller's, freed with sw_free.
 */

#ifndef SAULE_WEB_ENGINE_H
#define SAULE_WEB_ENGINE_H

#include <stdint.h>

typedef struct SwPage SwPage;

/* sw_page_flags */
#define SW_LOADING (1 << 0)
#define SW_CAN_GO_BACK (1 << 1)
#define SW_CAN_GO_FORWARD (1 << 2)
#define SW_SECURE (1 << 3)
#define SW_FULLSCREEN (1 << 4)
#define SW_PLAYING_AUDIO (1 << 5)

/* Pointer and touch kinds */
#define SW_DOWN 0
#define SW_UP 1
#define SW_MOVE 2
#define SW_CANCEL 3

int sw_prepare(const char *cache_dir, const char *render_node);
int sw_start(const char *data_dir, const char *cache_dir, const char *downloads, const char *render_node);
int sw_gpu(void);
int sw_buffers_linear(void);
void sw_pump(void);
int sw_wait(int *fds, int cap, int *timeout_ms);

SwPage *sw_page_new(int width, int height, double scale);
void sw_page_free(SwPage *page);
void sw_page_resize(SwPage *page, int width, int height, double scale);
void sw_page_show(SwPage *page, int visible);
void sw_page_load(SwPage *page, const char *uri);
void sw_page_back(SwPage *page);
void sw_page_forward(SwPage *page);
void sw_page_reload(SwPage *page);
void sw_page_stop(SwPage *page);
void sw_page_leave_fullscreen(SwPage *page);

unsigned sw_page_version(SwPage *page);
char *sw_page_uri(SwPage *page);
char *sw_page_title(SwPage *page);
double sw_page_progress(SwPage *page);
int sw_page_flags(SwPage *page);

unsigned sw_page_frame(SwPage *page);
int sw_page_memory(SwPage *page, int *fd, int *width, int *height, int *stride, int damage[4]);
int sw_page_buffers(SwPage *page, int64_t *out, int cap, int *width, int *height, unsigned *set);
int sw_page_buffer_index(SwPage *page);
void sw_page_presented(SwPage *page);

void sw_page_pointer(SwPage *page, int kind, double x, double y, int button, int modifiers);
void sw_page_scroll(SwPage *page, double dx, double dy, double x, double y, int precise);
void sw_page_touch(SwPage *page, int kind, int id, double x, double y);
void sw_page_key(SwPage *page, unsigned keyval, int down, int modifiers);
void sw_page_text(SwPage *page, const char *text);
void sw_page_focus(SwPage *page, int on);

char *sw_page_next_event(SwPage *page);
void sw_page_answer_dialog(SwPage *page, int ok, const char *text);
void sw_page_choose_option(SwPage *page, int index);
void sw_page_choose_files(SwPage *page, const char *paths);
void sw_page_drop_files(SwPage *page, double x, double y, const char *paths);
void sw_page_lift(SwPage *page, double x, double y);
void sw_page_find(SwPage *page, const char *text, int backwards);
void sw_page_run(SwPage *page, const char *script);
void sw_page_ask(SwPage *page, const char *tag, const char *script);
void sw_page_zoom(SwPage *page, double level);
double sw_page_zoom_level(SwPage *page);
void sw_set_dark(int dark);
void sw_page_magnify(SwPage *page, double by, double x, double y);
double sw_page_magnification(SwPage *page);

char *sw_clipboard_take(void);
void sw_clipboard_give(const char *text);
/* Downloads, by the number their events carry. */
void sw_download_pause(int id);
void sw_download_resume(int id);
void sw_download_cancel(int id);

void sw_free(void *pointer);

#endif
