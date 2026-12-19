#define _POSIX_C_SOURCE 200809L
#include <ghostty/vt.h>
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static bool rendition = false;

enum { ROWS = 40, COLS = 120, CHUNK = 4096 };

static void require(bool success, const char *message) {
    if (!success) {
        fprintf(stderr, "%s\n", message);
        exit(1);
    }
}

static uint64_t now_ns(void) {
    struct timespec now;
    require(clock_gettime(CLOCK_MONOTONIC, &now) == 0, "clock_gettime failed");
    return (uint64_t)now.tv_sec * 1000000000 + (uint64_t)now.tv_nsec;
}

static size_t peak_rss_kib(void) {
    FILE *status = fopen("/proc/self/status", "r");
    require(status != NULL, "could not open process status");
    char line[256];
    size_t kib = 0;
    while (fgets(line, sizeof(line), status)) {
        if (sscanf(line, "VmHWM: %zu kB", &kib) == 1) break;
    }
    fclose(status);
    require(kib > 0, "missing VmHWM");
    return kib;
}

static void hash(uint64_t *checksum, uint64_t value) {
    *checksum = (*checksum ^ value) * UINT64_C(1099511628211);
}

static uint64_t color_value(GhosttyStyleColor color) {
    uint64_t value = 0;
    if (color.tag == GHOSTTY_STYLE_COLOR_PALETTE) value = 1 + color.value.palette;
    else if (color.tag == GHOSTTY_STYLE_COLOR_RGB) {
        GhosttyColorRgb rgb = color.value.rgb;
        value = 257 + (((uint32_t)rgb.r << 16) | ((uint32_t)rgb.g << 8) | rgb.b);
    } else require(color.tag == GHOSTTY_STYLE_COLOR_NONE, "unknown style color tag");
    return value;
}

static void hash_color(uint64_t *checksum, GhosttyStyleColor color) {
    hash(checksum, color_value(color));
}

static GhosttyStyle physical_style(GhosttyStyle style, GhosttyCell cell) {
    GhosttyCellContentTag content;
    require(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_CONTENT_TAG, &content) == GHOSTTY_SUCCESS,
            "could not read cell content tag");
    if (content == GHOSTTY_CELL_CONTENT_BG_COLOR_PALETTE) {
        style.bg_color.tag = GHOSTTY_STYLE_COLOR_PALETTE;
        require(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_COLOR_PALETTE,
                                &style.bg_color.value.palette) == GHOSTTY_SUCCESS,
                "could not read blank background palette");
    } else if (content == GHOSTTY_CELL_CONTENT_BG_COLOR_RGB) {
        style.bg_color.tag = GHOSTTY_STYLE_COLOR_RGB;
        require(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_COLOR_RGB,
                                &style.bg_color.value.rgb) == GHOSTTY_SUCCESS,
                "could not read blank background RGB");
    }
    return style;
}

static void hash_rendition(uint64_t *checksum, GhosttyStyle style, GhosttyCell cell) {
    style = physical_style(style, cell);
    const GhosttyStyleFlags flags[] = {GHOSTTY_STYLE_FLAG_BOLD, GHOSTTY_STYLE_FLAG_ITALIC,
        GHOSTTY_STYLE_FLAG_FAINT, GHOSTTY_STYLE_FLAG_BLINK, GHOSTTY_STYLE_FLAG_INVERSE,
        GHOSTTY_STYLE_FLAG_INVISIBLE, GHOSTTY_STYLE_FLAG_STRIKETHROUGH};
    for (size_t i = 0; i < sizeof(flags) / sizeof(flags[0]); i++)
        hash(checksum, (style.flags & flags[i]) != 0);
    hash(checksum, GHOSTTY_STYLE_UNDERLINE(style));
    hash_color(checksum, style.fg_color);
    hash_color(checksum, style.bg_color);
}

