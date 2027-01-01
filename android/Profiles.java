package sh.yon.terminal;

import android.content.SharedPreferences;
import java.util.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import org.json.*;

/** Only locally saved records may refer to a key. Imported records require a fresh selection. */
final class Profiles {
    static final int LIMIT = 100;
    static final String DEVICE = "device_key";
    static final class Entry {
        final String name, host, user, port, key;
        boolean archived;
        final List<Tunnel> tunnels = new ArrayList<>();
        void putTunnel(Tunnel old, Tunnel tunnel) {
            if (old == null && tunnels.size() >= Tunnel.LIMIT)
                throw new IllegalArgumentException("Up to 16 tunnels per profile");
            for (Tunnel t : tunnels)
                if (t != old && t.rule().equals(tunnel.rule()))
                    throw new IllegalArgumentException("This tunnel is already saved");
            if (old == null)
                tunnels.add(tunnel);
            else
                tunnels.set(tunnels.indexOf(old), tunnel);
        }
        Entry(String name, String host, String user, String port, String key) {
            if (!host.matches("[a-zA-Z0-9:][a-zA-Z0-9.:%_-]{0,252}"))
                throw new IllegalArgumentException("Enter a host without a port");
            if (!port.matches("[0-9]{1,5}") || Integer.parseInt(port) < 1 || Integer.parseInt(port) > 65535)
                throw new IllegalArgumentException("Port must be 1 to 65535");
            if (user.isEmpty() || user.length() > 128 || name.length() > 80
                || (name + user).matches("(?s).*[\\p{Cc}\\p{Cf}].*"))
                throw new IllegalArgumentException("Check the username and profile name");
            this.name = name;
            this.host = host;
            this.user = user;
            this.port = port;
            this.key = key;
        }
        String title() {
            return name.isEmpty() ? user + "@" + host : name;
        }
    }
    final ArrayList<Entry> entries = new ArrayList<>();
    private final SharedPreferences prefs;
    private final File aliases;
    Profiles(SharedPreferences prefs, String home) {
        aliases = new File(home, "profiles.json");
        this.prefs = prefs;
        try {
            entries.addAll(parse(prefs.getString("profiles", "[]"), true));
        } catch (JSONException | IllegalArgumentException e) {
            throw new IllegalStateException(e);
        }
    }
    static List<Entry> parse(String json, boolean local) throws JSONException {
        JSONArray array = new JSONArray(json);
        if (array.length() > LIMIT)
            throw new JSONException("Too many profiles");
        List<Entry> result = new ArrayList<>();
        for (int i = 0; i < array.length(); i++) {
            JSONObject o = array.getJSONObject(i);
            String name = o.getString("name").trim();
            if (name.isEmpty())
                throw new JSONException("Missing name");
            Entry e = new Entry(name, o.getString("host"), o.getString("user"), o.getString("port"),
                local ? o.getString("key") : "");
            e.archived = o.optBoolean("archived", false);
            if (o.has("tunnels")) {
                JSONArray tunnels = o.getJSONArray("tunnels");
                for (int j = 0; j < tunnels.length(); j++)
                    e.putTunnel(null, new Tunnel(tunnels.getJSONObject(j)));
            }
            result.add(e);
        }
        return result;
    }
    String json(boolean local) {
        JSONArray a = new JSONArray();
        try {
            for (Entry e : entries) {
                JSONObject o = new JSONObject()
                                   .put("name", e.name)
                                   .put("host", e.host)
                                   .put("user", e.user)
                                   .put("port", e.port);
                if (!e.tunnels.isEmpty()) {
                    JSONArray tunnels = new JSONArray();
                    for (Tunnel t : e.tunnels) tunnels.put(t.json());
                    o.put("tunnels", tunnels);
                }
                if (e.archived)
                    o.put("archived", true);
                if (local)
                    o.put("key", e.key);
                a.put(o);
            }
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
        return a.toString();
    }
    Entry duplicate(Entry source) {
        Set<String> names = new HashSet<>();
        for (Entry e : entries) names.add(e.name);
        for (int n = 1;; n++) {
            String suffix = n == 1 ? " (copy)" : " (copy " + n + ")";
            int end = Math.min(source.name.length(), 80 - suffix.length());
            if (Character.isHighSurrogate(source.name.charAt(end - 1)))
                end--;
            String name = source.name.substring(0, end) + suffix;
            if (!names.contains(name)) {
                Entry copy = new Entry(name, source.host, source.user, source.port, source.key);
                copy.tunnels.addAll(source.tunnels);
                return copy;
            }
        }
    }
    void save() {
        prefs.edit().putString("profiles", json(true)).apply();
        syncShell();
    }

    // Already open tabs read a complete snapshot on every invocation of yon.
    boolean syncShell() {
        File temp = new File(aliases.getParentFile(), "profiles.new");
        try {
            try (FileOutputStream out = new FileOutputStream(temp)) {
                out.write(json(true).getBytes(StandardCharsets.UTF_8));
            }
            if (temp.renameTo(aliases))
                return true;
        } catch (IOException ignored) {
            // Do not continue using stale destinations after an edit.
        }
        aliases.delete();
        return false;
    }
}
