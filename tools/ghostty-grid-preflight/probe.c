/* Check the native Ghostty terminal state against the frozen ASCII corpus. */
#include <ghostty/vt.h>
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

enum { cols = 80, rows = 24, lines = 2048, chunk_size = 4096 };

static void check_row(GhosttyTerminal term, GhosttyPointTag tag, uint32_t y, size_t line) {
    char expected[80];
    int length = snprintf(expected, sizeof expected,
        "jterm-bench-%05zu ASCII 0123456789 abcdefghijklmnopqrstuvwxyz", line);
    assert(length > 0 && length < (int)sizeof expected);
    for (int x = 0; x < length; ++x) {
        GhosttyGridRef ref = {0};
        GhosttyCell cell;
        uint32_t codepoint = 0;
        GhosttyPoint point = { .tag = tag, .value = { .coordinate = { .x = (uint16_t)x, .y = y } } };
        assert(ghostty_terminal_grid_ref(term, point, &ref) == GHOSTTY_SUCCESS);
        assert(ghostty_grid_ref_cell(&ref, &cell) == GHOSTTY_SUCCESS);
        assert(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_CODEPOINT, &codepoint) == GHOSTTY_SUCCESS);
        assert(codepoint == (unsigned char)expected[x]);
    }
}

GhosttyTerminal jterm_ghostty_create(int retain_history) {
    GhosttyTerminal term;
    assert(ghostty_terminal_new(NULL, &term, cols, rows) == GHOSTTY_SUCCESS);
    const size_t line_cap = lines + rows;
    const size_t finite_bytes = 64 * 1024 * 1024;
    const size_t byte_cap = retain_history ? SIZE_MAX : 0;
    assert(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, &line_cap) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &finite_bytes) == GHOSTTY_SUCCESS);
    size_t returned_lines = 0, returned_bytes = 0;
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_BYTES, &returned_bytes) == GHOSTTY_SUCCESS);
    assert(returned_bytes == finite_bytes);
    assert(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &byte_cap) == GHOSTTY_SUCCESS);
    const GhosttyResult byte_result =
        ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_BYTES, &returned_bytes);
    if (retain_history) {
        assert(byte_result == GHOSTTY_NO_VALUE);
    } else {
        assert(byte_result == GHOSTTY_SUCCESS && returned_bytes == 0);
    }
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_LINES, &returned_lines) == GHOSTTY_SUCCESS);
    assert(returned_lines == line_cap);
    return term;
}

size_t jterm_ghostty_verify(GhosttyTerminal term, int retain_history, int hot_row) {
    size_t history;
    uint16_t actual_cols, actual_rows, cursor_x, cursor_y;
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_COLS, &actual_cols) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_ROWS, &actual_rows) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS, &history) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_X, &cursor_x) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &cursor_y) == GHOSTTY_SUCCESS);
    assert(actual_cols == cols && actual_rows == rows && history == (retain_history ? lines - rows + 1 : 0));
    assert(!hot_row || !retain_history);
    assert(cursor_x == 0 && cursor_y == (hot_row ? 0 : rows - 1));
    if (retain_history) {
        check_row(term, GHOSTTY_POINT_TAG_HISTORY, 0, 0);
        check_row(term, GHOSTTY_POINT_TAG_HISTORY, (uint32_t)(history / 2), history / 2);
        check_row(term, GHOSTTY_POINT_TAG_HISTORY, (uint32_t)(history - 1), history - 1);
    }
    for (uint16_t x = 0; x < cols; ++x) {
        GhosttyGridRef ref = {0};
        GhosttyCell cell;
        GhosttyPoint point = { .tag = GHOSTTY_POINT_TAG_ACTIVE, .value = { .coordinate = { .x = x, .y = hot_row ? 1 : rows - 1 } } };
        uint32_t codepoint = 0;
        assert(ghostty_terminal_grid_ref(term, point, &ref) == GHOSTTY_SUCCESS);
        assert(ghostty_grid_ref_cell(&ref, &cell) == GHOSTTY_SUCCESS);
        assert(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_CODEPOINT, &codepoint) == GHOSTTY_SUCCESS);
        assert(codepoint == 0 || codepoint == ' ');
    }
    check_row(term, GHOSTTY_POINT_TAG_ACTIVE, hot_row ? 0 : rows - 2, lines - 1);
    return history;
}

static GhosttyGridRef active_ref(GhosttyTerminal term, uint16_t x, uint32_t y) {
    GhosttyGridRef ref = {0};
    const GhosttyPoint point = {
        .tag = GHOSTTY_POINT_TAG_ACTIVE,
        .value = { .coordinate = { .x = x, .y = y } },
    };
    assert(ghostty_terminal_grid_ref(term, point, &ref) == GHOSTTY_SUCCESS);
    return ref;
}

