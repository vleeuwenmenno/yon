package sh.yon.terminal;

import android.text.*;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import java.nio.*;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** Passphrase fields, and the rules for a new one. The client applies the same rules. */
final class Passphrase {
    static final int SHORTEST = 12, LONGEST = 1024;
    static final String ADVICE = "At least " + SHORTEST + " characters. Several random words work well.";
    private Passphrase() {}

    static EditText field(LinearLayout body, String hint, int action) {
        EditText t = new EditText(body.getContext());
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
    /** The caller clears the result. */
    static byte[] bytes(EditText t) {
        char[] text = chars(t);
        ByteBuffer encoded = StandardCharsets.UTF_8.encode(CharBuffer.wrap(text));
        byte[] out = new byte[encoded.remaining()];
        encoded.get(out);
        Arrays.fill(encoded.array(), (byte) 0);
        Arrays.fill(text, '\0');
        return out;
    }
    private static char[] chars(EditText t) {
        char[] out = new char[t.length()];
        t.getText().getChars(0, out.length, out, 0);
        return out;
    }
    static void clear(byte[] secret) {
        if (secret != null)
            Arrays.fill(secret, (byte) 0);
    }

    /** What is wrong with a new passphrase, or null. */
    static String problem(EditText first, EditText second) {
        char[] secret = chars(first), repeated = chars(second);
        byte[] encoded = bytes(first);
        try {
            return encoded.length > LONGEST ? "This passphrase is too long" : problem(secret, repeated);
        } finally {
            Arrays.fill(secret, '\0');
            Arrays.fill(repeated, '\0');
            clear(encoded);
        }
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
    static String currentProblem(byte[] secret) {
        return secret.length == 0 ? "Enter the current passphrase"
            : secret.length > LONGEST ? "This passphrase is too long"
                                      : null;
    }
}
