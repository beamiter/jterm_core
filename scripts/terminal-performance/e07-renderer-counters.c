/* Opt-in diagnostic ABI shim for actual GTK/Pango/HarfBuzz/Cairo calls.
 * The normal executable and its default loader environment are unchanged.
 * Text, glyph identifiers, raw pointers and filenames are never recorded.
 */
#define _GNU_SOURCE
#include <cairo.h>
#include <cairo-ft.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <limits.h>
#include <pango/pangocairo.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

enum { HB_SHAPE, FONT_METADATA, CAIRO_GLYPHS, CAIRO_TEXT_GLYPHS,
       PANGO_CAIRO_LAYOUT, FONT_LOAD, FONTSET_LOAD, GTK_RENDER, METRICS };
enum { FAMILIES = 16 };
#define MAGIC UINT64_C(0x4a5445524d453037)

struct metric {
    _Atomic uint64_t calls, wall_ns, thread_cpu_ns, max_wall_ns, glyphs;
};
struct family {
    _Atomic uint64_t hash, calls;
};
struct counters {
    _Atomic uint64_t magic;
    uint64_t version, words, pid;
    _Atomic uint64_t finalized, family_overflow;
    uint64_t reserved[2];
    struct metric metric[METRICS];
    struct family family[FAMILIES];
};
_Static_assert(sizeof(struct counters) == 80 * sizeof(uint64_t), "counter ABI changed");
static _Atomic(struct counters *) stats;
static _Thread_local unsigned shaping_depth, cairo_depth;

static void add(_Atomic uint64_t *value, uint64_t amount) {
    uint64_t before = atomic_load_explicit(value, memory_order_relaxed);
    while (!atomic_compare_exchange_weak_explicit(value, &before,
            UINT64_MAX - before < amount ? UINT64_MAX : before + amount,
            memory_order_relaxed, memory_order_relaxed)) {}
}

static uint64_t clock_ns(clockid_t clock) {
    struct timespec value;
    if (clock_gettime(clock, &value)) return 0;
    return (uint64_t)value.tv_sec * UINT64_C(1000000000) + value.tv_nsec;
}

struct timing { uint64_t wall, cpu; };
static struct timing begin(void) {
    return (struct timing){clock_ns(CLOCK_MONOTONIC), clock_ns(CLOCK_THREAD_CPUTIME_ID)};
}
static void finish(unsigned slot, struct timing start, uint64_t glyphs) {
    uint64_t cpu = clock_ns(CLOCK_THREAD_CPUTIME_ID), wall = clock_ns(CLOCK_MONOTONIC);
    struct metric *metric = &stats->metric[slot];
    add(&metric->calls, 1);
    add(&metric->glyphs, glyphs);
    if (wall >= start.wall) {
        wall -= start.wall;
        add(&metric->wall_ns, wall);
        uint64_t old = atomic_load_explicit(&metric->max_wall_ns, memory_order_relaxed);
        while (wall > old && !atomic_compare_exchange_weak_explicit(
                &metric->max_wall_ns, &old, wall, memory_order_relaxed, memory_order_relaxed)) {}
    }
    if (cpu >= start.cpu) add(&metric->thread_cpu_ns, cpu - start.cpu);
}

static void *symbol(const char *name) {
    void *result = dlsym(RTLD_NEXT, name);
    if (!result) _exit(125); /* Unsupported diagnostic ABI, never a silent zero. */
    return result;
}