static uint32_t cell_value(const GhosttyGridRef *ref, GhosttyCellWide *wide) {
    GhosttyCell cell;
    uint32_t cp;
    assert(ghostty_grid_ref_cell(ref, &cell) == GHOSTTY_SUCCESS);
    assert(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_CODEPOINT, &cp) == GHOSTTY_SUCCESS);
    if (wide) {
        assert(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, wide) == GHOSTTY_SUCCESS);
    }
    return cp;
}

size_t jterm_ghostty_verify_mixed(GhosttyTerminal term, int hot_row) {
    size_t history;
    uint16_t actual_cols, actual_rows, cursor_x, cursor_y;
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_COLS, &actual_cols) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_ROWS, &actual_rows) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS, &history) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_X, &cursor_x) == GHOSTTY_SUCCESS);
    assert(ghostty_terminal_get(term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &cursor_y) == GHOSTTY_SUCCESS);
    assert(actual_cols == cols && actual_rows == rows && history == 0);
    const uint32_t y = hot_row ? 0 : rows - 2;
    const uint32_t blank_y = hot_row ? 1 : rows - 1;
    assert(cursor_x == 0 && cursor_y == (hot_row ? 0 : rows - 1));
    for (uint16_t col = 0; col < 2; ++col) {
        const GhosttyGridRef ref = active_ref(term, col, y);
        GhosttyStyle style = {0};
        assert(cell_value(&ref, NULL) == (uint32_t)(col == 0 ? 'A' : ' '));
        assert(ghostty_grid_ref_style(&ref, &style) == GHOSTTY_SUCCESS);
        assert((style.flags & GHOSTTY_STYLE_FLAG_BOLD) != 0);
    }
    GhosttyCellWide wide;
    GhosttyGridRef ref = active_ref(term, 2, y);
    assert(cell_value(&ref, &wide) == 0x754c && wide == GHOSTTY_CELL_WIDE_WIDE);
    ref = active_ref(term, 3, y);
    (void)cell_value(&ref, &wide);
    assert(wide == GHOSTTY_CELL_WIDE_SPACER_TAIL);
    ref = active_ref(term, 4, y);
    uint32_t cluster[4] = {0};
    size_t count = 0;
    assert(ghostty_grid_ref_graphemes(&ref, cluster, 4, &count) == GHOSTTY_SUCCESS);
    assert(count == 2 && cluster[0] == 'e' && cluster[1] == 0x301);
    char expected[80];
    assert(snprintf(expected, sizeof expected,
        "jterm-bench-%05zu ASCII 0123456789 abcdefghijklmnopqrstuvwxyz", (size_t)(lines - 1)) == 61);
    for (uint16_t x = 0; x < cols; ++x) {
        const GhosttyGridRef r = active_ref(term, x, y);
        const GhosttyGridRef blank = active_ref(term, x, blank_y);
        const uint32_t cp = cell_value(&r, NULL);
        const uint32_t blank_cp = cell_value(&blank, NULL);
        if (x >= 5 && x < 66) {
            assert(cp == (unsigned char)expected[x - 5]);
        } else if (x >= 66) {
            assert(cp == 0 || cp == ' ');
        }
        assert(blank_cp == 0 || blank_cp == ' ');
    }
    ref = active_ref(term, 5, y);
    GhosttyStyle style = {0};
    assert(ghostty_grid_ref_style(&ref, &style) == GHOSTTY_SUCCESS);
    assert((style.flags & GHOSTTY_STYLE_FLAG_BOLD) == 0);
    return history;
}

#ifndef GHOSTTY_PAIR_LIBRARY
int main(int argc, char **argv) {
    assert(argc == 2);
    FILE *in = fopen(argv[1], "rb");
    assert(in);
    GhosttyTerminal term = jterm_ghostty_create(1);
    uint8_t data[chunk_size];
    size_t count, bytes = 0, chunks = 0;
    while ((count = fread(data, 1, sizeof data, in)) != 0) {
        ghostty_terminal_vt_write(term, data, count);
        bytes += count;
        ++chunks;
    }
    assert(!ferror(in) && fclose(in) == 0);
    assert(bytes == 129024 && chunks == 32);
    size_t history = jterm_ghostty_verify(term, 1, 0);
    printf("bytes=%zu chunks=%zu history=%zu cols=%u rows=%u cursor=0,23 row_cap=%u byte_cap=unlimited\n",
           bytes, chunks, history, (unsigned)cols, (unsigned)rows, (unsigned)(lines + rows));
    ghostty_terminal_free(term);
    return 0;
}
#endif
