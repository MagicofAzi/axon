package dev.axon.lab;

import android.app.Activity;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.File;
import java.nio.charset.StandardCharsets;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.function.Supplier;

public final class MainActivity extends Activity {
    private static final String PEER_NAME = "iPhone 17"; // Assigned counterpart in this demo.
    private static final int DISCOVER = 0, MESSAGES = 1, CHAT = 2;
    private static final int PAPER = Color.WHITE;
    private static final int SURFACE = Color.WHITE;
    private static final int INK = Color.parseColor("#171a20");
    private static final int MUTED = Color.parseColor("#5e6570");
    private static final int LINE = Color.parseColor("#e2e4e9");
    private static final int GREEN = Color.parseColor("#214cba");
    private static final int MINT = Color.parseColor("#eef2fc");
    private static final int BUBBLE = Color.parseColor("#214cba");
    private static final int WARM = Color.parseColor("#eef2fc");
    private static final int AMBER = Color.parseColor("#854718");

    private static final class Owner {
        final ExecutorService worker = Executors.newSingleThreadExecutor();
        final NativeLab.Session session;
        final NativeLab.Peer peer;
        Owner(File directory) {
            session = new NativeLab.Session(directory);
            peer = new NativeLab.Peer(new File(directory.getParentFile(), "axon-nearby-peer"));
        }
    }

