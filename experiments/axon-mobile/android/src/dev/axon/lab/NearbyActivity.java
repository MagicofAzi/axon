package dev.axon.lab;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.Uri;
import android.provider.Settings;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.File;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

public final class NearbyActivity extends Activity {
    private static final String TYPE = "_axon-chat._tcp.";
    private static final int PORT = 49164, PERMISSION = 7;
    private static final int INK = 0xff171a20, MUTED = 0xff5e6570, BLUE = 0xff214cba, PAPER = Color.WHITE;
    private final Handler ui = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private final NativeLab.LanPeer peer = new NativeLab.LanPeer();
    private final Map<String, Candidate> candidates = new LinkedHashMap<>();
    private final Map<String, NsdManager.ServiceInfoCallback> resolvers = new LinkedHashMap<>();
    private NsdManager nsd;
    private NsdManager.DiscoveryListener browse;
    private NsdManager.RegistrationListener advertise;
    private Wifi wifi;
    private byte[] root;
    private String own, chosen, accepted, dismissed, error, linkKey, rowKey = "";
    private String draft = "";
    private boolean foreground, online, polling, acting, started, failed;
    private int epoch, linkEpoch, page;
    private long deadline, nextOpen;
    private NativeLab.Snapshot view;
    private LinearLayout shell, body, bubbles;
    private TextView subtitle;
    private EditText input;
    private Button send;
    private ScrollView timeline;

