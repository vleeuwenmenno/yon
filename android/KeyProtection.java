package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.app.AlertDialog;
import android.view.*;
import android.view.inputmethod.EditorInfo;
import android.widget.*;

/** Adds, changes and removes the passphrase of one key, and saves or forgets it on this phone. */
final class KeyProtection {
    private enum Form {
        ADD("Add passphrase", "Passphrase added"),
        CHANGE("Change passphrase", "Passphrase changed"),
        REMOVE("Remove passphrase", "Passphrase removed"),
        SAVE("Save with biometrics", null);
        final String title, success;
        Form(String title, String success) {
            this.title = title;
            this.success = success;
        }
    }
    private final MainActivity app;
    private final KeyTool tool;
    private final KeyVault vault;
    private final String id, name;
    private AlertDialog dialog;
    private EditText current, first, second;
    private CheckBox save;
    private TextView error;
    private boolean done;

    KeyProtection(MainActivity app, KeyTool tool, KeyVault vault, String id) {
        this.app = app;
        this.tool = tool;
        this.vault = vault;
        this.id = id;
        name = app.keyName(id);
        new Thread(() -> {
            Boolean encrypted = tool.encrypted(id);
            app.runOnUiThread(() -> menu(encrypted));
        }, "KeyProtection").start();
    }

    private void menu(Boolean encrypted) {
        if (done || app.isFinishing() || app.isDestroyed())
            return;
        if (encrypted == null) {
            done = true;
            app.message("Could not read the key");
            return;
        }
        LinearLayout body = body();
        text(body, name, 14, LIGHT);
        gap(body, 6);
        text(body,
            encrypted ? "Protected by a passphrase. yon asks for it when you connect."
                      : "No passphrase. Anyone who gets this file can use the key.",
            14, encrypted ? MUTED : WARN);
        if (!encrypted)
            action(body, Form.ADD.title, () -> form(Form.ADD));
        else {
            action(body, Form.CHANGE.title, () -> form(Form.CHANGE));
            if (!vault.has(id) && vault.available())
                action(body, Form.SAVE.title, () -> form(Form.SAVE));
        }
        if (vault.has(id))
            action(body, "Forget saved passphrase", () -> {
                cancel();
                vault.forget(id);
                app.message("Saved passphrase forgotten");
            });
        if (encrypted)
            action(body, Form.REMOVE.title, this::warn).setTextColor(DANGER);
        show(new AlertDialog.Builder(app)
                 .setTitle("Key protection")
                 .setView(scroll(body))
                 .setNegativeButton("Close", null)
                 .create());
    }
    private TextView action(LinearLayout body, String title, Runnable run) {
        gap(body, 10);
        return button(body, title, false, run);
    }
    private void warn() {
        AlertDialog d = new AlertDialog.Builder(app)
                            .setTitle("Remove passphrase?")
                            .setMessage(name + "\n\nThe private key will be stored without encryption by yon. Anyone who "
                                + "gets the file can sign in as you. A passphrase saved with biometrics is forgotten too.")
                            .setNegativeButton("Cancel", null)
                            .setPositiveButton("Continue", (dialog, which) -> form(Form.REMOVE))
                            .create();
        show(d);
        d.getButton(AlertDialog.BUTTON_POSITIVE).setTextColor(DANGER);
    }

