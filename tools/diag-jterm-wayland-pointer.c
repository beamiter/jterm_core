#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <linux/input-event-codes.h>
#include <wayland-client.h>
#include "diag-virtual-pointer.h"

struct fixture {
    struct zwlr_virtual_pointer_manager_v1 *manager;
    struct wl_seat *seat;
};

static void registry_global(void *data, struct wl_registry *registry,
                            uint32_t name, const char *interface, uint32_t version) {
    struct fixture *f = data;
    if (!f->seat && !strcmp(interface, wl_seat_interface.name))
        f->seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
    if (!f->manager && !strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name))
        f->manager = wl_registry_bind(registry, name, &zwlr_virtual_pointer_manager_v1_interface,
                                     1);
    (void)version;
}
static void registry_remove(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data; (void)registry; (void)name;
}
static const struct wl_registry_listener listener = {registry_global,registry_remove};

static unsigned coordinate(const char *string, unsigned limit) {
    char *end;
    errno = 0;
    unsigned long parsed = strtoul(string, &end, 10);
    assert(!errno && *string && !*end && parsed < limit);
    return (unsigned)parsed;
}
static uint32_t ms(void) {
    struct timespec t;
    assert(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
    return (uint32_t)((uint64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000);
}
static void flush_pause(struct wl_display *display, struct zwlr_virtual_pointer_v1 *pointer) {
    const struct timespec pause = {0, 110000000};
    zwlr_virtual_pointer_v1_frame(pointer);
    assert(wl_display_roundtrip(display) >= 0);
    nanosleep(&pause, NULL);
}
int main(int argc, char **argv) {
    assert(argc == 5 && !getenv("DISPLAY") && getenv("WAYLAND_DISPLAY")
           && getenv("JTERM_DIAG_VIRTUAL_POINTER"));
    const unsigned x0=coordinate(argv[1],1280), y0=coordinate(argv[2],800);
    const unsigned x1=coordinate(argv[3],1280), y1=coordinate(argv[4],800);
    struct fixture f={0};
    struct wl_display *display=wl_display_connect(NULL);
    assert(display);
    struct wl_registry *registry=wl_display_get_registry(display);
    wl_registry_add_listener(registry,&listener,&f);
    assert(wl_display_roundtrip(display)>=0 && f.manager && f.seat);
    struct zwlr_virtual_pointer_v1 *pointer=zwlr_virtual_pointer_manager_v1_create_virtual_pointer(f.manager,f.seat);
    assert(pointer);
    zwlr_virtual_pointer_v1_motion_absolute(pointer,ms(),x0,y0,1280,800);
    flush_pause(display,pointer);
    zwlr_virtual_pointer_v1_button(pointer,ms(),BTN_LEFT,WL_POINTER_BUTTON_STATE_PRESSED);
    flush_pause(display,pointer);
    zwlr_virtual_pointer_v1_motion_absolute(pointer,ms(),x1,y1,1280,800);
    flush_pause(display,pointer);
    zwlr_virtual_pointer_v1_button(pointer,ms(),BTN_LEFT,WL_POINTER_BUTTON_STATE_RELEASED);
    flush_pause(display,pointer);
    printf("PRIVATE_WAYLAND_VIRTUAL_DRAG from=%u,%u to=%u,%u\n",x0,y0,x1,y1);
    zwlr_virtual_pointer_v1_destroy(pointer);
    zwlr_virtual_pointer_manager_v1_destroy(f.manager);
    wl_seat_destroy(f.seat);
    wl_registry_destroy(registry);
    wl_display_disconnect(display);
    return 0;
}
