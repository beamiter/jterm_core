/* Diagnostic preload for private Wayland SHM clients. Records the exact attached
 * buffer immediately before wl_surface.commit. It never requests a repaint.
 * Build: cc -shared -fPIC -O2 -Wall -Wextra -Werror FILE -ldl -pthread -o audit.so
 */
#define _GNU_SOURCE
#include <wayland-client-core.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

enum { CAPACITY = 1024 };
struct pool { struct wl_proxy *proxy; unsigned char *data; size_t size; int fd; };
struct buffer {
    struct wl_proxy *proxy;
    struct pool *pool;
    uint32_t id, format;
    int32_t offset, width, height, stride;
};
struct surface { uint32_t id, commit; struct buffer attached; };
static struct pool pools[CAPACITY];
static struct buffer buffers[CAPACITY];
static struct surface surfaces[CAPACITY];
struct proxy_metadata {
    struct wl_proxy *proxy;
    uint32_t id;
    const struct wl_interface *interface;
};
static struct proxy_metadata metadata[CAPACITY];
static size_t metadata_count;
static size_t pool_count, buffer_count, surface_count;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_once_t once = PTHREAD_ONCE_INIT;
static struct wl_proxy *(*marshal)(struct wl_proxy *, uint32_t,
    const struct wl_interface *, uint32_t, uint32_t, union wl_argument *);
static const char *(*proxy_class)(struct wl_proxy *);
static uint32_t (*proxy_id)(struct wl_proxy *);

static void initialize(void) {
    marshal = dlsym(RTLD_NEXT, "wl_proxy_marshal_array_flags");
    proxy_class = dlsym(RTLD_NEXT, "wl_proxy_get_class");
    proxy_id = dlsym(RTLD_NEXT, "wl_proxy_get_id");
    if (!marshal || !proxy_class || !proxy_id) _exit(121);
}

static void audit_failure(const char *message) {
    fprintf(stderr, "JTERM_SHM_AUDIT_ERROR %s\n", message);
    /* A partial audit must fail instead of producing an attestation. */
    _exit(122);
}

/* Constructors provide public protocol metadata even for private extensions.
 * Core proxies received in events can use the exported core interface objects.
 */
static void remember_interface(struct wl_proxy *proxy, const struct wl_interface *interface) {
    for (size_t i = 0; i < metadata_count; i++) {
        if (metadata[i].proxy == proxy) {
            metadata[i] = (struct proxy_metadata){proxy, proxy_id(proxy), interface};
            return;
        }
    }
    if (metadata_count == CAPACITY) audit_failure("proxy metadata capacity");
    metadata[metadata_count++] = (struct proxy_metadata){proxy, proxy_id(proxy), interface};
}

static const struct wl_interface *request_interface(struct wl_proxy *proxy) {
    uint32_t id = proxy_id(proxy);
    for (size_t i = 0; i < metadata_count; i++)
        if (metadata[i].proxy == proxy && metadata[i].id == id) return metadata[i].interface;
    char symbol[256];
    int length = snprintf(symbol, sizeof(symbol), "%s_interface", proxy_class(proxy));
    if (length < 0 || (size_t)length >= sizeof(symbol)) audit_failure("interface name length");
    const struct wl_interface *interface = dlsym(RTLD_NEXT, symbol);
    if (!interface) {
        fprintf(stderr, "JTERM_SHM_INTERFACE %s\n", proxy_class(proxy));
        audit_failure("proxy has no observed or exported public protocol metadata");
    }
    remember_interface(proxy, interface);
    return interface;
}

static struct pool *find_pool(struct wl_proxy *proxy) {
    for (size_t i = pool_count; i != 0; i--)
        if (pools[i-1].proxy == proxy) return &pools[i-1];
    audit_failure("unknown SHM pool");
    return NULL;
}

static void map_pool(struct pool *pool, size_t size) {
    struct stat status;
    if (fstat(pool->fd, &status) || status.st_size < 0 || (uint64_t)status.st_size < size)
        audit_failure("SHM backing file is smaller than the requested pool");
    unsigned char *data = mmap(NULL, size, PROT_READ, MAP_SHARED, pool->fd, 0);
    if (data == MAP_FAILED) audit_failure("SHM pool mapping failed");
    if (pool->data && munmap(pool->data, pool->size)) audit_failure("SHM unmap failed");
    pool->data = data;
    pool->size = size;
}

static struct buffer *find_buffer(struct wl_proxy *proxy) {
    for (size_t i = buffer_count; i != 0; i--)
        if (buffers[i-1].proxy == proxy) return &buffers[i-1];
    audit_failure("attached buffer was not created by an observed SHM pool");
    return NULL;
}

static struct surface *find_surface(uint32_t id) {
    for (size_t i = 0; i < surface_count; i++)
        if (surfaces[i].id == id) return &surfaces[i];
    if (surface_count == CAPACITY) audit_failure("surface capacity");
    surfaces[surface_count].id = id;
    return &surfaces[surface_count++];
}

