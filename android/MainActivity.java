package sh.yon.terminal;

import static sh.yon.terminal.Profiles.*;
import static sh.yon.terminal.Ui.*;

import android.app.*;
import android.content.*;
import android.content.pm.PackageManager;
import android.content.res.ColorStateList;
import android.graphics.*;
import android.graphics.drawable.*;
import android.net.Uri;
import android.os.*;
import android.text.TextUtils;
import android.view.*;
import android.view.inputmethod.InputMethodManager;
import android.widget.*;
import com.termux.terminal.*;
import com.termux.view.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.TimeUnit;

/** Each live tab owns a yon process and a private PTY. */
public final class MainActivity extends Activity implements TerminalViewClient, TerminalSessionClient {
    SharedPreferences prefs;
    Profiles profiles;
    private LinearLayout root, header;
    private FrameLayout content;
    private String executable, home, publicKey;
    private boolean keyFailed;
    private TerminalSession session;
    private TerminalView terminal;
    private CursorPad cursor;
    private TerminalDeck deck;

    private final class Tab {
        final String title;
        final Entry entry;
        final LinearLayout page = column(MainActivity.this);
        final TerminalView view = new TerminalView(MainActivity.this, null);
        TerminalSession process;
        TerminalDeck tools;
        CursorPad pad;
        boolean closing;
        final Tunnel tunnel;
        TextView browser;
        /** Only for remote tabs. Its card hides the terminal, which takes no input until the answer. */
        HostCheck check;
        KeyUnlock unlock;
        LocalShell local;
        View card;
        Tab(Entry e, Tunnel tunnel) {
            this.tunnel = tunnel;
            entry = e;
            String base = e == null ? "Local" : tunnel == null ? e.title() : ":" + tunnel.local + " · " + e.title();
            String name = base;
            for (int n = 2; taken(name); n++) name = base + " " + n;
            title = name;
        }
        private boolean taken(String name) {
            for (Tab t : tabs)
                if (t.title.equals(name))
                    return true;
            return false;
        }
    }
    private final ArrayList<Tab> tabs = new ArrayList<>();
    // A tab is in front, or else a page is. Going back from a form or the settings returns to origin.
    private Tab active, origin;
    private Page page;
    private int homeScroll, stripScroll;
    private SudoAssist sudo;
    private RadialMenu menu;
    private KeyExport keyExport;
    private KeyProtection keyProtection;
    private KeyTool keyTool;
    private KeyVault vault;
    /** The encrypted device key, until the user has chosen where to save it. */
    private byte[] lockedKey;

