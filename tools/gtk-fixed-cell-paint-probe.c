/* Diagnostic only: fixed cell pitch, full glyph ink at integral origins. */
#include <gtk/gtk.h>
#include <pango/pangocairo.h>
#include <stdio.h>
#include <stdlib.h>

static const char *const text[] = {
    "ASCII top", "A 界e\314\201 mixed", "ASCII between",
    "B 界a\314\201 mixed", "ASCII bottom"
};
static const char *const colors[] = {
    "#cc0000", "#0066cc", "#008833", "#883399", "#bb5500"
};
enum { rows = G_N_ELEMENTS(text) };
static const char *const styled[rows] = {
    "ASCII baseline",
    "<b>A 界e&#769; bold</b>",
    "<i>ASCII italic</i>",
    "<u>B 界a&#769;</u> + <s>wide</s>",
    "A שלום <b>é</b>",
};
static GtkWidget *area;
static PangoLayout *layouts[rows];
static PangoRectangle ink[rows], logical[rows];
static int offsets[rows], pitch, mode, result = 1;

static void paint(GtkDrawingArea *a, cairo_t *cr, int w, int h, gpointer user) {
    (void)a; (void)w; (void)h; (void)user;
    cairo_set_source_rgb(cr, 1, 1, 1);
    cairo_paint(cr);
    int y = 0;
    for (int row = 0; row < rows; ++row) {
        GdkRGBA color;
        if (!gdk_rgba_parse(&color, colors[row]))
            g_error("invalid fixture color");
        gdk_cairo_set_source_rgba(cr, &color);
        cairo_move_to(cr, 0, y + (mode ? offsets[row] : 0));
        pango_cairo_show_layout(cr, layouts[row]);
        y += mode ? pitch : logical[row].height;
    }
}

static gboolean wait_capture(const char *stage) {
    const char *dir = g_getenv("JTERM_GTK_ROW_PROBE_WAIT_DIR");
    if (dir == NULL)
        g_error("isolated capture directory required");
    gchar *ready_name = g_strconcat(stage, ".ready", NULL);
    gchar *continue_name = g_strconcat(stage, ".continue", NULL);
    gchar *ready = g_build_filename(dir, ready_name, NULL);
    gchar *proceed = g_build_filename(dir, continue_name, NULL);
    if (!g_file_test(ready, G_FILE_TEST_EXISTS) &&
        !g_file_set_contents(ready, "frame ready\n", -1, NULL))
        g_error("cannot write fixture receipt");
    const gboolean captured = g_file_test(proceed, G_FILE_TEST_EXISTS);
    g_free(proceed); g_free(ready); g_free(continue_name); g_free(ready_name);
    return captured;
}

static gboolean advance(gpointer data) {
    if (!gtk_widget_get_mapped(area))
        return G_SOURCE_CONTINUE;
    if (!wait_capture(mode ? "tagged" : "natural"))
        return G_SOURCE_CONTINUE;
    if (mode == 0) {
        mode = 1;
        gtk_widget_queue_draw(area);
        return G_SOURCE_CONTINUE;
    }
    result = 0;
    g_application_quit(G_APPLICATION(data));
    return G_SOURCE_REMOVE;
}

static void activate(GtkApplication *app, gpointer data) {
    (void)data;
    GtkWidget *window = gtk_application_window_new(app);
    gtk_window_set_title(GTK_WINDOW(window), "GTK fallback row feasibility");
    gtk_window_set_default_size(GTK_WINDOW(window), 640, 400);
    area = gtk_drawing_area_new();
    gtk_window_set_child(GTK_WINDOW(window), area);
    PangoFontDescription *font = pango_font_description_from_string("Monospace 10");
    const char *fixture = g_getenv("JTERM_GTK_FIXED_CELL_CASE");
    const gboolean use_styles = g_strcmp0(fixture, "styled") == 0;
    const gboolean expect_overflow = g_strcmp0(fixture, "overflow") == 0;
    for (int row = 0; row < rows; ++row) {
        layouts[row] = gtk_widget_create_pango_layout(area, NULL);
        pango_layout_set_font_description(layouts[row], font);
        if (expect_overflow && row == 1)
            pango_layout_set_markup(layouts[row], "<span size='24576'>A 界e&#769;</span>", -1);
        else if (use_styles)
            pango_layout_set_markup(layouts[row], styled[row], -1);
        else
            pango_layout_set_text(layouts[row], text[row], -1);
        pango_layout_get_pixel_extents(layouts[row], &ink[row], &logical[row]);
    }
    pango_font_description_free(font);
    pitch = logical[0].height;
    if (pitch <= 0 || logical[1].height <= pitch || logical[3].height <= pitch)
        g_error("the chosen glyphs did not trigger the taller fallback");
    for (int row = 0; row < rows; ++row) {
        if (ink[row].height > pitch) {
            fprintf(stderr, "CELL_INK_OVERFLOW row=%d ink=%d pitch=%d\n", row, ink[row].height, pitch);
            exit(78);
        }
        const int floor = -ink[row].y;
        const int ceil = pitch - ink[row].height - ink[row].y;
        offsets[row] = CLAMP(0, floor, ceil);
        printf("row=%d logical=%d ink_y=%d ink_h=%d pitch=%d integer_shift=%d\n",
               row, logical[row].height, ink[row].y, ink[row].height, pitch, offsets[row]);
    }
    if (expect_overflow)
        g_error("overflow negative control unexpectedly fit");
    gtk_drawing_area_set_draw_func(GTK_DRAWING_AREA(area), paint, NULL, NULL);
    gtk_window_present(GTK_WINDOW(window));
    g_timeout_add(300, advance, app);
}

int main(int argc, char **argv) {
    GtkApplication *app = gtk_application_new("io.github.beamiter.FixedCellPaintProbe",
                                               G_APPLICATION_NON_UNIQUE);
    g_signal_connect(app, "activate", G_CALLBACK(activate), NULL);
    const int status = g_application_run(G_APPLICATION(app), argc, argv);
    for (int i = 0; i < rows; ++i)
        g_clear_object(&layouts[i]);
    g_object_unref(app);
    return status ? status : result;
}