    private Owner owner;
    private NativeLab.Snapshot snapshot;
    private NativeLab.Snapshot peerSnapshot;
    private String peerKey = "";
    private boolean remoteChat, peerSeen, peerOnline, peerConfigured;
    private String localDraft = "", peerDraft = "";
    private String localProblem, peerProblem;
    private boolean demoSent, demoArmed;
    private String demoMarker = "", lastDemoIDs = "";
    private boolean demo() {
        return (getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0
            && getIntent().getBooleanExtra("axon-device-check", false);
    }
    private NativeLab.Snapshot conversation() { return remoteChat ? peerSnapshot : snapshot; }
    private boolean showPeer() { return peerConfigured && (peerSeen || peerOnline || (peerSnapshot != null && !peerSnapshot.rows.isEmpty())); }
    private void openChat(boolean paired) {
        if (remoteChat != paired) {
            if (remoteChat) peerDraft = draft; else localDraft = draft;
            remoteChat = paired;
            draft = paired ? peerDraft : localDraft;
        }
        problem = paired ? peerProblem : localProblem;
        showPage(CHAT);
    }
    private String snapshotKey = "";
    private int page = DISCOVER;
    private int previousPage = MESSAGES;
    private boolean foreground;
    private int foregroundEpoch;
    private boolean wantConnection = true;
    private boolean commandedOnline;
    private boolean busy;
    private boolean polling;
    private boolean closed;
    private int operations;
    private String draft = "";
    private String problem;
    private boolean settingComposer;

    private LinearLayout pageHost, tabBar, tabDiscover, tabMessages, chatMessages, banner, composerRow;
    private ScrollView chatScroll;
    private EditText composer;
    private TextView sendButton, composerNote, bannerText, bannerAction, chatSubtitle;
    private final Handler handler = new Handler(Looper.getMainLooper());

    private final Runnable monitor = new Runnable() {
        @Override public void run() {
            if (!foreground || closed) return;
            if (!busy && !polling) {
                polling = true;
                int epoch = foregroundEpoch;
                owner.worker.execute(() -> {
                    NativeLab.Snapshot next = owner.session.poll().view;
                    NativeLab.Snapshot nearby = peerConfigured ? owner.peer.poll().view : null;
                    runOnUiThread(() -> {
                        polling = false;
                        if (foreground && !closed && epoch == foregroundEpoch) {
                            if (next != null) applySnapshot(next);
                            if (peerConfigured) applyPeer(nearby);
                        }
                    });
                });
            }
            handler.postDelayed(this, 250);
        }
    };

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        Object retained = getLastNonConfigurationInstance();
        owner = retained instanceof Owner ? (Owner) retained
                : new Owner(new File(getNoBackupFilesDir(), "axon-peer-journals"));
        peerConfigured = owner.peer.provisioned();
        Window window = getWindow();
        window.setStatusBarColor(PAPER);
        window.setNavigationBarColor(SURFACE);
        window.getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(PAPER);
        pageHost = new LinearLayout(this);
        pageHost.setOrientation(LinearLayout.VERTICAL);
        root.addView(pageHost, new LinearLayout.LayoutParams(-1, 0, 1));
        tabBar = buildTabs();
        root.addView(tabBar, new LinearLayout.LayoutParams(-1, dp(74)));
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets safe = insets.getInsets(android.view.WindowInsets.Type.systemBars()
                        | android.view.WindowInsets.Type.displayCutout() | android.view.WindowInsets.Type.ime());
                root.setPadding(safe.left, safe.top, safe.right, safe.bottom);
            }
            return insets;
        });
        setContentView(root);
        showPage(DISCOVER);
    }

    private LinearLayout buildTabs() {
        LinearLayout outer = new LinearLayout(this);
        outer.setOrientation(LinearLayout.VERTICAL);
        outer.setBackgroundColor(SURFACE);
        View line = new View(this);
        line.setBackgroundColor(LINE);
        outer.addView(line, new LinearLayout.LayoutParams(-1, dp(1)));
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setPadding(dp(22), dp(8), dp(22), dp(5));
        tabDiscover = tabItem(android.R.drawable.ic_menu_compass, "Discover", () -> showPage(DISCOVER));
        tabMessages = tabItem(android.R.drawable.ic_dialog_email, "Messages", () -> showPage(MESSAGES));
        row.addView(tabDiscover, new LinearLayout.LayoutParams(0, -1, 1));
        row.addView(tabMessages, new LinearLayout.LayoutParams(0, -1, 1));
        outer.addView(row, new LinearLayout.LayoutParams(-1, 0, 1));
        return outer;
    }

    private LinearLayout tabItem(int symbol, String title, Runnable action) {
        LinearLayout tab = new LinearLayout(this);
        tab.setOrientation(LinearLayout.VERTICAL);
        tab.setGravity(Gravity.CENTER);
        tab.setClickable(true);
        tab.setFocusable(true);
        tab.setContentDescription(title);
        android.widget.ImageView icon = new android.widget.ImageView(this);
        icon.setImageResource(symbol);
        icon.setColorFilter(MUTED);
        icon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        TextView label = text(title, 11, MUTED, false);
        label.setGravity(Gravity.CENTER);
        tab.addView(icon, new LinearLayout.LayoutParams(dp(22), dp(22)));
        tab.addView(label, new LinearLayout.LayoutParams(-2, -2));
        tab.setOnClickListener(v -> action.run());
        return tab;
    }

    private void updateTabs() {
        if (tabDiscover == null) return;
        styleTab(tabDiscover, page == DISCOVER);
        styleTab(tabMessages, page == MESSAGES);
    }

    private void styleTab(LinearLayout tab, boolean selected) {
        tab.setSelected(selected);
        ((android.widget.ImageView) tab.getChildAt(0)).setColorFilter(selected ? GREEN : MUTED);
        TextView label = (TextView) tab.getChildAt(1);
        label.setTextColor(selected ? GREEN : MUTED);
        label.setTypeface(Typeface.DEFAULT, selected ? Typeface.BOLD : Typeface.NORMAL);
    }

    private void showPage(int next) {
        if (next == CHAT && page != CHAT) previousPage = page;
        page = next;
        pageHost.removeAllViews();
        chatMessages = null; chatScroll = null; composer = null; sendButton = null; composerNote = null;
        banner = null; bannerText = null; bannerAction = null; chatSubtitle = null;
        if (next == CHAT) {
            tabBar.setVisibility(View.GONE);
            buildChatPage();
        } else {
            tabBar.setVisibility(View.VISIBLE);
            updateTabs();
            if (next == DISCOVER) buildDiscover(); else buildMessages();
        }
    }

    private void buildDiscover() {
        LinearLayout content = listContent("Discover");
        content.addView(sectionLabel("Paired device"));
        LinearLayout nearby = showPeer()
                ? cardRow(PEER_NAME, peerOnline ? "Online" : "Offline · reconnecting", "›", () -> openChat(true), true, true)
                : cardRow(peerConfigured ? "Looking for " + PEER_NAME + "…" : "No paired device",
                    peerConfigured ? "Keep Axon open on both devices." : "Axon doesn’t scan for other devices.", "", null, true, false);
        content.addView(nearby);
        addRowDivider(content);
        space(content, 21);
        content.addView(sectionLabel("On this device"));
        content.addView(cardRow("Local chat", "Write and save notes on this device", "›", () -> openChat(false)));
        addRowDivider(content);
    }

    private void buildMessages() {
        LinearLayout content = listContent("Messages");
        if (showPeer()) {
            content.addView(sectionLabel(peerOnline ? "Paired · Online" : "Paired · Offline"));
            content.addView(cardRow(PEER_NAME, preview(peerSnapshot), "›", () -> openChat(true), true, false));
            addRowDivider(content);
            space(content, 21);
        }
        content.addView(sectionLabel("On this device"));
        content.addView(cardRow("Local chat", preview(snapshot), "›", () -> openChat(false)));
        addRowDivider(content);
    }

    private String preview(NativeLab.Snapshot view) {
        List<NativeLab.Row> rows = view == null ? null : view.rows;
        NativeLab.Row last = rows == null || rows.isEmpty() ? null : rows.get(rows.size() - 1);
        return last == null ? "No messages yet"
                : (last.side == 0 && last.status == 1 ? "Not confirmed · " : "") + last.text;
    }

    private LinearLayout listContent(String heading) {
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(true);
        LinearLayout content = column(20, 19, 20, 22);
        TextView title = text(heading, 34, INK, true);
        if (android.os.Build.VERSION.SDK_INT >= 28) title.setAccessibilityHeading(true);
        content.addView(title);
        space(content, 21);
        scroll.addView(content);
        pageHost.addView(scroll, new LinearLayout.LayoutParams(-1, -1));
        return content;
    }

    private TextView sectionLabel(String title) {
        TextView label = text(title, 13, MUTED, true);
        if (android.os.Build.VERSION.SDK_INT >= 28) label.setAccessibilityHeading(true);
        return label;
    }

    private void space(LinearLayout parent, int height) {
        parent.addView(new View(this), new LinearLayout.LayoutParams(-1, dp(height)));
    }

    private void addRowDivider(LinearLayout parent) {
        View separator = new View(this);
        separator.setBackgroundColor(LINE);
        LinearLayout.LayoutParams rule = new LinearLayout.LayoutParams(-1, dp(1));
        rule.setMarginStart(dp(53));
        parent.addView(separator, rule);
    }

    private LinearLayout cardRow(String title, String detail, String arrow, Runnable action) {
        return cardRow(title, detail, arrow, action, false, false);
    }

    private LinearLayout cardRow(String title, String detail, String arrow, Runnable action, boolean phone, boolean status) {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.HORIZONTAL);
        card.setGravity(Gravity.CENTER_VERTICAL);
        card.setPadding(0, dp(10), 0, dp(10));
        if (action != null) {
            card.setClickable(true);
            card.setFocusable(true);
        }
        card.addView(new AxonArt.ChatIconView(this, phone), new LinearLayout.LayoutParams(dp(40), dp(40)));
        LinearLayout copy = new LinearLayout(this);
        copy.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams copyParams = new LinearLayout.LayoutParams(0, -2, 1);
        copyParams.leftMargin = dp(13); copyParams.rightMargin = dp(8);
        copy.addView(text(title, 17, INK, true));
        TextView desc = text(detail, 13, MUTED, false);
        desc.setMaxLines(2);
        desc.setEllipsize(android.text.TextUtils.TruncateAt.END);
        if (status) {
            LinearLayout subtitle = new LinearLayout(this);
            subtitle.setGravity(Gravity.CENTER_VERTICAL);
            View dot = new View(this);
            dot.setBackground(rounded(peerOnline ? GREEN : MUTED, 3, 0));
            LinearLayout.LayoutParams d = new LinearLayout.LayoutParams(dp(6), dp(6));
            d.setMarginEnd(dp(6));
            subtitle.addView(dot, d);
            subtitle.addView(desc);
            copy.addView(subtitle);
        } else copy.addView(desc);
        card.addView(copy, copyParams);
        card.addView(text(arrow, 18, GREEN, true));
        if (action != null) card.setOnClickListener(v -> action.run());
        return card;
    }

    private void buildChatPage() {
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.setBackgroundColor(PAPER);
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setBackgroundColor(SURFACE);
        header.setPadding(dp(10), dp(7), dp(16), dp(7));
        TextView back = text("‹", 31, GREEN, false);
        back.setGravity(Gravity.CENTER);
        back.setContentDescription(previousPage == DISCOVER ? "Back to Discover" : "Back to Messages");
        back.setClickable(true);
        back.setOnClickListener(v -> showPage(previousPage));
        header.addView(back, new LinearLayout.LayoutParams(dp(44), dp(44)));
        header.addView(new View(this), new LinearLayout.LayoutParams(0, 1, 1));
        LinearLayout headerCopy = new LinearLayout(this);
        headerCopy.setOrientation(LinearLayout.VERTICAL);
        headerCopy.setGravity(Gravity.CENTER);
        headerCopy.addView(text(remoteChat ? PEER_NAME : "Local chat", 16, INK, true));
        chatSubtitle = text(remoteChat ? (peerOnline ? "Online" : "Offline") : "Only on this device", 12, MUTED, false);
        headerCopy.addView(chatSubtitle);
        header.addView(headerCopy);
        header.addView(new View(this), new LinearLayout.LayoutParams(0, 1, 1));
        header.addView(new View(this), new LinearLayout.LayoutParams(dp(44), 1));
        page.addView(header, new LinearLayout.LayoutParams(-1, -2));
        View divider = new View(this);
        divider.setBackgroundColor(LINE);
        page.addView(divider, new LinearLayout.LayoutParams(-1, dp(1)));

        banner = new LinearLayout(this);
        banner.setOrientation(LinearLayout.HORIZONTAL);
        banner.setGravity(Gravity.CENTER_VERTICAL);
        banner.setBackgroundColor(WARM);
        banner.setPadding(dp(13), dp(8), dp(8), dp(8));
        bannerText = text("", 12, INK, false);
        banner.addView(bannerText, new LinearLayout.LayoutParams(0, -2, 1));
        bannerAction = text("Try again", 12, GREEN, true);
        bannerAction.setPadding(dp(8), dp(5), dp(4), dp(5));
        bannerAction.setClickable(true);
        bannerAction.setOnClickListener(v -> reconnect());
        banner.addView(bannerAction);
        banner.setVisibility(View.GONE);
        page.addView(banner, new LinearLayout.LayoutParams(-1, -2));

        chatScroll = new ScrollView(this);
        chatScroll.setFillViewport(true);
        chatMessages = new LinearLayout(this);
        chatMessages.setOrientation(LinearLayout.VERTICAL);
        chatMessages.setPadding(dp(21), dp(19), dp(21), dp(19));
        chatScroll.addView(chatMessages);
        page.addView(chatScroll, new LinearLayout.LayoutParams(-1, 0, 1));

        View composerDivider = new View(this);
        composerDivider.setBackgroundColor(LINE);
        page.addView(composerDivider, new LinearLayout.LayoutParams(-1, dp(1)));
        LinearLayout composerArea = new LinearLayout(this);
        composerArea.setOrientation(LinearLayout.VERTICAL);
        composerArea.setBackgroundColor(SURFACE);
        composerArea.setPadding(dp(15), dp(10), dp(15), dp(9));
        composerRow = new LinearLayout(this);
        composerRow.setOrientation(LinearLayout.HORIZONTAL);
        composerRow.setGravity(Gravity.BOTTOM);
        composer = new EditText(this);
        composer.setHint("Message");
        composer.setHintTextColor(MUTED);
        composer.setTextColor(INK);
        composer.setTextSize(16);
        composer.setBackground(rounded(Color.parseColor("#f6f7f9"), 22, LINE));
        composer.setPadding(dp(14), dp(10), dp(14), dp(10));
        composer.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES);
        composer.setMaxLines(4);
        composer.setMinHeight(dp(46));
        composer.setContentDescription("Message composer");
        settingComposer = true;
        composer.setText(draft);
        settingComposer = false;
        composer.addTextChangedListener(new TextWatcher() {
            public void beforeTextChanged(CharSequence s, int start, int count, int after) { }
            public void onTextChanged(CharSequence s, int start, int before, int count) {
                if (!settingComposer) { draft = s.toString(); updateComposer(); }
            }
            public void afterTextChanged(Editable s) { }
        });
        LinearLayout.LayoutParams ep = new LinearLayout.LayoutParams(0, -2, 1);
        ep.rightMargin = dp(9);
        composerRow.addView(composer, ep);
        sendButton = text("↑", 22, MUTED, true);
        sendButton.setGravity(Gravity.CENTER);
        sendButton.setIncludeFontPadding(false);
        sendButton.setContentDescription("Send");
        sendButton.setClickable(true);
        sendButton.setFocusable(true);
        sendButton.setOnClickListener(v -> submit());
        composerRow.addView(sendButton, new LinearLayout.LayoutParams(dp(46), dp(46)));
        composerArea.addView(composerRow);
        composerNote = text("", 11, MUTED, false);
        composerNote.setPadding(dp(3), dp(4), dp(3), 0);
        composerNote.setVisibility(View.GONE);
        composerArea.addView(composerNote);
        page.addView(composerArea, new LinearLayout.LayoutParams(-1, -2));
        pageHost.addView(page, new LinearLayout.LayoutParams(-1, -1));
        renderChatMessages();
        updateComposer();
        updateBanner();
    }

    private void renderChatMessages() {
        if (chatMessages == null) return;
        chatMessages.removeAllViews();
        NativeLab.Snapshot current = conversation();
        List<NativeLab.Row> rows = current == null ? java.util.Collections.emptyList() : current.rows;
        if (rows.isEmpty()) {
            chatMessages.setGravity(Gravity.CENTER);
            TextView title = text("No messages yet", 16, INK, true);
            title.setGravity(Gravity.CENTER);
            chatMessages.addView(title, new LinearLayout.LayoutParams(-1, -2));
            TextView detail = text(remoteChat ? "Send a message when the paired device is online." : "Write a note to get started.", 14, MUTED, false);
            detail.setGravity(Gravity.CENTER);
            chatMessages.addView(detail, new LinearLayout.LayoutParams(-1, -2));
        } else {
            chatMessages.setGravity(Gravity.BOTTOM);
            for (NativeLab.Row row : rows) addBubble(row);
        }
        chatScroll.post(() -> chatScroll.fullScroll(View.FOCUS_DOWN));
    }

    private void addBubble(NativeLab.Row row) {
        boolean outgoing = row.side == 0;
        LinearLayout group = new LinearLayout(this);
        group.setOrientation(LinearLayout.VERTICAL);
        group.setGravity(outgoing ? Gravity.END : Gravity.START);
        TextView bubble = text(row.text, 16, outgoing ? Color.WHITE : INK, false);
        bubble.setLineSpacing(0f, 1.08f);
        bubble.setPadding(dp(14), dp(11), dp(14), dp(11));
        bubble.setBackground(rounded(outgoing ? BUBBLE : Color.parseColor("#f0f1f4"), 17, 0));
        bubble.setTextIsSelectable(true);
        LinearLayout.LayoutParams bp = new LinearLayout.LayoutParams(-2, -2);
        group.addView(bubble, bp);
        if (outgoing) {
            LinearLayout meta = new LinearLayout(this);
            meta.setOrientation(LinearLayout.HORIZONTAL);
            meta.setGravity(Gravity.CENTER_VERTICAL);
            if (row.status == 2) {
                meta.addView(text(remoteChat ? "Received by peer" : "Saved on this device", 11, MUTED, false));
            } else if (row.status == 1) {
                meta.addView(text("!  Not confirmed", 11, AMBER, true));
                TextView retry = text("Retry", 11, GREEN, true);
                retry.setPadding(dp(10), dp(2), dp(4), dp(2));
                retry.setClickable(true);
                retry.setContentDescription("Retry message");
                retry.setOnClickListener(v -> { if (foreground && connected() && !busy) {
                        if (remoteChat) perform(() -> owner.peer.retry(row.id), null, true);
                        else perform(() -> owner.session.retry(row.side, row.id), null);
                    } });
                meta.addView(retry);
            } else {
                meta.addView(text("Pending", 11, MUTED, false));
            }
            LinearLayout.LayoutParams mp = new LinearLayout.LayoutParams(-2, -2);
            mp.topMargin = dp(4); mp.rightMargin = dp(4);
            group.addView(meta, mp);
        }
        LinearLayout.LayoutParams gp = new LinearLayout.LayoutParams(-1, -2);
        gp.bottomMargin = dp(12);
        chatMessages.addView(group, gp);
    }

    private void updateComposer() {
        if (composer == null || sendButton == null) return;
        int bytes = draft.getBytes(StandardCharsets.UTF_8).length;
        boolean canSend = foreground && connected() && !closed && !busy && bytes <= NativeLab.LIMIT && !draft.trim().isEmpty();
        sendButton.setEnabled(canSend);
        sendButton.setTextColor(canSend ? Color.WHITE : MUTED);
        sendButton.setBackground(rounded(canSend ? BUBBLE : MINT, 23, 0));
        if (composerNote == null) return;
        String note = "";
        if (bytes > NativeLab.LIMIT) note = "Message is too long. Shorten it to send.";
        else if (busy && connected()) note = remoteChat ? "Sending…" : "Saving…";
        composerNote.setText(note);
        composerNote.setTextColor(bytes > NativeLab.LIMIT ? AMBER : MUTED);
        composerNote.setVisibility(note.isEmpty() ? View.GONE : View.VISIBLE);
    }

    private void updateBanner() {
        if (banner == null) return;
        boolean show = problem != null || !connected();
        banner.setVisibility(show ? View.VISIBLE : View.GONE);
        if (show) {
            bannerText.setText(problem != null ? problem : remoteChat ? "Paired device is offline. Reconnecting…" : "Opening Local chat…");
            bannerAction.setVisibility(problem != null && !connected() ? View.VISIBLE : View.GONE);
        }
    }

    private void submit() {
        if (!foreground || connected() == false || busy || closed) return;
        int bytes = draft.getBytes(StandardCharsets.UTF_8).length;
        if (bytes > NativeLab.LIMIT || draft.trim().isEmpty()) return;
        String text = draft;
        draft = "";
        settingComposer = true;
        composer.setText("");
        settingComposer = false;
        updateComposer();
        if (remoteChat) perform(() -> owner.peer.send(text), text, true);
        else perform(() -> owner.session.send(0, text, false), text);
    }

    private void reconnect() {
        if (!foreground || busy || connected()) return;
        if (remoteChat) { perform(owner.peer::connect, null, true); return; }
        commandedOnline = false;
        problem = null;
        reconcile();
    }

    private boolean connected() { return remoteChat ? foreground && peerOnline : snapshot != null && snapshot.connected; }

    private void reconcile() {
        if (busy || closed) return;
        boolean desired = foreground && wantConnection;
        if (desired != commandedOnline) {
            commandedOnline = desired;
            perform(desired ? owner.session::connect : owner.session::disconnect, null);
        }
    }

    private void perform(Supplier<NativeLab.Outcome> work, String restore) { perform(work, restore, false); }
    private void perform(Supplier<NativeLab.Outcome> work, String restore, boolean paired) {
        int epoch = foregroundEpoch;
        operations++;
        busy = true;
        if (remoteChat == paired) problem = null;
        updateComposer();
        updateBanner();
        owner.worker.execute(() -> {
            NativeLab.Outcome result;
            try { result = work.get(); }
            catch (LinkageError failure) { result = new NativeLab.Outcome(-4, null); }
            NativeLab.Outcome completed = result;
            runOnUiThread(() -> {
                if (closed) return;
                busy = --operations != 0;
                if (paired && foreground && epoch == foregroundEpoch) applyPeer(completed.view);
                if (!paired && completed.view != null) snapshot = completed.view;
                String error = completed.code >= 0 && completed.view != null ? null
                        : completed.code == -5 ? "This conversation has reached its message limit."
                        : paired ? "Message or connection couldn’t be confirmed. Check the conversation before retrying."
                        : completed.code == -6 ? "Axon couldn’t open or save your local chat. Existing messages weren’t reset."
                        : "Axon couldn’t complete that action. Try again when connected.";
                if (paired) peerProblem = error; else localProblem = error;
                if (remoteChat == paired) problem = error;
                if (error != null && restore != null && completed.code != -6 && completed.code != -2) {
                    if (remoteChat == paired && draft.isEmpty()) {
                        draft = restore;
                        settingComposer = true;
                        if (composer != null) composer.setText(restore);
                        settingComposer = false;
                    } else if (remoteChat != paired && paired && peerDraft.isEmpty()) peerDraft = restore;
                    else if (remoteChat != paired && !paired && localDraft.isEmpty()) localDraft = restore;
                }
                renderAfterSnapshot();
                if (error == null && !paired) reconcile();
                updateComposer();
            });
        });
    }

    private void applySnapshot(NativeLab.Snapshot next) {
        String key = keyOf(next);
        if (key.equals(snapshotKey) && snapshot != null) return;
        snapshot = next;
        snapshotKey = key;
        renderAfterSnapshot();
    }

    private void applyPeer(NativeLab.Snapshot next) {
        boolean online = next != null && next.connected;
        boolean changed = online != peerOnline;
        peerOnline = online;
        if (online) peerSeen = true;
        if (next != null) {
            String key = keyOf(next);
            changed |= !key.equals(peerKey);
            peerKey = key;
            peerSnapshot = next;
        }
        if (changed) renderAfterSnapshot();
        if (demo() && next != null && foreground) {
            StringBuilder m = new StringBuilder("online=").append(online).append(" rows=");
            for (NativeLab.Row row : next.rows) m.append(row.side).append(':').append(row.status).append(':').append(row.text).append('|');
            if (!m.toString().equals(demoMarker)) { demoMarker = m.toString(); android.util.Log.i("AxonDevice", demoMarker); }
            int withhold = getIntent().getIntExtra("axon-device-withhold", 0);
            if (!demoArmed && online && withhold > 0) {
                demoArmed = true;
                owner.worker.execute(() -> {
                    int code = owner.peer.withholdReceipt(withhold);
                    android.util.Log.i("AxonDevice", "withhold id=" + withhold + " code=" + code);
                });
            }
            if (!m.toString().equals(lastDemoIDs)) {
                lastDemoIDs = m.toString();
                StringBuilder ids = new StringBuilder("row_ids=");
                for (NativeLab.Row row : next.rows) ids.append(row.side).append(':').append(row.id).append('|');
                android.util.Log.i("AxonDevice", ids.toString());
            }
            String toSend = getIntent().getStringExtra("axon-device-send");
            if (!busy && online && !demoSent && toSend != null) {
                demoSent = true; openChat(true); perform(() -> owner.peer.send(toSend), toSend, true);
            } else if (online && page != CHAT && getIntent().getBooleanExtra("axon-device-chat", false)) openChat(true);
            if (page != MESSAGES && getIntent().getBooleanExtra("axon-device-messages", false)) showPage(MESSAGES);
        }
    }

    private void renderAfterSnapshot() {
        if (page == CHAT) {
            if (chatSubtitle != null && remoteChat) chatSubtitle.setText(peerOnline ? "Online" : "Offline");
            renderChatMessages();
            updateComposer();
            updateBanner();
        } else {
            showPage(page);
        }
    }

    private String keyOf(NativeLab.Snapshot s) {
        StringBuilder b = new StringBuilder();
        b.append(s.connected).append('|').append(s.inboxA).append('|').append(s.inboxB);
        for (NativeLab.Row row : s.rows) b.append('|').append(row.side).append(':').append(row.id).append(':').append(row.status).append(':').append(row.text);
        return b.toString();
    }

    private LinearLayout column(int l, int t, int r, int b) {
        LinearLayout content = new LinearLayout(this);
        content.setOrientation(LinearLayout.VERTICAL);
        content.setPadding(dp(l), dp(t), dp(r), dp(b));
        return content;
    }

    private GradientDrawable rounded(int fill, int radiusDp, int stroke) {
        GradientDrawable d = new GradientDrawable();
        d.setShape(GradientDrawable.RECTANGLE);
        d.setColor(fill);
        d.setCornerRadius(dp(radiusDp));
        if (stroke != 0) d.setStroke(dp(1), stroke);
        return d;
    }

    private TextView text(String value, int sp, int color, boolean bold) {
        TextView v = new TextView(this);
        v.setText(value);
        v.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        v.setTextColor(color);
        if (bold) v.setTypeface(Typeface.DEFAULT_BOLD);
        return v;
    }

    private int dp(int value) { return Math.round(value * getResources().getDisplayMetrics().density); }

    @Override protected void onStart() {
        super.onStart();
        foreground = true;
        int epoch = ++foregroundEpoch;
        handler.post(monitor);
        if (peerConfigured) owner.worker.execute(() -> {
            NativeLab.Snapshot next = owner.peer.connect().view;
            runOnUiThread(() -> { if (foreground && !closed && foregroundEpoch == epoch) applyPeer(next); });
        });
        problem = null;
        reconcile();
        renderAfterSnapshot();
    }

    @Override protected void onStop() {
        foreground = false;
        ++foregroundEpoch;
        handler.removeCallbacks(monitor);
        commandedOnline = false;
        peerOnline = false;
        owner.worker.execute(owner.peer::close);
        perform(owner.session::disconnect, null);
        super.onStop();
    }

    @Override public void onBackPressed() {
        if (page == CHAT) { showPage(previousPage); return; }
        super.onBackPressed();
    }

    @Override public Object onRetainNonConfigurationInstance() { return owner; }

    @Override protected void onDestroy() {
        closed = true;
        if (!isChangingConfigurations()) {
            owner.worker.execute(owner.session::close);
            owner.worker.execute(owner.peer::close);
            owner.worker.shutdown();
        }
        super.onDestroy();
    }
}
