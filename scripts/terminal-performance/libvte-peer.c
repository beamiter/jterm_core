/* Offscreen libvte ASCII ingestion and PTY device-identity witness.
 * The ASCII digest uses native_peer_ingest's default-attribute cell encoding.
 * Build with pkg-config --cflags --libs vte-2.91, GTK3 and libutil.
 */
#define _DEFAULT_SOURCE
#include <gtk/gtk.h>
#include <vte/vte.h>
#include <fcntl.h>
#include <inttypes.h>
#include <pty.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

enum { ROWS = 40, COLS = 120, CHUNK = 4096 };

static void require(gboolean condition, const char *message) {
    if (!condition) {
        fprintf(stderr, "%s\n", message);
        exit(1);
    }
}

static uint64_t now_ns(clockid_t clock) {
    struct timespec now;
    require(clock_gettime(clock, &now) == 0, "clock_gettime failed");
    return (uint64_t)now.tv_sec * 1000000000 + (uint64_t)now.tv_nsec;
}

static void hash_value(uint64_t *hash, uint64_t value) {
    *hash = (*hash ^ value) * UINT64_C(1099511628211);
}

static VteTerminal *terminal_new(void) {
    VteTerminal *terminal = VTE_TERMINAL(vte_terminal_new());
    g_object_ref_sink(terminal);
    vte_terminal_set_size(terminal, COLS, ROWS);
    vte_terminal_set_scrollback_lines(terminal, 0);
    return terminal;
}

static int identity(void) {
    int master, slave;
    struct winsize size = {ROWS, COLS, 0, 0};
    require(openpty(&master, &slave, NULL, NULL, &size) == 0, "openpty failed");
    struct termios attributes;
    require(tcgetattr(slave, &attributes) == 0, "tcgetattr failed");
    cfmakeraw(&attributes);
    require(tcsetattr(slave, TCSANOW, &attributes) == 0, "tcsetattr failed");
    require(fcntl(slave, F_SETFL, O_NONBLOCK) == 0, "fcntl failed");
    VtePty *pty = vte_pty_new_foreign_sync(master, NULL, NULL);
    require(pty != NULL, "vte_pty_new_foreign_sync failed");
    VteTerminal *terminal = terminal_new();
    vte_terminal_set_pty(terminal, pty);
    const char query[] = "\033[c\033[>c";
    require(write(slave, query, sizeof(query) - 1) == sizeof(query) - 1,
            "could not send queries");
    unsigned char reply[1024];
    size_t count = 0;
    uint64_t start = now_ns(CLOCK_MONOTONIC);
    while (now_ns(CLOCK_MONOTONIC) - start < UINT64_C(2000000000)) {
        while (g_main_context_iteration(NULL, FALSE)) {}
        ssize_t received = read(slave, reply + count, sizeof(reply) - count);
        if (received > 0) count += (size_t)received;
        g_usleep(1000);
    }
    require(count != 0, "no PTY response");
    for (size_t index = 0; index < count; index++) printf("%02x", reply[index]);
    puts("");
    return 0;
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    if (argc == 2 && strcmp(argv[1], "--identity") == 0) return identity();
    require(argc == 3, "usage: libvte-peer ASCII_PAYLOAD REPEATS | --identity");
    char *end;
    long repeats = strtol(argv[2], &end, 10);
    require(repeats > 0 && *end == '\0', "invalid repeat count");
    char *data = NULL;
    gsize length = 0;
    require(g_file_get_contents(argv[1], &data, &length, NULL) && length != 0,
            "could not read nonempty ASCII payload");
    /* Admit only printable ASCII, CR, LF and absolute cursor home. This keeps
     * the synthesized default-attribute checksum meaningful for this probe. */
    for (size_t index = 0; index < length; index++) {
        unsigned char byte = data[index];
        if (byte == 0x1b && length - index >= 3 &&
            memcmp(data + index, "\033[H", 3) == 0) {
            index += 2;
        } else {
            require((byte >= 0x20 && byte <= 0x7e) || byte == '\r' || byte == '\n',
                    "payload requires unsupported checksum attributes");
        }
    }
    VteTerminal *terminal = terminal_new();
    uint64_t start = now_ns(CLOCK_MONOTONIC);
    uint64_t cpu_start = now_ns(CLOCK_PROCESS_CPUTIME_ID);
    for (long repeat = 0; repeat < repeats; repeat++) {
        for (size_t offset = 0; offset < length; offset += CHUNK)
            vte_terminal_feed(terminal, data + offset, MIN(CHUNK, length - offset));
    }
    const char marker[] = "\033]0;jterm-libvte-finished\007";
    vte_terminal_feed(terminal, marker, sizeof(marker) - 1);
    while (g_strcmp0(vte_terminal_get_window_title(terminal), "jterm-libvte-finished")) {
        require(now_ns(CLOCK_MONOTONIC) - start < UINT64_C(30000000000),
                "completion marker timeout");
        while (g_main_context_iteration(NULL, FALSE)) {}
        g_usleep(1000);
    }
    uint64_t nanos = now_ns(CLOCK_MONOTONIC) - start;
    uint64_t cpu_nanos = now_ns(CLOCK_PROCESS_CPUTIME_ID) - cpu_start;
    glong col, row;
    vte_terminal_get_cursor_position(terminal, &col, &row);
    require(row >= 0 && row < ROWS, "probe requires a non-scrolling payload");
    G_GNUC_BEGIN_IGNORE_DEPRECATIONS
    char *text = vte_terminal_get_text_range(terminal, 0, 0, ROWS - 1, COLS - 1,
                                             NULL, NULL, NULL);
    G_GNUC_END_IGNORE_DEPRECATIONS
    require(text != NULL, "could not extract text");
    uint64_t hash = UINT64_C(14695981039346656037);
    char *line = text;
    for (int r = 0; r < ROWS; r++) {
        char *newline = strchr(line, '\n');
        if (!newline) newline = line + strlen(line);
        size_t width = (size_t)(newline - line);
        require(width <= COLS, "unexpected text row width");
        for (int c = 0; c < COLS; c++) {
            unsigned char byte = (size_t)c < width ? (unsigned char)line[c] : ' ';
            require(byte >= 0x20 && byte <= 0x7e, "unexpected non-ASCII cell");
            hash_value(&hash, 0); /* narrow cell */
            hash_value(&hash, 1); /* one scalar */
            hash_value(&hash, byte);
            hash_value(&hash, 0); /* default bold */
            hash_value(&hash, 0); /* default foreground */
        }
        line = *newline ? newline + 1 : newline;
    }
    printf("%" PRIu64 ",%ld,%ld,0,%016" PRIx64 ",%" PRIu64 "\n",
           nanos, row, col, hash, cpu_nanos);
    g_free(text);
    g_free(data);
    /* The process owns the unrealized widget until exit. No GTK rendering or
     * widget teardown is included in ingestion timing. */
    return 0;
}
