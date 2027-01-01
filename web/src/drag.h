/*
 * What is dragged out of a page (drag.c): a picture, a link or chosen
 * text, made a file the desktop carries as it carries any other.
 */

#ifndef SAULE_WEB_DRAG_H
#define SAULE_WEB_DRAG_H

#include <wpe/webkit.h>

/* Told of the page `web`: `what` is "dragged" with the file and what to
 * call it, or "takes" with "1" or "0": whether the page itself would take
 * what was dragged out of it where the pointer is now. */
typedef void (*DragTold)(WebKitWebView *web, const char *what, const char *first, const char *second);

/* The script every page is given. `pressed` says which page the pointer
 * or the finger last went down on: the script's messages name none. */
void drag_content(WebKitUserContentManager *content, WebKitWebView *(*pressed)(void), DragTold told);

/* A page made: its pictures are remembered, to be had without asking the
 * site for them again. */
void drag_page(WebKitWebView *web);

/* A finger held at (x, y), in CSS pixels: what is there is made ready,
 * and told as one dragged with a mouse is. */
void drag_lift(WebKitWebView *web, double x, double y);

/* Whether `download` is a picture asked for here, not one of the
 * person's downloads. */
gboolean drag_download(WebKitDownload *download);

#endif