    private static final class Wifi {
        final Network network; final int ip, prefix;
        Wifi(Network n, int ip, int prefix) { network = n; this.ip = ip; this.prefix = prefix; }
        boolean same(Wifi w) { return w != null && network.equals(w.network) && ip == w.ip && prefix == w.prefix; }
    }
    private static final class Candidate {
        final String id, platform; final int ip;
        Candidate(String id, String platform, int ip) { this.id = id; this.platform = platform; this.ip = ip; }
        String title() { return platform + " · " + id.substring(0, 8); }
    }
    private static String hex(byte[] values) {
        StringBuilder b = new StringBuilder();
        for (byte v : values) b.append(Character.forDigit((v >> 4) & 15, 16)).append(Character.forDigit(v & 15, 16));
        return b.toString();
    }
    private static byte[] unhex(String text) {
        byte[] raw = new byte[16];
        for (int i = 0; i < 16; i++) raw[i] = (byte) Integer.parseInt(text.substring(2*i, 2*i+2), 16);
        return raw;
    }
    private static int ip(InetAddress address) {
        int n = 0;
        for (byte b : address.getAddress()) n = n << 8 | (b & 255);
        return n;
    }
    private Wifi wifiAddress() {
        ConnectivityManager manager = getSystemService(ConnectivityManager.class);
        for (Network network : manager.getAllNetworks()) {
            NetworkCapabilities caps = manager.getNetworkCapabilities(network);
            LinkProperties props = manager.getLinkProperties(network);
            if (caps == null || !caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) || props == null) continue;
            for (LinkAddress addr : props.getLinkAddresses()) if (addr.getAddress() instanceof Inet4Address
                    && (addr.getAddress().isSiteLocalAddress() || addr.getAddress().isLinkLocalAddress())
                    && addr.getPrefixLength() >= 8 && addr.getPrefixLength() <= 30)
                return new Wifi(network, ip(addr.getAddress()), addr.getPrefixLength());
        }
        return null;
    }
    private boolean allowed() {
        return Build.VERSION.SDK_INT < 37 || checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED;
    }
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        nsd = getSystemService(NsdManager.class);
        root = new File(getNoBackupFilesDir(), "nearby").getAbsolutePath().getBytes(StandardCharsets.UTF_8);
        accepted = getPreferences(MODE_PRIVATE).getString("peer", null);
        if (accepted != null && !accepted.matches("[a-f0-9]{32}")) accepted = null;
        shell = new LinearLayout(this); shell.setOrientation(LinearLayout.VERTICAL); shell.setBackgroundColor(PAPER);
        shell.setOnApplyWindowInsetsListener((v, insets) -> {
            android.graphics.Insets t = insets.getInsets(android.view.WindowInsets.Type.systemBars() | android.view.WindowInsets.Type.ime());
            v.setPadding(t.left, t.top, t.right, t.bottom); return insets;
        });
        setContentView(shell); render();
    }
    @Override public void onRequestPermissionsResult(int request, String[] names, int[] results) {
        super.onRequestPermissionsResult(request, names, results);
        if (request == PERMISSION) { failed = false; error = allowed() ? null : "Local network access was denied."; render(); }
    }
    @Override protected void onResume() {
        super.onResume(); foreground = true;
        int run = ++epoch; String verified = accepted;
        worker.execute(() -> {
            byte[] id = NativeLab.nearbyIdentity(root);
            NativeLab.Snapshot retained = verified == null ? null : NativeLab.nearbyRead(root, unhex(verified));
            ui.post(() -> { if (!foreground || run != epoch) return; own = id == null ? null : hex(id);
                if (verified != null && verified.equals(accepted) && retained != null) view = retained;
                if (own == null) error = "Couldn’t open this device’s identity.";
                render(); tick(); });
        });
    }
    @Override protected void onPause() {
        foreground = false; ++epoch; ui.removeCallbacks(loop); stopDiscovery(); closeLink(); chosen = null;
        super.onPause();
    }
    @Override protected void onDestroy() { worker.shutdown(); super.onDestroy(); }
    private final Runnable loop = this::tick;
    private void tick() {
        if (!foreground) return;
        if (own != null && allowed()) {
            Wifi now = wifiAddress();
            if (wifi == null ? now != null : !wifi.same(now)) {
                stopDiscovery(); closeLink(); wifi = now; error = null; failed = false; render();
            }
            if (wifi != null && !started && !failed) startDiscovery();
            if (chosen != null && accepted == null && SystemClock.elapsedRealtime() > deadline) {
                chosen = null; closeLink(); error = "Connection not confirmed. Both people must tap Connect."; render();
            }
            reconcile();
        } else if (started) { stopDiscovery(); closeLink(); render(); }
        ui.postDelayed(loop, 600);
    }
    private void closeLink() {
        ++linkEpoch; online = false; polling = false; acting = false; linkKey = null;
        worker.execute(peer::close);
    }
    private void stopDiscovery() {
        started = false;
        NsdManager.DiscoveryListener old = browse; browse = null;
        NsdManager.RegistrationListener oldAd = advertise; advertise = null;
        if (old != null) try { nsd.stopServiceDiscovery(old); } catch (RuntimeException ignored) { }
        if (oldAd != null) try { nsd.unregisterService(oldAd); } catch (RuntimeException ignored) { }
        for (NsdManager.ServiceInfoCallback r : resolvers.values())
            try { nsd.unregisterServiceInfoCallback(r); } catch (RuntimeException ignored) { }
        resolvers.clear(); candidates.clear();
    }
    private void failure(String why, int code) {
        error = why + " (" + code + ")."; failed = true;
        stopDiscovery(); closeLink(); render();
    }
    private void startDiscovery() {
        started = true;
        advertise = new NsdManager.RegistrationListener() {
            public void onServiceRegistered(NsdServiceInfo info) { }
            public void onServiceUnregistered(NsdServiceInfo info) { }
            public void onRegistrationFailed(NsdServiceInfo info, int code) {
                if (advertise == this) failure("Couldn’t announce this device", code);
            }
            public void onUnregistrationFailed(NsdServiceInfo info, int code) { }
        };
        browse = new NsdManager.DiscoveryListener() {
            public void onDiscoveryStarted(String type) { }
            public void onDiscoveryStopped(String type) { }
            public void onStartDiscoveryFailed(String type, int code) { if (browse == this) failure("Couldn’t search Wi-Fi", code); }
            public void onStopDiscoveryFailed(String type, int code) { }
            public void onServiceFound(NsdServiceInfo info) { if (browse == this) resolve(info); }
            public void onServiceLost(NsdServiceInfo info) { if (browse == this) lost(info.getServiceName()); }
        };
        NsdServiceInfo service = new NsdServiceInfo();
        service.setServiceName("Axon-" + own); service.setServiceType(TYPE); service.setPort(PORT);
        service.setAttribute("os", "Android"); service.setNetwork(wifi.network);
        try {
            nsd.registerService(service, NsdManager.PROTOCOL_DNS_SD, getMainExecutor(), advertise);
            nsd.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, wifi.network, getMainExecutor(), browse);
        } catch (RuntimeException e) { failure("Local network discovery is unavailable", 0); }
    }
    private void lost(String name) {
        NsdManager.ServiceInfoCallback old = resolvers.remove(name);
        if (old != null) try { nsd.unregisterServiceInfoCallback(old); } catch (RuntimeException ignored) { }
        candidates.remove(name); reconcile(); render();
    }
    private void resolve(NsdServiceInfo old) {
        String name = old.getServiceName();
        if (name == null || !name.matches("Axon-[a-f0-9]{32}") || name.equals("Axon-" + own)
                || resolvers.containsKey(name) || resolvers.size() >= 16) return;
        NsdManager.ServiceInfoCallback callback = new NsdManager.ServiceInfoCallback() {
            public void onServiceInfoCallbackRegistrationFailed(int code) {
                if (resolvers.get(name) == this) { resolvers.remove(name); error = "Couldn’t resolve one nearby device (" + code + ")."; render(); }
            }
            public void onServiceUpdated(NsdServiceInfo info) {
                if (resolvers.get(name) != this || wifi == null || info.getPort() != PORT) return;
                if (info.getNetwork() != null && !wifi.network.equals(info.getNetwork())) return;
                int mask = -1 << (32 - wifi.prefix);
                boolean found = false;
                for (InetAddress a : info.getHostAddresses()) if (a instanceof Inet4Address && ip(a) != wifi.ip
                        && (a.isSiteLocalAddress() || a.isLinkLocalAddress()) && (ip(a) & mask) == (wifi.ip & mask)) {
                    byte[] os = info.getAttributes().get("os");
                    String platform = os != null && "iPhone".equals(new String(os, StandardCharsets.UTF_8)) ? "iPhone" : "Android";
                    candidates.put(name, new Candidate(name.substring(5), platform, ip(a))); found = true; break;
                }
                if (!found) candidates.remove(name);
                reconcile(); if (page != 2) render();
            }
            public void onServiceLost() { if (resolvers.get(name) == this) lost(name); }
            public void onServiceInfoCallbackUnregistered() { }
        };
        try { resolvers.put(name, callback); nsd.registerServiceInfoCallback(old, getMainExecutor(), callback); }
        catch (RuntimeException e) { resolvers.remove(name); error = "Couldn’t resolve a nearby device."; render(); }
    }
    private void reconcile() {
        String target = accepted != null ? accepted : chosen;
        Candidate candidate = candidates.get("Axon-" + target);
        if (!foreground || wifi == null || target == null || candidate == null) {
            if (linkKey != null) { closeLink(); showChange(); }
            return;
        }
        Wifi net = wifi;
        String key = target + ":" + net.ip + ":" + candidate.ip;
        if (!key.equals(linkKey)) {
            if (SystemClock.elapsedRealtime() < nextOpen) return;
            closeLink(); linkKey = key; int generation = linkEpoch;
            worker.execute(() -> {
                boolean ok = peer.open(root, unhex(candidate.id), net.ip, candidate.ip, net.prefix);
                ui.post(() -> {
                    if (generation != linkEpoch || !foreground) return;
                    if (!ok) { closeLink(); nextOpen = SystemClock.elapsedRealtime() + 2000;
                        error = "Couldn’t open the Wi-Fi connection. Retrying…"; showChange(); }
                });
            });
        }
        if (polling || acting) return;
        polling = true; int generation = linkEpoch;
        worker.execute(() -> {
            NativeLab.Snapshot result = peer.poll();
            ui.post(() -> {
                if (generation != linkEpoch || !foreground) return;
                polling = false;
                if (result == null) return;
                boolean changed = online != result.connected;
                online = result.connected;
                if (online && accepted == null) {
                    if (!getPreferences(MODE_PRIVATE).edit().putString("peer", candidate.id).putString("platform", candidate.platform).commit()) {
                        chosen = null; closeLink(); error = "Couldn’t save this connection."; showChange(); return;
                    }
                    accepted = candidate.id; chosen = null; error = null; changed = true;
                }
                StringBuilder fingerprint = new StringBuilder();
                for (NativeLab.Row row : result.rows) fingerprint.append(row.side).append(':').append(row.id).append(':').append(row.status).append(':').append(row.text).append('\n');
                if (!rowKey.contentEquals(fingerprint)) { rowKey = fingerprint.toString(); changed = true; }
                view = result;
                if (online && error != null && error.startsWith("Couldn’t open the Wi-Fi")) { error = null; changed = true; }
                if (changed) showChange();
            });
        });
    }
    private void select(Candidate c) {
        if (accepted != null || !candidates.containsKey("Axon-" + c.id)) return;
        closeLink(); error = null; chosen = c.id; deadline = SystemClock.elapsedRealtime() + 45000;
        nextOpen = 0; reconcile(); render();
    }

    private void confirmForget() {
        new android.app.AlertDialog.Builder(this).setTitle("Forget this connection?")
            .setMessage("Axon will stop reconnecting from this device. To reconnect, choose Connect again. History stays on this device, separate from other conversations.")
            .setNegativeButton("Cancel", null).setPositiveButton("Forget", (dialog, which) -> {
                if (!getPreferences(MODE_PRIVATE).edit().remove("peer").remove("platform").commit()) {
                    error = "Couldn’t forget this connection."; render(); return;
                }
                closeLink(); accepted=null; chosen=null; dismissed=null;
                draft=""; view=null; rowKey=""; error=null; page=0; render();
            }).show();
    }
    private int dp(int n) { return Math.round(n * getResources().getDisplayMetrics().density); }
    private TextView label(String s, int size, int color, boolean bold) {
        TextView t = new TextView(this); t.setText(s); t.setTextSize(size); t.setTextColor(color);
        if (bold) t.setTypeface(Typeface.DEFAULT_BOLD); return t;
    }
    private GradientDrawable shape(int color, int radius) {
        GradientDrawable d = new GradientDrawable(); d.setColor(color); d.setCornerRadius(dp(radius)); return d;
    }
    private Button button(String title, Runnable run) { return button(title, run, false); }
    private Button button(String title, Runnable run, boolean primary) {
        Button b = new Button(this); b.setText(title); b.setAllCaps(false); b.setTextSize(15); b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setMinHeight(dp(44)); b.setMinimumHeight(dp(44)); b.setMinWidth(0); b.setMinimumWidth(0);
        b.setPadding(dp(14),dp(7),dp(14),dp(7)); b.setStateListAnimator(null);
        style(b, primary, true); b.setOnClickListener(v -> run.run()); return b;
    }
    private void style(Button b, boolean primary, boolean enabled) {
        b.setTextColor(!enabled ? MUTED : primary ? PAPER : BLUE);
        b.setBackground(new RippleDrawable(ColorStateList.valueOf(0x22214cba),
                shape(!enabled ? 0xfff2f3f5 : primary ? BLUE : 0xffeef2fc,12), null));
    }
    private void peerRow(String name, String detail, Runnable run) {
        LinearLayout row = new LinearLayout(this); row.setGravity(Gravity.CENTER_VERTICAL); row.setPadding(0,dp(9),0,dp(9));
        row.addView(new AxonArt.ChatIconView(this, true),new LinearLayout.LayoutParams(dp(40),dp(40)));
        LinearLayout copy = new LinearLayout(this); copy.setOrientation(LinearLayout.VERTICAL); copy.setPadding(dp(12),0,0,0);
        copy.addView(label(name,17,INK,true));
        if (!detail.isEmpty()) copy.addView(label(detail,14,MUTED,false));
        row.addView(copy,new LinearLayout.LayoutParams(0,-2,1));
        if (run != null) {
            row.addView(label("›",23,BLUE,false)); row.setClickable(true); row.setFocusable(true);
            row.setOnClickListener(v -> run.run());
        }
        body.addView(row);
    }
    private Button nav(String name, int target, boolean selected) {
        Button item = button(name, () -> {page=target;render();}); item.setSelected(selected);
        item.setBackground(new RippleDrawable(ColorStateList.valueOf(0x22214cba),shape(selected ? 0xffeef2fc : PAPER,12),null));
        item.setTextColor(selected ? BLUE : MUTED); return item;
    }
    private void line(String text) {
        TextView t = label(text, 15, MUTED, false); t.setPadding(0, dp(8), 0, dp(8)); body.addView(t);
    }
    private String title() {
        return accepted == null ? "Nearby device" : getPreferences(MODE_PRIVATE).getString("platform", "Device") + " · " + accepted.substring(0,8);
    }
    private void render() {
        shell.removeAllViews(); input = null; send = null; bubbles = null; timeline = null;
        body = new LinearLayout(this); body.setOrientation(LinearLayout.VERTICAL); body.setPadding(dp(18),dp(8),dp(18),dp(6));
        if (page == 2) { shell.addView(body, new LinearLayout.LayoutParams(-1,-1)); chat(); return; }
        ScrollView list = new ScrollView(this); list.addView(body); shell.addView(list, new LinearLayout.LayoutParams(-1,0,1));
        TextView head = label(page == 0 ? "Discover" : "Messages", 34, INK, true);
        head.setPadding(0,dp(8),0,dp(16)); body.addView(head);
        if (error != null) line(error);
        if (page == 1) {
            if (accepted == null) line("No conversations yet. Connect to someone in Discover.");
            else {
                peerRow(title(), view == null || view.rows.isEmpty() ? "No messages yet" : view.rows.get(view.rows.size()-1).text, () -> { page=2; render(); });
            }
        } else if (!allowed()) {
            line("Allow local network access to find Axon on this Wi-Fi.");
            body.addView(button("Allow local network", () -> requestPermissions(new String[]{Manifest.permission.ACCESS_LOCAL_NETWORK}, PERMISSION), true));
            body.addView(button("Open app settings", () -> startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName())))));
        } else if (failed) {
            body.addView(button("Retry discovery", () -> { failed=false; error=null; render(); }));
        } else if (accepted != null) {
            peerRow(title(), online ? "●  Online" : "Offline · reconnecting on Wi-Fi", () -> { page=2; render(); });
            body.addView(button("Forget connection", this::confirmForget));
        } else if (own == null) {
            line(error == null ? "Opening your device identity…" : "Close and reopen Axon to retry.");
        } else if (wifi == null) {
            line("Connect to Wi-Fi to find nearby devices.");
        } else if (chosen != null) {
            line("Waiting for the other person to tap Connect. Messages stay off until both devices verify the connection.");
            body.addView(button("Cancel", () -> { dismissed=chosen; chosen=null; error=null; closeLink(); render(); }));
        } else {
            line("Searching this Wi-Fi. Compare the short code in person before connecting.");
            for (Candidate c : candidates.values()) if (!c.id.equals(dismissed)) {
                peerRow(c.title(), "Nearby · not connected", null);
                LinearLayout row = new LinearLayout(this);
                LinearLayout.LayoutParams connect = new LinearLayout.LayoutParams(-2,-2); connect.setMarginEnd(dp(8));
                row.addView(button("Connect", () -> select(c), true), connect);
                row.addView(button("Decline", () -> { dismissed=c.id; render(); })); body.addView(row);
            }
            if (dismissed != null) body.addView(button("Show declined device", () -> { dismissed=null; render(); }));
        }
        if (own != null) line("This device: " + own.substring(0,8));
        LinearLayout nav = new LinearLayout(this);
        View divider = new View(this); divider.setBackgroundColor(0xffe2e4e9); shell.addView(divider,new LinearLayout.LayoutParams(-1,dp(1)));
        nav.setPadding(dp(12),dp(5),dp(12),dp(4));
        nav.addView(nav("Discover",0,page==0),new LinearLayout.LayoutParams(0,-2,1));
        nav.addView(nav("Messages",1,page==1),new LinearLayout.LayoutParams(0,-2,1)); shell.addView(nav);
    }
    private void chat() {
        body.addView(button("‹ Messages", () -> { page=1; render(); }));
        body.addView(label(title(),24,INK,true)); subtitle = label("",14,MUTED,false); body.addView(subtitle);
        timeline = new ScrollView(this); bubbles = new LinearLayout(this); bubbles.setOrientation(LinearLayout.VERTICAL);
        timeline.setFillViewport(true); bubbles.setGravity(Gravity.BOTTOM); timeline.addView(bubbles);
        body.addView(timeline,new LinearLayout.LayoutParams(-1,0,1));
        LinearLayout composer = new LinearLayout(this); composer.setGravity(Gravity.CENTER_VERTICAL);
        input = new EditText(this); input.setHint("Message"); input.setText(draft); input.setMaxLines(4); input.setTextSize(16);
        input.setBackground(shape(0xfff3f4f7,19)); input.setPadding(dp(12),dp(8),dp(12),dp(8)); input.setMinHeight(dp(44));
        LinearLayout.LayoutParams field = new LinearLayout.LayoutParams(0,-2,1); field.setMarginEnd(dp(8)); composer.addView(input,field);
        send = button("Send", () -> transmit(0), true); composer.addView(send); body.addView(composer);
        input.addTextChangedListener(new TextWatcher() {
            public void beforeTextChanged(CharSequence s,int start,int count,int after) { }
            public void onTextChanged(CharSequence s,int start,int before,int count) { draft=s.toString(); updateSend(); }
            public void afterTextChanged(Editable s) { }
        });
        showChange();
    }
    private void updateSend() {
        if (send == null) return;
        boolean enabled = online && !acting && accepted != null && !draft.trim().isEmpty() && draft.getBytes(StandardCharsets.UTF_8).length <= NativeLab.LIMIT;
        send.setEnabled(enabled); style(send,true,enabled);
    }
    private void showChange() {
        if (page != 2 || bubbles == null) { render(); return; }
        subtitle.setText(error != null ? error : online ? "Online" : "Offline · reconnecting");
        bubbles.removeAllViews();
        if (view == null || view.rows.isEmpty()) {
            TextView empty = label("No messages yet",16,MUTED,false); empty.setGravity(Gravity.CENTER); bubbles.addView(empty);
        }
        if (accepted != null && view != null) for (NativeLab.Row row : view.rows) {
            boolean mine = row.side == 0;
            TextView message = label(row.text,16,mine ? PAPER : INK,false);
            message.setPadding(dp(12),dp(8),dp(12),dp(8));
            GradientDrawable shape = new GradientDrawable(); shape.setColor(mine ? BLUE : 0xffeef0f4); shape.setCornerRadius(dp(14)); message.setBackground(shape);
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-2,-2); lp.gravity=mine?Gravity.END:Gravity.START; lp.bottomMargin=dp(8); bubbles.addView(message,lp);
            if (mine && row.status == 1) { Button retry=button("Not confirmed · Retry", () -> transmit(row.id)); retry.setEnabled(online && !acting); bubbles.addView(retry); }
            else if (mine) { TextView status=label(row.status==2?"Received by peer":"Pending",12,MUTED,false); status.setGravity(Gravity.END); bubbles.addView(status); }
        }
        ScrollView scroller=timeline; scroller.post(() -> scroller.fullScroll(View.FOCUS_DOWN)); updateSend();
    }
    private void transmit(int id) {
        if (!online || acting || accepted == null || (id == 0 && (send == null || !send.isEnabled()))) return;
        acting = true; int generation = linkEpoch; String text = draft; updateSend();
        worker.execute(() -> {
            int status = id == 0 ? peer.send(text) : peer.retry(id);
            ui.post(() -> {
                if (!foreground || generation != linkEpoch) return;
                acting=false;
                if (id == 0 && status > 0 && draft.equals(text)) { draft=""; if (input != null) input.setText(""); }
                error = status < 0 ? "Couldn’t confirm the action. Check the conversation before trying again." : null;
                showChange(); reconcile();
            });
        });
    }
}