    private void form(Form form) {
        if (done || app.isFinishing() || app.isDestroyed())
            return;
        boolean fresh = form == Form.ADD || form == Form.CHANGE;
        LinearLayout body = body();
        text(body, name, 14, LIGHT);
        gap(body, 10);
        current = form == Form.ADD ? null
                                   : Passphrase.field(body, "Current passphrase",
                                         fresh ? EditorInfo.IME_ACTION_NEXT : EditorInfo.IME_ACTION_DONE);
        first = second = null;
        save = null;
        if (fresh) {
            first = Passphrase.field(body, "New passphrase", EditorInfo.IME_ACTION_NEXT);
            second = Passphrase.field(body, "Repeat new passphrase", EditorInfo.IME_ACTION_DONE);
            gap(body, 4);
            text(body, Passphrase.ADVICE + " yon cannot recover it.", 13, MUTED);
            if (vault.has(id))
                text(body, "The saved passphrase will be forgotten.", 13, MUTED);
            if (vault.available()) {
                gap(body, 8);
                save = new CheckBox(app);
                save.setText("Save passphrase with biometrics");
                body.addView(save, -1, -2);
            }
        }
        error = text(body, "", 13, DANGER);
        error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        AlertDialog d = new AlertDialog.Builder(app)
                            .setTitle(form.title)
                            .setView(scroll(body))
                            .setNegativeButton("Cancel", null)
                            .setPositiveButton(form == Form.REMOVE ? "Remove" : "Save", null)
                            .create();
        d.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        d.setCanceledOnTouchOutside(false);
        show(d);
        Button accept = d.getButton(AlertDialog.BUTTON_POSITIVE);
        if (form == Form.REMOVE)
            accept.setTextColor(DANGER);
        accept.setFilterTouchesWhenObscured(true);
        accept.setOnClickListener(v -> submit(form));
    }
    private void submit(Form form) {
        if (done)
            return;
        byte[] old = current == null ? new byte[0] : Passphrase.bytes(current);
        String problem = current == null ? null : Passphrase.currentProblem(old);
        if (problem == null && first != null)
            problem = Passphrase.problem(first, second);
        error.setText(problem == null ? "" : problem);
        if (problem != null) {
            Passphrase.clear(old);
            return;
        }
        byte[] next = first == null ? new byte[0] : Passphrase.bytes(first);
        boolean keep = form == Form.SAVE || save != null && save.isChecked();
        enable(false);
        new Thread(() -> {
            KeyTool.Result result = form == Form.SAVE ? tool.verify(id, old) : tool.protect(id, old, next);
            // Also when the app closes now. The saved passphrase belongs to the old file.
            if (result.error == null && form != Form.SAVE)
                vault.forget(id);
            byte[] known = form == Form.SAVE ? old : next;
            Passphrase.clear(form == Form.SAVE ? next : old);
            app.runOnUiThread(() -> finish(form, result.error, known, keep));
        }, "KeyProtection").start();
    }
    private void finish(Form form, String problem, byte[] known, boolean keep) {
        if (done || problem != null) {
            Passphrase.clear(known);
            if (!done) {
                error.setText(problem);
                enable(true);
            }
            return;
        }
        cancel();
        if (form.success != null)
            app.message(form.success);
        if (keep)
            vault.save(id, known, app::message);
        else
            Passphrase.clear(known);
    }
    /** A change that has started cannot be called back, so the form stays until its result. */
    private void enable(boolean on) {
        dialog.setCancelable(on);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(on);
        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setEnabled(on);
        for (View v : new View[] {current, first, second, save})
            if (v != null)
                v.setEnabled(on);
    }

    private LinearLayout body() {
        LinearLayout body = column(app);
        body.setPadding(dp(body, 24), dp(body, 12), dp(body, 24), dp(body, 4));
        return body;
    }
    private ScrollView scroll(LinearLayout body) {
        ScrollView scroll = new ScrollView(app);
        scroll.addView(body);
        return scroll;
    }
    /** One dialog at a time. Leaving the last one ends this. */
    private void show(AlertDialog next) {
        AlertDialog old = dialog;
        dialog = next;
        next.setOnDismissListener(d -> {
            if (dialog == next)
                cancel();
        });
        next.show();
        if (old != null)
            old.dismiss();
    }
    void cancel() {
        if (done)
            return;
        done = true;
        for (EditText t : new EditText[] {current, first, second})
            if (t != null)
                t.getText().clear();
        if (dialog != null)
            dialog.dismiss();
    }
}