    @Override
    public void onCreate(Bundle state) {
        super.onCreate(state);
        prefs = getPreferences(MODE_PRIVATE);
        executable = getApplicationInfo().nativeLibraryDir + "/libyon.so";
        home = getNoBackupFilesDir().getAbsolutePath();
        keyTool = new KeyTool(executable, home);
        vault = new KeyVault(this);
        root = column(this);
        root.setBackgroundColor(BG);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets i = insets.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                // Android is iterating this view's siblings. Remove the overlay after dispatch.
                RadialMenu open = menu;
                if (open != null && (v.getPaddingBottom() != i.bottom || v.getPaddingTop() != i.top))
                    v.post(() -> { if (menu == open) closeMenu(); });
                v.setPadding(i.left, i.top, i.right, i.bottom);
                return insets;
            });
        }
        setContentView(root);
        header = row(root);
        header.setMinimumHeight(dp(root, 56));
        header.setPadding(dp(root, 4), 0, dp(root, 4), 0);
        content = new FrameLayout(this);
        root.addView(content, new LinearLayout.LayoutParams(-1, 0, 1));
        boolean first = Onboarding.firstLaunch(prefs, home);
        profiles = new Profiles(prefs, home);
        select(null);
        if (first)
            visit(new Onboarding(this, false));
        new Thread(this::loadKey).start();
    }

    private void loadKey() {
        String found = null;
        try {
            ProcessBuilder builder = new ProcessBuilder(executable, "--device-key");
            builder.environment().put("HOME", home);
            java.lang.Process process = builder.start();
            if (!process.waitFor(10, TimeUnit.SECONDS)) {
                process.destroyForcibly();
                throw new IOException("Timeout");
            }
            String key = new BufferedReader(new InputStreamReader(process.getInputStream())).readLine();
            if (process.exitValue() == 0 && key != null && key.startsWith("ssh-ed25519 "))
                found = key;
        } catch (IOException | InterruptedException e) {
            // Reported on the screens that show the key.
        }
        String key = found;
        runOnUiThread(() -> {
            publicKey = key;
            keyFailed = key == null;
            refresh();
        });
    }
    boolean keyReady() {
        return publicKey != null;
    }
    String keyText() {
        return publicKey != null ? publicKey
            : keyFailed          ? "Could not open the device key. Restart yon to try again."
                                 : "Opening the device key…";
    }
    void copyKey() {
        getSystemService(ClipboardManager.class)
            .setPrimaryClip(ClipData.newPlainText("yon public key", publicKey));
    }
    String version() {
        try {
            return getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
        } catch (PackageManager.NameNotFoundException e) {
            return "";
        }
    }

    static final int IMPORT = 1;
    private static final int EXPORT = 2, KEY = 3, EXPORT_KEY = 4;
    void message(String text) {
        Toast.makeText(this, text, Toast.LENGTH_LONG).show();
    }
    /** Update the visible list after a change. A form keeps what was typed. */
    private void refresh() {
        if (page instanceof Screens.Home)
            ((Screens.Home) page).refresh();
        else if (page instanceof Screens.Settings)
            ((Screens.Settings) page).refresh();
        else if (page instanceof Onboarding)
            ((Onboarding) page).refresh();
    }
    boolean available(String id) {
        return DEVICE.equals(id)
            ? publicKey != null
            : id.matches("identity-[a-f0-9-]{36}") && prefs.contains(id) && new File(home, id).isFile();
    }
    List<String> importedKeys() {
        List<String> ids = new ArrayList<>();
        for (String id : new TreeSet<>(prefs.getAll().keySet()))
            if (id.startsWith("identity-") && available(id))
                ids.add(id);
        return ids;
    }
    String keyName(String id) {
        return DEVICE.equals(id) ? "Device key" : available(id) ? prefs.getString(id, "") : "Choose a key";
    }
    int sessions(Entry e) {
        int n = 0;
        for (Tab t : tabs)
            if (t.entry != null && t.process.isRunning() && t.entry.host.equals(e.host) && t.entry.user.equals(e.user)
                && t.entry.port.equals(e.port))
                n++;
        return n;
    }
    /** The last connection made from the form, unless a profile already covers it. */
    Entry last() {
        try {
            Entry last = new Entry("", prefs.getString("Host", ""), prefs.getString("User", ""),
                prefs.getString("Port", "444"), prefs.getString("lastIdentity", DEVICE));
            for (Entry e : profiles.entries)
                if (e.host.equals(last.host) && e.user.equals(last.user) && e.port.equals(last.port))
                    return null;
            return last;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }
    void connect(Entry e, boolean saved) {
        if (available(e.key))
            open(e);
        else if (DEVICE.equals(e.key))
            message(keyText());
        else {
            Screens.Editor editor = new Screens.Editor(this, e, saved);
            visit(editor);
            editor.chooseKey();
        }
    }
    void quick(Entry e) {
        prefs.edit()
            .putString("Host", e.host)
            .putString("User", e.user)
            .putString("Port", e.port)
            .putString("lastIdentity", e.key)
            .apply();
        open(e);
    }
    void save(Entry old, Entry e) {
        if (old == null) {
            if (profiles.entries.size() >= LIMIT) {
                message("Profile limit reached");
                return;
            }
            profiles.entries.add(e);
        } else {
            e.tunnels.addAll(old.tunnels);
            profiles.entries.set(profiles.entries.indexOf(old), e);
        }
        profiles.save();
        select(null);
        message("Saved " + e.name);
    }
    void deleteProfile(Entry e) {
        confirm(this, "Delete " + e.name + "?", "Keys and running tabs are kept.", "Delete", true, () -> {
            profiles.entries.remove(e);
            profiles.save();
            select(null);
        });
    }
    void askKey() {
        confirm(this, "Import OpenSSH Ed25519 key?",
            "yon keeps a private copy on this phone. A key without a passphrase remains "
                + "unencrypted until you add one under Key protection. Use only a trusted file.",
            "Choose file", false, () -> pick(KEY));
    }
    void removeKey(String id) {
        for (Tab t : tabs)
            if (t.entry != null && t.entry.key.equals(id)) {
                message("Close tabs using this key first");
                return;
            }
        confirm(this, "Remove this copy?", keyName(id) + "\nProfiles using it will need a new key.", "Remove",
            true, () -> {
                if (!new File(home, id).delete()) {
                    message("Could not remove key");
                    return;
                }
                new File(home, id + ".changing").delete();
                vault.forget(id);
                prefs.edit().remove(id).apply();
                refresh();
            });
    }
    void export() {
        if (profiles.entries.isEmpty())
            message("No profiles to export");
        else
            pick(EXPORT);
    }
    void exportKey() {
        if (!keyReady()) {
            message(keyText());
            return;
        }
        new Thread(() -> {
            Boolean encrypted = keyTool.encrypted(DEVICE);
            runOnUiThread(() -> exportKey(encrypted));
        }, "KeyExport").start();
    }
    private void exportKey(Boolean encrypted) {
        if (isFinishing() || isDestroyed())
            return;
        if (encrypted == null) {
            message("Could not read the key");
            return;
        }
        if (keyExport != null)
            keyExport.cancel();
        keyExport = new KeyExport(this, keyTool, encrypted, file -> {
            lockedKey = file;
            pick(EXPORT_KEY);
        });
    }
    void protectKey(String id) {
        if (!available(id)) {
            message(DEVICE.equals(id) ? keyText() : "Choose an available key");
            return;
        }
        if (keyProtection != null)
            keyProtection.cancel();
        keyProtection = new KeyProtection(this, keyTool, vault, id);
    }
    void pick(int request) {
        boolean create = request == EXPORT || request == EXPORT_KEY;
        Intent i = new Intent(create ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT);
        i.addCategory(Intent.CATEGORY_OPENABLE);
        i.setType(request == EXPORT ? "application/json" : request == EXPORT_KEY ? "application/octet-stream" : "*/*");
        if (create)
            i.putExtra(Intent.EXTRA_TITLE, request == EXPORT ? "yon-profiles.json" : "yon-device-key");
        startActivityForResult(i, request);
    }
    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        byte[] locked = request == EXPORT_KEY ? lockedKey : null;
        if (request == EXPORT_KEY)
            lockedKey = null;
        if (result != RESULT_OK || data == null || data.getData() == null)
            return;
        Uri uri = data.getData();
        if (!"content".equals(uri.getScheme()))
            return;
        if (request == EXPORT_KEY) {
            new Thread(() -> saveKey(uri, locked)).start();
            return;
        }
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
                    transfer(in, bytes, 2 * 1024 * 1024);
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
    /** Android can end the app while the user chooses a place. Then there is no key left to write. */
    private void saveKey(Uri uri, byte[] locked) {
        String result = "Encrypted key saved. Delete the file after importing it.";
        try {
            if (locked == null)
                throw new IOException();
            try (OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
                out.write(locked);
            }
        } catch (Exception e) {
            // It may be an older export the user chose to replace, so leave deleting to them.
            result = "Could not save the key. Export it again and do not use this file.";
        }
        String text = result;
        runOnUiThread(() -> message(text));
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
                if (page instanceof Screens.Editor) {
                    ((Screens.Editor) page).selectKey(id);
                    message("Key imported. Save to remember it for this profile.");
                } else {
                    refresh();
                    message("Key imported. Choose it in a profile to use it.");
                }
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
        ScrollView scroll = new ScrollView(this);
        LinearLayout body = column(this);
        scroll.addView(body);
        int inset = dp(body, 20);
        body.setPadding(inset, inset, inset, inset);
        text(body, "Existing profiles stay unchanged. Only use a shared key if all these servers are yours.", 14, MUTED);
        gap(body, 14);
        List<String> ids = importedKeys();
        if (available(DEVICE)) ids.add(0, DEVICE);
        ids.add(0, "");
        int[] selected = {0};
        TextView pick = button(body, "Key for new profiles · Choose later", false, () -> {});
        pick.setOnClickListener(v -> {
            String[] labels = ids.stream().map(id -> id.isEmpty() ? "Choose later" : keyName(id)).toArray(String[]::new);
            new AlertDialog.Builder(this).setTitle("Key for new profiles")
                .setSingleChoiceItems(labels, selected[0], (dialog, index) -> {
                    selected[0] = index;
                    pick.setText("Key for new profiles · " + labels[index]);
                    dialog.dismiss();
                }).show();
        });
        for (Entry e : items) {
            gap(body, 14);
            strong(body, e.name + (e.archived ? " (archived)" : ""), 16);
            text(body, e.user + "@" + e.host + " · port " + e.port, 14, LIGHT);
            for (Tunnel tunnel : e.tunnels) text(body, tunnel.route(), 13, MUTED);
        }
        new AlertDialog.Builder(this).setTitle("Review profiles").setView(scroll).setNegativeButton("Cancel", null)
            .setPositiveButton(items.size() == 1 ? "Add 1 profile" : "Add " + items.size() + " profiles", (dialog, which) -> {
                String id = ids.get(selected[0]);
                if (!id.isEmpty() && !available(id)) {
                    message("Choose an available key");
                    return;
                }
                if (items.size() + profiles.entries.size() > LIMIT) {
                    message("Up to 100 profiles");
                    return;
                }
                for (Entry e : items) {
                    Entry copy = new Entry(e.name, e.host, e.user, e.port, id);
                    copy.archived = e.archived;
                    copy.tunnels.addAll(e.tunnels);
                    profiles.entries.add(copy);
                }
                profiles.save();
                refresh();
                message("Profiles added");
            }).show();
    }
    private void bar() {
        HorizontalScrollView old = header.findViewById(android.R.id.tabs);
        if (old != null)
            stripScroll = old.getScrollX();
        header.removeAllViews();
        if (page instanceof Onboarding) {
            ((Onboarding) page).bar(header);
            return;
        }
        if (page != null && page.title != null) {
            icon(header, R.drawable.ic_back, "Back", this::back);
            gap(header, 4);
            TextView title = fill(strong(header, page.title, 20));
            oneLine(title, TextUtils.TruncateAt.END);
            if (page instanceof Screens.Editor && ((Screens.Editor) page).saved != null)
                icon(header, R.drawable.ic_delete, "Delete profile",
                    () -> deleteProfile(((Screens.Editor) page).saved))
                    .setImageTintList(ColorStateList.valueOf(DANGER));
            return;
        }
        if (tabs.isEmpty()) {
            gap(header, 20);
            image(header, R.drawable.ic_prompt, ACCENT, 26);
            gap(header, 10);
            fill(strong(header, "yon", 21)).setTextColor(ACCENT);
        } else {
            // Home is the first tab. Leaving a terminal for it keeps the session running.
            ImageView home = icon(header, R.drawable.ic_home,
                active == null ? "Profiles" : "Minimize session to profiles", () -> select(null));
            home.setSelected(active == null);
            if (active == null) {
                iconBack(home, TINT);
                home.setImageTintList(ColorStateList.valueOf(ACCENT));
            }
            strip();
            gap(header, 4);
        }
        icon(header, R.drawable.ic_add, "New connection", () -> visit(new Screens.Editor(this, null, false)));
        icon(header, R.drawable.ic_settings, "Settings", () -> visit(new Screens.Settings(this)));
    }
    private void strip() {
        HorizontalScrollView strip = new HorizontalScrollView(this);
        strip.setId(android.R.id.tabs);
        strip.setHorizontalScrollBarEnabled(false);
        strip.setHorizontalFadingEdgeEnabled(true);
        strip.setFadingEdgeLength(dp(strip, 20));
        header.addView(strip, new LinearLayout.LayoutParams(0, dp(root, 48), 1));
        LinearLayout items = new LinearLayout(this);
        strip.addView(items);
        View front = null;
        for (Tab tab : tabs) {
            boolean on = tab == active, live = tab.process.isRunning();
            LinearLayout chip = row(items);
            LinearLayout.LayoutParams size = new LinearLayout.LayoutParams(-2, dp(root, 48));
            size.setMarginEnd(dp(root, 2));
            chip.setLayoutParams(size);
            panel(chip, on ? RAISED : 0, 12, on ? LINE : 0);
            // The whole bar height takes touches. The visible tab is slimmer.
            chip.setBackground(new InsetDrawable(chip.getBackground(), 0, dp(root, 5), 0, dp(root, 5)));
            chip.setPadding(dp(root, 12), 0, 0, 0);
            View dot = new View(this);
            dot.setBackground(shape(dot, live ? LIVE : MUTED, 4, 0));
            dot.setAlpha(on || !live ? 1 : .6f);
            chip.addView(dot, dp(root, 7), dp(root, 7));
            gap(chip, 8);
            TextView title = text(chip, (live ? "" : "Ended · ") + tab.title, 14, on ? LIGHT : MUTED);
            title.setTypeface(MEDIUM);
            oneLine(title, TextUtils.TruncateAt.END);
            title.setMaxWidth(dp(root, 150));
            chip.setSelected(on);
            chip.setFocusable(true);
            chip.setContentDescription(tab.title + (live ? " session" : " session, ended"));
            chip.setOnClickListener(v -> select(tab));
            ImageView close = icon(chip, R.drawable.ic_close, "Close " + tab.title, () -> closeTab(tab));
            close.setImageTintList(ColorStateList.valueOf(on ? LIGHT : MUTED));
            int in = dp(root, 15);
            close.setScaleType(ImageView.ScaleType.FIT_CENTER);
            close.setPadding(in, in, in, in);
            if (on)
                front = chip;
        }
        View show = front;
        strip.addOnLayoutChangeListener(new View.OnLayoutChangeListener() {
            public void onLayoutChange(
                View v, int l, int t, int r, int b, int ol, int ot, int or, int ob) {
                v.removeOnLayoutChangeListener(this);
                int at = stripScroll;
                if (show != null)
                    at = Math.min(show.getLeft(), Math.max(at, show.getRight() - v.getWidth()));
                strip.scrollTo(at, 0);
            }
        });
    }
    /** Put a tab in front, or the profiles when tab is null. */
    private void select(Tab tab) {
        origin = null;
        front(tab, tab == null ? new Screens.Home(this) : null);
    }
    void visit(Page next) {
        if (active != null)
            origin = active;
        front(null, next);
    }
    private void front(Tab tab, Page next) {
        closeMenu();
        if (cursor != null)
            cursor.stop();
        if (page != null) {
            if (page instanceof Screens.Home)
                homeScroll = page.getScrollY();
            content.removeView(page);
        }
        page = next;
        active = tab;
        session = tab == null ? null : tab.process;
        terminal = tab == null ? null : tab.view;
        cursor = tab == null ? null : tab.pad;
        deck = tab == null ? null : tab.tools;
        for (Tab t : tabs) t.page.setVisibility(t == tab ? View.VISIBLE : View.GONE);
        if (next != null) {
            content.addView(next, -1, -1);
            if (next instanceof Screens.Home)
                next.post(() -> next.scrollTo(0, homeScroll));
            next.setAlpha(0);
            next.animate().alpha(1).setDuration(130);
        } else
            deck.applyLook();
        shield();
        bar();
        if (tab != null && session.isRunning() && tab.card == null) {
            terminal.requestFocus();
            terminal.post(() -> {
                if (active == tab)
                    keyboard();
            });
        } else {
            getSystemService(InputMethodManager.class).hideSoftInputFromWindow(root.getWindowToken(), 0);
            if (tab != null && tab.card != null)
                tab.card.requestFocus();
            if (tab != null && tab.unlock != null)
                tab.unlock.visible();
        }
    }
    /** Keep a passphrase field out of screenshots and the list of recent apps. */
    private void shield() {
        boolean on = active != null && active.unlock != null && active.card != null && active.unlock.asking();
        getWindow().setFlags(on ? WindowManager.LayoutParams.FLAG_SECURE : 0, WindowManager.LayoutParams.FLAG_SECURE);
    }
    /** A tab behind another one keeps its question until it is in front. */
    private HostCheck.Place place(Tab tab, View screen, String purpose) {
        return new HostCheck.Place() {
            public void show(View card) {
                tab.card = card;
                tab.pad.stop();
                screen.setVisibility(View.GONE);
                tab.tools.setVisibility(View.GONE);
                tab.page.addView(card, new LinearLayout.LayoutParams(-1, 0, 1));
                if (tab == active)
                    front(tab, null);
                else
                    message(tab.title + " is waiting. Open its tab to " + purpose + ".");
            }
            public void hide(View card) {
                tab.card = null;
                tab.page.removeView(card);
                screen.setVisibility(View.VISIBLE);
                tab.tools.setVisibility(View.VISIBLE);
                shield();
                if (tab == active && tab.process.isRunning() && !isDestroyed())
                    keyboard();
            }
        };
    }
    void startTunnel() {
        if (active != null && active.entry != null && active.process.isRunning())
            askTunnel(active.entry);
    }
    /** Only a remote shell has a login the client can vouch for. A local shell has no entry. */
    boolean sudoOffered() {
        return SudoAssist.on(prefs) && active != null && active.entry != null && active.tunnel == null
            && active.process.isRunning();
    }
    void askSudo() {
        if (!SudoAssist.on(prefs)) {
            Tab tab = active;
            confirm(this, "Turn on Secret?", SudoAssist.ABOUT, "Turn on", false, () -> {
                setSudo(true);
                if (active == tab) askSudo();
            });
            return;
        }
        if (!sudoOffered() || sudo != null && sudo.active())
            return;
        Tab tab = active;
        sudo = new SudoAssist(this, tab.entry, tab.process, new File(home),
            () -> active == tab && sudoOffered(), tab.tools::clearModifiers);
    }
    private void openMenu(Tab tab, MotionEvent tap) {
        if (active != tab || tab.card != null || !tab.process.isRunning())
            return;
        closeMenu();
        boolean remote = tab.entry != null && tab.tunnel == null;
        menu = new RadialMenu(this, tap, remote, action -> {
            if (active != tab || tab.card != null || !tab.process.isRunning())
                return;
            if (action.equals("Copy") && tab.view.mEmulator != null) {
                TerminalEmulator emulator = tab.view.mEmulator;
                onCopyTextToClipboard(tab.process, emulator.getScreen().getSelectedText(0, 0, emulator.mColumns - 1, emulator.mRows - 1));
            } else if (action.equals("Keyboard")) {
                if (android.os.Build.VERSION.SDK_INT >= 30 && root.getRootWindowInsets().isVisible(WindowInsets.Type.ime()))
                    getSystemService(InputMethodManager.class).hideSoftInputFromWindow(root.getWindowToken(), 0);
                else keyboard();
            } else if (!action.equals("Sudo"))
                tab.tools.run(action);
            else if (!remote)
                message("Secret works in remote shells only");
            else
                askSudo();
        }, this::closeMenu);
        ((ViewGroup) tab.view.getParent()).addView(menu, -1, -1);
        root.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
    }
    private void closeMenu() {
        if (menu == null)
            return;
        if (menu.getParent() instanceof ViewGroup) ((ViewGroup) menu.getParent()).removeView(menu);
        menu = null;
    }
    void setSudo(boolean on) {
        SudoAssist.set(prefs, on);
        for (Tab t : tabs) t.tools.compact();
    }
    void startSaved(Entry entry, Tunnel tunnel) {
        if (!available(entry.key)) {
            message("Choose and save a key in this profile first");
            visit(new Screens.Editor(this, entry, true));
            return;
        }
        open(entry, tunnel);
    }
    void askTunnel(Entry entry) {
        if (!available(entry.key)) {
            message("Choose a key first");
            return;
        }
        Tunnel.ask(this, entry, tunnel -> open(entry, tunnel));
    }
    /** Leave a form or the settings. */
    void back() {
        if (page instanceof Onboarding && ((Onboarding) page).back())
            return;
        Tab to = tabs.contains(origin) ? origin : null;
        if (page instanceof Screens.Editor && ((Screens.Editor) page).changed())
            confirm(this, "Discard changes?", "This connection is not saved.", "Discard", true,
                () -> select(tabs.contains(to) ? to : null));
        else
            select(to);
    }
    /** Skip the welcome guide and return to the tab it was opened over. */
    void closeGuide() {
        select(tabs.contains(origin) ? origin : null);
    }
    void showProfiles() {
        select(null);
    }
    boolean localActive() {
        return active != null && active.entry == null;
    }
    void localShell() {
        open(null, null);
    }
    void localConnect(TerminalSession source, String name) {
        if (source != session || !localActive()) return;
        Entry match = null;
        for (Entry entry : profiles.entries) {
            if (entry.archived || !entry.name.equals(name)) continue;
            if (match != null) {
                message("Rename duplicate profiles before connecting.");
                return;
            }
            match = entry;
        }
        if (match != null) {
            startSaved(match, null);
            return;
        }
        int at = name.lastIndexOf('@');
        if (at > 0) {
            try {
                open(new Entry("", name.substring(at + 1), name.substring(0, at), "444", DEVICE));
                return;
            } catch (IllegalArgumentException ignored) {}
        }
        message("Use yon PROFILE or yon USER@HOST");
    }
    private void open(Entry e) {
        open(e, null);
    }
    private void open(Entry e, Tunnel tunnel) {
        if (tunnel != null)
            for (Tab t : tabs)
                if (t.tunnel != null && t.tunnel.local == tunnel.local && t.process.isRunning()) {
                    if (t.entry == e && t.tunnel.rule().equals(tunnel.rule()))
                        select(t);
                    else
                        message("Phone port " + tunnel.local + " is in use by " + t.title);
                    return;
                }
        if (tabs.size() >= 8) {
            message("Close a tab first (8 maximum)");
            return;
        }
        Tab tab = new Tab(e, tunnel);
        String[] env, args;
        if (e == null) {
            try {
                if (!profiles.syncShell())
                    throw new IOException();
                tab.local = new LocalShell(this, home);
                env = tab.local.environment(home);
            } catch (IOException error) {
                message("Cannot prepare the local shell. Check free space.");
                return;
            }
            args = new String[] {"yon", "--local"};
        } else {
            args = tunnel == null
                ? new String[] {"yon", "-t", "-p", e.port, "-i", home + "/" + e.key, "-l", e.user, "--", e.host}
                : new String[] {"yon", "-N", "-L", tunnel.rule(), "-p", e.port, "-i", home + "/" + e.key, "-l",
                      e.user, "--", e.host};
            env = new String[] {"HOME=" + home, "USER=" + e.user, "TERM=xterm-256color", "LANG=C.UTF-8",
                "PATH=/system/bin", "XDG_RUNTIME_DIR=" + home};
        }
        LinearLayout page = tab.page;
        content.addView(page, -1, -1);
        TerminalView terminal = tab.view;
        terminal.setTerminalViewClient(this);
        terminal.setFocusableInTouchMode(true);
        if (tunnel != null) {
            tab.browser = button(page, "Open " + tunnel.url(), false, () -> {
                if (tab.process.isRunning())
                    tunnel.browse(this);
            });
            tab.browser.setVisibility(View.GONE);
        }
        FrameLayout screen = new FrameLayout(this);
        page.addView(screen, new LinearLayout.LayoutParams(-1, 0, 1));
        screen.addView(terminal, -1, -1);
        TerminalDeck deck = tab.tools = new TerminalDeck(this, terminal, prefs, e == null);
        page.addView(deck, -1, -2);
        CursorPad cursor = tab.pad = new CursorPad(this, deck::sendKey);
        FrameLayout.LayoutParams indicator =
            new FrameLayout.LayoutParams(dp(root, 76), dp(root, 76), Gravity.RIGHT | Gravity.TOP);
        indicator.setMargins(0, dp(root, 14), dp(root, 22), 0);
        screen.addView(cursor, indicator);
        terminal.setOnTouchListener(RadialMenu.watch(this, terminal, cursor, e1 -> openMenu(tab, e1)));
        if (e != null) {
            tab.check = new HostCheck(this, home, place(tab, screen, "check the server"));
            tab.unlock = new KeyUnlock(this, keyTool, vault, e.key, place(tab, screen, "unlock its key"));
            env = Arrays.copyOf(env, env.length + 2);
            env[env.length - 2] = tab.check.variable();
            env[env.length - 1] = tab.unlock.variable();
        }
        TerminalSession session = tab.process = new TerminalSession(executable,
            e == null ? home + "/console" : home, args, env, 4000, this);
        if (tab.check != null)
            tab.check.start(session);
        if (tab.unlock != null)
            tab.unlock.start(session);
        if (tab.local != null) tab.local.start(session);
        terminal.attachSession(session);
        tabs.add(tab);
        select(tab);
    }
    void keyboard() {
        if (terminal == null || active.card != null)
            return;
        if (deck.expanded())
            deck.compact();
        terminal.requestFocus();
        getSystemService(InputMethodManager.class).showSoftInput(terminal, 0);
    }
    @Override
    public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused && active != null && active.unlock != null)
            active.unlock.visible();
    }
    @Override
    protected void onPause() {
        closeMenu();
        if (cursor != null)
            cursor.stop();
        super.onPause();
    }
    @Override
    public void onBackPressed() {
        if (menu != null)
            closeMenu();
        else if (page != null && (page.title != null || page instanceof Onboarding))
            back();
        else if (tabs.isEmpty())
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
        confirm(this, tab.entry == null ? "Close local shell?" : "Disconnect " + tab.title + "?",
            tab.entry == null ? "This can stop commands running on the phone." :
            tab.tunnel == null ? "This closes the remote shell and can stop running commands."
                : "Stop forwarding phone port " + tab.tunnel.local + "? Your shell stays open.", tab.entry == null ? "Close" : "Disconnect", true, () -> {
                if (!tab.process.isRunning()) {
                    discard(tab);
                    return;
                }
                tab.closing = true;
                stopTab(tab);
            });
    }
    /** Show a session that ended or closed behind the visible screen. */
    private void changed() {
        bar();
        if (page instanceof Screens.Home)
            refresh();
    }
    private void discard(Tab tab) {
        tabs.remove(tab);
        content.removeView(tab.page);
        if (active == tab)
            select(tabs.isEmpty() ? null : tabs.get(tabs.size() - 1));
        else
            changed();
    }
    private void stopTab(Tab tab) {
        if (tab.local != null) tab.local.close();
        int pid = tab.process.getPid();
        if (pid <= 0)
            return;
        android.os.Process.sendSignal(pid, 15);
        if (tab.entry == null)
            new android.os.Handler(getMainLooper()).postDelayed(tab.process::finishIfRunning, 750);
    }
    @Override
    public void onDestroy() {
        if (sudo != null)
            sudo.cancel();
        if (keyExport != null)
            keyExport.cancel();
        if (keyProtection != null)
            keyProtection.cancel();
        vault.cancel();
        for (Tab t : tabs) {
            if (t.check != null)
                t.check.cancel();
            if (t.unlock != null)
                t.unlock.cancel();
            if (t.local != null || t.process.isRunning())
                stopTab(t);
        }
        super.onDestroy();
    }
    private void endedCard(Tab tab) {
        FrameLayout screen = (FrameLayout) tab.view.getParent();
        ScrollView shade = new ScrollView(this);
        shade.setBackgroundColor(0xcc121119);
        shade.setClickable(true);
        int inset = dp(root, 16);
        shade.setPadding(inset, inset, inset, inset);
        LinearLayout card = column(this);
        card.setBackground(shape(card, CARD, 20, LINE));
        card.setPadding(inset, inset, inset, inset);
        strong(card, "Session ended", 20);
        gap(card, 14);
        int status = tab.process.getExitStatus();
        String reason = tab.entry == null ? "Local shell closed" : tab.tunnel == null ? "Disconnected" : "Tunnel stopped";
        text(card, status == 0 ? reason : reason + " · Exit " + status, 16, MUTED);
        gap(card, 16);
        button(card, tab.entry == null ? "Open again" : "Connect again", true, () -> {
            if (active != tab || !tabs.contains(tab)) return;
            select(null);
            discard(tab);
            if (tab.entry == null) localShell();
            else startSaved(tab.entry, tab.tunnel);
        });
        gap(card, 12);
        TextView back = button(card, "Back to profiles", false, () -> {
            if (active != tab) return;
            select(null);
            discard(tab);
        });
        panel(back, TINT, 16, 0);
        gap(card, 8);
        button(card, "Show terminal output", false, () -> screen.removeView(shade));
        shade.addView(card, -1, -2);
        screen.addView(shade, -1, -1);
        tab.tools.setVisibility(View.GONE);
    }

    public void onSessionFinished(TerminalSession s) {
        for (Tab t : tabs)
            if (s == t.process) {
                if (t.local != null) t.local.close();
                if (t.check != null)
                    t.check.cancel();
                if (t.unlock != null)
                    t.unlock.cancel();
                if (t.closing) {
                    discard(t);
                    return;
                }
                if (t.browser != null)
                    t.browser.setVisibility(View.GONE);
                t.pad.stop();
                t.tools.compact();
                endedCard(t);
                if (t == active) {
                    closeMenu();
                    getSystemService(InputMethodManager.class)
                        .hideSoftInputFromWindow(root.getWindowToken(), 0);
                }
                changed();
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
            Appearance.resize(prefs, factor > 1 ? 1 : -1);
            deck.applyLook();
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
        confirm(this, "Paste into this session?", localActive() ? "Pasting can run commands on this phone." : "Pasting can run commands on the remote host.", "Paste", false,
            () -> {
                if (s == session && s.isRunning())
                    s.getEmulator().paste(text.toString());
            });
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
