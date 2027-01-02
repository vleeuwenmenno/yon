package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.app.*;
import android.view.*;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import java.util.function.Consumer;

/**
 * Asks for a new passphrase and encrypts the device key with it. Only the encrypted file comes back,
 * in memory. The passphrases reach the client through a pipe and are not kept.
 */
final class KeyExport {
    private final Activity app;
    private final KeyTool tool;
    private final Consumer<byte[]> ready;
    /** The passphrase that protects the key on this phone. Null without one. */
    private final EditText current;
    private final EditText first, second;
    private final TextView error;
    private final AlertDialog dialog;
    private boolean done;

    KeyExport(Activity app, KeyTool tool, boolean encrypted, Consumer<byte[]> ready) {
        this.app = app;
        this.tool = tool;
        this.ready = ready;
        LinearLayout body = column(app);
        body.setPadding(dp(body, 24), dp(body, 12), dp(body, 24), 0);
        text(body,
            "This is your private key. Anyone with the file and its passphrase can sign in as you on every "
                + "server that accepts this phone.",
            14, WARN);
        gap(body, 8);
        text(body,
            "Both devices will share one key, so removing it from a server locks out both. Delete the file "
                + "after importing it. yon cannot recover the passphrase.",
            13, MUTED);
        gap(body, 12);
        current = encrypted ? Passphrase.field(body, "Current passphrase", EditorInfo.IME_ACTION_NEXT) : null;
        first = Passphrase.field(body, encrypted ? "New passphrase for the file" : "New passphrase", EditorInfo.IME_ACTION_NEXT);
        second = Passphrase.field(body, "Repeat passphrase", EditorInfo.IME_ACTION_DONE);
        gap(body, 4);
        text(body, Passphrase.ADVICE, 13, MUTED);
        error = text(body, "", 13, DANGER);
        error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        ScrollView scroll = new ScrollView(app);
        scroll.addView(body);
        dialog = new AlertDialog.Builder(app)
                     .setTitle("Export private key?")
                     .setView(scroll)
                     .setNegativeButton("Cancel", null)
                     .setPositiveButton("Encrypt & save", null)
                     .create();
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.setCanceledOnTouchOutside(false);
        dialog.setOnDismissListener(d -> cancel());
        dialog.show();
        Button save = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        save.setTextColor(DANGER);
        save.setFilterTouchesWhenObscured(true);
        save.setOnClickListener(v -> submit());
    }

    private void submit() {
        if (done)
            return;
        byte[] old = current == null ? null : Passphrase.bytes(current);
        String problem = old == null ? null : Passphrase.currentProblem(old);
        if (problem == null)
            problem = Passphrase.problem(first, second);
        error.setText(problem == null ? "" : problem);
        if (problem != null) {
            Passphrase.clear(old);
            return;
        }
        byte[] next = Passphrase.bytes(first);
        // The current one, a zero byte and the new one. Only the new one for a key without a passphrase.
        int at = old == null ? 0 : old.length + 1;
        byte[] input = new byte[at + next.length];
        if (old != null)
            System.arraycopy(old, 0, input, 0, old.length);
        System.arraycopy(next, 0, input, at, next.length);
        Passphrase.clear(old);
        Passphrase.clear(next);
        enable(false);
        new Thread(() -> {
            KeyTool.Result result = tool.run(input, "--export-device-key");
            byte[] file = result.error != null || result.output.length == 0 ? null : result.output;
            app.runOnUiThread(() -> finish(file));
        }, "KeyExport").start();
    }
    private void enable(boolean on) {
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(on);
        if (current != null)
            current.setEnabled(on);
        first.setEnabled(on);
        second.setEnabled(on);
    }

    private void finish(byte[] file) {
        if (done)
            return;
        if (file == null) {
            error.setText(current == null ? "Could not encrypt the key. Nothing was saved."
                                          : "Could not encrypt the key. Check the current passphrase. Nothing was saved.");
            enable(true);
            return;
        }
        cancel();
        ready.accept(file);
    }

    void cancel() {
        if (done)
            return;
        done = true;
        if (current != null)
            current.getText().clear();
        first.getText().clear();
        second.getText().clear();
        dialog.dismiss();
    }
}
