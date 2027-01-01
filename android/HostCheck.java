package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.content.Context;
import android.graphics.Typeface;
import android.net.*;
import android.os.*;
import android.system.*;
import android.view.*;
import android.widget.*;
import com.termux.terminal.TerminalSession;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.*;
import org.json.*;

/**
 * The first-contact question of one client, answered on a card in that client's tab. The question
 * comes from the client over a private socket, never from the terminal, where any program can write.
 * Only the process of this tab may ask, once. The client goes on only after an explicit answer to
 * its own question, so anything that fails here means that it does not connect.
 */
final class HostCheck {
    private static final int MAX_QUESTION = 1024, ASK_MS = 5000;
    private static int made;

    interface Place {
        /** Put the card in place of the terminal. */
        void show(View card);
        /** Take it away again. */
        void hide(View card);
    }

    private final Context app;
    private final Place place;
    private final File file;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private TerminalSession session;
    private LocalSocket bound, client;
    private LocalServerSocket server;
    private View card;
    private volatile boolean done;

    HostCheck(Context app, String home, Place place) {
        this.app = app;
        this.place = place;
        file = new File(home, "host-check-" + made++);
        file.delete();
    }
    /** Without a listener behind it, the client still refuses a server it does not know. */
    String variable() {
        return "YON_HOST_CHECK=" + file;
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
        new Thread(this::listen, "HostCheck").start();
    }

    private void listen() {
        try {
            while (!done)
                try (LocalSocket peer = server.accept()) {
                    if (!ours(peer.getPeerCredentials()))
                        continue;
                    serve(peer);
                    break;
                }
        } catch (IOException | InterruptedException | ExecutionException | JSONException e) {
            // The client sees the end of the connection and stops.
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
        String[] question = question(line(in));
        peer.setSoTimeout(0);
        ui.post(() -> ask(peer, question));
        // Nothing more comes. This ends when the client leaves, answered or not.
        in.read();
    }
    private static String line(InputStream in) throws IOException {
        ByteArrayOutputStream line = new ByteArrayOutputStream();
        for (int c; (c = in.read()) != '\n';) {
            if (c < 0 || line.size() == MAX_QUESTION)
                throw new IOException();
            line.write(c);
        }
        return line.toString("UTF-8");
    }
    /** The number of the question, the server as the client knows it, and the key it showed. */
    static String[] question(String json) throws JSONException {
        JSONObject o = new JSONObject(json);
        String[] q = {o.getString("question"), o.getString("server"), o.getString("fingerprint")};
        if (!q[0].matches("[0-9a-f]{32}") || !q[1].matches("[\\x21-\\x7e]{1,300}")
            || !q[2].matches("SHA256:[A-Za-z0-9+/]{43}"))
            throw new JSONException("unexpected question");
        return q;
    }

    private void ask(LocalSocket peer, String[] question) {
        if (done || !session.isRunning())
            return;
        client = peer;
        Page page = new Page(app, null);
        LinearLayout box = card(page.body);
        int in = dp(box, 20);
        box.setPadding(in, in, in, in);
        strong(box, "Check this server", 20);
        gap(box, 4);
        text(box, "yon has no key for it yet.", 14, MUTED);
        gap(box, 16);
        fact(box, "Server", question[1]);
        fact(box, "Key fingerprint", question[2]);
        fact(box, "Compare it with this on the server", "ssh-keygen -lf /etc/yon/host_key.pub");
        text(box, "Continue only if the fingerprint matches the one shown on the server.", 14, WARN);
        gap(box, 16);
        // Another app drawn over this one must not get the tap.
        button(box, "Trust and connect", true, () -> answer(question[0], true)).setFilterTouchesWhenObscured(true);
        gap(box, 10);
        button(box, "Do not connect", false, () -> answer(question[0], false));
        card = page;
        place.show(page);
    }
    private static void fact(LinearLayout box, String label, String value) {
        text(box, label, 13, MUTED);
        TextView t = text(box, value, 15, LIGHT);
        t.setTypeface(Typeface.MONOSPACE);
        // This also takes the focus, so Enter typed for the terminal does not land on a button.
        t.setTextIsSelectable(true);
        gap(box, 12);
    }
    private void answer(String question, boolean trust) {
        if (done || card == null)
            return;
        try {
            client.getOutputStream().write(
                (question + (trust ? " trust" : " refuse")).getBytes(StandardCharsets.US_ASCII));
            client.shutdownOutput();
        } catch (IOException e) {
            // The client got no whole answer, so it does not connect.
        }
        cancel();
    }

    /** No answer. Also cleans up after one, and when the session ends. */
    void cancel() {
        if (done)
            return;
        done = true;
        file.delete();
        if (card != null)
            place.hide(card);
        card = null;
        // Closing alone does not wake a thread that waits in accept.
        if (server != null)
            try {
                Os.shutdown(bound.getFileDescriptor(), OsConstants.SHUT_RDWR);
            } catch (ErrnoException e) {
                // It was not waiting.
            }
        try {
            if (client != null)
                client.shutdownInput();
        } catch (IOException e) {
            // The client has left.
        }
        try {
            if (bound != null)
                bound.close();
        } catch (IOException e) {
            // Nothing to keep.
        }
    }
}
