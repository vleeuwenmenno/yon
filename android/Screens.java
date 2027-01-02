package sh.yon.terminal;

import static sh.yon.terminal.Profiles.*;
import static sh.yon.terminal.Ui.*;

import android.app.AlertDialog;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.text.*;
import android.view.*;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import java.util.*;

/** The screens around the terminal: saved profiles, one connection form and the settings. */
final class Screens {
    private Screens() {}

    private static String where(Entry e) {
        String host = e.host.indexOf(':') >= 0 && !"444".equals(e.port) ? "[" + e.host + "]" : e.host;
        return e.user + "@" + host + ("444".equals(e.port) ? "" : ":" + e.port);
    }
    static TextView publicKey(LinearLayout parent, MainActivity app) {
        TextView t = text(parent, app.keyText(), 12.5f, LIGHT);
        t.setTypeface(Typeface.MONOSPACE);
        t.setTextIsSelectable(true);
        return t;
    }
    static TextView copy(LinearLayout parent, MainActivity app) {
        TextView[] t = new TextView[1];
        t[0] = button(parent, "Copy public key", false, () -> {
            app.copyKey();
            t[0].setText("Copied");
            t[0].postDelayed(() -> t[0].setText("Copy public key"), 1800);
        });
        t[0].setEnabled(app.keyReady());
        return t[0];
    }

    /** Saved connections. Tap to connect. */
    static final class Home extends Page {
        private final MainActivity app;
        private boolean expanded;
        private final Set<Entry> showing = new HashSet<>();
        Home(MainActivity app) {
            super(app, null);
            this.app = app;
            refresh();
        }
        void refresh() {
            body.removeAllViews();
            item(card(body), R.drawable.ic_prompt, "Local shell", "On this phone · ping, dig, speedtest, yon", app::localShell);
            gap(body, 12);
            Entry last = app.last();
            if (app.profiles.entries.isEmpty() && last == null) {
                welcome();
                return;
            }
            TextView title = strong(body, "Profiles", 26);
            title.setPadding(dp(title, 4), dp(title, 8), 0, 0);
            int archived = 0;
            for (Entry e : app.profiles.entries)
                if (e.archived)
                    archived++;
            if (app.profiles.entries.size() > archived)
                text(body, "Tap to connect · Hold for options", 14, MUTED)
                    .setPadding(dp(title, 4), dp(title, 2), 0, 0);
            else
                text(body, "Save a connection to keep it here", 14, MUTED)
                    .setPadding(dp(title, 4), dp(title, 2), 0, 0);
            gap(body, 6);
            for (Entry e : app.profiles.entries)
                if (!e.archived)
                    connection(e, true);
            gap(body, 12);
            button(body, "New connection", false, () -> app.visit(new Editor(app, null, false)));
            if (last != null) {
                heading(body, "Last connection");
                connection(last, false);
            }
            if (archived > 0) {
                gap(body, 14);
                TextView toggle = button(
                    body, (expanded ? "Hide archive" : "Archive") + " (" + archived + ")", false, () -> {
                        expanded = !expanded;
                        refresh();
                    });
                toggle.setSelected(expanded);
                if (expanded)
                    for (Entry e : app.profiles.entries)
                        if (e.archived)
                            connection(e, true);
            } else
                expanded = false;
        }
        private void options(Entry e) {
            String[] options = e.archived ? new String[] {"Restore", "Duplicate", "Delete"}
                                          : new String[] {"Edit", "Duplicate", "Archive", "Delete"};
            new AlertDialog.Builder(app)
                .setTitle(e.name)
                .setItems(options,
                    (dialog, index) -> {
                        switch (options[index]) {
                            case "Edit":
                                app.visit(new Editor(app, e, true));
                                break;
                            case "Duplicate":
                                app.save(null, app.profiles.duplicate(e));
                                break;
                            case "Archive":
                            case "Restore":
                                e.archived = !e.archived;
                                app.profiles.save();
                                refresh();
                                app.message(e.archived ? "Profile archived" : "Profile restored");
                                break;
                            case "Delete":
                                app.deleteProfile(e);
                                break;
                        }
                    })
                .show();
        }
        private void connection(Entry e, boolean saved) {
            gap(body, 10);
            LinearLayout group = saved && !e.archived ? card(body) : body;
            LinearLayout card = row(group);
            card.setMinimumHeight(dp(this, 76));
            card.setPadding(dp(this, 14), dp(this, 10), dp(this, 4), dp(this, 10));
            panel(card, CARD, 18, 0);
            TextView mark = text(
                card, e.title().substring(0, e.title().offsetByCodePoints(0, 1)).toUpperCase(), 18, ACCENT);
            mark.setTypeface(MEDIUM);
            mark.setGravity(Gravity.CENTER);
            mark.setBackground(shape(mark, TINT, 13, 0));
            mark.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            mark.setLayoutParams(new LinearLayout.LayoutParams(dp(this, 44), dp(this, 44)));
            gap(card, 14);
            LinearLayout words = fill(column(app));
            card.addView(words);
            if (saved)
                oneLine(strong(words, e.name, 16), TextUtils.TruncateAt.END);
            TextView address = text(words, where(e), saved ? 13 : 15, saved ? MUTED : LIGHT);
            address.setMaxLines(2);
            address.setEllipsize(TextUtils.TruncateAt.END);
            int open = app.sessions(e);
            boolean locked = !DEVICE.equals(e.key) && !app.available(e.key);
            if (open > 0 || locked) {
                TextView state = text(words,
                    locked          ? "Choose a key first"
                        : open == 1 ? "● 1 open session"
                                    : "● " + open + " open sessions",
                    12, locked ? WARN : LIVE);
                state.setPadding(0, dp(this, 3), 0, 0);
            }
            card.setContentDescription("Connect to " + e.title() + ", " + where(e)
                + (locked          ? ", choose a key first"
                        : open > 0 ? ", " + open + " open"
                                   : ""));
            card.setFocusable(true);
            if (e.archived) {
                card.setContentDescription("Archived profile " + e.name + ", show options");
                card.setOnClickListener(v -> options(e));
                card.setOnLongClickListener(v -> {
                    options(e);
                    return true;
                });
                icon(card, R.drawable.ic_chevron, "Options for " + e.name, () -> options(e));
                return;
            }
            card.setOnClickListener(v -> app.connect(e, saved));
            Runnable edit = () -> app.visit(new Editor(app, e, saved));
            card.setOnLongClickListener(v -> {
                if (saved)
                    options(e);
                else
                    edit.run();
                return true;
            });
            icon(card, R.drawable.ic_edit, (saved ? "Edit " : "Change or save ") + e.title(), edit)
                .setImageTintList(ColorStateList.valueOf(MUTED));
            if (saved)
                tunnels(group, e);
        }

