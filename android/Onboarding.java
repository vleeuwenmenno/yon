package sh.yon.terminal;

import static sh.yon.terminal.Ui.*;

import android.content.*;
import android.graphics.Typeface;
import android.net.Uri;
import android.view.*;
import android.widget.*;
import java.io.File;

/**
 * The welcome guide. It opens once on a new install and again from the settings. It only links to the real
 * import, key and connection screens, so it never changes saved data. ios/Onboarding.swift has the same text.
 */
final class Onboarding extends Page {
    private enum Step { WELCOME, START, MACHINES, ACCESS, RESTORE }
    private static final String REPO = "https://github.com/vleeuwenmenno/yon", STATE = "onboarding",
                                PENDING = "pending", DONE = "done";

    private final MainActivity app;
    private final Step step;
    /** The step before this one. */
    private final Onboarding from;
    private final boolean replay;
    private int system;

    /** Call before anything creates the device key. Installs that predate the guide never see it unasked. */
    static boolean firstLaunch(SharedPreferences prefs, String home) {
        String state = prefs.getString(STATE, null);
        if (state == null) {
            boolean used = !prefs.getAll().isEmpty() || new File(home, Profiles.DEVICE).exists();
            state = used ? DONE : PENDING;
            prefs.edit().putString(STATE, state).apply();
        }
        return PENDING.equals(state);
    }
    /** The line in the settings that opens the guide again. */
    static void settings(LinearLayout body, MainActivity app) {
        heading(body, "Help");
        item(card(body), R.drawable.ic_prompt, "Welcome guide", "Server setup, restoring and how yon compares with SSH",
            () -> app.visit(new Onboarding(app, true)));
        item(card(body), R.drawable.ic_prompt, "Privacy policy", "What stays on this phone and what leaves it", () -> {
            try (java.io.InputStream input = app.getAssets().open("privacy.md");
                 java.util.Scanner reader = new java.util.Scanner(input, "UTF-8")) {
                new android.app.AlertDialog.Builder(app).setTitle("Privacy policy")
                    .setMessage(reader.useDelimiter("\\A").next()).setPositiveButton("Close", null).show();
            } catch (java.io.IOException e) {
                app.message("Privacy policy unavailable");
            }
        });
    }