static void hash_cell(GhosttyTerminal terminal, GhosttyPointTag tag, uint16_t x, uint32_t y,
                      uint64_t *checksum) {
    GhosttyPoint point = {
        .tag = tag,
        .value = {.coordinate = {.x = x, .y = y}},
    };
    GhosttyGridRef ref = {0};
    GhosttyCell cell;
    GhosttyCellWide width;
    require(ghostty_terminal_grid_ref(terminal, point, &ref) == GHOSTTY_SUCCESS &&
            ghostty_grid_ref_cell(&ref, &cell) == GHOSTTY_SUCCESS &&
            ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, &width) == GHOSTTY_SUCCESS,
            "could not read cell width");
    require(width != GHOSTTY_CELL_WIDE_SPACER_HEAD, "unexpected early wrap spacer");
    hash(checksum, width);
    if (width == GHOSTTY_CELL_WIDE_SPACER_TAIL) {
        if (rendition) {
            GhosttyStyle style;
            require(ghostty_grid_ref_style(&ref, &style) == GHOSTTY_SUCCESS, "tail style unavailable");
            hash_rendition(checksum, style, cell);
        }
        return;
    }

    uint32_t scalars[16];
    size_t count;
    require(ghostty_grid_ref_graphemes(&ref, scalars, 16, &count) == GHOSTTY_SUCCESS,
            "could not read cell text");
    if (count == 0) {
        scalars[0] = ' ';
        count = 1;
    }
    hash(checksum, count);
    for (size_t i = 0; i < count; i++) hash(checksum, scalars[i]);

    GhosttyStyle style;
    require(ghostty_grid_ref_style(&ref, &style) == GHOSTTY_SUCCESS,
            "could not read cell style");
    if (rendition) { hash_rendition(checksum, style, cell); return; }
    hash(checksum, (style.flags & GHOSTTY_STYLE_FLAG_BOLD) != 0);
    require(style.fg_color.tag == GHOSTTY_STYLE_COLOR_NONE ||
            style.fg_color.tag == GHOSTTY_STYLE_COLOR_RGB, "unexpected foreground color");
    uint32_t fg = 0;
    if (style.fg_color.tag == GHOSTTY_STYLE_COLOR_RGB) {
        GhosttyColorRgb rgb = style.fg_color.value.rgb;
        fg = 1 + (((uint32_t)rgb.r << 16) | ((uint32_t)rgb.g << 8) | rgb.b);
    }
    hash(checksum, fg);
}

static void dump_cell(GhosttyTerminal terminal, GhosttyPointTag tag,
                      const char *space, uint16_t x, uint32_t y) {
    GhosttyPoint point = {.tag = tag, .value = {.coordinate = {.x = x, .y = y}}};
    GhosttyGridRef ref = {0};
    GhosttyCell cell;
    GhosttyCellWide width;
    GhosttyStyle style;
    require(ghostty_terminal_grid_ref(terminal, point, &ref) == GHOSTTY_SUCCESS &&
            ghostty_grid_ref_cell(&ref, &cell) == GHOSTTY_SUCCESS &&
            ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, &width) == GHOSTTY_SUCCESS &&
            ghostty_grid_ref_style(&ref, &style) == GHOSTTY_SUCCESS,
            "could not read diagnostic cell");
    // Keep the early-wrap padding as its original width tag; do not
    // normalize it to an ordinary printable blank in the diagnostic.
    style = physical_style(style, cell);
    printf("%s,%" PRIu32 ",%u,%u,", space, y, x, (unsigned)width);
    if (width == GHOSTTY_CELL_WIDE_SPACER_HEAD) {
        printf("20");
    } else if (width != GHOSTTY_CELL_WIDE_SPACER_TAIL) {
        uint32_t scalars[16];
        size_t count;
        require(ghostty_grid_ref_graphemes(&ref, scalars, 16, &count) == GHOSTTY_SUCCESS,
                "could not read diagnostic text");
        if (count == 0) { scalars[0] = ' '; count = 1; }
        for (size_t i = 0; i < count; i++) {
            if (i != 0) putchar('.');
            printf("%" PRIx32, scalars[i]);
        }
    }
    const GhosttyStyleFlags flags[] = {GHOSTTY_STYLE_FLAG_BOLD, GHOSTTY_STYLE_FLAG_ITALIC,
        GHOSTTY_STYLE_FLAG_FAINT, GHOSTTY_STYLE_FLAG_BLINK, GHOSTTY_STYLE_FLAG_INVERSE,
        GHOSTTY_STYLE_FLAG_INVISIBLE, GHOSTTY_STYLE_FLAG_STRIKETHROUGH};
    for (size_t i = 0; i < sizeof(flags) / sizeof(flags[0]); i++)
        printf(",%u", (unsigned)((style.flags & flags[i]) != 0));
    printf(",%u,%" PRIu64 ",%" PRIu64 "\n", (unsigned)GHOSTTY_STYLE_UNDERLINE(style),
           color_value(style.fg_color), color_value(style.bg_color));
}

