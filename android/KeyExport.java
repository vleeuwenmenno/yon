package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.app.*;
import android.text.*;
import android.view.*;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import java.io.*;
import java.nio.*;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

/**
 * Asks for a new passphrase and encrypts the device key with it. Only the encrypted file comes back,
 * in memory. The passphrase reaches the client through a pipe and is not kept.
 */
final class KeyExport {
    /** The client refuses a shorter one too. */
    private static final int SHORTEST = 12, LONGEST = 256;
    private final Activity app;
    private final String executable, home;
    private final Consumer<byte[]> ready;
    private final EditText first, second;
    private final TextView error;
    private final AlertDialog dialog;
    private boolean done;

    KeyExport(Activity app, String executable, String home, Consumer<byte[]> ready) {
        this.app = app;
        this.executable = executable;
        this.home = home;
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
        first = field(body, "New passphrase", EditorInfo.IME_ACTION_NEXT);
        second = field(body, "Repeat passphrase", EditorInfo.IME_ACTION_DONE);
        gap(body, 4);
        text(body, "At least " + SHORTEST + " characters. Several random words work well.", 13, MUTED);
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
    private EditText field(LinearLayout body, String hint, int action) {
        EditText t = new EditText(app);
        t.setSingleLine();
        t.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD
            | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        t.setHint(hint);
        t.setContentDescription(hint);
        t.setImeOptions(
            action | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING | EditorInfo.IME_FLAG_NO_EXTRACT_UI);
        t.setSaveEnabled(false);
        t.setFilters(new InputFilter[] {new InputFilter.LengthFilter(LONGEST)});
        // Otherwise Android may offer to store it.
        t.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        body.addView(t, -1, -2);
        return t;
    }

    private void submit() {
        if (done)
            return;
        char[] secret = chars(first), repeated = chars(second);
        try {
            String problem = problem(secret, repeated);
            error.setText(problem == null ? "" : problem);
            if (problem != null)
                return;
            ByteBuffer encoded = StandardCharsets.UTF_8.encode(CharBuffer.wrap(secret));
            byte[] passphrase = new byte[encoded.remaining()];
            encoded.get(passphrase);
            Arrays.fill(encoded.array(), (byte) 0);
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(false);
            first.setEnabled(false);
            second.setEnabled(false);
            new Thread(() -> {
                byte[] file = encrypt(passphrase);
                app.runOnUiThread(() -> finish(file));
            }, "KeyExport").start();
        } finally {
            Arrays.fill(secret, '\0');
            Arrays.fill(repeated, '\0');
        }
    }
    private static char[] chars(EditText t) {
        char[] out = new char[t.length()];
        t.getText().getChars(0, out.length, out, 0);
        return out;
    }
    static String problem(char[] secret, char[] repeated) {
        if (Character.codePointCount(secret, 0, secret.length) < SHORTEST)
            return "Use at least " + SHORTEST + " characters";
        for (int i = 0, c; i < secret.length; i += Character.charCount(c)) {
            c = Character.codePointAt(secret, i);
            if (Character.isISOControl(c) || c >= 0xd800 && c <= 0xdfff)
                return "This passphrase has a character that cannot be typed";
        }
        return Arrays.equals(secret, repeated) ? null : "The passphrases differ";
    }

    /** The encrypted file, or null. */
    private byte[] encrypt(byte[] passphrase) {
        java.lang.Process process = null;
        try {
            ProcessBuilder builder = new ProcessBuilder(executable, "--export-device-key");
            builder.environment().put("HOME", home);
            process = builder.start();
            try (OutputStream in = process.getOutputStream()) {
                in.write(passphrase);
            }
            if (!process.waitFor(30, TimeUnit.SECONDS) || process.exitValue() != 0)
                return null;
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            try (InputStream from = process.getInputStream()) {
                byte[] buffer = new byte[4096];
                for (int n; (n = from.read(buffer)) != -1;) out.write(buffer, 0, n);
            }
            return out.size() == 0 ? null : out.toByteArray();
        } catch (IOException | InterruptedException e) {
            return null;
        } finally {
            Arrays.fill(passphrase, (byte) 0);
            if (process != null)
                process.destroy();
        }
    }
    private void finish(byte[] file) {
        if (done)
            return;
        if (file == null) {
            error.setText("Could not encrypt the key. Nothing was saved.");
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(true);
            first.setEnabled(true);
            second.setEnabled(true);
            return;
        }
        cancel();
        ready.accept(file);
    }

    void cancel() {
        if (done)
            return;
        done = true;
        first.getText().clear();
        second.getText().clear();
        dialog.dismiss();
    }
}
