/*
 * GStreamer made ready for the pages' video (video.c): its list of what
 * it has, and which of VA-API's decoders are there.
 */

#ifndef SAULE_WEB_VIDEO_H
#define SAULE_WEB_VIDEO_H

/* Started on a thread of its own the first time, with the list kept in
 * `cache_dir`; 1 once ready, 0 while it is being made. */
int video_prepare(const char *cache_dir);

/* Ready before going on: started here if it was not, waited for if it
 * is being made. */
void video_wait(const char *cache_dir);

/* For the tests: whether it was made on a thread other than the one
 * that asked, and the list's file ("" before it is asked for). */
int video_made_elsewhere(void);
const char *video_registry(void);

#endif
