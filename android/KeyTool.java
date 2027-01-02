package sh.yon.terminal;

import java.io.*;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.TimeUnit;
import org.json.*;

/** Runs the client on one key file. Passphrases go through a pipe and every copy made here is cleared. */
final class KeyTool {
    private static final int LIMIT_S = 60;
    private static final String FAILED = "Could not open the key. Nothing was changed.";
    final String executable, home;

    static final class Result {
        final byte[] output;
        /** What to tell the user, or null after success. */
        final String error;
        private Result(byte[] output, String error) {
            this.output = output;
            this.error = error;
        }
    }

    KeyTool(String executable, String home) {
        this.executable = executable;
        this.home = home;
    }

    /** Whether the key file has a passphrase, or null when that is not known. */
    Boolean encrypted(String id) {
        Result result = protection(id, "protection", null, null);
        try {
            return result.error != null
                ? null
                : (Boolean) new JSONObject(new String(result.output, StandardCharsets.UTF_8)).getBoolean("encrypted");
        } catch (JSONException e) {
            return null;
        }
    }
    Result verify(String id, byte[] current) {
        return protection(id, "verifykey", current, null);
    }
    /** Replace the passphrase. An empty current one means there is none, an empty new one removes it. */
    Result protect(String id, byte[] current, byte[] next) {
        return protection(id, "protect", current, next);
    }
    private Result protection(String id, String op, byte[] current, byte[] next) {
        return run(request(op, current, next), "--key-protection", id);
    }

    /** Clears the input. */
    Result run(byte[] input, String... arguments) {
        java.lang.Process process = null;
        try {
            String[] command = new String[arguments.length + 1];
            command[0] = executable;
            System.arraycopy(arguments, 0, command, 1, arguments.length);
            ProcessBuilder builder = new ProcessBuilder(command);
            builder.environment().put("HOME", home);
            process = builder.start();
            try (OutputStream in = process.getOutputStream()) {
                in.write(input);
            } catch (IOException e) {
                // It stopped before reading everything. Its own error says more.
            }
            // Both outputs are far smaller than a pipe holds.
            if (!process.waitFor(LIMIT_S, TimeUnit.SECONDS))
                return new Result(null, "This took too long. Check the key protection before trying again.");
            if (process.exitValue() == 0)
                return new Result(read(process.getInputStream()), null);
            String why = new String(read(process.getErrorStream()), StandardCharsets.UTF_8).trim();
            if (why.startsWith("yon: "))
                why = why.substring(5);
            return new Result(null, why.isEmpty() || why.length() > 300 ? FAILED : why);
        } catch (IOException | InterruptedException e) {
            return new Result(null, FAILED);
        } finally {
            Arrays.fill(input, (byte) 0);
            if (process != null)
                process.destroyForcibly();
        }
    }
    private static byte[] read(InputStream from) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[4096];
        for (int n; (n = from.read(buffer)) != -1;) out.write(buffer, 0, n);
        return out.toByteArray();
    }

    /** Written by hand because a JSONObject needs strings, which cannot be cleared. */
    static byte[] request(String op, byte[] current, byte[] next) {
        int room = 64 + 6 * ((current == null ? 0 : current.length) + (next == null ? 0 : next.length));
        ByteBuffer out = ByteBuffer.allocate(room);
        out.put(("{\"op\":\"" + op + "\"").getBytes(StandardCharsets.US_ASCII));
        member(out, "current", current);
        member(out, "new", next);
        out.put((byte) '}');
        byte[] json = Arrays.copyOf(out.array(), out.position());
        Arrays.fill(out.array(), (byte) 0);
        return json;
    }
    private static void member(ByteBuffer out, String name, byte[] value) {
        if (value == null)
            return;
        out.put((",\"" + name + "\":\"").getBytes(StandardCharsets.US_ASCII));
        for (byte b : value)
            if (b >= 0 && b < 0x20 || b == '"' || b == '\\') {
                out.put((byte) '\\').put((byte) 'u').put((byte) '0').put((byte) '0');
                out.put((byte) Character.forDigit(b >> 4, 16)).put((byte) Character.forDigit(b & 15, 16));
            } else
                out.put(b);
        out.put((byte) '"');
    }
}
