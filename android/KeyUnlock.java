package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.graphics.Typeface;
import android.net.*;
import android.os.*;
import android.system.*;
import android.view.*;
import android.view.inputmethod.EditorInfo;
import android.widget.*;
import com.termux.terminal.TerminalSession;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.*;
import org.json.*;

/**
 * Asks for the passphrase of a tab's key on a card in that tab. As with {@link HostCheck} the
 * question comes from this tab's own process over a private socket, never from the terminal. Each
 * connection carries one question and at most one answer. After a wrong passphrase the client asks
 * again on a new one. No answer means that it does not use the key.
 */
final class KeyUnlock {
    private static final int ASK_MS = 5000;
    private static int made;
    private final MainActivity app;
    private final KeyTool tool;
    private final KeyVault vault;
    private final String id;
    private final HostCheck.Place place;
    private final File file;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private TerminalSession session;
    private LocalSocket bound, client;
    private LocalServerSocket server;
    private volatile boolean done;
    private View card;
    private EditText field;
    private CheckBox save;
    private TextView error;
    private TextView unlockButton;
    private String pendingBiometric;
    private CancellationSignal prompt;
    private boolean answered, fromVault;

    KeyUnlock(MainActivity app, KeyTool tool, KeyVault vault, String id, HostCheck.Place place) {
        this.app = app;
        this.tool = tool;
        this.vault = vault;
        this.id = id;
        this.place = place;
        file = new File(tool.home, "key-unlock-" + made++);
        file.delete();
    }
    String variable() {
        return "YON_KEY_UNLOCK=" + file;
    }
    boolean asking() {
        return card != null;
    }
    /** Listen before the process starts. It starts when its terminal gets a size. */
    void start(TerminalSession session) {
        this.session = session;
        try {
            bound = new LocalSocket();
            bound.bind(new LocalSocketAddress(file.getPath(), LocalSocketAddress.Namespace.FILESYSTEM));
            server = new LocalServerSocket(bound.getFileDescriptor());
        } catch (IOException e) {
            cancel();
            return;
        }
        new Thread(this::listen, "KeyUnlock").start();
    }

    private void listen() {
        try {
            while (!done) {
                LocalSocket peer = server.accept();
                try (peer) {
                    if (ours(peer.getPeerCredentials()))
                        serve(peer);
                } catch (IOException | JSONException e) {
                    // This question ends without an answer.
                }
                ui.post(() -> left(peer));
            }
        } catch (IOException | InterruptedException | ExecutionException e) {
            // No more questions. The client does not use the key without an answer.
        }
        ui.post(this::cancel);
    }
    /** The main thread starts the process, so only there its number is certain. */
    private boolean ours(Credentials peer) throws InterruptedException, ExecutionException {
        FutureTask<Integer> pid = new FutureTask<>(session::getPid);
        ui.post(pid);
        return peer.getUid() == android.os.Process.myUid() && peer.getPid() > 0 && peer.getPid() == pid.get();
    }
    private void serve(LocalSocket peer) throws IOException, JSONException {
        peer.setSoTimeout(ASK_MS);
        InputStream in = peer.getInputStream();
        String[] question = question(HostCheck.line(in), id);
        peer.setSoTimeout(0);
        ui.post(() -> ask(peer, question));
        // Nothing more comes. This ends when the client leaves, answered or not.
        in.read();
    }
    /** The number of the question and the fingerprint. Only this tab's own key may be asked for. */
    static String[] question(String json, String id) throws JSONException {
        JSONObject o = new JSONObject(json);
        String[] q = {o.getString("question"), o.getString("fingerprint"), Boolean.toString(o.getBoolean("retry"))};
        if (!q[0].matches("[0-9a-f]{32}") || !id.equals(o.getString("id")) || !q[1].matches("SHA256:[A-Za-z0-9+/]{43}"))
            throw new JSONException("unexpected question");
        return q;
    }