static void snapshot(struct surface *surface) {
    surface->commit++;
    struct buffer *buffer = &surface->attached;
    if (!buffer->pool) return;
    if (buffer->format > 1 || buffer->width <= 0 || buffer->height <= 0 ||
        buffer->width > INT32_MAX / 4 || buffer->stride < buffer->width * 4 ||
        buffer->offset < 0) audit_failure("unsupported SHM buffer geometry or format");
    size_t bytes = (size_t)buffer->stride * (size_t)buffer->height;
    if ((size_t)buffer->offset > buffer->pool->size ||
        bytes > buffer->pool->size - (size_t)buffer->offset)
        audit_failure("SHM buffer exceeds pool");
    const char *directory = getenv("JTERM_SHM_AUDIT_DIR");
    if (!directory) audit_failure("JTERM_SHM_AUDIT_DIR required");
    char path[4096];
    int count = snprintf(path, sizeof(path), "%s/surface-%u-commit-%u.bgra",
                         directory, surface->id, surface->commit);
    if (count < 0 || (size_t)count >= sizeof(path)) audit_failure("snapshot path length");
    int fd = open(path, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC, 0600);
    if (fd < 0) audit_failure("snapshot open failed");
    size_t written = 0;
    while (written < bytes) {
        ssize_t result = write(fd, buffer->pool->data + buffer->offset + written, bytes - written);
        if (result < 0 && errno == EINTR) continue;
        if (result <= 0) audit_failure("snapshot write failed");
        written += (size_t)result;
    }
    if (close(fd)) audit_failure("snapshot close failed");
    fprintf(stderr, "JTERM_SHM_FRAME surface=%u commit=%u buffer=%u width=%d height=%d stride=%d format=%u\n",
            surface->id, surface->commit, buffer->id, buffer->width, buffer->height,
            buffer->stride, buffer->format);
}

static struct wl_proxy *audited_marshal(struct wl_proxy *proxy, uint32_t opcode,
    const struct wl_interface *interface, uint32_t version, uint32_t flags,
    union wl_argument *args) {
    pthread_once(&once, initialize);
    const char *name = proxy_class(proxy);
    pthread_mutex_lock(&lock);
    if (!strcmp(name, "wl_surface") && opcode == 1) {
        struct surface *surface = find_surface(proxy_id(proxy));
        surface->attached = args[0].o ? *find_buffer((struct wl_proxy *)args[0].o) : (struct buffer){0};
    }
    if (!strcmp(name, "wl_surface") && opcode == 6) snapshot(find_surface(proxy_id(proxy)));
    if (!strcmp(name, "wl_shm_pool") && opcode == 2) {
        struct pool *pool = find_pool(proxy);
        if (args[0].i <= 0 || (size_t)args[0].i < pool->size)
            audit_failure("SHM pool resize must preserve or grow its extent");
        map_pool(pool, (size_t)args[0].i);
    }
    pthread_mutex_unlock(&lock);
    struct wl_proxy *result = marshal(proxy, opcode, interface, version, flags, args);
    pthread_mutex_lock(&lock);
    if (result && interface) remember_interface(result, interface);
    if (!strcmp(name, "wl_shm") && opcode == 0) {
        if (!result || args[2].i <= 0 || pool_count == CAPACITY) audit_failure("invalid SHM pool");
        struct pool *pool = &pools[pool_count++];
        pool->proxy = result;
        pool->fd = fcntl(args[1].h, F_DUPFD_CLOEXEC, 0);
        if (pool->fd < 0) audit_failure("SHM backing fd duplication failed");
        map_pool(pool, (size_t)args[2].i);
    }
    if (!strcmp(name, "wl_shm_pool") && opcode == 0) {
        if (!result || buffer_count == CAPACITY) audit_failure("invalid SHM buffer");
        buffers[buffer_count++] = (struct buffer){.proxy=result, .pool=find_pool(proxy),
            .id=proxy_id(result), .format=args[5].u, .offset=args[1].i,
            .width=args[2].i, .height=args[3].i, .stride=args[4].i};
    }
    pthread_mutex_unlock(&lock);
    return result;
}

/* Some distributions bind internal array_flags calls locally. Decode the public
 * variadic entry using request signatures instead of relying on ELF preemption.
 * Integer and pointer argument types follow the public Wayland C protocol ABI.
 */
struct wl_proxy *wl_proxy_marshal_flags(struct wl_proxy *proxy, uint32_t opcode,
    const struct wl_interface *interface, uint32_t version, uint32_t flags, ...) {
    pthread_once(&once, initialize);
    pthread_mutex_lock(&lock);
    const struct wl_interface *parent = request_interface(proxy);
    if (parent->method_count < 0 || opcode >= (uint32_t)parent->method_count)
        audit_failure("request opcode outside public protocol metadata");
    const char *signature = parent->methods[opcode].signature;
    pthread_mutex_unlock(&lock);
    union wl_argument args[32] = {{0}};
    size_t count = 0;
    va_list values;
    va_start(values, flags);
    for (const char *type = signature; *type; type++) {
        if (*type == '?' || (*type >= '0' && *type <= '9')) continue;
        if (count == sizeof(args) / sizeof(args[0])) audit_failure("request argument capacity");
        union wl_argument *argument = &args[count++];
        switch (*type) {
        case 'i': argument->i = va_arg(values, int32_t); break;
        case 'u': argument->u = va_arg(values, uint32_t); break;
        case 'f': argument->f = va_arg(values, wl_fixed_t); break;
        case 'h': argument->h = va_arg(values, int32_t); break;
        case 's': argument->s = va_arg(values, const char *); break;
        case 'o':
        case 'n': argument->o = va_arg(values, struct wl_object *); break;
        case 'a': argument->a = va_arg(values, struct wl_array *); break;
        default: audit_failure("unknown public protocol argument type");
        }
    }
    va_end(values);
    return audited_marshal(proxy, opcode, interface, version, flags, args);
}

struct wl_proxy *wl_proxy_marshal_array_flags(struct wl_proxy *proxy, uint32_t opcode,
    const struct wl_interface *interface, uint32_t version, uint32_t flags,
    union wl_argument *args) {
    return audited_marshal(proxy, opcode, interface, version, flags, args);
}
