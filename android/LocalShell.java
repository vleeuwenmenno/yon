package sh.yon.terminal;

import android.app.ActivityManager;
import android.content.Context;
import android.net.*;
import android.os.Build;
import android.os.SystemClock;
import com.termux.terminal.TerminalSession;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.UUID;

/** The local command interpreter can request a new tab over its own private socket.
 * Screen contents and downloaded data can never trigger a connection. */
final class LocalShell {
    private final MainActivity app;
    private final File path;
    private LocalSocket bound;
    private LocalServerSocket server;
    private volatile boolean closed;

    LocalShell(MainActivity app, String home) throws IOException {
        this.app = app;
        File dir = new File(home,"console");
        if (!dir.mkdir() && !dir.isDirectory()) throw new IOException();
        path = new File(home,"local-" + UUID.randomUUID().toString().substring(0,12));
        try {
            bound = new LocalSocket();
            bound.bind(new LocalSocketAddress(path.getPath(), LocalSocketAddress.Namespace.FILESYSTEM));
            server = new LocalServerSocket(bound.getFileDescriptor());
        } catch (IOException e) {
            close();
            throw e;
        }
    }

    String[] environment(String home) {
        ActivityManager.MemoryInfo info = new ActivityManager.MemoryInfo();
        app.getSystemService(ActivityManager.class).getMemoryInfo(info);
        String device = "  OS         Android " + Build.VERSION.RELEASE
            + "\n  Device     " + Build.MODEL
            + "\n  CPU        " + Build.SUPPORTED_ABIS[0] + " · " + Runtime.getRuntime().availableProcessors() + " cores"
            + "\n  Memory     " + (info.totalMem >> 20) + " MiB"
            + "\n  Storage    " + (path.getParentFile().getUsableSpace() >> 30) + " GiB free"
            + "\n  Uptime     " + SystemClock.elapsedRealtime()/60000 + " min";
        return new String[] {"HOME=" + home + "/console", "TERM=xterm-256color", "LANG=C.UTF-8",
            "YON_PROFILES=" + home + "/profiles.json", "YON_LOCAL=" + path, "YON_DEVICE=" + device};
    }

    void start(TerminalSession session) {
        new Thread(() -> {
            try {
                while (!closed) {
                    try (LocalSocket peer = server.accept()) {
                        Credentials cred = peer.getPeerCredentials();
                        if (cred.getUid() != android.os.Process.myUid()) continue;
                        peer.setSoTimeout(2000);
                        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
                        int c;
                        while (bytes.size() <= 512 && (c = peer.getInputStream().read()) >= 0) bytes.write(c);
                        if (bytes.size() > 512) continue;
                        String name = bytes.toString(StandardCharsets.UTF_8.name());
                        app.runOnUiThread(() -> {
                            if (!closed && session.isRunning() && cred.getPid() == session.getPid())
                                app.localConnect(session, name);
                        });
                    } catch (java.net.SocketTimeoutException ignored) {}
                }
            } catch (IOException ignored) {
                // Closing the tab ends accept().
            }
        }, "LocalShell").start();
    }

    void close() {
        if (closed) return;
        closed = true;
        if (server != null) {
            try {
                android.system.Os.shutdown(bound.getFileDescriptor(), android.system.OsConstants.SHUT_RDWR);
            } catch (android.system.ErrnoException ignored) {}
        }
        try { if (bound != null) bound.close(); } catch (IOException ignored) {}
        try { if (server != null) server.close(); } catch (IOException ignored) {}
        path.delete();
    }
}
