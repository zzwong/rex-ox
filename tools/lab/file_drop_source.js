// GTK owns the file-list offer; the lab drives the native pointer.
imports.gi.versions.Gtk = '4.0';
const { Gdk, Gio, GLib, Gtk } = imports.gi;
const [selection] = ARGV;
const app = new Gtk.Application({
    application_id: 'org.example.LabFileDrop', flags: Gio.ApplicationFlags.NON_UNIQUE,
});
app.connect('activate', () => {
    const window = new Gtk.ApplicationWindow({
        application: app, title: 'File Drop Source', decorated: false,
        default_width: 200, default_height: 100,
    });
    const label = new Gtk.Label({ label: 'Drag synthetic files' });
    const source = new Gtk.DragSource({ actions: Gdk.DragAction.COPY });
    source.connect('prepare', () => {
        const [, bytes] = Gio.File.new_for_path(selection).load_contents(null);
        print('offer');
        return Gdk.ContentProvider.new_for_bytes('text/uri-list', new GLib.Bytes(bytes));
    });
    source.connect('drag-begin', () => print('drag-begin'));
    source.connect('drag-end', () => print('drag-end'));
    label.add_controller(source);
    window.set_child(label);
    window.present();
});
app.run([]);
