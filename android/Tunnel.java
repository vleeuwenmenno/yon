package sh.yon.terminal;

import android.app.*;
import android.content.*;
import android.net.Uri;
import android.text.InputType;
import android.widget.*;
import java.util.function.Consumer;

/** A single TCP forward. The bind address is never taken from the form. */
final class Tunnel {
    final int local, remote;
    final String host;

    Tunnel(String phone, String host, String server) {
        remote = port(server);
        local = phone.isEmpty() ? remote : port(phone);
        if (!host.matches("[a-zA-Z0-9][a-zA-Z0-9._-]{0,252}"))
            throw new IllegalArgumentException("Enter a hostname or IPv4 address");
        this.host = host;
    }

    private static int port(String value) {
        if (!value.matches("[0-9]{1,5}") || Integer.parseInt(value) < 1 || Integer.parseInt(value) > 65535)
            throw new IllegalArgumentException("Ports must be 1 to 65535");
        return Integer.parseInt(value);
    }

    String rule() {
        return "127.0.0.1:" + local + ":" + host + ":" + remote;
    }

    String url() {
        return "http://127.0.0.1:" + local;
    }

    void browse(Activity app) {
        try {
            app.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url())));
        } catch (ActivityNotFoundException e) {
            Toast.makeText(app, "No browser installed. Open " + url(), Toast.LENGTH_LONG).show();
        }
    }

    private static EditText field(LinearLayout body, String label, String hint, boolean numeric) {
        TextView title = new TextView(body.getContext());
        title.setText(label);
        body.addView(title);
        EditText text = new EditText(body.getContext());
        text.setInputType(numeric ? InputType.TYPE_CLASS_NUMBER
                                  : InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        text.setSingleLine();
        text.setHint(hint);
        text.setContentDescription(label);
        body.addView(text, -1, -2);
        return text;
    }

    static void ask(Activity app, Profiles.Entry entry, Consumer<Tunnel> start) {
        ScrollView scroll = new ScrollView(app);
        LinearLayout body = new LinearLayout(app);
        body.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(24 * app.getResources().getDisplayMetrics().density);
        body.setPadding(pad, pad / 2, pad, 0);
        scroll.addView(body);
        EditText remote = field(body, "Server port", "5173", true);
        EditText phone = field(body, "Phone port", "Same as server", true);
        EditText host = field(body, "Destination from server", "127.0.0.1", false);
        TextView note = new TextView(app);
        note.setText(
            "Only apps on this phone can reach the forwarded port. Close the tunnel tab to stop sharing.");
        body.addView(note);
        AlertDialog dialog = new AlertDialog.Builder(app)
                                 .setTitle("Tunnel via " + entry.host)
                                 .setView(scroll)
                                 .setNegativeButton("Cancel", null)
                                 .setPositiveButton("Start tunnel", null)
                                 .create();
        dialog.show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String destination = host.getText().toString().trim();
            try {
                Tunnel tunnel = new Tunnel(phone.getText().toString().trim(),
                    destination.isEmpty() ? "127.0.0.1" : destination, remote.getText().toString().trim());
                start.accept(tunnel);
                dialog.dismiss();
            } catch (IllegalArgumentException ex) {
                Toast.makeText(app, ex.getMessage(), Toast.LENGTH_LONG).show();
            }
        });
    }
}