        private void tunnels(LinearLayout group, Entry e) {
            boolean visible = showing.contains(e);
            View divider = new View(app);
            divider.setBackgroundColor(LINE);
            group.addView(divider, -1, dp(this, 1));
            LinearLayout toggle = row(group);
            panel(toggle, 0, 14, 0);
            toggle.setMinimumHeight(dp(this, 48));
            toggle.setPadding(dp(this, 16), 0, dp(this, 16), 0);
            fill(text(toggle, "Tunnels  ·  " + e.tunnels.size(), 14, ACCENT));
            image(toggle, R.drawable.ic_chevron, ACCENT, 20).setRotation(visible ? 90 : 0);
            toggle.setContentDescription((visible ? "Collapse" : "Expand") + " tunnels for " + e.name);
            toggle.setFocusable(true);
            toggle.setOnClickListener(v -> {
                if (visible)
                    showing.remove(e);
                else
                    showing.add(e);
                refresh();
            });
            if (!visible)
                return;
            for (Tunnel t : e.tunnels) {
                LinearLayout line = row(group);
                LinearLayout start = fill(column(app));
                line.addView(start);
                start.setPadding(dp(this, 16), dp(this, 10), 0, dp(this, 10));
                oneLine(strong(start, t.title(), 15), TextUtils.TruncateAt.END);
                text(start, t.route(), 13, MUTED);
                panel(start, 0, 14, 0);
                start.setFocusable(true);
                start.setContentDescription("Start " + t.title() + ", " + t.route());
                start.setOnClickListener(v -> app.startSaved(e, t));
                icon(line, R.drawable.ic_edit, "Edit " + t.title(), () -> editTunnel(e, t));
                icon(line, R.drawable.ic_delete, "Delete " + t.title(),
                    ()
                        -> confirm(app, "Delete " + t.title() + "?", "Running tunnels stay open.", "Delete",
                            true,
                            () -> {
                                e.tunnels.remove(t);
                                app.profiles.save();
                                refresh();
                            }))
                    .setImageTintList(ColorStateList.valueOf(MUTED));
            }
            item(group, R.drawable.ic_add, "Add tunnel", null, () -> editTunnel(e, null));
        }

