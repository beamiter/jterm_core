/* Persistent reader for the private Wayland scroll fixture. Each request
 * returns the top of one specific ten-bit row, never a generic pixel diff.
 * The native timer includes decode time and does not use the server clock. */
#define _GNU_SOURCE
#include "wlr-screencopy-unstable-v1-client-protocol.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
static struct wl_display *display;
static struct wl_shm *shm;
static struct wl_output *output;
static struct zwlr_screencopy_manager_v1 *manager;
static struct wl_buffer *buffer;
static void *pixels;
static size_t length;
static uint32_t width, height, stride, format;
static int done, failed, flip, anchor, top;
static uint64_t stamp;

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static void global(void *d, struct wl_registry *r, uint32_t id, const char *name,
                   uint32_t version) {
    if (!strcmp(name, "wl_shm"))
        shm = wl_registry_bind(r, id, &wl_shm_interface, 1);
    if (!strcmp(name, "wl_output") && !output)
        output = wl_registry_bind(r, id, &wl_output_interface, 1);
    if (!strcmp(name, "zwlr_screencopy_manager_v1"))
        manager = wl_registry_bind(r, id, &zwlr_screencopy_manager_v1_interface,
                                   version < 2 ? version : 2);
}
static void removed(void *d, struct wl_registry *r, uint32_t id) {}
static const struct wl_registry_listener globals = {global, removed};
static void got_buffer(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t fmt, uint32_t w,
                       uint32_t h, uint32_t s) {
    if (w == 0 || h == 0 || w > 4096 || h > 4096 || s < w * 3 || s > 65536 ||
        (s < w * 4 && fmt != WL_SHM_FORMAT_RGB888 && fmt != WL_SHM_FORMAT_BGR888))
        exit(3);
    format = fmt;
    width = w;
    height = h;
    stride = s;
    length = (size_t)s * h;
    int fd = memfd_create("content-capture", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, length))
        exit(3);
    pixels = mmap(NULL, length, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        exit(3);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, length);
    if (!pool)
        exit(3);
    buffer = wl_shm_pool_create_buffer(pool, 0, w, h, s, fmt);
    if (!buffer)
        exit(3);
    wl_shm_pool_destroy(pool);
    close(fd);
    zwlr_screencopy_frame_v1_copy(f, buffer);
}
static void flags(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t v) {
    flip = (v & ZWLR_SCREENCOPY_FRAME_V1_FLAGS_Y_INVERT) != 0;
}

static int match(int x, int y, int r, int g, int b) {
    int bytes = (format == WL_SHM_FORMAT_RGB888 || format == WL_SHM_FORMAT_BGR888) ? 3 : 4;
    const unsigned char *p =
        (const unsigned char *)pixels + (flip ? (int)height - 1 - y : y) * stride + x * bytes;
    int swapped = format == WL_SHM_FORMAT_XBGR8888 || format == WL_SHM_FORMAT_ABGR8888 ||
                  format == WL_SHM_FORMAT_BGR888;
    return abs(p[swapped ? 0 : 2] - r) < 10 && abs(p[1] - g) < 10 &&
           abs(p[swapped ? 2 : 0] - b) < 10;
}
static void ready(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t hi, uint32_t lo,
                  uint32_t ns) {
    stamp = (((uint64_t)hi << 32) | lo) * 1000000000ull + ns;
    top = -1;
    if (format != WL_SHM_FORMAT_XRGB8888 && format != WL_SHM_FORMAT_ARGB8888 &&
        format != WL_SHM_FORMAT_XBGR8888 && format != WL_SHM_FORMAT_ABGR8888 &&
        format != WL_SHM_FORMAT_RGB888 && format != WL_SHM_FORMAT_BGR888) {
        failed = 1;
        done = 1;
        return;
    }
    // Pink bookends occupy two cells at each end. Sample the ten
    // intervening cell centres, rejecting unknown colours and cursor frames.
    int first = -1;
    for (int y = 0; y < (int)height; y++) {
        int l = -1, r = -1, n = 0;
        for (int x = 0; x < (int)width; x++)
            if (match(x, y, 241, 88, 200)) {
                if (l < 0)
                    l = x;
                r = x;
                n++;
            }
        if (n <= 18) {
            first = -1;
            continue;
        }
        if (first < 0)
            first = y;
        int id = 0;
        for (int j = 0; j < 10; j++) {
            int at = l + (int)((2.5 + j) * (r + 1 - l) / 14.0);
            int one = match(at, y, 50, 200, 230);
            if (!one && !match(at, y, 240, 190, 40)) {
                id = -1;
                break;
            }
            id = 2 * id + one;
        }
        if (id == anchor) {
            top = first;
            break;
        }
    }
    done = 1;
}
static void fail(void *d, struct zwlr_screencopy_frame_v1 *f) {
    failed = 1;
    done = 1;
}
static void damage(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t x, uint32_t y, uint32_t w,
                   uint32_t h) {}
static const struct zwlr_screencopy_frame_v1_listener listener = {
    .buffer = got_buffer, .flags = flags, .ready = ready, .failed = fail, .damage = damage};

int main(int argc, char **argv) {
    if (argc != 6)
        return 2;
    int x, y, w, h;
    int *args[] = {&x, &y, &w, &h, &anchor};
    for (int i = 0; i < 5; ++i) {
        char *end;
        long value = strtol(argv[i + 1], &end, 10);
        if (end == argv[i + 1] || *end || value < 0 || value > 65535)
            return 2;
        *args[i] = (int)value;
    }
    if (w < 1 || h < 1 || anchor >= 1024)
        return 2;
    display = wl_display_connect(NULL);
    if (!display)
        return 2;
    struct wl_registry *r = wl_display_get_registry(display);
    wl_registry_add_listener(r, &globals, NULL);
    if (wl_display_roundtrip(display) < 0)
        return 3;
    if (!shm || !output || !manager)
        return 2;
    puts("ready");
    fflush(stdout);
    char line[32];
    while (fgets(line, sizeof(line), stdin)) {
        if (strcmp(line, "read\n") != 0)
            return 2;
        done = failed = flip = 0;
        pixels = NULL;
        buffer = NULL;
        struct zwlr_screencopy_frame_v1 *f =
            zwlr_screencopy_manager_v1_capture_output_region(manager, 0, output, x, y, w, h);
        zwlr_screencopy_frame_v1_add_listener(f, &listener, NULL);
        while (!done)
            if (wl_display_dispatch(display) < 0)
                return 3;
        double received = now();
        zwlr_screencopy_frame_v1_destroy(f);
        if (buffer)
            wl_buffer_destroy(buffer);
        if (pixels)
            munmap(pixels, length);
        if (failed)
            return 3;
        printf("%d %u %u %.9f %llu\n", top, width, height, received, (unsigned long long)stamp);
        fflush(stdout);
    }
    zwlr_screencopy_manager_v1_destroy(manager);
    wl_output_destroy(output);
    wl_shm_destroy(shm);
    wl_registry_destroy(r);
    wl_display_disconnect(display);
    return 0;
}
