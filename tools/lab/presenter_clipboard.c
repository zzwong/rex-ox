/* A clipboard owner on the lab's private display, gated before any text bytes. */
#include <gtk/gtk.h>

static const char *gate;
static const char text[] = "delayed lab paste";

typedef struct { GdkContentProvider parent; } LabProvider;
typedef struct { GdkContentProviderClass parent; } LabProviderClass;
G_DEFINE_TYPE(LabProvider, lab_provider, GDK_TYPE_CONTENT_PROVIDER)

typedef struct {
    GOutputStream *stream;
    GTask *task;
} Transfer;

static void flag(const char *suffix) {
    char *path = g_strconcat(gate, suffix, NULL);
    GError *error = NULL;
    if (!g_file_set_contents(path, "ready", -1, &error))
        g_error("clipboard gate: %s", error->message);
    g_free(path);
}

static gboolean send_text(gpointer data) {
    Transfer *transfer = data;
    char *path = g_strconcat(gate, ".release", NULL);
    gboolean released = g_file_test(path, G_FILE_TEST_EXISTS);
    g_free(path);
    if (!released)
        return G_SOURCE_CONTINUE;
    GError *error = NULL;
    gsize written = 0;
    if (g_output_stream_write_all(transfer->stream, text, sizeof(text) - 1, &written,
                                 g_task_get_cancellable(transfer->task), &error)) {
        g_task_return_boolean(transfer->task, TRUE);
        flag(".sent");
    } else {
        g_task_return_error(transfer->task, error);
    }
    g_object_unref(transfer->stream);
    g_object_unref(transfer->task);
    g_free(transfer);
    return G_SOURCE_REMOVE;
}

static GdkContentFormats *formats(GdkContentProvider *provider) {
    (void)provider;
    const char *types[] = {"text/plain;charset=utf-8", "text/plain"};
    return gdk_content_formats_new(types, G_N_ELEMENTS(types));
}

static void write_async(GdkContentProvider *provider, const char *mime, GOutputStream *stream,
                        int priority, GCancellable *cancellable, GAsyncReadyCallback callback, gpointer data) {
    (void)mime;
    (void)priority;
    Transfer *transfer = g_new0(Transfer, 1);
    transfer->stream = g_object_ref(stream);
    transfer->task = g_task_new(provider, cancellable, callback, data);
    flag(".requested");
    g_timeout_add(20, send_text, transfer);
}

static gboolean write_finish(GdkContentProvider *provider, GAsyncResult *result, GError **error) {
    (void)provider;
    return g_task_propagate_boolean(G_TASK(result), error);
}

static void lab_provider_class_init(LabProviderClass *klass) {
    GdkContentProviderClass *provider = GDK_CONTENT_PROVIDER_CLASS(klass);
    provider->ref_formats = formats;
    provider->write_mime_type_async = write_async;
    provider->write_mime_type_finish = write_finish;
}

static void lab_provider_init(LabProvider *self) { (void)self; }

static void own_clipboard(GtkWindow *window) {
    GdkContentProvider *provider = g_object_new(lab_provider_get_type(), NULL);
    if (!gdk_clipboard_set_content(gdk_display_get_clipboard(gdk_display_get_default()), provider))
        g_error("could not own private clipboard");
    g_object_unref(provider);
    flag(".ready");
    if (window)
        gtk_widget_set_visible(GTK_WIDGET(window), FALSE);
}

static void arm(GtkGestureClick *gesture, int presses, double x, double y, gpointer window) {
    (void)gesture;
    (void)presses;
    (void)x;
    (void)y;
    own_clipboard(GTK_WINDOW(window));
}

int main(int argc, char **argv) {
    if (argc != 2)
        return 2;
    gate = argv[1];
    gtk_init();
    if (g_strcmp0(g_getenv("GDK_BACKEND"), "wayland") == 0) {
        /* Wayland requires a real input serial to acquire the selection. */
        GtkWidget *window = gtk_window_new();
        gtk_window_set_title(GTK_WINDOW(window), "Lab clipboard gate");
        gtk_window_set_default_size(GTK_WINDOW(window), 260, 90);
        gtk_window_set_child(GTK_WINDOW(window), gtk_label_new("Arm delayed lab clipboard"));
        GtkGesture *click = gtk_gesture_click_new();
        g_signal_connect(click, "released", G_CALLBACK(arm), window);
        gtk_widget_add_controller(window, GTK_EVENT_CONTROLLER(click));
        gtk_window_present(GTK_WINDOW(window));
    } else {
        own_clipboard(NULL);
    }
    g_main_loop_run(g_main_loop_new(NULL, FALSE));
    return 0;
}
