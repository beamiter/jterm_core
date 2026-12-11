/* Private mock for the diagnostic public-signature argument conversion. */
#include <wayland-client-core.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct wl_proxy *probe_parent(void);
const struct wl_interface *probe_child_interface(void);
int probe_accepted(void);

#ifdef PROBE_DRIVER
int main(void) {
    struct wl_proxy *parent = probe_parent();
    struct wl_proxy *child = wl_proxy_marshal_flags(parent, 0, probe_child_interface(),
                                                   2, 0, NULL);
    if (!child) return 31;
    uint32_t data[] = {42, 43};
    struct wl_array array = {.size=sizeof(data), .alloc=sizeof(data), .data=data};
    wl_proxy_marshal_flags(child, 0, NULL, 2, 0, (int32_t)-7, UINT32_MAX,
                          (wl_fixed_t)-512, (const char *)NULL, "fixture",
                          parent, &array, (int32_t)42);
    if (probe_accepted() != 1) return 32;
    puts("all public signature argument types forwarded");
    return 0;
}
#else
struct mock_proxy { const char *name; uint32_t id; };
static struct mock_proxy parent = {"probe_parent", 1};
static struct mock_proxy child = {"probe_child", 2};
static int accepted;
static const struct wl_message parent_methods[] = {{"create", "n", NULL}};
static const struct wl_message child_methods[] = {{"exercise", "2iuf?ssoah", NULL}};
static const struct wl_message unknown_methods[] = {{"exercise", "z", NULL}};
const struct wl_interface probe_parent_interface = {"probe_parent", 2, 1, parent_methods, 0, NULL};
static const struct wl_interface child_interface = {"probe_child", 2, 1, child_methods, 0, NULL};
static const struct wl_interface unknown_interface = {"probe_child", 2, 1, unknown_methods, 0, NULL};

struct wl_proxy *probe_parent(void) { return (struct wl_proxy *)&parent; }
const struct wl_interface *probe_child_interface(void) {
    return getenv("PROBE_UNKNOWN_SIGNATURE") ? &unknown_interface : &child_interface;
}
int probe_accepted(void) { return accepted; }
const char *wl_proxy_get_class(struct wl_proxy *proxy) {
    if (proxy == (struct wl_proxy *)&parent && getenv("PROBE_UNKNOWN_PARENT")) return "unobserved_private";
    return ((struct mock_proxy *)proxy)->name;
}
uint32_t wl_proxy_get_id(struct wl_proxy *proxy) { return ((struct mock_proxy *)proxy)->id; }

struct wl_proxy *wl_proxy_marshal_array_flags(struct wl_proxy *proxy, uint32_t opcode,
    const struct wl_interface *interface, uint32_t version, uint32_t flags,
    union wl_argument *args) {
    if (opcode || version != 2 || flags) exit(40);
    if (proxy == (struct wl_proxy *)&parent) {
        if (interface != probe_child_interface() || args[0].o) exit(41);
        return (struct wl_proxy *)&child;
    }
    if (proxy != (struct wl_proxy *)&child || interface || args[0].i != -7 ||
        args[1].u != UINT32_MAX || args[2].f != -512 || args[3].s ||
        strcmp(args[4].s, "fixture") || (void *)args[5].o != &parent ||
        args[6].a->size != 8 || ((uint32_t *)args[6].a->data)[1] != 43 || args[7].h != 42)
        exit(42);
    accepted++;
    return NULL;
}

/* This placeholder links the driver. The preload must replace it. */
struct wl_proxy *wl_proxy_marshal_flags(struct wl_proxy *proxy, uint32_t opcode,
    const struct wl_interface *interface, uint32_t version, uint32_t flags, ...) {
    (void)proxy; (void)opcode; (void)interface; (void)version; (void)flags;
    return NULL;
}
#endif
