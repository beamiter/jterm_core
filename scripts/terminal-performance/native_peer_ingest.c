#define _POSIX_C_SOURCE 200809L
#include <ghostty/vt.h>
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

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
    if (width == GHOSTTY_CELL_WIDE_SPACER_TAIL) return;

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

static unsigned long long count(const char *arg) {
    char *end;
    errno = 0;
    unsigned long long value = strtoull(arg, &end, 10);
    require(arg[0] >= '0' && arg[0] <= '9' && *end == '\0' && errno != ERANGE,
            "invalid count");
    return value;
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--version") == 0) {
        puts(ghostty_version());
        return 0;
    }
    require(argc == 4, "usage: native_peer_ingest PAYLOAD REPEATS EXPECTED_HISTORY_ROWS");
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