        private void editTunnel(Entry e, Tunnel old) {
            Tunnel.editor(app, e, old, tunnel -> {
                e.putTunnel(old, tunnel);
                app.profiles.save();
                refresh();
            }, tunnel -> app.startSaved(e, tunnel));
        }
        private void welcome() {
            gap(body, 36);
            ImageView mark = image(body, R.drawable.ic_prompt, ACCENT, 64);
            mark.setBackground(shape(mark, TINT, 20, 0));
            mark.setPadding(dp(this, 14), dp(this, 14), dp(this, 14), dp(this, 14));
            gap(body, 22);
            strong(body, "Connect to your first server", 26);
            gap(body, 8);
            text(body, "Add this phone's public key to ~/.ssh/authorized_keys on the server. Then connect.",
                15, MUTED);
            gap(body, 20);
            LinearLayout card = card(body);
            card.setPadding(dp(this, 16), dp(this, 16), dp(this, 16), dp(this, 16));
            publicKey(card, app);
            gap(card, 14);
            copy(card, app);
            gap(body, 20);
            button(body, "New connection", true, () -> app.visit(new Editor(app, null, false)));
            gap(body, 10);
            button(body, "Import profiles", false, () -> app.pick(MainActivity.IMPORT));
        }
    }

    /** One connection: a new one, the last one used or a saved profile. */
    static final class Editor extends Page {
        private final MainActivity app;
        final Entry saved;
        private EditText name;
        private final EditText host, user, port;
        private final TextView identity, error;
        private String selected;
        private final String before;
        Editor(MainActivity app, Entry from, boolean existing) {
            super(app, existing ? "Edit profile" : "New connection");
            this.app = app;
            saved = existing ? from : null;
            gap(body, 8);
            if (existing)
                nameField(from);
            host = field(body, "Host", "Hostname or IP address", from == null ? "" : from.host);
            gap(body, 18);
            LinearLayout pair = row(body);
            pair.setGravity(Gravity.TOP);
            LinearLayout left = column(app), right = column(app);
            pair.addView(left, new LinearLayout.LayoutParams(0, -2, 2));
            gap(pair, 12);
            pair.addView(right, new LinearLayout.LayoutParams(0, -2, 1));
            user = field(left, "User", "Username", from == null ? "" : from.user);
            port = field(right, "Port", "444", from == null ? "444" : from.port);
            port.setInputType(InputType.TYPE_CLASS_NUMBER);
            gap(body, 18);
            caption(body, "Sign in with");
            LinearLayout key = row(body);
            key.setMinimumHeight(dp(this, 56));
            key.setPadding(dp(this, 16), dp(this, 6), dp(this, 12), dp(this, 6));
            panel(key, CARD, 14, LINE);
            image(key, R.drawable.ic_key, ACCENT, 22);
            gap(key, 14);
            identity = fill(text(key, "", 16, LIGHT));
            oneLine(identity, TextUtils.TruncateAt.END);
            image(key, R.drawable.ic_chevron, MUTED, 20);
            key.setFocusable(true);
            key.setOnClickListener(v -> chooseKey());
            gap(body, 18);
            if (!existing)
                nameField(from);
            error = text(body, "", 14, DANGER);
            error.setVisibility(GONE);
            error.setPadding(dp(this, 4), 0, 0, dp(this, 12));
            error.setAccessibilityLiveRegion(ACCESSIBILITY_LIVE_REGION_ASSERTIVE);
            gap(body, 6);
            button(body, existing ? "Save" : "Connect", true, () -> submit(existing));
            gap(body, 10);
            button(body, existing ? "Connect" : "Save profile", false, () -> submit(!existing));
            gap(body, 10);
            button(body, "Open tunnel", false, () -> submit(false, true));
            selectKey(from == null ? DEVICE : from.key);
            before = state();
        }
        private void nameField(Entry from) {
            name = field(body, "Profile name", saved == null ? "Only needed to save" : "Name",
                from == null ? "" : from.name);
            gap(body, 18);
        }
        private void caption(LinearLayout parent, String value) {
            TextView t = text(parent, value, 13, MUTED);
            t.setPadding(dp(this, 4), 0, 0, dp(this, 7));
        }
        private EditText field(LinearLayout parent, String label, String hint, String initial) {
            caption(parent, label);
            EditText e = new EditText(app);
            e.setSingleLine();
            e.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            e.setTypeface(Typeface.DEFAULT);
            e.setTextSize(16);
            e.setHint(hint);
            e.setText(initial);
            e.setHintTextColor(0xff8a849e);
            e.setTextColor(LIGHT);
            e.setContentDescription(label);
            e.setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI);
            GradientDrawable back = shape(e, CARD, 14, LINE);
            back.setStroke(dp(e, 1),
                new ColorStateList(
                    new int[][] {{android.R.attr.state_focused}, {}}, new int[] {ACCENT, LINE}));
            e.setBackground(back);
            e.setPadding(dp(e, 16), 0, dp(e, 16), 0);
            e.setMinHeight(dp(e, 56));
            parent.addView(e, -1, -2);
            return e;
        }
        private static String value(EditText e) {
            return e.getText().toString().trim();
        }
        private String state() {
            return String.join("\n", value(name), value(host), value(user), value(port), selected);
        }
        boolean changed() {
            return !before.equals(state());
        }
        void selectKey(String id) {
            selected = id;
            identity.setText(app.keyName(id));
            identity.setTextColor(DEVICE.equals(id) || app.available(id) ? LIGHT : WARN);
            ((View) identity.getParent()).setContentDescription("Sign in with " + app.keyName(id));
        }
        void chooseKey() {
            List<String> ids = new ArrayList<>(app.importedKeys());
            ids.add(0, DEVICE);
            String[] labels = new String[ids.size()];
            for (int i = 0; i < labels.length; i++) labels[i] = app.keyName(ids.get(i));
            new AlertDialog.Builder(app)
                .setTitle("Sign in with")
                .setSingleChoiceItems(labels, ids.indexOf(selected),
                    (d, i) -> {
                        selectKey(ids.get(i));
                        d.dismiss();
                    })
                .setNeutralButton("Import key", (d, w) -> app.askKey())
                .setNegativeButton("Cancel", null)
                .show();
        }
        private void fail(EditText field, String message) {
            error.setText(message);
            error.setVisibility(VISIBLE);
            if (field != null)
                field.requestFocus();
            post(() -> error.requestRectangleOnScreen(new android.graphics.Rect(0, 0, 1, error.getHeight())));
        }
        private void submit(boolean save) {
            submit(save, false);
        }
        private void submit(boolean save, boolean tunnel) {
            error.setVisibility(GONE);
            if (value(host).isEmpty() || value(user).isEmpty()) {
                boolean missing = value(host).isEmpty();
                fail(missing ? host : user, missing ? "Enter a host" : "Enter a username");
                return;
            }
            Entry e;
            try {
                e = new Entry(value(name), value(host), value(user), value(port), selected);
            } catch (IllegalArgumentException ex) {
                String text = ex.getMessage();
                fail(text.startsWith("Port") ? port : text.startsWith("Enter a host") ? host : user, text);
                return;
            }
            if (save && e.name.isEmpty()) {
                fail(name, "Name this profile to save it");
                return;
            }
            if (!app.available(selected)) {
                if (DEVICE.equals(selected))
                    fail(null, app.keyText());
                else
                    chooseKey();
                return;
            }
            if (tunnel)
                app.askTunnel(e);
            else if (save)
                app.save(saved, e);
            else
                app.quick(e);
        }
    }

    /** Appearance, keys and the profile file. */
    static final class Settings extends Page {
        private static final String PROTECTION = "Add, change or remove its passphrase, or save it with biometrics.";
        private final MainActivity app;
        Settings(MainActivity app) {
            super(app, "Settings");
            this.app = app;
            refresh();
        }
        void refresh() {
            body.removeAllViews();
            appearance();
            heading(body, "Device key");
            LinearLayout device = card(body);
            device.setPadding(dp(this, 16), dp(this, 16), dp(this, 16), dp(this, 16));
            text(device, "Add this public key to ~/.ssh/authorized_keys on each server.", 14, MUTED);
            gap(device, 12);
            publicKey(device, app);
            gap(device, 14);
            TextView copy = copy(device, app);
            panel(copy, RAISED, 14, 0);
            gap(body, 10);
            item(card(body), R.drawable.ic_upload, "Export private key",
                "An encrypted file for your other device. Profiles are exported separately, without keys.",
                app::exportKey);
            gap(body, 10);
            item(card(body), R.drawable.ic_key, "Key protection", PROTECTION, () -> app.protectKey(DEVICE));
            heading(body, "Imported keys");
            LinearLayout keys = card(body);
            for (String id : app.importedKeys()) {
                int uses = 0;
                for (Entry e : app.profiles.entries)
                    if (id.equals(e.key))
                        uses++;
                String detail = uses == 0 ? "Not used by a profile"
                    : uses == 1           ? "1 profile"
                                          : uses + " profiles";
                LinearLayout line = item(keys, R.drawable.ic_key, app.keyName(id), detail, null);
                TextView title = (TextView) ((LinearLayout) line.getChildAt(2)).getChildAt(0);
                oneLine(title, TextUtils.TruncateAt.END);
                line.setPadding(line.getPaddingLeft(), 0, dp(this, 4), 0);
                icon(line, R.drawable.ic_delete, "Remove key " + app.keyName(id), () -> app.removeKey(id))
                    .setImageTintList(ColorStateList.valueOf(MUTED));
                button(keys, "Key protection", false, () -> app.protectKey(id))
                    .setContentDescription("Key protection for " + app.keyName(id));
            }
            item(keys, R.drawable.ic_add, "Import key", "OpenSSH Ed25519 private key file", app::askKey);
            menu();
            sudo();
            heading(body, "Profiles");
            LinearLayout files = card(body);
            item(files, R.drawable.ic_download, "Import profiles", "Add profiles from a yon JSON file",
                () -> app.pick(MainActivity.IMPORT));
            item(files, R.drawable.ic_upload, "Export profiles", "Includes tunnels and archive status, never keys",
                app::export);
            Onboarding.settings(body, app);
            gap(body, 24);
            TextView version = text(body, "yon " + app.version(), 12, MUTED);
            version.setGravity(Gravity.CENTER);
        }
        private void menu() {
            heading(body, "Double-tap quick circle");
            LinearLayout card = card(body);
            Switch[] toggle = new Switch[1];
            LinearLayout line = item(card, R.drawable.ic_grid, "Open on double tap",
                "Double tap a terminal for quick actions. Programs that use the mouse keep the double tap.",
                () -> {
                    toggle[0].toggle();
                    RadialMenu.set(app.prefs, toggle[0].isChecked());
                });
            toggle[0] = new Switch(app);
            toggle[0].setChecked(RadialMenu.on(app.prefs));
            toggle[0].setClickable(false);
            toggle[0].setFocusable(false);
            line.addView(toggle[0]);
            RadialMenu.settings(card, app);
        }
        private void sudo() {
            heading(body, "Secret");
            Switch[] toggle = new Switch[1];
            LinearLayout line = item(card(body), R.drawable.ic_key, "Fill from password manager",
                SudoAssist.ABOUT,
                () -> {
                    toggle[0].toggle();
                    app.setSudo(toggle[0].isChecked());
                });
            toggle[0] = new Switch(app);
            toggle[0].setChecked(SudoAssist.on(app.prefs));
            toggle[0].setClickable(false);
            toggle[0].setFocusable(false);
            line.addView(toggle[0]);
        }
        private void appearance() {
            heading(body, "Appearance");
            LinearLayout look = card(body);
            look.setPadding(dp(this, 10), dp(this, 10), dp(this, 10), dp(this, 6));
            redraw(look);
        }
        private void redraw(LinearLayout look) {
            look.removeAllViews();
            Appearance.controls(look, app.prefs, () -> redraw(look));
        }
    }
}
