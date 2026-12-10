/* Isolated feasibility probe; this is not wired into the terminal renderer.
 * GTK text tags can request a line-height factor without changing glyph size.
 * Test whether GTK actually honors that in TextView and keeps the same text.
 */
#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>

static const char *const rows[] = {
    "ASCII top",
    "A 界e\314\201 mixed",
    "ASCII between",
    "B 界a\314\201 mixed",
    "ASCII bottom",
};

enum { count = G_N_ELEMENTS(rows) };
static GtkTextView *view;
static int natural[count];
static GtkTextTag *tags[count];
static int result = 1;
static int phase;
static const char *const ink[count] = {
    "#cc0000", "#0066cc", "#008833", "#883399", "#bb5500",
};

/* Optional native capture rendezvous. Only the diagnostic workflow sets it. */
static gboolean captured(const char *stage) {
    const char *dir = g_getenv("JTERM_GTK_ROW_PROBE_WAIT_DIR");
    if (dir == NULL)
        return TRUE;
    gchar *ready_name = g_strconcat(stage, ".ready", NULL);
    gchar *go_name = g_strconcat(stage, ".continue", NULL);
    gchar *ready = g_build_filename(dir, ready_name, NULL);
    gchar *go = g_build_filename(dir, go_name, NULL);
    if (!g_file_test(ready, G_FILE_TEST_EXISTS) &&
        !g_file_set_contents(ready, "paint ready\n", -1, NULL))
        g_error("cannot publish capture state for %s", stage);
    const gboolean proceed = g_file_test(go, G_FILE_TEST_EXISTS);
    g_free(go);
    g_free(ready);
    g_free(go_name);
    g_free(ready_name);
    return proceed;
}

static gboolean inspect(gpointer data) {
    GtkApplication *app = data;
    GtkTextBuffer *buffer = gtk_text_view_get_buffer(view);
    if (!gtk_widget_get_mapped(GTK_WIDGET(view)))
        return G_SOURCE_CONTINUE;
    int y[count], height[count];
    for (int row = 0; row < count; ++row) {
        GtkTextIter start;
        if (!gtk_text_buffer_get_iter_at_line(buffer, &start, row))
            g_error("missing row %d", row);
        gtk_text_view_get_line_yrange(view, &start, &y[row], &height[row]);
        if (height[row] <= 0)
            return G_SOURCE_CONTINUE;
    }
    if (phase == 0) {
        for (int row = 0; row < count; ++row) {
            printf("natural row=%d y=%d height=%d\n", row, y[row], height[row]);
            natural[row] = height[row];
        }
        if (natural[1] <= natural[0] || natural[3] <= natural[2])
            g_error("fixture font did not exercise taller mixed fallback");
        if (!captured("natural"))
            return G_SOURCE_CONTINUE;
        for (int row = 1; row < count; row += 2) {
            GtkTextIter start, end;
            gtk_text_buffer_get_iter_at_line(buffer, &start, row);
            end = start;
            gtk_text_iter_forward_line(&end);
            tags[row] = gtk_text_buffer_create_tag(buffer, NULL,
                "line-height", (double)natural[0] / natural[row], NULL);
            /* A three-pixel contraction centers glyphs at a half-pixel
             * translation. Try one compensating half-pixel rise and measure
             * the result; do not assume that GTK keeps the line height. */
            if (g_getenv("JTERM_GTK_ROW_PROBE_SNAP_BASELINE") != NULL &&
                ((natural[row] - natural[0]) % 2) != 0)
                g_object_set(tags[row], "rise", PANGO_SCALE / 2, NULL);
            gtk_text_buffer_apply_tag(buffer, tags[row], &start, &end);
        }
        phase = 1;
        return G_SOURCE_CONTINUE;
    }
    gboolean fits = TRUE;
    for (int row = 0; row < count; ++row) {
        GtkTextIter start, end, hit;
        gtk_text_buffer_get_iter_at_line(buffer, &start, row);
        end = start;
        gtk_text_iter_forward_to_line_end(&end);
        gchar *bytes = gtk_text_buffer_get_text(buffer, &start, &end, TRUE);
        gboolean exact = g_str_equal(bytes, rows[row]);
        g_free(bytes);
        gtk_text_view_get_iter_at_location(view, &hit, 1, y[row] + height[row] / 2);
        const gboolean hit_correct = gtk_text_iter_get_line(&hit) == row;
        printf("tagged row=%d y=%d height=%d exact=%d hit=%d\n",
            row, y[row], height[row], exact, hit_correct);
        const int wanted = (row % 2 == 0) ? natural[row] : natural[0];
        fits = fits && exact && hit_correct && height[row] == wanted;
    }
    if (!captured("tagged"))
        return G_SOURCE_CONTINUE;
    GtkTextIter start, end, selected_start, selected_end;
    gtk_text_buffer_get_iter_at_line(buffer, &start, 1);
    end = start;
    gtk_text_iter_forward_to_line_end(&end);
    gtk_text_buffer_select_range(buffer, &start, &end);
    if (!gtk_text_buffer_get_selection_bounds(buffer, &selected_start, &selected_end)) {
        fits = FALSE;
    } else {
        gchar *selected = gtk_text_buffer_get_text(buffer, &selected_start, &selected_end, TRUE);
        fits = fits && g_str_equal(selected, rows[1]);
        g_free(selected);
    }
    result = fits ? 0 : 1;
    printf("matched_ascii_stride=%d\n", fits);
    g_application_quit(G_APPLICATION(app));
    return G_SOURCE_REMOVE;
}

static void activate(GtkApplication *app, gpointer data) {
    (void)data;
    GtkWidget *window = gtk_application_window_new(app);
    gtk_window_set_title(GTK_WINDOW(window), "GTK fallback row feasibility");
    gtk_window_set_default_size(GTK_WINDOW(window), 640, 400);
    view = GTK_TEXT_VIEW(gtk_text_view_new());
    gtk_text_view_set_wrap_mode(view, GTK_WRAP_NONE);
    gtk_window_set_child(GTK_WINDOW(window), GTK_WIDGET(view));
    GtkTextBuffer *buffer = gtk_text_view_get_buffer(view);
    GString *content = g_string_new(NULL);
    for (int row = 0; row < count; ++row) {
        if (row)
            g_string_append_c(content, '\n');
        g_string_append(content, rows[row]);
    }
    gtk_text_buffer_set_text(buffer, content->str, -1);
    g_string_free(content, TRUE);
    GtkTextIter start, end;
    gtk_text_buffer_get_bounds(buffer, &start, &end);
    GtkTextTag *font = gtk_text_buffer_create_tag(buffer, NULL, "font", "Monospace 10", NULL);
    gtk_text_buffer_apply_tag(buffer, font, &start, &end);
    for (int row = 0; row < count; ++row) {
        gtk_text_buffer_get_iter_at_line(buffer, &start, row);
        end = start;
        gtk_text_iter_forward_to_line_end(&end);
        GtkTextTag *paint = gtk_text_buffer_create_tag(buffer, NULL,
            "foreground", ink[row], NULL);
        gtk_text_buffer_apply_tag(buffer, paint, &start, &end);
    }
    gtk_window_present(GTK_WINDOW(window));
    g_timeout_add(300, inspect, app);
}

int main(int argc, char **argv) {
    GtkApplication *app = gtk_application_new("io.github.beamiter.RowHeightProbe",
                                               G_APPLICATION_NON_UNIQUE);
    g_signal_connect(app, "activate", G_CALLBACK(activate), NULL);
    const int app_status = g_application_run(G_APPLICATION(app), argc, argv);
    g_object_unref(app);
    return app_status ? app_status : result;
}