__attribute__((constructor)) static void initialize(void) {
    const char *path = getenv("JTERM_E07_COUNTERS"), *target = getenv("JTERM_E07_EXECUTABLE");
    if (!path || !target) return;
    char executable[PATH_MAX];
    ssize_t size = readlink("/proc/self/exe", executable, sizeof(executable) - 1);
    if (size <= 0) return;
    executable[size] = 0;
    const char *base = strrchr(executable, '/');
    if (strcmp(base ? base + 1 : executable, target)) return;
    int descriptor = open(path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (descriptor < 0) _exit(126);
    if (ftruncate(descriptor, sizeof(struct counters))) _exit(126);
    void *mapping = mmap(NULL, sizeof(struct counters), PROT_READ | PROT_WRITE, MAP_SHARED, descriptor, 0);
    close(descriptor);
    if (mapping == MAP_FAILED) _exit(126);
    struct counters *value = mapping;
    value->version = 3;
    value->words = sizeof(struct counters) / sizeof(uint64_t);
    value->pid = getpid();
    atomic_store_explicit(&value->magic, MAGIC, memory_order_release);
    atomic_store_explicit(&stats, value, memory_order_release);
}

__attribute__((destructor)) static void finalize(void) {
    if (stats) {
        atomic_store_explicit(&stats->finalized, 1, memory_order_release);
        msync(stats, sizeof(*stats), MS_SYNC);
        /* Keep the mapping valid for any concurrent teardown calls. The kernel
         * releases it with the process; no background thread is introduced. */
    }
}

#define RESOLVER(name, type) \
    static type real_##name; \
    static pthread_once_t once_##name = PTHREAD_ONCE_INIT; \
    static void resolve_##name(void) { real_##name = (type)symbol(#name); }

typedef void (*hb_shape_fn)(hb_font_t *, hb_buffer_t *, const hb_feature_t *, unsigned);
RESOLVER(hb_shape, hb_shape_fn)
void hb_shape(hb_font_t *font, hb_buffer_t *buffer, const hb_feature_t *features, unsigned count) {
    pthread_once(&once_hb_shape, resolve_hb_shape);
    int active = stats != NULL, observe = active && shaping_depth++ == 0;
    struct timing start = observe ? begin() : (struct timing){0};
    real_hb_shape(font, buffer, features, count);
    if (active) --shaping_depth;
    if (observe) finish(HB_SHAPE, start, 0);
}
typedef hb_bool_t (*hb_shape_full_fn)(hb_font_t *, hb_buffer_t *, const hb_feature_t *, unsigned, const char * const *);
RESOLVER(hb_shape_full, hb_shape_full_fn)
hb_bool_t hb_shape_full(hb_font_t *font, hb_buffer_t *buffer, const hb_feature_t *features, unsigned count, const char * const *shapers) {
    pthread_once(&once_hb_shape_full, resolve_hb_shape_full);
    int active = stats != NULL, observe = active && shaping_depth++ == 0;
    struct timing start = observe ? begin() : (struct timing){0};
    int result = real_hb_shape_full(font, buffer, features, count, shapers);
    if (active) --shaping_depth;
    if (observe) finish(HB_SHAPE, start, 0);
    return result;
}

typedef cairo_scaled_font_t *(*get_scaled_font_fn)(cairo_t *);
typedef cairo_font_type_t (*get_font_type_fn)(cairo_scaled_font_t *);
typedef FT_Face (*lock_face_fn)(cairo_scaled_font_t *);
typedef void (*unlock_face_fn)(cairo_scaled_font_t *);
static get_scaled_font_fn get_scaled_font;
static get_font_type_fn get_font_type;
static lock_face_fn lock_face;
static unlock_face_fn unlock_face;
static pthread_once_t family_once = PTHREAD_ONCE_INIT;
static void resolve_family(void) {
    get_scaled_font = (get_scaled_font_fn)symbol("cairo_get_scaled_font");
    get_font_type = (get_font_type_fn)symbol("cairo_scaled_font_get_type");
    lock_face = (lock_face_fn)symbol("cairo_ft_scaled_font_lock_face");
    unlock_face = (unlock_face_fn)symbol("cairo_ft_scaled_font_unlock_face");
}
static void selected_family(cairo_t *context) {
    pthread_once(&family_once, resolve_family);
    cairo_scaled_font_t *font = get_scaled_font(context);
    if (get_font_type(font) != CAIRO_FONT_TYPE_FT) return;
    FT_Face face = lock_face(font);
    if (!face) return;
    const unsigned char *name = (const unsigned char *)face->family_name;
    uint64_t hash = UINT64_C(14695981039346656037);
    /* Only font configuration metadata is examined, never the shaped text. */
    if (name) for (unsigned i = 0; name[i] && i < 256; ++i) hash = (hash ^ name[i]) * UINT64_C(1099511628211);
    if (!hash) hash = 1;
    unlock_face(font);
    for (unsigned i = 0; i < FAMILIES; ++i) {
        uint64_t existing = atomic_load_explicit(&stats->family[i].hash, memory_order_relaxed);
        if (!existing && atomic_compare_exchange_strong_explicit(&stats->family[i].hash,
                &existing, hash, memory_order_relaxed, memory_order_relaxed)) existing = hash;
        if (existing == hash) { add(&stats->family[i].calls, 1); return; }
    }
    add(&stats->family_overflow, 1);
}

typedef void (*show_glyphs_fn)(cairo_t *, const cairo_glyph_t *, int);
RESOLVER(cairo_show_glyphs, show_glyphs_fn)
void cairo_show_glyphs(cairo_t *context, const cairo_glyph_t *glyphs, int count) {
    pthread_once(&once_cairo_show_glyphs, resolve_cairo_show_glyphs);
    int active = stats != NULL, observe = active && cairo_depth++ == 0;
    struct timing start = observe ? begin() : (struct timing){0};
    real_cairo_show_glyphs(context, glyphs, count);
    if (active) --cairo_depth;
    if (observe) {
        finish(CAIRO_GLYPHS, start, count > 0 ? (uint64_t)count : 0);
        struct timing metadata = begin();
        selected_family(context);
        finish(FONT_METADATA, metadata, 0);
    }
}
typedef void (*show_text_glyphs_fn)(cairo_t *, const char *, int, const cairo_glyph_t *, int,
                                   const cairo_text_cluster_t *, int, cairo_text_cluster_flags_t);
RESOLVER(cairo_show_text_glyphs, show_text_glyphs_fn)
void cairo_show_text_glyphs(cairo_t *context, const char *text, int length,
        const cairo_glyph_t *glyphs, int count, const cairo_text_cluster_t *clusters,
        int cluster_count, cairo_text_cluster_flags_t flags) {
    pthread_once(&once_cairo_show_text_glyphs, resolve_cairo_show_text_glyphs);
    int active = stats != NULL, observe = active && cairo_depth++ == 0;
    struct timing start = observe ? begin() : (struct timing){0};
    real_cairo_show_text_glyphs(context, text, length, glyphs, count, clusters, cluster_count, flags);
    if (active) --cairo_depth;
    if (observe) {
        finish(CAIRO_TEXT_GLYPHS, start, count > 0 ? (uint64_t)count : 0);
        struct timing metadata = begin();
        selected_family(context);
        finish(FONT_METADATA, metadata, 0);
    }
}
typedef void (*show_layout_fn)(cairo_t *, PangoLayout *);
RESOLVER(pango_cairo_show_layout, show_layout_fn)
void pango_cairo_show_layout(cairo_t *context, PangoLayout *layout) {
    pthread_once(&once_pango_cairo_show_layout, resolve_pango_cairo_show_layout);
    struct timing start = stats ? begin() : (struct timing){0};
    real_pango_cairo_show_layout(context, layout);
    if (stats) finish(PANGO_CAIRO_LAYOUT, start, 0);
}

typedef PangoFont *(*load_font_fn)(PangoFontMap *, PangoContext *, const PangoFontDescription *);
RESOLVER(pango_font_map_load_font, load_font_fn)
PangoFont *pango_font_map_load_font(PangoFontMap *map, PangoContext *context, const PangoFontDescription *description) {
    pthread_once(&once_pango_font_map_load_font, resolve_pango_font_map_load_font);
    struct timing start = stats ? begin() : (struct timing){0};
    PangoFont *font = real_pango_font_map_load_font(map, context, description);
    if (stats) finish(FONT_LOAD, start, 0);
    return font;
}
typedef PangoFontset *(*load_fontset_fn)(PangoFontMap *, PangoContext *, const PangoFontDescription *, PangoLanguage *);
RESOLVER(pango_font_map_load_fontset, load_fontset_fn)
PangoFontset *pango_font_map_load_fontset(PangoFontMap *map, PangoContext *context,
        const PangoFontDescription *description, PangoLanguage *language) {
    pthread_once(&once_pango_font_map_load_fontset, resolve_pango_font_map_load_fontset);
    struct timing start = stats ? begin() : (struct timing){0};
    PangoFontset *fontset = real_pango_font_map_load_fontset(map, context, description, language);
    if (stats) finish(FONTSET_LOAD, start, 0);
    return fontset;
}

/* GSK is GTK's public CPU render entry. Internal non-interposable calls may
 * bypass it; zero must remain unavailable for a total-frame interpretation. */
typedef void (*gsk_render_fn)(void *, void *, void *);
RESOLVER(gsk_renderer_render, gsk_render_fn)
void gsk_renderer_render(void *renderer, void *node, void *region) {
    pthread_once(&once_gsk_renderer_render, resolve_gsk_renderer_render);
    struct timing start = stats ? begin() : (struct timing){0};
    real_gsk_renderer_render(renderer, node, region);
    if (stats) finish(GTK_RENDER, start, 0);
}
