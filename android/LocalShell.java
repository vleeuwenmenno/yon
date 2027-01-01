package sh.yon.terminal;

import android.content.Context;
import android.system.ErrnoException;
import android.system.Os;
import java.io.*;

/** The shell works in its own directory, with commands pointing to the signed APK binaries. */
final class LocalShell {
    private LocalShell() {}

    // A shell waiting on a foreground job defers its TERM trap. Release that job first.
    static void stopForeground(int pid) {
        try (BufferedReader stat = new BufferedReader(new FileReader("/proc/" + pid + "/stat"))) {
            String line = stat.readLine();
            if (line == null) return;
            // Fields after the parenthesized name start at state, then ppid, pgrp, sid, tty, tpgid.
            String[] fields = line.substring(line.lastIndexOf(')') + 2).split(" ");
            int group = Integer.parseInt(fields[5]);
            if (Integer.parseInt(fields[3]) == pid && group > 1 && group != pid)
                Os.kill(-group, android.system.OsConstants.SIGHUP);
        } catch (IOException | ErrnoException | IndexOutOfBoundsException | NumberFormatException ignored) {
            // The session or foreground job may already have exited.
        }
    }

    static String[] prepare(Context app, String home) throws IOException {
        File bin = new File(home, "bin");
        File work = new File(home, "work");
        if ((!bin.mkdirs() && !bin.isDirectory()) || (!work.mkdirs() && !work.isDirectory()))
            throw new IOException("Cannot create shell directories");
        for (String name : new String[] {"yon", "dig"}) {
            File command = new File(bin, name);
            String executable = app.getApplicationInfo().nativeLibraryDir + "/lib" + name + ".so";
            try {
                File next = new File(bin, name + ".new");
                next.delete();
                Os.symlink(executable, next.getPath());
                Os.rename(next.getPath(), command.getPath());
            } catch (ErrnoException e) {
                throw new IOException(e);
            }
        }
        File rc = new File(home, "shell.rc");
        try (InputStream input = app.getAssets().open("shell.rc");
             FileOutputStream out = new FileOutputStream(rc)) {
            byte[] buf = new byte[4096];
            for (int n; (n = input.read(buf)) != -1;) out.write(buf, 0, n);
        }
        return new String[] {"HOME=" + work, "SHELL=/system/bin/sh", "USER=android",
            "PATH=" + bin + ":/system/bin", "ENV=" + rc, "TERM=xterm-256color", "LANG=C.UTF-8",
            "TMPDIR=" + app.getCacheDir(), "XDG_RUNTIME_DIR=" + home, "XDG_CONFIG_HOME=" + home + "/.config",
            "XDG_STATE_HOME=" + home + "/.local/state", "YON_PROFILES=" + home + "/profiles.json"};
    }
}
