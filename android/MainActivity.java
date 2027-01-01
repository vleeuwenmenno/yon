package sh.yon.terminal;

import static sh.yon.terminal.Profiles.*;

import android.app.*;
import android.content.*;
import android.content.res.ColorStateList;
import android.graphics.*;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.*;
import android.text.InputType;
import android.view.*;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import com.termux.terminal.*;
import com.termux.view.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.TimeUnit;

/** Each live tab owns a yon process and a private PTY. */
public final class MainActivity extends Activity implements TerminalViewClient, TerminalSessionClient {
    private static final int BG = 0xff121119, CARD = 0xff201e2b, LIGHT = 0xfff6f5ff, MUTED = 0xffb7b2c9,
                             ACCENT = 0xffbfa5ff;
    private LinearLayout root;
    private SharedPreferences prefs;
    private String executable, home, publicKey;
    private TerminalSession session;
    private TerminalView terminal;
    private TextView copy, connect, keyLabel;
    private CursorPad cursor;
    private TerminalDeck deck;

    private final class Tab {
        final String title, key;
        final LinearLayout page = column();
        final TerminalView view = new TerminalView(MainActivity.this, null);
        TerminalSession process;
        TerminalDeck tools;
        CursorPad pad;
        boolean closing;
        final Entry entry;
        final Tunnel tunnel;
        TextView browser;
        Tab(Entry e, Tunnel tunnel) {
            entry = e;
            this.tunnel = tunnel;
            title = tunnel == null ? e.title() : ":" + tunnel.local + " · " + e.title();
            key = e.key;
        }
    }
    private final ArrayList<Tab> tabs = new ArrayList<>();
    private Tab active;
    private LinearLayout header;
    private FrameLayout content;
    private ScrollView scroll;
    private Profiles profiles;
    private Entry editing;
    private EditText name, host, user, port;
    private TextView identity, remove;
    private String selected = DEVICE;
    private LinearLayout list;

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        prefs = getPreferences(MODE_PRIVATE);
        executable = getApplicationInfo().nativeLibraryDir + "/libyon.so";
        home = getNoBackupFilesDir().getAbsolutePath();
        root = column();
        root.setBackgroundColor(BG);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets i = insets.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                v.setPadding(i.left, i.top, i.right, i.bottom);
                return insets;
            });
        }
        setContentView(root);
        header = row(root);
        content = new FrameLayout(this);
        root.addView(content, new LinearLayout.LayoutParams(-1, 0, 1));
        profiles = new Profiles(prefs);
        form();
        select(null);
        new Thread(this::loadKey).start();
    }

    private void loadKey() {
        try {
            ProcessBuilder builder = new ProcessBuilder(executable, "--device-key");
            builder.environment().put("HOME", home);
            java.lang.Process process = builder.start();
            if (!process.waitFor(10, TimeUnit.SECONDS)) {
                process.destroyForcibly();
                throw new IOException("Timeout");
            }
            String key = new BufferedReader(new InputStreamReader(process.getInputStream())).readLine();
            if (process.exitValue() != 0 || key == null || !key.startsWith("ssh-ed25519 "))
                throw new IOException();
            runOnUiThread(() -> {
                publicKey = key;
                keyLabel.setText(key);
                copy.setEnabled(true);
                connect.setEnabled(true);
            });
        } catch (Exception e) {
            runOnUiThread(() -> keyLabel.setText("Could not open the device key. Restart yon to try again."));
        }
    }

    private int dp(float n) {
        return Math.round(n * getResources().getDisplayMetrics().density);
    }
    private LinearLayout column() {
        LinearLayout l = new LinearLayout(this);
        l.setOrientation(LinearLayout.VERTICAL);
        return l;
    }
    private LinearLayout row(LinearLayout parent) {
        LinearLayout l = new LinearLayout(this);
        l.setGravity(Gravity.CENTER_VERTICAL);
        parent.addView(l, -1, -2);
        return l;
    }
    private void gap(LinearLayout parent, int size) {
        parent.addView(new Space(this), dp(size), dp(size));
    }
    private void panel(View v, int color, int radius) {
        GradientDrawable shape = new GradientDrawable();
        shape.setCornerRadius(dp(radius));
        shape.setColor(color);
        if (v instanceof EditText) {
            shape.setStroke(dp(1),
                new ColorStateList(
                    new int[][] {{android.R.attr.state_focused}, {}}, new int[] {ACCENT, CARD}));
            v.setBackground(shape);
        } else {
            v.setBackground(new RippleDrawable(ColorStateList.valueOf(0x33ffffff), shape, null));
        }
    }
    private TextView label(LinearLayout parent, String value, int size, int color) {
        TextView t = new TextView(this);
        t.setText(value);
        t.setTextSize(size);
        t.setTextColor(color);
        parent.addView(t);
        return t;
    }
    private TextView action(LinearLayout parent, String text, View.OnClickListener click) {
        TextView v = label(parent, text, 15, ACCENT);
        v.setGravity(Gravity.CENTER);
        v.setTypeface(Typeface.DEFAULT_BOLD);
        v.setMinHeight(dp(48));
        v.setPadding(dp(6), 0, dp(6), 0);
        v.setOnClickListener(click);
        v.setFocusable(true);
        v.setLayoutParams(parent.getOrientation() == LinearLayout.HORIZONTAL
                ? new LinearLayout.LayoutParams(0, dp(48), 1)
                : new LinearLayout.LayoutParams(-1, dp(52)));
        panel(v, CARD, 12);
        return v;
    }
    private EditText field(LinearLayout parent, String name, String hint, String initial) {
        label(parent, name, 14, MUTED);
        gap(parent, 6);
        EditText e = new EditText(this);
        e.setSingleLine();
        e.setInputType(name.equals("Port")
                ? InputType.TYPE_CLASS_NUMBER
                : InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        e.setTextSize(16);
        e.setHint(hint);
        e.setText(prefs.getString(name, initial));
        e.setHintTextColor(0xff898399);
        e.setTextColor(LIGHT);
        e.setContentDescription(name);
        panel(e, CARD, 12);
        e.setPadding(dp(14), 0, dp(14), 0);
        parent.addView(e, -1, dp(54));
        return e;
    }
    private void form() {
        scroll = new ScrollView(this);
        content.addView(scroll, -1, -1);
        LinearLayout body = column();
        body.setPadding(dp(24), dp(26), dp(24), dp(24));
        scroll.addView(body);
        TextView brand = label(body, ">_  yon", 23, ACCENT);
        brand.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        gap(body, 16);
        LinearLayout heading = row(body);
        label(heading, "Profiles", 20, LIGHT).setLayoutParams(new LinearLayout.LayoutParams(0, -2, 1));
        action(heading, "Import", v -> pick(IMPORT));
        gap(heading, 6);
        action(heading, "Export", v -> pick(EXPORT));
        list = column();
        body.addView(list, -1, -2);
        refresh();
        gap(body, 16);
        name = field(body, "Profile name", "Optional for quick connect", "");
        gap(body, 12);
        host = field(body, "Host", "Hostname or IP address", "");
        gap(body, 16);
        LinearLayout pair = row(body);
        LinearLayout left = column(), right = column();
        pair.addView(left, new LinearLayout.LayoutParams(0, -2, 2));
        gap(pair, 12);
        pair.addView(right, new LinearLayout.LayoutParams(0, -2, 1));
        user = field(left, "User", "Username", "");
        port = field(right, "Port", "444", "444");
        gap(body, 12);
        LinearLayout keys = row(body);
        identity = action(keys, "Device key ▾", v -> chooseKey());
        identity.setSingleLine();
        selectKey(prefs.getString("lastIdentity", DEVICE));
        gap(keys, 6);
        action(keys, "Import key",
            v
            -> new AlertDialog.Builder(this)
                .setTitle("Import OpenSSH Ed25519 key?")
                .setMessage("yon keeps a private copy on this phone. A key without a passphrase remains "
                    + "unencrypted. Use only a trusted file.")
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Choose file", (d, w) -> pick(KEY))
                .show());
        gap(body, 12);
        LinearLayout actions = row(body);
        action(actions, "Save", v -> submit(true));
        gap(actions, 6);
        action(actions, "New", v -> edit(null));
        gap(actions, 6);
        remove = action(actions, "Delete", v -> deleteProfile());
        remove.setEnabled(false);
        gap(body, 12);
        connect = action(body, "Connect", v -> submit(false));
        connect.setTextColor(BG);
        panel(connect, ACCENT, 14);
        connect.setEnabled(publicKey != null);
        gap(body, 8);
        action(body, "Open tunnel", v -> {
            try {
                askTunnel(new Entry(name.getText().toString().trim(), host.getText().toString().trim(),
                    user.getText().toString().trim(), port.getText().toString().trim(), selected));
            } catch (IllegalArgumentException ex) {
                message(ex.getMessage());
            }
        });
        gap(body, 32);
        label(body, "Device key", 18, LIGHT).setTypeface(Typeface.DEFAULT_BOLD);
        gap(body, 8);
        label(body, "Add this public key to ~/.ssh/authorized_keys on the server before connecting.", 14,
            MUTED);
        gap(body, 14);
        keyLabel = label(body, publicKey == null ? "Opening key…" : publicKey, 13, LIGHT);
        keyLabel.setTypeface(Typeface.MONOSPACE);
        keyLabel.setTextIsSelectable(true);
        gap(body, 12);
        copy = action(body, "Copy public key", v -> {
            getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText("yon public key", publicKey));
            copy.setText("Copied");
            v.postDelayed(() -> copy.setText("Copy public key"), 1800);
        });
        copy.setEnabled(publicKey != null);
    }

    private static final int IMPORT = 1, EXPORT = 2, KEY = 3;
    private void message(String text) {
        Toast.makeText(this, text, Toast.LENGTH_LONG).show();
    }
    private void refresh() {
        list.removeAllViews();
        for (Entry e : profiles.entries) {
            gap(list, 6);
            LinearLayout line = row(list);
            TextView t = action(line, e.name + "\n" + e.user + "@" + e.host + " · " + e.port, v -> edit(e));
            t.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
            t.setTextSize(13);
            t.setMaxLines(2);
            t.setEllipsize(android.text.TextUtils.TruncateAt.END);
            gap(line, 5);
            button(line, "›", "Connect to " + e.name, v -> {
                if (!available(e.key)) {
                    edit(e);
                    chooseKey();
                } else
                    open(e);
            });
        }
    }
    private void edit(Entry e) {
        editing = e;
        remove.setEnabled(e != null);
        name.setText(e == null ? "" : e.name);
        host.setText(e == null ? "" : e.host);
        user.setText(e == null ? "" : e.user);
        port.setText(e == null ? "444" : e.port);
        selectKey(e == null ? DEVICE : e.key);
        scroll.post(() -> scroll.smoothScrollTo(0, Math.max(0, name.getTop() - dp(48))));
    }
    private boolean available(String id) {
        return DEVICE.equals(id)
            ? publicKey != null
            : id.matches("identity-[a-f0-9-]{36}") && prefs.contains(id) && new File(home, id).isFile();
    }
    private void selectKey(String id) {
        selected = id;
        identity.setText(DEVICE.equals(id) ? "Device key ▾"
                : available(id)            ? prefs.getString(id, "").substring(0, 16) + "… ▾"
                                           : "Choose key ▾");
    }
    private void submit(boolean save) {
        try {
            Entry e = new Entry(name.getText().toString().trim(), host.getText().toString().trim(),
                user.getText().toString().trim(), port.getText().toString().trim(), selected);
            if (!available(selected)) {
                chooseKey();
                return;
            }
            if (save) {
                if (e.name.isEmpty()) {
                    name.setError("Name this profile");
                    return;
                }
                if (editing == null) {
                    if (profiles.entries.size() >= LIMIT) {
                        message("Profile limit reached");
                        return;
                    }
                    profiles.entries.add(e);
                } else
                    profiles.entries.set(profiles.entries.indexOf(editing), e);
                editing = e;
                remove.setEnabled(true);
                profiles.save();
                refresh();
                scroll.smoothScrollTo(0, 0);
                message("Saved " + e.name);
            } else {
                prefs.edit()
                    .putString("Host", e.host)
                    .putString("User", e.user)
                    .putString("Port", e.port)
                    .putString("lastIdentity", selected)
                    .apply();
                open(e);
            }
        } catch (IllegalArgumentException ex) {
            message(ex.getMessage());
        }
    }
    private void deleteProfile() {
        if (editing == null)
            return;
        new AlertDialog.Builder(this)
            .setTitle("Delete " + editing.name + "?")
            .setMessage("Keys and running tabs are kept.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Delete",
                (d, w) -> {
                    profiles.entries.remove(editing);
                    profiles.save();
                    refresh();
                    edit(null);
                })
            .show();
    }
    private void chooseKey() {
        ArrayList<String> ids = new ArrayList<>(), labels = new ArrayList<>();
        ids.add(DEVICE);
        labels.add("Device key");
        for (String id : prefs.getAll().keySet())
            if (id.startsWith("identity-") && available(id)) {
                ids.add(id);
                labels.add(prefs.getString(id, ""));
            }
        AlertDialog.Builder b = new AlertDialog.Builder(this)
                                    .setTitle("Sign in with")
                                    .setItems(labels.toArray(new String[0]), (d, i) -> selectKey(ids.get(i)));
        if (ids.size() > 1)
            b.setNeutralButton("Remove key", (d, w) -> {
                labels.remove(0);
                new AlertDialog.Builder(this)
                    .setTitle("Remove imported key")
                    .setItems(labels.toArray(new String[0]),
                        (dialog, i) -> {
                            String id = ids.get(i + 1);
                            for (Tab t : tabs)
                                if (t.key.equals(id)) {
                                    message("Close tabs using this key first");
                                    return;
                                }
                            new AlertDialog.Builder(this)
                                .setTitle("Remove this copy?")
                                .setMessage(labels.get(i) + "\nProfiles using it will need a new key.")
                                .setNegativeButton("Cancel", null)
                                .setPositiveButton("Remove",
                                    (a, j) -> {
                                        if (!new File(home, id).delete()) {
                                            message("Could not remove key");
                                            return;
                                        }
                                        prefs.edit().remove(id).apply();
                                        if (selected.equals(id))
                                            selectKey("");
                                    })
                                .show();
                        })
                    .show();
            });
        b.show();
    }
    private void pick(int request) {
        Intent i =
            new Intent(request == EXPORT ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT);
        i.addCategory(Intent.CATEGORY_OPENABLE);
        i.setType(request == EXPORT ? "application/json" : "*/*");
        if (request == EXPORT)
            i.putExtra(Intent.EXTRA_TITLE, "yon-profiles.json");
        startActivityForResult(i, request);
    }
    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (result != RESULT_OK || data == null || data.getData() == null)
            return;
        Uri uri = data.getData();
        if (!"content".equals(uri.getScheme()))
            return;
        String json = request == EXPORT ? profiles.json(false) : null;
        new Thread(() -> {
            try {
                if (request == EXPORT) {
                    try (OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
                        out.write(json.getBytes(StandardCharsets.UTF_8));
                    }
                    runOnUiThread(() -> message("Profiles exported without keys"));
                    return;
                }
                try (InputStream in = getContentResolver().openInputStream(uri)) {
                    if (request == KEY) {
                        importKey(in);
                        return;
                    }
                    ByteArrayOutputStream bytes = new ByteArrayOutputStream();
                    transfer(in, bytes, 256 * 1024);
                    List<Entry> items = Profiles.parse(bytes.toString("UTF-8"), false);
                    runOnUiThread(() -> confirmImport(items));
                }
            } catch (Exception e) {
                runOnUiThread(()
                                  -> message(request == KEY   ? "Choose a valid OpenSSH Ed25519 private key"
                                          : request == EXPORT ? "Could not write profiles"
                                                              : "Could not read yon profiles"));
            }
        }).start();
    }
    private void transfer(InputStream in, OutputStream out, int limit) throws IOException {
        byte[] buffer = new byte[4096];
        try {
            for (int n; (n = in.read(buffer)) != -1;) {
                if ((limit -= n) < 0)
                    throw new IOException();
                out.write(buffer, 0, n);
            }
        } finally {
            java.util.Arrays.fill(buffer, (byte) 0);
        }
    }
    private void importKey(InputStream in) throws Exception {
        String id = "identity-" + java.util.UUID.randomUUID();
        File file = new File(home, id);
        boolean saved = false;
        try {
            try (FileOutputStream out = new FileOutputStream(file)) {
                android.system.Os.fchmod(out.getFD(), 0600);
                transfer(in, out, 65536);
            }
            java.lang.Process proc = new ProcessBuilder(executable, "--inspect-key", file.getPath()).start();
            if (!proc.waitFor(10, TimeUnit.SECONDS)) {
                proc.destroyForcibly();
                throw new IOException();
            }
            String fingerprint;
            try (BufferedReader r = new BufferedReader(new InputStreamReader(proc.getInputStream()))) {
                fingerprint = r.readLine();
            }
            if (proc.exitValue() != 0 || fingerprint == null || !fingerprint.startsWith("SHA256:"))
                throw new IOException();
            saved = prefs.edit().putString(id, fingerprint).commit();
            if (!saved)
                throw new IOException();
            runOnUiThread(() -> {
                selectKey(id);
                message("Key imported. Save to remember it for this profile.");
            });
        } finally {
            if (!saved)
                file.delete();
        }
    }
    private void confirmImport(List<Entry> items) {
        if (items.isEmpty() || items.size() + profiles.entries.size() > LIMIT) {
            message("No profiles or too many (100 maximum)");
            return;
        }
        StringBuilder text = new StringBuilder("Review destinations. Choose a key before connecting.\n");
        for (Entry e : items)
            text.append("\n")
                .append(e.name)
                .append(" · ")
                .append(e.user)
                .append("@")
                .append(e.host)
                .append(" · ")
                .append(e.port);
        new AlertDialog.Builder(this)
            .setTitle("Add " + items.size() + " profiles?")
            .setMessage(text)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Add",
                (d, w) -> {
                    profiles.entries.addAll(items);
                    profiles.save();
                    refresh();
                    scroll.smoothScrollTo(0, 0);
                })
            .show();
    }
    private void button(LinearLayout row, String text, String hint, View.OnClickListener click) {
        TextView t = action(row, text, click);
        t.setContentDescription(hint);
        t.setTextSize(20);
        t.setLayoutParams(new LinearLayout.LayoutParams(dp(40), dp(40)));
    }
    private void bar() {
        header.removeAllViews();
        if (tabs.isEmpty())
            return;
        HorizontalScrollView strip = new HorizontalScrollView(this);
        header.addView(strip, new LinearLayout.LayoutParams(0, dp(44), 1));
        LinearLayout items = new LinearLayout(this);
        strip.addView(items);
        for (Tab tab : tabs) {
            LinearLayout chip = row(items);
            chip.setLayoutParams(new LinearLayout.LayoutParams(-2, dp(42)));
            panel(chip, tab == active ? 0xff393149 : BG, 12);
            TextView title = label(chip, (tab.process.isRunning() ? "" : "Ended · ") + tab.title, 13,
                tab == active ? LIGHT : MUTED);
            title.setSingleLine();
            title.setMaxWidth(dp(156));
            title.setEllipsize(android.text.TextUtils.TruncateAt.END);
            title.setPadding(dp(10), 0, dp(6), 0);
            title.setMinHeight(dp(42));
            title.setGravity(Gravity.CENTER_VERTICAL);
            title.setOnClickListener(v -> select(tab));
            button(chip, "×", "Close " + tab.title, v -> closeTab(tab));
            if (tab == active)
                strip.post(() -> strip.scrollTo(Math.max(0, chip.getRight() - strip.getWidth()), 0));
        }
        if (active != null)
            button(header, "−", "Minimize session", v -> select(null));
        button(header, "+", "New connection", v -> {
            select(null);
            edit(null);
        });
    }
    private void select(Tab tab) {
        if (cursor != null)
            cursor.stop();
        active = tab;
        session = tab == null ? null : tab.process;
        terminal = tab == null ? null : tab.view;
        cursor = tab == null ? null : tab.pad;
        deck = tab == null ? null : tab.tools;
        for (Tab t : tabs) t.page.setVisibility(t == tab ? View.VISIBLE : View.GONE);
        scroll.setVisibility(tab == null ? View.VISIBLE : View.GONE);
        bar();
        if (tab != null && session.isRunning()) {
            terminal.requestFocus();
            terminal.post(() -> {
                if (active == tab)
                    keyboard();
            });
        } else
            getSystemService(InputMethodManager.class).hideSoftInputFromWindow(root.getWindowToken(), 0);
    }
    void startTunnel() {
        if (active != null && active.process.isRunning())
            askTunnel(active.entry);
    }
    private void askTunnel(Entry entry) {
        if (!available(entry.key)) {
            message("Choose a key first");
            return;
        }
        Tunnel.ask(this, entry, tunnel -> open(entry, tunnel));
    }
    private void open(Entry e) {
        open(e, null);
    }
    private void open(Entry e, Tunnel tunnel) {
        if (tabs.size() >= 8) {
            message("Close a tab first (8 maximum)");
            return;
        }
        if (tunnel != null)
            for (Tab t : tabs)
                if (t.tunnel != null && t.tunnel.local == tunnel.local && t.process.isRunning()) {
                    message("Phone port " + tunnel.local + " already has a tunnel");
                    select(t);
                    return;
                }
        Tab tab = new Tab(e, tunnel);
        LinearLayout page = tab.page;
        content.addView(page, -1, -1);
        TerminalView terminal = tab.view;
        String host = e.host, user = e.user, port = e.port;
        terminal.setTerminalViewClient(this);
        terminal.setTextSize(dp(prefs.getInt("size", 11)));
        terminal.setTypeface(Typeface.MONOSPACE);
        terminal.setFocusableInTouchMode(true);
        if (tunnel != null) {
            tab.browser = action(page, "Open " + tunnel.url(), v -> {
                if (tab.process.isRunning())
                    tunnel.browse(this);
            });
            tab.browser.setVisibility(View.GONE);
        }
        FrameLayout screen = new FrameLayout(this);
        page.addView(screen, new LinearLayout.LayoutParams(-1, 0, 1));
        screen.addView(terminal, -1, -1);
        TerminalDeck deck = tab.tools = new TerminalDeck(this, terminal, prefs);
        page.addView(deck, -1, -2);
        CursorPad cursor = tab.pad = new CursorPad(this, deck::sendKey);
        FrameLayout.LayoutParams indicator =
            new FrameLayout.LayoutParams(dp(76), dp(76), Gravity.RIGHT | Gravity.TOP);
        indicator.setMargins(0, dp(14), dp(22), 0);
        screen.addView(cursor, indicator);
        terminal.setOnTouchListener(cursor);
        String[] args = tunnel == null
            ? new String[] {"yon", "-t", "-p", port, "-i", home + "/" + e.key, "-l", user, "--", host}
            : new String[] {"yon", "-N", "-L", tunnel.rule(), "-p", port, "-i", home + "/" + e.key, "-l",
                  user, "--", host};
        String[] env = {"HOME=" + home, "USER=" + user, "TERM=xterm-256color", "LANG=C.UTF-8",
            "PATH=/system/bin", "XDG_RUNTIME_DIR=" + home};
        TerminalSession session = tab.process = new TerminalSession(executable, home, args, env, 4000, this);
        terminal.attachSession(session);
        tabs.add(tab);
        select(tab);
    }
    void keyboard() {
        if (terminal == null)
            return;
        if (deck.expanded())
            deck.compact();
        terminal.requestFocus();
        getSystemService(InputMethodManager.class).showSoftInput(terminal, 0);
    }
    @Override
    protected void onPause() {
        if (cursor != null)
            cursor.stop();
        super.onPause();
    }
    @Override
    public void onBackPressed() {
        if (tabs.isEmpty())
            super.onBackPressed();
        else if (active == null)
            moveTaskToBack(true);
        else if (deck.expanded())
            keyboard();
        else
            select(null);
    }
    private void closeTab(Tab tab) {
        if (!tab.process.isRunning()) {
            discard(tab);
            return;
        }
        new AlertDialog.Builder(this)
            .setTitle("Disconnect " + tab.title + "?")
            .setMessage(tab.tunnel == null
                    ? "This closes the remote shell and can stop running commands."
                    : "Stop forwarding phone port " + tab.tunnel.local + "? Your shell stays open.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Disconnect",
                (d, w) -> {
                    if (!tab.process.isRunning()) {
                        discard(tab);
                        return;
                    }
                    tab.closing = true;
                    if (tab.process.getPid() > 0)
                        android.os.Process.sendSignal(tab.process.getPid(), 15);
                })
            .show();
    }
    private void discard(Tab tab) {
        tabs.remove(tab);
        content.removeView(tab.page);
        if (active == tab)
            select(tabs.isEmpty() ? null : tabs.get(tabs.size() - 1));
        else
            bar();
    }
    @Override
    public void onDestroy() {
        for (Tab t : tabs)
            if (t.process.isRunning() && t.process.getPid() > 0)
                android.os.Process.sendSignal(t.process.getPid(), 15);
        super.onDestroy();
    }
    public void onSessionFinished(TerminalSession s) {
        for (Tab t : tabs)
            if (s == t.process) {
                if (t.closing) {
                    discard(t);
                    return;
                }
                if (t.browser != null)
                    t.browser.setVisibility(View.GONE);
                t.pad.stop();
                t.tools.compact();
                if (t == active)
                    getSystemService(InputMethodManager.class)
                        .hideSoftInputFromWindow(root.getWindowToken(), 0);
                bar();
                return;
            }
    }
    public void onTextChanged(TerminalSession s) {
        for (Tab t : tabs)
            if (s == t.process)
                t.view.onScreenUpdated();
    }
    public void onColorsChanged(TerminalSession s) {
        if (s == session)
            terminal.invalidate();
    }
    public void onTitleChanged(TerminalSession s) {
        for (Tab t : tabs)
            if (t.process == s && t.browser != null && s.isRunning()
                && "yon-tunnel-ready".equals(s.getTitle()))
                t.browser.setVisibility(View.VISIBLE);
    }
    public void onSingleTapUp(MotionEvent e) {
        keyboard();
    }
    public float onScale(float factor) {
        if (factor > 1.1f || factor < 0.9f) {
            int size = prefs.getInt("size", 11);
            size = Math.max(8, Math.min(24, size + (factor > 1 ? 1 : -1)));
            prefs.edit().putInt("size", size).apply();
            terminal.setTextSize(dp(size));
            return 1f;
        }
        return factor;
    }
    public boolean onCodePoint(int cp, boolean down, TerminalSession s) {
        if (s == session)
            deck.clearModifiers();
        return false;
    }
    public boolean readControlKey() {
        return deck != null && deck.control();
    }
    public boolean readAltKey() {
        return deck != null && deck.alt();
    }
    public boolean readFnKey() {
        return false;
    }
    public boolean readShiftKey() {
        return false;
    }
    public boolean onKeyDown(int code, KeyEvent e, TerminalSession s) {
        if (code == KeyEvent.KEYCODE_ENTER && !s.isRunning()) {
            if (active != null && s == session)
                discard(active);
            return true;
        }
        return false;
    }
    public boolean onLongPress(MotionEvent e) {
        return session != null && session.isRunning() && cursor.start(terminal, e);
    }
    public boolean isTerminalViewSelected() {
        return terminal != null;
    }
    public boolean shouldBackButtonBeMappedToEscape() {
        return false;
    }
    public boolean shouldEnforceCharBasedInput() {
        return true;
    }
    public boolean shouldUseCtrlSpaceWorkaround() {
        return false;
    }
    public void copyModeChanged(boolean value) {}
    public void onEmulatorSet() {}
    public void onBell(TerminalSession s) {}
    public Integer getTerminalCursorStyle() {
        return null;
    }
    public void onTerminalCursorStateChange(boolean state) {}
    public void setTerminalShellPid(TerminalSession s, int pid) {}
    // The emulator also calls copy for OSC 52. Only copy a user selection.
    public void onCopyTextToClipboard(TerminalSession s, String text) {
        if (s == session && text != null && text.equals(terminal.getSelectedText()))
            getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("yon", text));
    }
    public void onPasteTextFromClipboard(TerminalSession s) {
        if (session == null || s != session || !s.isRunning())
            return;
        ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0)
            return;
        CharSequence text = clip.getItemAt(0).getText();
        if (text == null || text.length() == 0)
            return;
        if (text.length() > 8192) {
            Toast.makeText(this, "Paste up to 8192 characters at once", Toast.LENGTH_SHORT).show();
            return;
        }
        new AlertDialog.Builder(this)
            .setTitle("Paste into this session?")
            .setMessage("Pasting can run commands on the remote host.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Paste",
                (d, w) -> {
                    if (s == session && s.isRunning())
                        s.getEmulator().paste(text.toString());
                })
            .show();
    }
    public boolean hasLogLevelDebug() {
        return false;
    }
    public boolean hasLogLevelVerbose() {
        return false;
    }
    public void logError(String tag, String message) {}
    public void logWarn(String tag, String message) {}
    public void logInfo(String tag, String message) {}
    public void logDebug(String tag, String message) {}
    public void logVerbose(String tag, String message) {}
    public void logStackTraceWithMessage(String tag, String message, Exception e) {}
    public void logStackTrace(String tag, Exception e) {}
}