static unsigned long long count(const char *arg) {
    char *end;
    errno = 0;
    unsigned long long value = strtoull(arg, &end, 10);
    require(arg[0] >= '0' && arg[0] <= '9' && *end == '\0' && errno != ERANGE,
            "invalid count");
    return value;
}

static void dump_resize_row(GhosttyTerminal term, GhosttyPointTag tag, const char *space,
                            uint32_t y, uint16_t cols) {
    GhosttyPoint pos = {.tag = tag, .value = {.coordinate = {.x = 0, .y = y}}};
    GhosttyGridRef ref = {0};
    GhosttyRow row;
    bool wrap;
    require(ghostty_terminal_grid_ref(term, pos, &ref) == GHOSTTY_SUCCESS &&
            ghostty_grid_ref_row(&ref, &row) == GHOSTTY_SUCCESS &&
            ghostty_row_get(row, GHOSTTY_ROW_DATA_WRAP, &wrap) == GHOSTTY_SUCCESS,
            "could not read projected wrap");
    printf("#wrap,%s,%" PRIu32 ",%u\n", space, y, (unsigned)wrap);
    for (uint16_t x = 0; x < cols; x++)
        dump_cell(term, tag, space, x, y);
}

static int resize_parity(const char *name) {
    FILE *file = fopen(name, "rb");
    require(file != NULL, "open shared corpus");
    GhosttyTerminal term;
    size_t bytes = SIZE_MAX, keep = 1024;
    require(ghostty_terminal_new(NULL, &term, COLS, ROWS) == GHOSTTY_SUCCESS &&
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &bytes) == GHOSTTY_SUCCESS &&
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, &keep) == GHOSTTY_SUCCESS,
            "initialize peer geometry");
    uint8_t buf[4096];
    size_t size;
    while ((size = fread(buf, 1, sizeof(buf), file)) != 0)
        ghostty_terminal_vt_write(term, buf, size);
    require(!ferror(file), "read shared corpus");
    fclose(file);
    const uint16_t widths[] = { COLS, 80, COLS };
    for (size_t stage = 0; stage < 3; stage++) {
        uint16_t cols = widths[stage];
        if (stage) require(ghostty_terminal_resize(term, cols, ROWS, 8, 16) == GHOSTTY_SUCCESS,
                           "resize peer");
        size_t history = 0;
        require(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS, &history) == GHOSTTY_SUCCESS
                && history < 1024, "history outside parity bound");
        printf("#stage,%zu,%u,%zu\n", stage, cols, history);
        uint16_t x, y;
        bool pending;
        require(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_X, &x) == GHOSTTY_SUCCESS &&
                ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &y) == GHOSTTY_SUCCESS &&
                ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP,
                                     &pending) == GHOSTTY_SUCCESS, "read resize cursor");
        printf("#cursor,%u,%u,%u\n", y, x, (unsigned)pending);
        for (uint32_t y = 0; y < history; y++)
            dump_resize_row(term, GHOSTTY_POINT_TAG_HISTORY, "history", y, cols);
        for (uint32_t y = 0; y < ROWS; y++)
            dump_resize_row(term, GHOSTTY_POINT_TAG_ACTIVE, "active", y, cols);
    }
    require(fflush(stdout) == 0, "write parity output");
    ghostty_terminal_free(term);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 3 && strcmp(argv[1], "--resize-parity") == 0)
        return resize_parity(argv[2]);
    if (argc == 2 && strcmp(argv[1], "--version") == 0) {
        puts(ghostty_version());
        return 0;
    }
    bool dump = argc == 5 && strcmp(argv[4], "--dump-rendition-v1") == 0;
    rendition = dump || (argc == 5 && strcmp(argv[4], "--rendition-v1") == 0);
    require(argc == 4 || rendition, "usage: native_peer_ingest PAYLOAD REPEATS EXPECTED_HISTORY_ROWS [--rendition-v1 | --dump-rendition-v1]");
    unsigned long long repeats = count(argv[2]);
    unsigned long long history_rows = count(argv[3]);
    require(repeats > 0 && history_rows <= 1024, "invalid repeat or history count");
    FILE *file = fopen(argv[1], "rb");
    require(file && fseek(file, 0, SEEK_END) == 0, "could not open payload");
    long size = ftell(file);
    require(size > 0 && fseek(file, 0, SEEK_SET) == 0, "invalid payload size");
    size_t len = (size_t)size;
    uint8_t *data = malloc(len);
    require(data && fread(data, 1, len, file) == len, "could not read payload");
    fclose(file);

    GhosttyTerminal terminal;
    size_t scrollback_bytes = history_rows == 0 ? 0 : SIZE_MAX;
    size_t scrollback_limit = 1024;
    require(ghostty_terminal_new(NULL, &terminal, COLS, ROWS) == GHOSTTY_SUCCESS &&
            ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES,
                                 &scrollback_bytes) == GHOSTTY_SUCCESS &&
            ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES,
                                 &scrollback_limit) == GHOSTTY_SUCCESS,
            "could not create terminal with requested scrollback limit");
    const uint8_t enable_graphemes[] = "\x1b[?2027h";
    ghostty_terminal_vt_write(terminal, enable_graphemes, sizeof(enable_graphemes) - 1);
    uint64_t start = now_ns();
    for (unsigned long long i = 0; i < repeats; i++) {
        for (size_t offset = 0; offset < len; ) {
            size_t chunk = len - offset < CHUNK ? len - offset : CHUNK;
            ghostty_terminal_vt_write(terminal, data + offset, chunk);
            offset += chunk;
        }
    }
    uint64_t elapsed = now_ns() - start;
    size_t peak_kib = peak_rss_kib();

    size_t scrollback;
    uint16_t x, y;
    bool pending;
    require(ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS,
                                 &scrollback) == GHOSTTY_SUCCESS && scrollback == history_rows,
            "unexpected scrollback");
    require(ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_CURSOR_X, &x) == GHOSTTY_SUCCESS &&
            ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &y) == GHOSTTY_SUCCESS &&
            ghostty_terminal_get(terminal, GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP,
                                 &pending) == GHOSTTY_SUCCESS, "could not read cursor");
    if (dump) {
        printf("#cursor,%u,%u,%u\n", y, x, (unsigned)pending);
        puts("space,row,col,width,scalars,bold,italic,dim,blink,inverse,concealed,strike,underline,fg,bg");
        for (uint32_t row = 0; row < history_rows; row++)
            for (uint16_t col = 0; col < COLS; col++)
                dump_cell(terminal, GHOSTTY_POINT_TAG_HISTORY, "history", col, row);
        for (uint32_t row = 0; row < ROWS; row++)
            for (uint16_t col = 0; col < COLS; col++)
                dump_cell(terminal, GHOSTTY_POINT_TAG_ACTIVE, "active", col, row);
        require(fflush(stdout) == 0, "diagnostic output failed");
        ghostty_terminal_free(terminal);
        free(data);
        return 0;
    }
    uint64_t checksum = UINT64_C(14695981039346656037);
    for (uint32_t row = 0; row < history_rows; row++) {
        for (uint16_t col = 0; col < COLS; col++) {
            hash_cell(terminal, GHOSTTY_POINT_TAG_HISTORY, col, row, &checksum);
        }
    }
    for (uint16_t row = 0; row < ROWS; row++) {
        for (uint16_t col = 0; col < COLS; col++) {
            hash_cell(terminal, GHOSTTY_POINT_TAG_ACTIVE, col, row, &checksum);
        }
    }
    printf("%" PRIu64 ",%u,%u,%u,%016" PRIx64 ",%zu\n", elapsed, y, x,
           (unsigned)pending, checksum, peak_kib);
    ghostty_terminal_free(terminal);
    free(data);
    return 0;
}
