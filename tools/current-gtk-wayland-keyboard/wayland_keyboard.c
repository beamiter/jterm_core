/* Send one physical key using a real US keymap in the private test compositor. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <linux/input-event-codes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#include "virtual-keyboard-unstable-v1-client-protocol.h"

struct globals {
    struct wl_seat *seat;
    struct zwp_virtual_keyboard_manager_v1 *manager;
};

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)version;
    struct globals *objects = data;
    if (!objects->seat && strcmp(interface, wl_seat_interface.name) == 0)
        objects->seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
    if (!objects->manager && strcmp(interface, zwp_virtual_keyboard_manager_v1_interface.name) == 0)
        objects->manager = wl_registry_bind(registry, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
}

static void removed(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data;
    (void)registry;
    (void)name;
}

static const struct wl_registry_listener listener = {global, removed};

static uint32_t milliseconds(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        exit(1);
    return (uint32_t)((uint64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000);
}

static void sync_display(struct wl_display *display) {
    if (wl_display_roundtrip(display) < 0)
        exit(1);
}

static void tap(struct wl_display *display, struct zwp_virtual_keyboard_v1 *keyboard,
                uint32_t code) {
    zwp_virtual_keyboard_v1_key(keyboard, milliseconds(), code, WL_KEYBOARD_KEY_STATE_PRESSED);
    sync_display(display);
    struct timespec delay = {.tv_nsec = 40000000};
    while (nanosleep(&delay, &delay) < 0 && errno == EINTR) {}
    zwp_virtual_keyboard_v1_key(keyboard, milliseconds(), code, WL_KEYBOARD_KEY_STATE_RELEASED);
    sync_display(display);
}

int main(int argc, char **argv) {
    if (argc != 3)
        return 2;
    int alternate_probe = !strcmp(argv[1], "caps-alternate");
    int lock_probe = alternate_probe || !strcmp(argv[1], "caps-text") || !strcmp(argv[1], "caps-punct");
    char *end = argv[1];
    unsigned long code = lock_probe ? KEY_Z : strtoul(argv[1], &end, 10);
    if ((!lock_probe && (end == argv[1] || *end)) || code > KEY_MAX ||
        (strcmp(argv[2], "shift") && strcmp(argv[2], "none") &&
         strcmp(argv[2], "ctrl") && strcmp(argv[2], "ctrl-shift")))
        return 2;
    struct xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    struct xkb_rule_names names = {.layout = "us"};
    struct xkb_keymap *keymap = xkb_keymap_new_from_names(context, &names, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!keymap)
        return 1;
    xkb_mod_mask_t modifiers = 0;
    if (strstr(argv[2], "shift")) {
        xkb_mod_index_t shift = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_SHIFT);
        if (shift == XKB_MOD_INVALID || shift >= 32)
            return 1;
        modifiers |= (xkb_mod_mask_t)1 << shift;
    }
    if (strstr(argv[2], "ctrl")) {
        xkb_mod_index_t ctrl = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_CTRL);
        if (ctrl == XKB_MOD_INVALID || ctrl >= 32)
            return 1;
        modifiers |= (xkb_mod_mask_t)1 << ctrl;
    }
    struct xkb_state *state = xkb_state_new(keymap);
    if (!state)
        return 1;
    xkb_keysym_t unshifted = xkb_state_key_get_one_sym(state, (xkb_keycode_t)code + 8);
    xkb_state_update_mask(state, modifiers, 0, 0, 0, 0, 0);
    xkb_keysym_t shifted = xkb_state_key_get_one_sym(state, (xkb_keycode_t)code + 8);
    if (code == KEY_A && modifiers && (unshifted != XKB_KEY_a || shifted != XKB_KEY_A))
        return 1;

    if (code == KEY_COMMA &&
        (unshifted != XKB_KEY_comma ||
         shifted != (strstr(argv[2], "shift") ? XKB_KEY_less : XKB_KEY_comma)))
        return 1;
    if (code == KEY_DOT && (unshifted != XKB_KEY_period || shifted != XKB_KEY_period))
        return 1;

    xkb_mod_mask_t caps_locked = 0, caps_ctrl = 0;
    if (lock_probe) {
        xkb_mod_index_t caps = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_CAPS);
        xkb_mod_index_t ctrl = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_CTRL);
        if (caps == XKB_MOD_INVALID || caps >= 32 || ctrl == XKB_MOD_INVALID || ctrl >= 32)
            return 1;
        caps_locked = (xkb_mod_mask_t)1 << caps;
        caps_ctrl = (xkb_mod_mask_t)1 << ctrl;
        xkb_state_update_mask(state, 0, 0, 0, 0, 0, 0);
        xkb_keysym_t before = xkb_state_key_get_one_sym(state, KEY_Z + 8);
        xkb_state_update_mask(state, 0, 0, caps_locked, 0, 0, 0);
        xkb_keysym_t active = xkb_state_key_get_one_sym(state, KEY_Z + 8);
        if (xkb_state_mod_name_is_active(state, XKB_MOD_NAME_CAPS, XKB_STATE_MODS_LOCKED) != 1)
            return 1;
        xkb_state_update_mask(state, 0, 0, 0, 0, 0, 0);
        xkb_keysym_t after = xkb_state_key_get_one_sym(state, KEY_Z + 8);
        if (before != XKB_KEY_z || active != XKB_KEY_Z || after != XKB_KEY_z)
            return 1;
        printf("US XKB lock proof: local z=%u/%u/%u caps_locked=%u\n",
               before, active, after, caps_locked);
    }

    char *mapping = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
    if (!mapping || strlen(mapping) >= UINT32_MAX)
        return 1;
    size_t length = strlen(mapping) + 1;
    char temporary[] = "/tmp/jterm-keymap-XXXXXX";
    int descriptor = mkstemp(temporary);
    if (descriptor < 0)
        return 1;
    unlink(temporary);
    size_t written = 0;
    while (written < length) {
        ssize_t count = write(descriptor, mapping + written, length - written);
        if (count < 0 && errno == EINTR)
            continue;
        if (count <= 0)
            return 1;
        written += (size_t)count;
    }
    struct wl_display *display = wl_display_connect(NULL);
    if (!display)
        return 1;
    struct wl_registry *registry = wl_display_get_registry(display);
    struct globals objects = {0};
    wl_registry_add_listener(registry, &listener, &objects);
    if (wl_display_roundtrip(display) < 0 || !objects.seat || !objects.manager)
        return 1;
    struct zwp_virtual_keyboard_v1 *keyboard =
        zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(objects.manager, objects.seat);
    zwp_virtual_keyboard_v1_keymap(keyboard, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, descriptor, (uint32_t)length);
    if (wl_display_roundtrip(display) < 0)
        return 1;
    close(descriptor);
    free(mapping);
    if (lock_probe) {
        /* Compare unlocked and locked keys on one device and leave its
           modifier state exactly as it was before this private fixture. */
        zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
        sync_display(display);
        if (alternate_probe) {
            tap(display, keyboard, KEY_UP);
            tap(display, keyboard, KEY_F1);
        }
        zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, caps_locked, 0);
        sync_display(display);
        if (!strcmp(argv[1], "caps-punct")) {
            zwp_virtual_keyboard_v1_modifiers(keyboard, caps_ctrl, 0, caps_locked, 0);
            sync_display(display);
            tap(display, keyboard, KEY_COMMA);
            zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, caps_locked, 0);
            sync_display(display);
        } else if (alternate_probe) {
            const uint32_t codes[] = {KEY_UP, KEY_F1, KEY_F8, KEY_KP7, KEY_TAB,
                                      KEY_ESC, KEY_ENTER, KEY_BACKSPACE};
            for (size_t n = 0; n < sizeof(codes)/sizeof(codes[0]); n++)
                tap(display, keyboard, codes[n]);
        }
        if (!alternate_probe)
            tap(display, keyboard, KEY_F8);
        if (!strcmp(argv[1], "caps-text"))
            tap(display, keyboard, KEY_Z);
    } else {
        zwp_virtual_keyboard_v1_modifiers(keyboard, modifiers, 0, 0, 0);
        sync_display(display);
        tap(display, keyboard, (uint32_t)code);
    }
    zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
    sync_display(display);
    if (alternate_probe) {
        tap(display, keyboard, KEY_UP);
        tap(display, keyboard, KEY_F1);
    }
    if (lock_probe)
        puts("Wayland roundtrip completed after locked keys and zero-mask restoration");
    printf("US keycode=%lu unshifted=%u shifted=%u modifiers=%u\n", code, unshifted, shifted, modifiers);
    zwp_virtual_keyboard_v1_destroy(keyboard);
    wl_proxy_destroy((struct wl_proxy *)objects.manager);
    wl_seat_destroy(objects.seat);
    wl_registry_destroy(registry);
    wl_display_disconnect(display);
    xkb_state_unref(state);
    xkb_keymap_unref(keymap);
    xkb_context_unref(context);
    return 0;
}
