package sh.yon.terminal;

import android.app.Activity;
import android.app.KeyguardManager;
import android.content.*;
import android.content.pm.PackageManager;
import android.hardware.biometrics.*;
import android.os.*;
import android.security.keystore.*;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.*;
import java.util.function.Consumer;
import javax.crypto.*;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Passphrases the user chose to save. Each is encrypted with its own Android Keystore key, which
 * works for one operation after one strong biometric check and not at all after new enrollment.
 */
final class KeyVault {
    private static final String STORE = "AndroidKeyStore", CIPHER = "AES/GCM/NoPadding";
    private static final String UNUSABLE = "The saved passphrase can no longer be opened and was forgotten. Enter it again.";
    private final Activity app;
    private final SharedPreferences saved;
    private CancellationSignal running;
    private int saves;

    /** What happens with the cipher once the user has passed the check. */
    private interface Use {
        void run(Cipher cipher) throws GeneralSecurityException;
    }

    KeyVault(Activity app) {
        this.app = app;
        saved = app.getSharedPreferences("key-passphrases", Context.MODE_PRIVATE);
    }
    /** Whether a strong biometric is enrolled. Older releases cannot tie a check to a key. */
    boolean available() {
        if (Build.VERSION.SDK_INT >= 30)
            return app.getSystemService(BiometricManager.class)
                       .canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                == BiometricManager.BIOMETRIC_SUCCESS;
        if (Build.VERSION.SDK_INT == 29)
            return app.getSystemService(BiometricManager.class).canAuthenticate() == BiometricManager.BIOMETRIC_SUCCESS;
        // Making the key below fails when nothing is enrolled.
        return Build.VERSION.SDK_INT == 28 && app.getPackageManager().hasSystemFeature(PackageManager.FEATURE_FINGERPRINT)
            && app.getSystemService(KeyguardManager.class).isDeviceSecure();
    }
    boolean has(String id) {
        return saved.contains(id);
    }
    void forget(String id) {
        saved.edit().remove(id).commit();
        try {
            store().deleteEntry(alias(id));
        } catch (Exception e) {
            // Without the encrypted text the key has no use.
        }
    }
    void cancel() {
        if (running != null)
            running.cancel();
        running = null;
    }

    private static String alias(String id) {
        return "passphrase-" + id;
    }
    private static KeyStore store() throws Exception {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        return store;
    }
    private static byte[] purpose(String id) {
        return ("yon key passphrase " + id).getBytes(StandardCharsets.UTF_8);
    }

    /** Only for a passphrase that is known to be right. Clears it. Done gets a message for the user. */
    void save(String id, byte[] secret, Consumer<String> done) {
        Consumer<String> end = text -> {
            Passphrase.clear(secret);
            done.accept(text);
        };
        forget(id);
        int mine = ++saves;
        Cipher cipher;
        try {
            KeyGenParameterSpec.Builder spec =
                new KeyGenParameterSpec.Builder(alias(id), KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setKeySize(256)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setUserAuthenticationRequired(true)
                    .setInvalidatedByBiometricEnrollment(true);
            if (Build.VERSION.SDK_INT >= 30)
                spec.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG);
            else
                spec.setUserAuthenticationValidityDurationSeconds(-1);
            KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
            generator.init(spec.build());
            cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.ENCRYPT_MODE, generator.generateKey());
        } catch (GeneralSecurityException | RuntimeException e) {
            forget(id);
            end.accept("This phone cannot save the passphrase with biometrics.");
            return;
        }
        prompt("Save passphrase", "Use biometrics to save this key's passphrase on this phone", cipher, c -> {
            c.updateAAD(purpose(id));
            byte[] locked = c.doFinal(secret);
            if (!saved.edit().putString(id, text(c.getIV()) + ":" + text(locked)).commit())
                throw new GeneralSecurityException();
            end.accept("Passphrase saved with biometrics");
        }, why -> {
            // A later attempt has its own key by now.
            if (mine == saves)
                forget(id);
            end.accept(why == null || why.isEmpty() ? "Passphrase not saved" : "Passphrase not saved. " + why);
        });
    }
    /** The receiver clears the passphrase. Failed gets an empty text when the user stopped it. */
    CancellationSignal unlock(String id, Consumer<byte[]> ready, Consumer<String> failed) {
        Cipher cipher;
        byte[] locked;
        try {
            String[] parts = saved.getString(id, "").split(":");
            Key key = store().getKey(alias(id), null);
            if (key == null || parts.length != 2)
                throw new UnrecoverableKeyException();
            locked = Base64.decode(parts[1], Base64.NO_WRAP);
            cipher = Cipher.getInstance(CIPHER);
            cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128, Base64.decode(parts[0], Base64.NO_WRAP)));
        } catch (KeyPermanentlyInvalidatedException | UnrecoverableKeyException | IllegalArgumentException e) {
            // Enrolling a new biometric does this on purpose.
            forget(id);
            failed.accept(UNUSABLE);
            return null;
        } catch (Exception e) {
            failed.accept("Could not open the saved passphrase. Enter it instead.");
            return null;
        }
        return prompt("Unlock private key", "Use the saved passphrase", cipher, c -> {
            c.updateAAD(purpose(id));
            ready.accept(c.doFinal(locked));
        }, why -> failed.accept(why == null ? "Could not open the saved passphrase. Enter it instead." : why));
    }
    private static String text(byte[] data) {
        return Base64.encodeToString(data, Base64.NO_WRAP);
    }

    /** Failed gets null when the cipher did not work and an empty text when the user stopped. */
    private CancellationSignal prompt(String title, String detail, Cipher cipher, Use use, Consumer<String> failed) {
        CancellationSignal signal = new CancellationSignal();
        cancel();
        running = signal;
        boolean[] ended = {false};
        Consumer<String> fail = why -> {
            if (ended[0])
                return;
            ended[0] = true;
            failed.accept(why);
        };
        BiometricPrompt.Builder builder =
            new BiometricPrompt.Builder(app).setTitle(title).setDescription(detail).setNegativeButton(
                "Cancel", app.getMainExecutor(), (d, which) -> fail.accept(""));
        if (Build.VERSION.SDK_INT >= 30)
            builder.setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG);
        try {
            builder.build().authenticate(new BiometricPrompt.CryptoObject(cipher), signal, app.getMainExecutor(),
                new BiometricPrompt.AuthenticationCallback() {
                    @Override
                    public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult result) {
                        if (ended[0])
                            return;
                        // The user may have left the question in the meantime.
                        if (signal.isCanceled()) {
                            fail.accept("");
                            return;
                        }
                        try {
                            use.run(result.getCryptoObject().getCipher());
                            ended[0] = true;
                        } catch (GeneralSecurityException | RuntimeException e) {
                            fail.accept(null);
                        }
                    }
                    @Override
                    public void onAuthenticationError(int code, CharSequence text) {
                        boolean stopped = code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED
                            || code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED;
                        fail.accept(stopped || text == null ? "" : text.toString());
                    }
                });
        } catch (RuntimeException e) {
            fail.accept(null);
        }
        return signal;
    }
}
