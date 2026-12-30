/* Normal realized VTE widget ingestion with public UTF-8 row/column projection.
 * Projection is outside timing. No private cell or deprecated attribute API.
 */
#define _POSIX_C_SOURCE 200809L
#define _DEFAULT_SOURCE
#include <gtk/gtk.h>
#include <vte/vte.h>
#include <inttypes.h>
#include <fcntl.h>
#include <pty.h>
#include <termios.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifndef PANEL_ROWS
#define PANEL_ROWS 40
#endif
#ifndef PANEL_COLS
#define PANEL_COLS 120
#endif
enum { ROWS = PANEL_ROWS, COLS = PANEL_COLS, CHUNK = 4096 };
_Static_assert(ROWS >= 1 && ROWS <= 128 && COLS >= 1 && COLS <= 400, "invalid panel size");
struct completion { gboolean done, timeout; };

static void require(gboolean condition, const char *message) {
    if (!condition) { fprintf(stderr, "%s\n", message); exit(1); }
}
static uint64_t now_ns(clockid_t clock) {
    struct timespec value;
    require(clock_gettime(clock, &value) == 0, "clock_gettime failed");
    return (uint64_t)value.tv_sec * 1000000000 + value.tv_nsec;
}
static void drain(unsigned milliseconds) {
    uint64_t deadline = now_ns(CLOCK_MONOTONIC) + milliseconds * UINT64_C(1000000);
    while (now_ns(CLOCK_MONOTONIC) < deadline) {
        while (g_main_context_iteration(NULL, FALSE)) {}
        g_usleep(1000);
    }
}
static void title_changed(VteTerminal *terminal, gpointer pointer) {
    char *title = NULL;
    g_object_get(terminal, "window-title", &title, NULL);
    if (g_strcmp0(title, "jterm-unicode-complete") == 0)
        ((struct completion *)pointer)->done = TRUE;
    g_free(title);
}
static gboolean timed_out(gpointer pointer) {
    ((struct completion *)pointer)->timeout = TRUE;
    return G_SOURCE_REMOVE;
}
static void hex(const char *data, gsize length) {
    for (gsize i = 0; i < length; i++) printf("%02x", (unsigned char)data[i]);
}
static char *range(VteTerminal *terminal, long row, long first, long end, gsize *length) {
    char *text = vte_terminal_get_text_range_format(terminal, VTE_FORMAT_TEXT,
                                                   row, first, row, end, length);
    require(text != NULL && g_utf8_validate(text, *length, NULL), "invalid UTF-8 projection");
    while (*length && (text[*length-1] == '\n' || text[*length-1] == '\r')) --*length;
    return text;
}
int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    require(argc == 4, "usage: libvte-unicode-peer PAYLOAD REPEATS HISTORY_LIMIT");
    char *end;
    long repeats = strtol(argv[2], &end, 10);
    require(repeats > 0 && *end == '\0', "invalid repeats");
    long history_limit = strtol(argv[3], &end, 10);
    require(history_limit >= 0 && history_limit <= 1024 && *end == '\0', "invalid history limit");
    char *payload = NULL;
    gsize length;
    require(g_file_get_contents(argv[1], &payload, &length, NULL) && length, "nonempty payload required");
    VteTerminal *terminal = VTE_TERMINAL(vte_terminal_new());
    vte_terminal_set_size(terminal, COLS, ROWS);
    vte_terminal_set_scrollback_lines(terminal, history_limit);
    vte_terminal_set_cursor_blink_mode(terminal, VTE_CURSOR_BLINK_OFF);
    PangoFontDescription *font = pango_font_description_from_string("DejaVu Sans Mono 11");
    vte_terminal_set_font(terminal, font);
    pango_font_description_free(font);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_default_size(GTK_WINDOW(window), 1202, 802);
    gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(terminal));
    gtk_widget_show_all(window);
    drain(30);
    GtkBorder padding;
    gtk_style_context_get_padding(gtk_widget_get_style_context(GTK_WIDGET(terminal)), GTK_STATE_FLAG_NORMAL, &padding);
    int width = COLS * vte_terminal_get_char_width(terminal) + padding.left + padding.right;
    int height = ROWS * vte_terminal_get_char_height(terminal) + padding.top + padding.bottom;
    gtk_widget_set_size_request(GTK_WIDGET(terminal), width, height);
    gtk_window_resize(GTK_WINDOW(window), width, height);
    drain(50);
    /* ConfigureNotify can be delayed on a busy X server. Wait outside
     * measurement and still require the exact grid before feeding bytes. */
    uint64_t resize_deadline = now_ns(CLOCK_MONOTONIC) + UINT64_C(2000000000);
    while ((vte_terminal_get_column_count(terminal) != COLS ||
            vte_terminal_get_row_count(terminal) != ROWS) &&
           now_ns(CLOCK_MONOTONIC) < resize_deadline)
        drain(5);
    require(vte_terminal_get_column_count(terminal) == COLS && vte_terminal_get_row_count(terminal) == ROWS,
            "widget allocation did not establish requested grid");
    int master, slave;
    require(openpty(&master, &slave, NULL, NULL, NULL) == 0, "openpty failed");
    struct termios attributes;
    require(tcgetattr(slave, &attributes) == 0, "PTY settings unavailable");
    cfmakeraw(&attributes);
    require(tcsetattr(slave, TCSANOW, &attributes) == 0 &&
            fcntl(slave, F_SETFL, fcntl(slave, F_GETFL) | O_NONBLOCK) == 0, "PTY setup failed");
    VtePty *pty = vte_pty_new_foreign_sync(master, NULL, NULL);
    require(pty != NULL, "VTE PTY setup failed");
    vte_terminal_set_pty(terminal, pty);
    struct completion completion = {0};
    g_signal_connect(terminal, "window-title-changed", G_CALLBACK(title_changed), &completion);
    guint timer = g_timeout_add(30000, timed_out, &completion);
    uint64_t start = now_ns(CLOCK_MONOTONIC), cpu_start = now_ns(CLOCK_PROCESS_CPUTIME_ID);
    for (long repeat = 0; repeat < repeats; repeat++)
        for (gsize offset = 0; offset < length; offset += CHUNK)
            vte_terminal_feed(terminal, payload + offset, MIN(CHUNK, length - offset));
    const char marker[] = "\033]0;jterm-unicode-complete\007";
    vte_terminal_feed(terminal, marker, sizeof(marker)-1);
    while (!completion.done && !completion.timeout) g_main_context_iteration(NULL, TRUE);
    uint64_t elapsed = now_ns(CLOCK_MONOTONIC) - start;
    uint64_t cpu = now_ns(CLOCK_PROCESS_CPUTIME_ID) - cpu_start;
    require(completion.done && !completion.timeout, "ordered title completion timed out");
    g_source_remove(timer);
    drain(25); /* Let public scroll adjustment bounds settle outside timing. */
    GtkAdjustment *adjustment = gtk_scrollable_get_vadjustment(GTK_SCROLLABLE(terminal));
    double lower_value = gtk_adjustment_get_lower(adjustment);
    double upper_value = gtk_adjustment_get_upper(adjustment);
    long lower = (long)lower_value, upper = (long)upper_value;
    require(lower == lower_value && upper == upper_value && upper - lower >= ROWS &&
            gtk_adjustment_get_page_size(adjustment) == ROWS, "invalid public history bounds");
    long col, absolute_row;
    vte_terminal_get_cursor_position(terminal, &col, &absolute_row);
    /* GtkAdjustment bounds are normalized in VTE0.84. Anchor absolute text
     * coordinates with an independent normal PTY cursor report. */
    /* Replayed application output can request replies of its own. Drain those
     * completed responses before issuing this probe's independent cursor query. */
    char discarded[4096];
    while (read(slave, discarded, sizeof(discarded)) > 0) {}
    vte_terminal_feed(terminal, "\033[6n", 4);
    char reply[128] = {0};
    size_t received = 0;
    long relative_row = 0, report_col = 0;
    uint64_t deadline = now_ns(CLOCK_MONOTONIC) + UINT64_C(2000000000);
    while (sscanf(reply, "\033[%ld;%ldR", &relative_row, &report_col) != 2) {
        require(now_ns(CLOCK_MONOTONIC) < deadline && received < sizeof(reply)-1,
                "independent cursor report missing");
        while (g_main_context_iteration(NULL, FALSE)) {}
        ssize_t size = read(slave, reply+received, sizeof(reply)-1-received);
        if (size > 0) received += (size_t)size;
        g_usleep(1000);
    }
    require(relative_row >= 1 && relative_row <= ROWS && report_col == col+1,
            "cursor API and independent report disagree");
    relative_row--;
    long history = upper - lower - ROWS;
    long base = absolute_row - relative_row;
    lower = base - history;
    upper = base + ROWS;
    printf("M %" PRIu64 " %" PRIu64 " %ld %ld %ld %d %d\n",
           elapsed, cpu, relative_row, col, history, COLS, ROWS);
    printf("B %ld %ld %ld\n", lower, base, upper);
    printf("Q "); hex(reply, received); putchar('\n');
    for (long row = lower; row < upper; row++) {
        gsize bytes;
        char *text = range(terminal, row, 0, COLS, &bytes);
        while (bytes && text[bytes-1] == ' ') --bytes;
        printf("R %ld ", row-lower); hex(text, bytes); putchar('\n'); g_free(text);
        for (long column = 0; column < COLS; column++) {
            text = range(terminal, row, column, column+1, &bytes);
            if (bytes && !(bytes == 1 && text[0] == ' ')) {
                printf("H %ld %ld ", row-lower, column); hex(text, bytes); putchar('\n');
            }
            g_free(text);
        }
    }
    g_free(payload);
    return 0;
}
