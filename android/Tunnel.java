package sh.yon.terminal;

import android.app.*;
import android.content.*;
import android.net.Uri;
import android.text.InputType;
import android.widget.*;
import java.util.function.Consumer;
import org.json.*;

/** A single TCP forward. The bind address is never taken from the form. */
final class Tunnel {
    final int local, remote;
    final String host, name;
    static final int LIMIT = 16;

    Tunnel(String name, String phone, String host, String server) {
        if (name.length() > 48 || name.matches("(?s).*[\\p{Cc}\\p{Cf}].*"))
            throw new IllegalArgumentException("Use a name up to 48 characters");
        this.name = name;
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

    Tunnel(JSONObject o) throws JSONException {
        this(o.optString("name", ""), o.getString("phone"), o.getString("host"), o.getString("server"));
    }
    JSONObject json() throws JSONException {
        return new JSONObject().put("name", name).put("phone", local).put("host", host).put("server", remote);
    }
    String title() {
        return name.isEmpty() ? "Port " + local : name;
    }
    String route() {
        return "Phone " + local + " → " + host + ":" + remote;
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
        editor(app, entry, null, null, start);
    }

    static void editor(
        Activity app, Profiles.Entry entry, Tunnel old, Consumer<Tunnel> save, Consumer<Tunnel> start) {
        ScrollView scroll = new ScrollView(app);
        LinearLayout body = new LinearLayout(app);
        body.setOrientation(LinearLayout.VERTICAL);
        int pad = Math.round(24 * app.getResources().getDisplayMetrics().density);
        body.setPadding(pad, pad / 2, pad, 0);
        scroll.addView(body);
        EditText remote = field(body, "Server port", "5173", true);
        EditText phone = field(body, "Phone port", "Same as server", true);
        EditText host = field(body, "Destination from server", "127.0.0.1", false);
        EditText name = save == null ? null : field(body, "Name (optional)", "Development server", false);
        if (old != null) {
            remote.setText(String.valueOf(old.remote));
            if (old.local != old.remote)
                phone.setText(String.valueOf(old.local));
            host.setText(old.host);
            name.setText(old.name);
        }
        TextView note = new TextView(app);
        note.setText(
            "Only apps on this phone can reach the forwarded port. Close the tunnel tab to stop sharing.");
        body.addView(note);
        AlertDialog dialog = new AlertDialog.Builder(app)
                                 .setTitle(save == null ? "Tunnel via " + entry.host
                                                        : (old == null ? "Add tunnel" : "Edit tunnel"))
                                 .setView(scroll)
                                 .setNegativeButton("Cancel", null)
                                 .setPositiveButton(save == null ? "Start tunnel" : "Save", null)
                                 .setNeutralButton(save == null ? null : "Save & start", null)
                                 .create();
        dialog.show();
        android.view.View.OnClickListener submit = v -> {
            String destination = host.getText().toString().trim();
            try {
                Tunnel tunnel = new Tunnel(name == null ? "" : name.getText().toString().trim(),
                    phone.getText().toString().trim(), destination.isEmpty() ? "127.0.0.1" : destination,
                    remote.getText().toString().trim());
                if (save != null)
                    save.accept(tunnel);
                if (save == null || v == dialog.getButton(AlertDialog.BUTTON_NEUTRAL))
                    start.accept(tunnel);
                dialog.dismiss();
            } catch (IllegalArgumentException ex) {
                Toast.makeText(app, ex.getMessage(), Toast.LENGTH_LONG).show();
            }
        };
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(submit);
        if (save != null)
            dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(submit);
    }
}
