/* Diagnostics only: calibrate X11 readback cost, not terminal latency. */
#define _POSIX_C_SOURCE 200809L
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static uint64_t ticks(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) exit(2);
    return (uint64_t)ts.tv_sec * UINT64_C(1000000000) + (uint64_t)ts.tv_nsec;
}

static int channel(unsigned long sample, unsigned long mask) {
    if (!mask) exit(2);
    while ((mask & 1UL) == 0) { mask >>= 1; sample >>= 1; }
    return (int)(((sample & mask) * 255UL + mask / 2) / mask);
}

static int close_rgb(int r, int g, int b, int x, int y, int z) {
    return abs(r - x) <= 5 && abs(g - y) <= 5 && abs(b - z) <= 5;
}

int main(int argc, char **argv) {
    if (argc != 4 || (strcmp(argv[2], "live") && strcmp(argv[2], "archive")) ||
        (strcmp(argv[3], "jterm") && strcmp(argv[3], "ghostty"))) return 2;
    char *end = NULL;
    Window window = strtoul(argv[1], &end, 10);
    if (window == 0 || !end || *end) return 2;
    const int live = !strcmp(argv[2], "live");
    const int ghost = !strcmp(argv[3], "ghostty");
    Display *display = XOpenDisplay(NULL);
    XWindowAttributes attrs;
    if (!display || !XGetWindowAttributes(display, window, &attrs) ||
        attrs.map_state != IsViewable || attrs.width < 384 || attrs.height < 250)
        return 2;
    for (int i = 0; i < 64; ++i) {
        const uint64_t start = ticks();
        XImage *im = XGetImage(display, window, 0, 0, 384, (unsigned int)attrs.height, AllPlanes, ZPixmap);
        const uint64_t read_end = ticks();
        if (!im || im->bits_per_pixel != 32) return 2;
        int tail = 0, archived = 0, matched = 0, same_row = 0;
        for (int yy = 0; yy < im->height; ++yy) {
            int row_archived = 0, row_matched = 0;
            for (int xx = 0; xx < im->width; ++xx) {
                const unsigned long pixel = XGetPixel(im, xx, yy);
                const int r = channel(pixel, im->red_mask);
                const int g = channel(pixel, im->green_mask);
                const int b = channel(pixel, im->blue_mask);
                if (close_rgb(r, g, b, 29, 147, 211)) ++tail;
                if (close_rgb(r, g, b, 203, 54, 89)) ++row_archived;
                if (ghost && close_rgb(r, g, b, 61, 229, 128)) ++row_matched;
            }
            archived += row_archived;
            matched += row_matched;
            same_row += row_archived && row_matched;
        }
        XDestroyImage(im);
        const uint64_t scan_end = ticks();
        if ((live && (tail < 250 || archived != 0)) ||
            (!live && (archived < 250 || (ghost && (matched < 30 || same_row < 2))))) {
            fprintf(stderr, "wrong frame client=%s phase=%s tail=%d archived=%d matched=%d overlap=%d\n",
                    argv[3], argv[2], tail, archived, matched, same_row);
            return 1;
        }
        printf("FIND_FRAME_CAL client=%s phase=%s i=%d capture_us=%.3f scan_us=%.3f tail=%d archive=%d highlight=%d overlap=%d\n",
               argv[3], argv[2], i, (double)(read_end-start)/1000, (double)(scan_end-read_end)/1000,
               tail, archived, matched, same_row);
    }
    XCloseDisplay(display);
    return 0;
}
