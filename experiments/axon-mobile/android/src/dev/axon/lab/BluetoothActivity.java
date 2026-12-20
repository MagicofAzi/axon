package dev.axon.lab;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.bluetooth.*;
import android.bluetooth.le.*;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelUuid;
import android.os.SystemClock;
import android.text.Editable;
import android.text.TextWatcher;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.*;
import java.io.File;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.UUID;

public final class BluetoothActivity extends Activity {
    static final UUID SERVICE = UUID.fromString("7849cb32-e98c-4bc8-b2e2-b7f42a721701");
    static final UUID RX = UUID.fromString("7849cb32-e98c-4bc8-b2e2-b7f42a721702");
    static final UUID TX = UUID.fromString("7849cb32-e98c-4bc8-b2e2-b7f42a721703");
    static final UUID CCCD = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb");
    static final int BLUE=0xff214cba, INK=0xff171a20, MUTED=0xff5e6570, WHITE=Color.WHITE;
    final Handler ui=new Handler(Looper.getMainLooper());
    final Map<String,BluetoothDevice> seen=new LinkedHashMap<>();
    final Map<String,Long> attempted=new LinkedHashMap<>(), lastSeen=new LinkedHashMap<>();
    BluetoothManager manager;
    BluetoothAdapter adapter;
    BluetoothLeScanner scanner;
    BluetoothLeAdvertiser advertiser;
    BluetoothGatt gatt;
    BluetoothGattServer server;
    BluetoothGattCharacteristic inbound, outbound;
    BluetoothDevice attached;
    boolean foreground, scanning, advertising, inFlight, pendingSend, openingServer, ready, denied, retryScan;
    long nativePort, lastTick, startedAt, lastReceive, writeAt, txBytes, rxBytes, txChunks, rxChunks, nextPaint, reconnectAt;
    int mode, phase, page;
    String own, peerID, saved, savedAddress, error, draft="", sentDraft, rowKey="";
    byte[] root, queued;
    NativeLab.Snapshot snapshot;
    LinearLayout shell, content, bubbles;
    EditText composer;
    TextView onlineLabel, chatDetail, sizeNote;
    Button send;
    ScrollView scrolling;
    static final String[] RIGHTS={Manifest.permission.BLUETOOTH_SCAN,Manifest.permission.BLUETOOTH_CONNECT,Manifest.permission.BLUETOOTH_ADVERTISE};
    static byte[] bytes(String s){return s.getBytes(StandardCharsets.UTF_8);}
    static String hex(byte[] q){StringBuilder s=new StringBuilder(); for(byte b:q){s.append(Character.forDigit((b>>4)&15,16));s.append(Character.forDigit(b&15,16));}return s.toString();}
    static byte[] unhex(String s){if(s==null)return null;byte[] q=new byte[16];for(int i=0;i<16;i++)q[i]=(byte)Integer.parseInt(s.substring(2*i,2*i+2),16);return q;}
    boolean allowed(){for(String s:RIGHTS)if(checkSelfPermission(s)!=PackageManager.PERMISSION_GRANTED)return false;return true;}
    @Override public void onCreate(Bundle b){
        super.onCreate(b);
        manager=getSystemService(BluetoothManager.class);adapter=manager==null?null:manager.getAdapter();
        root=bytes(new File(getNoBackupFilesDir(),"bluetooth").getAbsolutePath());
        byte[] id=NativeLab.nearbyIdentity(root);own=id==null?null:hex(id);
        saved=getPreferences(0).getString("peer",null);if(saved!=null&&!saved.matches("[0-9a-f]{32}"))saved=null;
        savedAddress=getPreferences(0).getString("central-address",null);mode=getPreferences(0).getInt("mode",0);
        if(saved!=null)snapshot=NativeLab.nearbyRead(root,unhex(saved));
        shell=new LinearLayout(this);shell.setOrientation(LinearLayout.VERTICAL);shell.setBackgroundColor(WHITE);
        shell.setOnApplyWindowInsetsListener((v,w)->{android.graphics.Insets t=w.getInsets(android.view.WindowInsets.Type.systemBars()|android.view.WindowInsets.Type.ime());v.setPadding(t.left,t.top,t.right,t.bottom);return w;});
        setContentView(shell);render();
    }
    @Override public void onResume(){super.onResume();foreground=true;ui.post(loop);if(mode!=0)startMode();}
    @Override public void onPause(){foreground=false;ui.removeCallbacks(loop);stopRadio();super.onPause();}
    @Override public void onRequestPermissionsResult(int r,String[] n,int[] grant){super.onRequestPermissionsResult(r,n,grant);if(r==4){error=allowed()?null:"Bluetooth access was denied.";if(allowed()&&mode!=0)startMode();render();}}
    void event(String e){Log.i("AxonBle",e+" tx_chunks="+txChunks+" tx_bytes="+txBytes+" rx_chunks="+rxChunks+" rx_bytes="+rxBytes);}
    boolean powered(){return allowed()&&adapter!=null&&adapter.isEnabled();}
    void role(int next){stopRadio();retryScan=false;mode=next;error=null;denied=false;getPreferences(0).edit().putInt("mode",mode).apply();startMode();render();}
    void startMode(){if(!foreground||!powered()||own==null)return;if(mode==1)scan();else if(mode==2)serve();}
    void stopRadio(){stopScan();stopAd();dropLink(false);if(server!=null){server.close();server=null;}openingServer=false;ready=false;seen.clear();attempted.clear();lastSeen.clear();}
    void stopScan(){if(scanning&&scanner!=null&&allowed())try{scanner.stopScan(scanCallback);}catch(RuntimeException ignored){}scanning=false;}
    void stopAd(){if(advertising&&advertiser!=null&&allowed())try{advertiser.stopAdvertising(adCallback);}catch(RuntimeException ignored){}advertising=false;}
    void fail(String problem){error=problem;event("GATT error");dropLink(true);render();}
    void dropLink(boolean resume){
        if(nativePort!=0){event("GATT closed");BleNative.close(nativePort);nativePort=0;}
        BluetoothGatt previous=gatt;gatt=null;if(previous!=null){try{previous.disconnect();}catch(RuntimeException ignored){}previous.close();}
        BluetoothDevice old=attached;attached=null;if(old!=null&&server!=null&&allowed())try{server.cancelConnection(old);}catch(RuntimeException ignored){}
        inbound=null;outbound=null;phase=0;peerID=null;queued=null;inFlight=false;pendingSend=false;sentDraft=null;startedAt=0;
        if(resume&&foreground){seen.clear();lastSeen.clear();reconnectAt=SystemClock.elapsedRealtime()+1100;retryScan=true;}
    }
    final AdvertiseCallback adCallback=new AdvertiseCallback(){
        @Override public void onStartSuccess(AdvertiseSettings s){ui.post(()->event("GATT advertising service"));}
        @Override public void onStartFailure(int code){ui.post(()->{advertising=false;error="Couldn’t advertise over Bluetooth ("+code+").";render();});}
    };
    void advertise(){
        if(advertising||!ready||!powered()||!foreground||attached!=null)return;
        advertiser=adapter.getBluetoothLeAdvertiser();if(advertiser==null){error="Bluetooth advertising is unavailable.";render();return;}
        AdvertiseSettings s=new AdvertiseSettings.Builder().setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY).setConnectable(true).build();
        AdvertiseData d=new AdvertiseData.Builder().addServiceUuid(new ParcelUuid(SERVICE)).build();
        advertising=true;advertiser.startAdvertising(s,d,adCallback);
    }
    void scan(){
        if(scanning||!foreground||!powered()||gatt!=null)return;
        scanner=adapter.getBluetoothLeScanner();if(scanner==null){error="Bluetooth scanning is unavailable.";render();return;}
        scanning=true;
        scanner.startScan(java.util.Collections.singletonList(new ScanFilter.Builder().setServiceUuid(new ParcelUuid(SERVICE)).build()),
            new ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build(),scanCallback);
    }
    final ScanCallback scanCallback=new ScanCallback(){
        @Override public void onScanFailed(int code){ui.post(()->{scanning=false;error="Bluetooth scan failed ("+code+").";render();});}
        @Override public void onScanResult(int type,ScanResult result){ui.post(()->{
            if(!foreground||!scanning||mode!=1||!allowed())return;
            BluetoothDevice d=result.getDevice();String addr=d.getAddress();
            if(seen.size()<16&&seen.putIfAbsent(addr,d)==null){event("GATT service discovered");if(page!=2)render();}
            // Addresses can rotate. A saved peer is re-identified over GATT and PRNS; a radio
            // address is only a hint. Automatic probes cannot approve another identity.
            long now=SystemClock.elapsedRealtime();
            if(seen.containsKey(addr))lastSeen.put(addr,now);
            if(saved!=null&&!denied&&now>=reconnectAt&&seen.containsKey(addr)
                && now-attempted.getOrDefault(addr,-10000L) >= (addr.equals(savedAddress)?2500:9000)) {
                attempted.put(addr,now);dial(d);
            }
        });}
    };
    void dial(BluetoothDevice d){
        if(!foreground||mode!=1||gatt!=null||!powered())return;
        stopScan();error=null;denied=false;startedAt=SystemClock.elapsedRealtime();
        gatt=d.connectGatt(this,false,client,BluetoothDevice.TRANSPORT_LE);event("GATT central connecting");render();
    }
    final BluetoothGattCallback client=new BluetoothGattCallback(){
        @Override public void onConnectionStateChange(BluetoothGatt g,int status,int state){ui.post(()->{
            if(g!=gatt)return;
            if(status==BluetoothGatt.GATT_SUCCESS&&state==BluetoothProfile.STATE_CONNECTED){event("GATT central connected");if(!g.discoverServices())fail("Couldn’t discover the Bluetooth service.");}
            else if(state==BluetoothProfile.STATE_DISCONNECTED||status!=BluetoothGatt.GATT_SUCCESS){dropLink(true);showChange();}
        });}
        @Override public void onServicesDiscovered(BluetoothGatt g,int status){ui.post(()->{
            if(g!=gatt)return;
            BluetoothGattService service=g.getService(SERVICE);
            if(status!=BluetoothGatt.GATT_SUCCESS||service==null){fail("This device does not offer Axon Bluetooth.");return;}
            inbound=service.getCharacteristic(RX);outbound=service.getCharacteristic(TX);
            if(inbound==null||outbound==null||!g.setCharacteristicNotification(outbound,true)){fail("Bluetooth data channels unavailable.");return;}
            BluetoothGattDescriptor descriptor=outbound.getDescriptor(CCCD);
            if(descriptor==null||g.writeDescriptor(descriptor,BluetoothGattDescriptor.ENABLE_INDICATION_VALUE)!=BluetoothStatusCodes.SUCCESS)fail("Couldn’t subscribe to Bluetooth data.");
        });}
        @Override public void onDescriptorWrite(BluetoothGatt g,BluetoothGattDescriptor d,int status){ui.post(()->{
            if(g!=gatt||!CCCD.equals(d.getUuid()))return;
            if(status==BluetoothGatt.GATT_SUCCESS){event("GATT indications subscribed");openWire();}else fail("Bluetooth subscription refused.");
        });}
        @Override public void onCharacteristicChanged(BluetoothGatt g,BluetoothGattCharacteristic c,byte[] v){ui.post(()->{
            if(g==gatt&&TX.equals(c.getUuid()))receive(v);
        });}
        @Override public void onCharacteristicWrite(BluetoothGatt g,BluetoothGattCharacteristic c,int status){ui.post(()->{
            if(g!=gatt||!RX.equals(c.getUuid()))return;
            writeDone(status);
        });}
    };
    void serve(){
        if(server!=null||openingServer)return;
        openingServer=true;server=manager.openGattServer(this,host);
        if(server==null){openingServer=false;error="Couldn’t open the Bluetooth service.";render();return;}
        BluetoothGattService service=new BluetoothGattService(SERVICE,BluetoothGattService.SERVICE_TYPE_PRIMARY);
        BluetoothGattCharacteristic rx=new BluetoothGattCharacteristic(RX,BluetoothGattCharacteristic.PROPERTY_WRITE,BluetoothGattCharacteristic.PERMISSION_WRITE);
        BluetoothGattCharacteristic tx=new BluetoothGattCharacteristic(TX,BluetoothGattCharacteristic.PROPERTY_INDICATE,0);
        tx.addDescriptor(new BluetoothGattDescriptor(CCCD,BluetoothGattDescriptor.PERMISSION_READ|BluetoothGattDescriptor.PERMISSION_WRITE));
        service.addCharacteristic(rx);service.addCharacteristic(tx);
        if(!server.addService(service)){server.close();server=null;openingServer=false;error="Couldn’t register the Bluetooth service.";render();}
    }
    final BluetoothGattServerCallback host=new BluetoothGattServerCallback(){
        @Override public void onServiceAdded(int status,BluetoothGattService s){ui.post(()->{
            if(server==null||!foreground||!SERVICE.equals(s.getUuid()))return;
            openingServer=false;ready=status==BluetoothGatt.GATT_SUCCESS;
            if(ready)advertise();else{error="Bluetooth GATT registration failed ("+status+").";render();}
        });}
        @Override public void onConnectionStateChange(BluetoothDevice d,int status,int state){ui.post(()->{
            if(server==null||!foreground)return;
            if(state==BluetoothProfile.STATE_CONNECTED&&status==BluetoothGatt.GATT_SUCCESS){
                if(!ready){server.cancelConnection(d);return;}
                if(attached!=null&&!attached.equals(d)){server.cancelConnection(d);return;}
                attached=d;stopAd();denied=false;startedAt=SystemClock.elapsedRealtime();event("GATT peripheral connected");
            }else if(d.equals(attached)){attached=null;dropLink(true);showChange();}
        });}
        @Override public void onDescriptorReadRequest(BluetoothDevice d,int id,int offset,BluetoothGattDescriptor c){ui.post(()->{
            if(server!=null)server.sendResponse(d,id,offset==0?BluetoothGatt.GATT_SUCCESS:BluetoothGatt.GATT_INVALID_OFFSET,0,
                d.equals(attached)&&nativePort!=0?BluetoothGattDescriptor.ENABLE_INDICATION_VALUE:BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE);
        });}
        @Override public void onDescriptorWriteRequest(BluetoothDevice d,int id,BluetoothGattDescriptor desc,boolean prepared,boolean reply,int offset,byte[] value){ui.post(()->{
            if(server==null)return;
            boolean ok=CCCD.equals(desc.getUuid())&&TX.equals(desc.getCharacteristic().getUuid())&&!prepared&&reply&&offset==0&&d.equals(attached);
            boolean enabled=ok&&Arrays.equals(value,BluetoothGattDescriptor.ENABLE_INDICATION_VALUE);
            boolean disabled=ok&&Arrays.equals(value,BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE);
            if(enabled){outbound=desc.getCharacteristic();if(nativePort==0)openWire();}
            if(reply&&server!=null)server.sendResponse(d,id,(enabled&&nativePort!=0)||disabled?BluetoothGatt.GATT_SUCCESS:BluetoothGatt.GATT_FAILURE,0,null);
            if(enabled&&nativePort!=0)event("GATT peripheral subscription accepted");
            if(disabled){dropLink(true);showChange();}
        });}
        @Override public void onCharacteristicWriteRequest(BluetoothDevice d,int id,BluetoothGattCharacteristic c,boolean prepared,boolean reply,int offset,byte[] value){ui.post(()->{
            if(server==null)return;
            boolean permitted=RX.equals(c.getUuid())&&!prepared&&reply&&offset==0&&d.equals(attached)&&nativePort!=0;
            boolean ok=permitted&&receive(value);
            if(reply&&server!=null)server.sendResponse(d,id,ok?BluetoothGatt.GATT_SUCCESS:BluetoothGatt.GATT_FAILURE,0,null);
        });}
        @Override public void onNotificationSent(BluetoothDevice d,int status){ui.post(()->{if(d.equals(attached))writeDone(status);});}
    };
    void openWire(){
        nativePort=BleNative.open(root,unhex(saved));startedAt=SystemClock.elapsedRealtime();
        txBytes=0;rxBytes=0;txChunks=0;rxChunks=0;lastReceive=startedAt;
        if(nativePort==0){fail("Couldn’t open device identity or the Bluetooth channel.");return;}
        event("GATT default ATT application limit 20 bytes");showChange();
    }
    boolean receive(byte[] chunk){
        if(nativePort==0||chunk==null)return false;
        rxChunks++;rxBytes+=chunk.length;
        boolean ok=BleNative.ingest(nativePort,chunk)==0; if(ok)lastReceive=SystemClock.elapsedRealtime(); return ok;
    }
    void writeDone(int status){
        if(status!=BluetoothGatt.GATT_SUCCESS){fail("Bluetooth could not finish sending. Reconnecting…");return;}
        if(inFlight&&queued!=null){txBytes+=queued.length;txChunks++;queued=null;inFlight=false;}
    }
    void approve(boolean yes){if(nativePort==0||BleNative.auth(nativePort,yes)!=0)return;event(yes?"Consent approved locally":"Consent declined locally");if(!yes)denied=true;}
    final Runnable loop=new Runnable(){@Override public void run(){if(!foreground)return;tick();ui.postDelayed(this,22);}};
    void tick(){
        long now=SystemClock.elapsedRealtime();
        if(!powered()){if(nativePort!=0||gatt!=null||scanning||advertising||server!=null){stopRadio();render();}return;}
        if(scanning&&now-nextPaint>1500){nextPaint=now;boolean removed=seen.keySet().removeIf(h->now-lastSeen.getOrDefault(h,0L)>6500);
            lastSeen.keySet().retainAll(seen.keySet());if(removed&&page!=2)render();}
        if(retryScan&&now>=reconnectAt){retryScan=false;if(mode==1)scan();else if(mode==2)advertise();if(page!=2)render();}
        if(nativePort==0&&startedAt!=0&&now-startedAt>15000){fail("Bluetooth setup timed out.");return;}
        if(nativePort==0)return;
        if(now-lastReceive>8200){event("GATT liveness expired");error=null;dropLink(true);showChange();return;}
        if(inFlight&&now-writeAt>6000){fail("Bluetooth stopped responding. Reconnecting…");return;}
        // The central starts after its CCCD write callback. Do not race its first read.
        if(!inFlight&&(mode==1||rxChunks>0)){
            if(queued==null){byte[] next=new byte[20];int n=BleNative.take(nativePort,next);if(n>0)queued=Arrays.copyOf(next,n);}
            if(queued!=null){
                int code=BluetoothStatusCodes.ERROR_UNKNOWN;
                if(mode==1&&gatt!=null&&inbound!=null)code=gatt.writeCharacteristic(inbound,queued,BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT);
                if(mode==2&&server!=null&&outbound!=null&&attached!=null)code=server.notifyCharacteristicChanged(attached,outbound,true,queued);
                if(code==BluetoothStatusCodes.SUCCESS){inFlight=true;writeAt=now;}
            }
        }
        if(now-lastTick<110)return;lastTick=now;
        byte[] id=new byte[16];int next=BleNative.phase(nativePort,id);boolean changed=next!=phase;phase=next;
        String newID=hex(id);if(!newID.equals("00000000000000000000000000000000"))peerID=newID;
        if(changed)event("GATT application phase="+phase);
        if(phase==-1){fail("Bluetooth frames or PRNS connection failed.");return;}
        if(phase==-2){if(error==null && (saved==null||saved.equals(peerID)))error="Connection declined. Try again when both people are ready.";
            if(!inFlight&&queued==null&&!changed){dropLink(true);showChange();return;}}
        if(phase<4&&phase>=0&&now-startedAt>60000){fail("Connection timed out. Both people must approve.");return;}
        if(phase==4){
            if(changed)error=null;
            if(saved==null){String addr=gatt==null?null:gatt.getDevice().getAddress();
                if(!getPreferences(0).edit().putString("peer",peerID).putString("central-address",addr).commit()){fail("Couldn’t save this approved connection.");return;}
                saved=peerID;savedAddress=addr;error=null;changed=true;
            }else if(mode==1&&gatt!=null&&!gatt.getDevice().getAddress().equals(savedAddress)){
                savedAddress=gatt.getDevice().getAddress();getPreferences(0).edit().putString("central-address",savedAddress).apply();
            }
            byte[] bytes=new byte[10563];NativeLab.Snapshot state=NativeLab.parse(bytes,BleNative.snapshot(nativePort,bytes));
            if(state!=null){StringBuilder k=new StringBuilder(); for(NativeLab.Row r:state.rows)k.append(r.side).append(':').append(r.id).append(':').append(r.status).append(':').append(r.text).append('\n');
                changed|=!rowKey.contentEquals(k);rowKey=k.toString();snapshot=state;}
        }
        int result=BleNative.result(nativePort);
        if(result!=0){event(result>0?"PRNS send action finished":"PRNS send action unconfirmed/error");pendingSend=false;
            if(result>0&&sentDraft!=null&&draft.equals(sentDraft)){draft="";if(composer!=null)composer.setText("");}
            if(result<0)error="Couldn’t confirm the action. Check the conversation before retrying.";
            sentDraft=null;changed=true;
        }
        if(changed)showChange();
    }
    void forget(){new AlertDialog.Builder(this).setTitle("Forget this connection?").setMessage("Axon will stop reconnecting to this device. To reconnect, approve it again. History stays on this device.").setNegativeButton("Cancel",null).setPositiveButton("Forget",(d,w)->{
        if(!getPreferences(0).edit().remove("peer").remove("central-address").commit())return;
        saved=null;savedAddress=null;rowKey="";snapshot=null;draft="";page=0;error=null;denied=false;role(mode);
    }).show();}
    int dp(int n){return Math.round(n*getResources().getDisplayMetrics().density);}
    TextView label(String s,int size,int color,boolean bold){TextView v=new TextView(this);v.setText(s);v.setTextSize(size);v.setTextColor(color);if(bold)v.setTypeface(Typeface.DEFAULT_BOLD);return v;}
    GradientDrawable round(int color){GradientDrawable g=new GradientDrawable();g.setColor(color);g.setCornerRadius(dp(14));return g;}
    Button button(String s,boolean primary,Runnable action){Button b=new Button(this);b.setText(s);b.setTextSize(15);b.setAllCaps(false);b.setMinHeight(dp(44));b.setMinimumHeight(dp(44));b.setStateListAnimator(null);b.setPadding(dp(14),dp(6),dp(14),dp(6));b.setTextColor(primary?WHITE:BLUE);b.setBackground(round(primary?BLUE:0xffeef2fc));b.setOnClickListener(v->action.run());return b;}
    void addButton(String s,boolean primary,Runnable f){LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(-2,-2);p.bottomMargin=dp(9);content.addView(button(s,primary,f),p);}
    void line(String s){TextView t=label(s,15,MUTED,false);t.setPadding(0,dp(7),0,dp(12));content.addView(t);}
    String peerTitle(){return "Axon device · "+(saved!=null?saved.substring(0,8):peerID!=null?peerID.substring(0,8):"Nearby");}
    void quiet(String text,Runnable action){
        Button b=button(text,false,action);b.setBackgroundColor(Color.TRANSPARENT);b.setTextColor(MUTED);
        content.addView(b,new LinearLayout.LayoutParams(-2,-2));
    }
    void codes(){
        LinearLayout group=new LinearLayout(this);group.setPadding(dp(12),dp(9),dp(12),dp(9));group.setBackground(round(0xfff3f5fa));
        String[] labels={"Your code","Their code"};String[] values={own.substring(0,8),peerID.substring(0,8)};
        for(int i=0;i<2;i++){LinearLayout column=new LinearLayout(this);column.setOrientation(LinearLayout.VERTICAL);
            column.addView(label(labels[i],12,MUTED,true));TextView code=label(values[i],18,INK,true);code.setTypeface(Typeface.MONOSPACE,Typeface.BOLD);column.addView(code);
            group.addView(column,new LinearLayout.LayoutParams(0,-2,1));}
        content.addView(group);line("Match Your code to Their code on the other phone, and vice versa. Then both tap Connect.");
    }
    void render(){
        shell.removeAllViews();composer=null;scrolling=null;send=null;bubbles=null;
        content=new LinearLayout(this);content.setPadding(dp(18),dp(14),dp(18),dp(8));content.setOrientation(LinearLayout.VERTICAL);
        if(page==2&&saved!=null){shell.addView(content,new LinearLayout.LayoutParams(-1,-1));conversation();return;}
        ScrollView scroll=new ScrollView(this);scroll.addView(content);shell.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
        content.addView(label(page==1?"Messages":"Discover",34,INK,true));line("Bluetooth only · no Wi-Fi required");
        if(error!=null)line(error);
        if(page==1){
            if(saved==null)line("No conversations yet. Approve a device from Discover.");
            else{addButton(peerTitle(),false,()->{page=2;render();});line(snapshot==null||snapshot.rows.isEmpty()?"No messages yet":snapshot.rows.get(snapshot.rows.size()-1).text);}
        }else if(own==null)line("Couldn’t load this device’s identity.");
        else if(!allowed()){line("Allow Bluetooth access to find and connect to another Axon device.");addButton("Allow Bluetooth",true,()->requestPermissions(RIGHTS,4));
            addButton("Open app settings",false,()->startActivity(new android.content.Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,android.net.Uri.parse("package:"+getPackageName()))));}
        else if(!powered()){line("Bluetooth is off or unavailable. Turn it on in system settings, then return to Axon.");addButton("Try again",true,()->{startMode();render();});}
        else{
            if(saved!=null){
                LinearLayout identity=new LinearLayout(this);identity.setGravity(Gravity.CENTER_VERTICAL);
                identity.addView(new AxonArt.ChatIconView(this,true),new LinearLayout.LayoutParams(dp(40),dp(40)));
                TextView name=label(peerTitle(),18,INK,true);name.setPadding(dp(12),0,0,0);identity.addView(name);content.addView(identity);
                line(phase==4?"●  Online":mode==0?"Bluetooth is paused":"Offline · Bluetooth reconnect");
                addButton("Open chat",phase==4,()->{page=2;render();});
            }
            if((phase==1||phase==2)&&saved==null&&peerID!=null){
                content.addView(label("Check both codes",19,INK,true));line("Keep both devices open and close to each other.");codes();
                if(phase==1){addButton("Connect",true,()->approve(true));quiet("Decline",()->approve(false));}
                else line("Waiting for the other person to approve…");
            }
            else if(phase==2||phase==3)line(phase==2?"Waiting for the other person to approve…":"Verifying the selected peer with PRNS…");
            else if(mode==1&&phase!=4){line(gatt!=null?"Opening the Bluetooth channel…":"Searching for nearby Axon devices…");int i=0;
                if(gatt==null) for(BluetoothDevice d:seen.values())addButton("Open nearby device "+(++i),true,()->dial(d));}
            else if(mode==2&&phase!=4)line(attached!=null?"Opening the Bluetooth channel…":"Discoverable · ask the other person to choose Find devices.");
            if(nativePort==0&&gatt==null&&attached==null){
                if(mode==0)line("On iPhone, choose Make discoverable. On Android, choose Find devices. For two Android phones, pick a different role on each.");
                if(mode!=1)addButton("Find devices",mode==0,()->role(1));
                if(mode!=2)addButton("Make discoverable",false,()->role(2));
            }
            if(mode!=0)quiet("Stop Bluetooth",()->role(0));
            if(saved!=null)quiet("Forget connection",this::forget);
            if(phase!=1&&phase!=2)line("This device: "+own.substring(0,8));
        }
        LinearLayout nav=new LinearLayout(this);nav.setPadding(dp(10),dp(6),dp(10),dp(5));
        nav.addView(button("Discover",page==0,()->{page=0;render();}),new LinearLayout.LayoutParams(0,-2,1));
        nav.addView(button("Messages",page==1,()->{page=1;render();}),new LinearLayout.LayoutParams(0,-2,1));shell.addView(nav);
    }
    void conversation(){
        addButton("‹ Messages",false,()->{page=1;render();});content.addView(label(peerTitle(),22,INK,true));onlineLabel=label("",14,MUTED,false);content.addView(onlineLabel);chatDetail=label("",13,MUTED,false);content.addView(chatDetail);
        scrolling=new ScrollView(this);scrolling.setFillViewport(true);bubbles=new LinearLayout(this);bubbles.setGravity(Gravity.BOTTOM);bubbles.setOrientation(LinearLayout.VERTICAL);scrolling.addView(bubbles);content.addView(scrolling,new LinearLayout.LayoutParams(-1,0,1));
        LinearLayout row=new LinearLayout(this);composer=new EditText(this);composer.setHint("Message");composer.setText(draft);composer.setMaxLines(4);composer.setTextSize(16);composer.setBackground(round(0xfff3f4f7));composer.setPadding(dp(13),dp(9),dp(11),dp(9));
        LinearLayout.LayoutParams field=new LinearLayout.LayoutParams(0,-2,1);field.setMarginEnd(dp(8));row.addView(composer,field);send=button("Send",true,()->sendText(0));row.addView(send);content.addView(row);sizeNote=label("",12,MUTED,false);sizeNote.setPadding(dp(4),dp(3),0,0);content.addView(sizeNote);
        composer.addTextChangedListener(new TextWatcher(){public void beforeTextChanged(CharSequence s,int k,int c,int a){}public void onTextChanged(CharSequence s,int a,int b,int c){draft=s.toString();updateSend();}public void afterTextChanged(Editable e){}});showChange();
    }
    void updateSend(){if(send!=null){int n=bytes(draft).length;boolean ok=phase==4&&!pendingSend&&!draft.trim().isEmpty()&&n<=NativeLab.LIMIT;send.setEnabled(ok);send.setAlpha(ok?1:.45f);
        if(sizeNote!=null){sizeNote.setVisibility(n>=132?View.VISIBLE:View.GONE);sizeNote.setText(n>NativeLab.LIMIT?"Message too long · "+n+" / 160 UTF-8 bytes":n+" / 160 UTF-8 bytes");sizeNote.setTextColor(n>NativeLab.LIMIT?0xff924318:MUTED);}}}
    void sendText(int id){if(phase!=4||pendingSend||(id==0&&(send==null||!send.isEnabled())))return;
        int code=BleNative.send(nativePort,id==0?bytes(draft):null,id);if(code==0){pendingSend=true;sentDraft=id==0?draft:null;event("PRNS send queued app_bytes="+(id==0?bytes(draft).length:0));}else error="Couldn’t send the message.";showChange();}
    void showChange(){
        if(page!=2||bubbles==null){render();return;}
        onlineLabel.setText(phase==4?"Online · Bluetooth":mode==0?"Bluetooth is paused":"Offline · Bluetooth reconnect");
        chatDetail.setVisibility(error==null?View.GONE:View.VISIBLE);chatDetail.setText(error==null?"":error);bubbles.removeAllViews();
        boolean empty=snapshot==null||snapshot.rows.isEmpty();bubbles.setGravity(empty?Gravity.CENTER:Gravity.BOTTOM);
        if(empty){TextView hello=label("Say hello",18,INK,true);hello.setGravity(Gravity.CENTER);bubbles.addView(hello);
            TextView info=label("Your first message goes directly to this device over Bluetooth.",14,MUTED,false);info.setGravity(Gravity.CENTER);info.setPadding(dp(22),dp(6),dp(22),0);bubbles.addView(info);}
        if(saved!=null&&snapshot!=null)for(NativeLab.Row r:snapshot.rows){boolean mine=r.side==0;TextView t=label(r.text,16,mine?WHITE:INK,false);t.setPadding(dp(12),dp(9),dp(12),dp(9));t.setBackground(round(mine?BLUE:0xffeef0f4));LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(-2,-2);p.gravity=mine?Gravity.END:Gravity.START;p.bottomMargin=dp(5);bubbles.addView(t,p);
            if(mine&&r.status==1){Button retry=button("Not confirmed · Retry",false,()->sendText(r.id));retry.setEnabled(phase==4&&!pendingSend);bubbles.addView(retry);}
            else if(mine){TextView status=label(r.status==2?"Received by peer":"Pending",12,MUTED,false);status.setGravity(Gravity.END);bubbles.addView(status);}}
        ScrollView current=scrolling;current.post(()->current.fullScroll(View.FOCUS_DOWN));updateSend();
    }
}