    private void ask(LocalSocket peer, String[] question) {
        if (done || !session.isRunning()) {
            hangUp(peer);
            return;
        }
        String problem = null;
        if (answered && Boolean.parseBoolean(question[2])) {
            problem = "That passphrase did not unlock the key. Try again.";
            if (fromVault) {
                problem = "Saved passphrase did not unlock this key. Enter the current one.";
            }
        }
        answered = fromVault = false;
        client = peer;
        Page page = new Page(app, null);
        LinearLayout box = card(page.body);
        int in = dp(box, 20);
        box.setPadding(in, in, in, in);
        strong(box, "Private key is locked", 20);
        gap(box, 4);
        text(box, "Enter its passphrase to sign in. It stays on this phone.", 14, MUTED);
        gap(box, 16);
        text(box, app.keyName(id), 15, LIGHT);
        if (!app.keyName(id).equals(question[1]))
            text(box, question[1], 13, MUTED).setTypeface(Typeface.MONOSPACE);
        gap(box, 12);
        field = Passphrase.field(box, "Passphrase", EditorInfo.IME_ACTION_DONE);
        boolean saved = vault.has(id), possible = vault.available();
        save = null;
        if (possible && !saved) {
            gap(box, 8);
            save = new CheckBox(app);
            save.setText("Save with biometrics");
            save.setTextColor(LIGHT);
            box.addView(save, -1, -2);
        }
        error = text(box, problem == null ? "" : problem, 14, DANGER);
        error.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        gap(box, 12);
        TextView unlock = button(box, "Unlock private key", true, () -> submit(peer, question[0]));
        unlock.setFilterTouchesWhenObscured(true);
        gap(box, 10);
        button(box, "Cancel", false, () -> hangUp(peer));
        unlockButton = unlock;
        pendingBiometric = possible && saved && !Boolean.parseBoolean(question[2]) ? question[0] : null;
        field.setOnEditorActionListener((v, action, event) -> {
            if (action == EditorInfo.IME_ACTION_DONE || event != null && event.getAction() == KeyEvent.ACTION_DOWN)
                submit(peer, question[0]);
            return true;
        });
        card = page;
        place.show(page);
    }
    private void submit(LocalSocket peer, String question) {
        if (client != peer || card == null || !unlockButton.isEnabled())
            return;
        byte[] secret = Passphrase.bytes(field);
        String problem = Passphrase.currentProblem(secret);
        error.setText(problem == null ? "" : problem);
        if (problem != null) {
            Passphrase.clear(secret);
            return;
        }
        if (save == null || !save.isChecked()) {
            answer(peer, question, secret, false);
            return;
        }
        // The client does not report success here, so check before saving.
        enable(false);
        new Thread(() -> {
            String wrong = tool.verify(id, secret).error;
            ui.post(() -> {
                if (client != peer || card == null) {
                    Passphrase.clear(secret);
                    return;
                }
                enable(true);
                if (wrong != null) {
                    Passphrase.clear(secret);
                    error.setText(wrong);
                    return;
                }
                // Connecting does not wait for the biometric check.
                answer(peer, question, secret.clone(), false);
                vault.save(id, secret, app::message);
            });
        }, "KeyUnlock").start();
    }
    // Consume once before opening system UI. Cancelling returns focus to the same card.
    void visible() {
        if (pendingBiometric == null || card == null || !card.isShown() || !card.hasWindowFocus())
            return;
        String question = pendingBiometric;
        pendingBiometric = null;
        if (field.length() == 0)
            unlock(client, question);
    }
    private void unlock(LocalSocket peer, String question) {
        if (client != peer || card == null || !unlockButton.isEnabled())
            return;
        enable(false);
        error.setText("");
        prompt = vault.unlock(id, secret -> {
            if (client == peer && card != null)
                answer(peer, question, secret, true);
            else
                Passphrase.clear(secret);
        }, why -> {
            if (client != peer || card == null)
                return;
            enable(true);
            error.setText(why);
        });
    }
    private void enable(boolean on) {
        field.setEnabled(on);
        if (save != null)
            save.setEnabled(on);
        unlockButton.setEnabled(on);
    }
    /** Clears the passphrase. */
    private void answer(LocalSocket peer, String question, byte[] secret, boolean saved) {
        byte[] start = (question + " ").getBytes(StandardCharsets.US_ASCII);
        byte[] whole = new byte[start.length + secret.length];
        System.arraycopy(start, 0, whole, 0, start.length);
        System.arraycopy(secret, 0, whole, start.length, secret.length);
        try {
            peer.getOutputStream().write(whole);
            peer.shutdownOutput();
            answered = true;
            fromVault = saved;
        } catch (IOException e) {
            // The client has left. Its session says why.
        } finally {
            Passphrase.clear(whole);
            Passphrase.clear(secret);
        }
        close();
    }
    /** Without an answer. */
    private void hangUp(LocalSocket peer) {
        try {
            peer.shutdownOutput();
            peer.shutdownInput();
        } catch (IOException e) {
            // The client has left.
        }
        if (client == peer)
            close();
    }
    private void left(LocalSocket peer) {
        if (client == peer) {
            close();
            client = null;
        }
    }
    private void close() {
        pendingBiometric = null;
        if (prompt != null)
            prompt.cancel();
        prompt = null;
        if (card == null)
            return;
        field.getText().clear();
        View old = card;
        card = null;
        place.hide(old);
    }

    /** The session ended or the app closes. */
    void cancel() {
        if (done)
            return;
        done = true;
        file.delete();
        if (client != null)
            hangUp(client);
        close();
        // Closing alone does not wake a thread that waits in accept.
        if (server != null)
            try {
                Os.shutdown(bound.getFileDescriptor(), OsConstants.SHUT_RDWR);
            } catch (ErrnoException e) {
                // It was not waiting.
            }
        try {
            if (bound != null)
                bound.close();
        } catch (IOException e) {
            // Nothing to keep.
        }
    }
}