    Onboarding(MainActivity app, boolean replay) {
        this(app, Step.WELCOME, null, replay);
    }
    private Onboarding(MainActivity app, Step step, Onboarding from, boolean replay) {
        super(app, null);
        this.app = app;
        this.step = step;
        this.from = from;
        this.replay = replay;
    }
    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        refresh();
    }
    /** The key, imported keys or profiles changed. */
    void refresh() {
        body.removeAllViews();
        switch (step) {
            case WELCOME: welcome(); break;
            case START: start(); break;
            case MACHINES: machines(); break;
            case ACCESS: access(); break;
            case RESTORE: restore(); break;
        }
    }
    private void go(Step next) {
        app.visit(new Onboarding(app, next, this, replay));
    }
    private void finish() {
        app.prefs.edit().putString(STATE, DONE).apply();
    }
    private void leave(Runnable next) {
        finish();
        next.run();
    }
    /** Returns false when going back leaves the guide. */
    boolean back() {
        if (from != null)
            app.visit(from);
        else if (replay)
            app.visit(new Screens.Settings(app));
        else {
            finish();
            return false;
        }
        return true;
    }
    void bar(LinearLayout header) {
        if (from != null || replay) {
            icon(header, R.drawable.ic_back, "Back", app::back);
            header.addView(fill(new Space(app)));
        } else {
            gap(header, 20);
            image(header, R.drawable.ic_prompt, ACCENT, 26);
            gap(header, 10);
            fill(strong(header, "yon", 21)).setTextColor(ACCENT);
        }
        if (step == Step.ACCESS || step == Step.RESTORE)
            return;
        TextView skip = button(header, "Skip", false, () -> leave(app::closeGuide));
        skip.setLayoutParams(new LinearLayout.LayoutParams(-2, -2));
        skip.setMinHeight(dp(this, 48));
        skip.setMinWidth(dp(this, 64));
        panel(skip, 0, 12, 0);
    }

    private void welcome() {
        gap(body, 12);
        title("Welcome to yon",
            "A remote terminal for slow, distant and unreliable connections. It sends only what changed on "
                + "screen and keeps your session when the network changes.");
        heading(body, "Compared with SSH");
        LinearLayout card = padded();
        compare(card, "First shell screen", "0.68–0.70 s", .70f, "3.4 s", 3.4f);
        gap(card, 20);
        compare(card, "One command on a new connection", "0.71 s", .71f, "3.1 s", 3.1f);
        gap(card, 20);
        compare(card, "Data for one package update and install", "60 KB", 60, "253 KB", 253);
        gap(body, 12);
        note("Our own measurements with the desktop client. Times are from one Europe–Japan VPN link with a 266 ms "
            + "round trip and a hardware security key. Nearby servers save less time. Data savings depend on the "
            + "program, and light output already costs little over SSH.");
        gap(body, 12);
        link(card(body), "See the measurements", "Methods, limits and more results",
            REPO + "/blob/main/docs/research.md");
        gap(body, 24);
        button(body, "Continue", true, () -> go(Step.START));
    }

    private void start() {
        title("How do you want to start?",
            "yon connects this phone to one or more of your own machines. Each one needs the yon service "
                + "running. An SSH server alone is not enough.");
        gap(body, 24);
        choice(R.drawable.ic_add, "Start fresh",
            "Set up a machine and give this phone access. Anything already saved here stays.",
            () -> go(Step.MACHINES));
        gap(body, 12);
        choice(R.drawable.ic_download, "Restore",
            "Import profiles and keys from another phone or an earlier install.", () -> go(Step.RESTORE));
        gap(body, 12);
        choice(R.drawable.ic_prompt, "Just use the local shell",
            "Works without a server. Try ping, dig, speedtest and more on this phone.",
            () -> leave(app::localShell));
    }

    private void machines() {
        title("Prepare your machines",
            "Install the yon service on every machine you want to reach. Start with one and add more at any time.");
        gap(body, 20);
        LinearLayout tabs = row(body);
        gap(body, 12);
        LinearLayout card = padded();
        String[] names = {"Linux", "Windows", "macOS"};
        for (int i = 0; i < names.length; i++) {
            int index = i;
            if (i > 0)
                gap(tabs, 8);
            button(tabs, names[i], false, () -> show(tabs, card, index));
        }
        show(tabs, card, system);
        gap(body, 12);
        TextView warning = text(body,
            "Use a private network or VPN. Nobody outside the project has reviewed yon's security.", 14, WARN);
        warning.setPadding(dp(this, 4), 0, dp(this, 4), 0);
        gap(body, 16);
        LinearLayout links = card(body);
        link(links, "Install guide", "Commands and package checks for each system", REPO + "#install");
        link(links, "Releases", "Packages for Linux and Windows", REPO + "/releases");
        gap(body, 24);
        button(body, "Continue", true, () -> go(Step.ACCESS));
    }
    private void show(LinearLayout tabs, LinearLayout card, int index) {
        system = index;
        for (int i = 0, n = 0; i < tabs.getChildCount(); i++) {
            if (!(tabs.getChildAt(i) instanceof TextView))
                continue;
            TextView tab = (TextView) tabs.getChildAt(i);
            boolean on = n++ == index;
            tab.setSelected(on);
            tab.setTextColor(on ? ACCENT : MUTED);
            panel(tab, on ? TINT : CARD, 14, on ? ACCENT : LINE);
        }
        card.removeAllViews();
        if (index == 0) {
            part(card, "1. Download and check", "Get the package from Releases on that machine. Check it as the "
                + "install guide shows.", null);
            part(card, "2. Install", "On Debian or Ubuntu. The guide also covers Fedora and Arch.",
                "sudo apt install ./yon_*.deb");
            part(card, "3. Choose its address", "Set listen in /etc/yon/yond.toml to its VPN or private address.",
                "listen = [\"10.0.0.7\"]");
            part(card, "4. Start the service", "It uses UDP port 444. Allow that through the firewall if it has one.",
                "sudo systemctl enable --now yond");
        } else if (index == 1) {
            part(card, "1. Install", "Follow the install guide in PowerShell on Windows 10 or later. It checks the "
                + "installer before running it.", null);
            part(card, "2. Start the service", "Open PowerShell as administrator. Use the machine's own VPN or "
                + "private address. This opens UDP port 444 for that address.",
                "yond --install --listen 10.0.0.7");
            part(card, "Good to know", "The Windows service is newer and less tested than the Linux one.", null);
        } else
            part(card, "Client only", "The yon service does not run on macOS. Install the client there to reach your "
                + "Linux and Windows machines.", "brew install vleeuwenmenno/tap/yon");
    }

    private void access() {
        title("Give this phone access",
            "Add this public key as one line to ~/.ssh/authorized_keys in your account on each machine. Keep the "
                + "lines already there. On Windows use .ssh\\authorized_keys in your user folder.");
        gap(body, 20);
        LinearLayout card = padded();
        Screens.publicKey(card, app);
        gap(card, 14);
        panel(Screens.copy(card, app), RAISED, 14, 0);
        heading(body, "When you first connect");
        LinearLayout check = padded();
        part(check, "Check the fingerprint", "yon shows the machine's fingerprint. Trust it only if this command "
            + "on a Linux machine prints the same one.", "ssh-keygen -lf /etc/yon/host_key.pub");
        part(check, "On Windows", "Run this one instead.", "ssh-keygen -lf C:\\ProgramData\\yon\\host_key.pub");
        gap(body, 24);
        button(body, "New connection", true, () -> leave(() -> app.visit(new Screens.Editor(app, null, false))));
        gap(body, 10);
        button(body, "Go to profiles", false, () -> leave(app::showProfiles));
    }

    private void restore() {
        title("Restore your setup",
            "yon has no cloud backup. Phone backups leave out your keys and trusted servers, and may leave out "
                + "profiles. Restore from files you exported before.");
        int keys = app.importedKeys().size(), profiles = app.profiles.entries.size();
        heading(body, "1. Key");
        LinearLayout card = card(body);
        item(card, R.drawable.ic_add, "Import key",
            "An encrypted export from yon on Android, or another OpenSSH Ed25519 key. Import it first to choose it "
                + "for your profiles.", app::askKey);
        item(card, R.drawable.ic_key, "No key file?", "Use this phone's own key and add it to each machine.",
            () -> go(Step.ACCESS));
        count(keys, "imported key");
        heading(body, "2. Profiles");
        item(card(body), R.drawable.ic_download, "Import profiles",
            "The JSON file from Settings → Export profiles on the other phone. You review it before anything is "
                + "added.", () -> app.pick(MainActivity.IMPORT));
        count(profiles, "profile");
        gap(body, 20);
        note("Imports are added to what is already here. Trusted servers do not transfer, so check each "
            + "fingerprint again when you connect.");
        gap(body, 24);
        button(body, "Go to profiles", true, () -> leave(app::showProfiles));
    }

    private void title(String value, String detail) {
        gap(body, 8);
        TextView t = strong(body, value, 28);
        if (android.os.Build.VERSION.SDK_INT >= 28)
            t.setAccessibilityHeading(true);
        gap(body, 10);
        text(body, detail, 16, MUTED).setLineSpacing(0, 1.1f);
    }
    private void note(String value) {
        TextView t = text(body, value, 13, MUTED);
        t.setPadding(dp(this, 4), 0, dp(this, 4), 0);
    }
    private void count(int n, String what) {
        if (n == 0)
            return;
        gap(body, 8);
        TextView t = text(body, "● " + n + " " + what + (n == 1 ? "" : "s") + " on this phone", 13, LIVE);
        t.setPadding(dp(this, 4), 0, 0, 0);
    }
    private LinearLayout padded() {
        LinearLayout card = card(body);
        int in = dp(this, 16);
        card.setPadding(in, in, in, in);
        return card;
    }
    private void choice(int drawable, String name, String detail, Runnable click) {
        LinearLayout line = item(card(body), drawable, name, detail, click);
        line.setPadding(dp(this, 16), dp(this, 16), dp(this, 12), dp(this, 16));
        gap(line, 8);
        image(line, R.drawable.ic_chevron, MUTED, 20);
    }
    private void link(LinearLayout parent, String name, String detail, String url) {
        LinearLayout line = item(parent, R.drawable.ic_open, name, detail, () -> {
            try {
                app.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
            } catch (ActivityNotFoundException e) {
                app.message("Open " + url + " in a browser");
            }
        });
        line.setContentDescription(name + ", " + detail + ", opens in a browser");
    }
    /** One instruction, with what to type when there is something. */
    private void part(LinearLayout parent, String name, String detail, String code) {
        if (parent.getChildCount() > 0)
            gap(parent, 18);
        strong(parent, name, 15);
        gap(parent, 3);
        text(parent, detail, 14, MUTED);
        if (code == null)
            return;
        gap(parent, 8);
        TextView t = text(parent, code, 13, LIGHT);
        t.setTypeface(Typeface.MONOSPACE);
        t.setTextIsSelectable(true);
        t.setBackground(shape(t, BG, 10, 0));
        t.setPadding(dp(t, 12), dp(t, 10), dp(t, 12), dp(t, 10));
        t.setLayoutParams(new LinearLayout.LayoutParams(-1, -2));
    }
    private void compare(LinearLayout parent, String name, String yon, float fast, String ssh, float slow) {
        LinearLayout group = column(app);
        parent.addView(group, -1, -2);
        strong(group, name, 15);
        bar(group, "yon", yon, fast / slow, ACCENT);
        bar(group, "SSH", ssh, 1, 0xff77718c);
        group.setFocusable(true);
        group.setContentDescription(name + ": yon " + yon + ", SSH " + ssh);
        for (int i = 0; i < group.getChildCount(); i++)
            group.getChildAt(i).setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
    }
    private void bar(LinearLayout parent, String name, String value, float share, int color) {
        gap(parent, 8);
        LinearLayout words = row(parent);
        fill(text(words, name, 13, MUTED));
        text(words, value, 13, LIGHT).setTypeface(MEDIUM);
        gap(parent, 4);
        LinearLayout track = row(parent);
        View bar = new View(app);
        bar.setBackground(shape(bar, color, 3, 0));
        track.addView(bar, new LinearLayout.LayoutParams(0, dp(this, 6), share));
        track.addView(new Space(app), new LinearLayout.LayoutParams(0, 1, 1 - share));
    }
}
