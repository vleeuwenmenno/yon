package sh.yon.terminal;

import android.content.SharedPreferences;
import java.util.*;
import org.json.*;

/** Only locally saved records may refer to a key. Imported records require a fresh selection. */
final class Profiles {
    static final int LIMIT = 100;
    static final String DEVICE = "device_key";
    static final class Entry {
        final String name, host, user, port, key;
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
    Profiles(SharedPreferences prefs) {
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
            result.add(new Entry(name, o.getString("host"), o.getString("user"), o.getString("port"),
                local ? o.getString("key") : ""));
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
                if (local)
                    o.put("key", e.key);
                a.put(o);
            }
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
        return a.toString();
    }
    void save() {
        prefs.edit().putString("profiles", json(true)).apply();
    }
}
