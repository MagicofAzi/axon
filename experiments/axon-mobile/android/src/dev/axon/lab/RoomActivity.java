package dev.axon.lab;

import android.app.Activity;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.widget.*;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.Executors;
import java.util.concurrent.ExecutorService;

public final class RoomActivity extends Activity {
    static{System.loadLibrary("axon_lab");}
    private static native long openRoom(byte[] path,int part);
    private static native void closeRoom(long room);
    private static native int sendRoom(long room,byte[] text);
    private static native int viewRoom(long room,byte[] out);
    private static final String[] NAMES={"Mac","iPhone","Pixel","Android"};
    private static final int BLUE=0xff214cba, INK=0xff171a20,MUTED=0xff5e6570,PAPER=Color.WHITE;
    final Handler ui=new Handler(Looper.getMainLooper());
    final ExecutorService owner=Executors.newSingleThreadExecutor();
    long room; int part, mask;
    boolean closed,foreground;
    byte[] before;
    LinearLayout shell, list;
    TextView subtitle, status, limit;
    EditText composer;
    Button send;
    ScrollView scroll;
    final Runnable timer=new Runnable(){public void run(){if(!foreground)return;poll();ui.postDelayed(this,140);}};

    @Override public void onCreate(Bundle s){
        super.onCreate(s);
        File folder=new File(getNoBackupFilesDir(),"usb-run".equals(getIntent().getStringExtra("room-profile"))?"room-usb":"room");
        try (BufferedReader reader=new BufferedReader(new FileReader(new File(folder,"room.cfg")))){
            String line=reader.readLine();if("AXONROOM1 2".equals(line))part=2;else if("AXONROOM1 3".equals(line))part=3;
        }catch(IOException ignored){}
        layout();
        if(part==0){status.setText("Room setup is missing. Use the room kit launcher.");return;}
        owner.execute(()->{long result=openRoom(folder.getAbsolutePath().getBytes(StandardCharsets.UTF_8),part);ui.post(()->{
            if(closed){if(result!=0)closeRoom(result);return;}
            room=result;if(result==0)status.setText("Couldn’t open the room journal.");else poll();
        });});
    }
    @Override protected void onStart(){super.onStart();foreground=true;ui.post(timer);}
    @Override protected void onStop(){foreground=false;ui.removeCallbacks(timer);super.onStop();}
    @Override protected void onDestroy(){closed=true;if(room!=0){closeRoom(room);room=0;}owner.shutdown();super.onDestroy();}
    int dp(int v){return Math.round(v*getResources().getDisplayMetrics().density);}
    TextView label(String s,int size,int color,boolean bold){TextView t=new TextView(this);t.setText(s);t.setTextSize(size);t.setTextColor(color);if(bold)t.setTypeface(Typeface.DEFAULT_BOLD);return t;}
    GradientDrawable bg(int c){GradientDrawable g=new GradientDrawable();g.setColor(c);g.setCornerRadius(dp(16));return g;}
    void layout(){
        shell=new LinearLayout(this);shell.setOrientation(LinearLayout.VERTICAL);shell.setBackgroundColor(PAPER);
        shell.setOnApplyWindowInsetsListener((v,w)->{android.graphics.Insets t=w.getInsets(android.view.WindowInsets.Type.systemBars()|android.view.WindowInsets.Type.ime());v.setPadding(t.left,t.top,t.right,t.bottom);return w;});
        LinearLayout header=new LinearLayout(this);header.setOrientation(LinearLayout.VERTICAL);header.setPadding(dp(17),dp(15),dp(17),dp(10));
        header.addView(label("Axon Room",29,INK,true));subtitle=label(part==0?"Guest":"You’re "+NAMES[part],14,MUTED,false);header.addView(subtitle);
        status=label("Offline · reconnecting to Mac",13,MUTED,false);status.setPadding(0,dp(6),0,0);header.addView(status);shell.addView(header);rule();
        scroll=new ScrollView(this);scroll.setFillViewport(true);list=new LinearLayout(this);list.setOrientation(LinearLayout.VERTICAL);list.setPadding(dp(15),dp(10),dp(15),dp(8));scroll.addView(list);shell.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
        empty();rule();LinearLayout row=new LinearLayout(this);row.setGravity(Gravity.BOTTOM);row.setPadding(dp(12),dp(8),dp(12),dp(3));
        composer=new EditText(this);composer.setHint("Message the room");composer.setMaxLines(4);composer.setTextSize(16);composer.setBackground(bg(0xfff1f3f7));composer.setPadding(dp(13),dp(9),dp(13),dp(9));composer.setMinHeight(dp(44));
        LinearLayout.LayoutParams field=new LinearLayout.LayoutParams(0,-2,1);field.setMarginEnd(dp(7));row.addView(composer,field);
        send=new Button(this);send.setText("Send");send.setAllCaps(false);send.setTextColor(PAPER);send.setBackground(bg(BLUE));send.setMinHeight(dp(44));send.setStateListAnimator(null);send.setOnClickListener(v->send());row.addView(send);shell.addView(row);
        limit=label("",12,MUTED,false);limit.setPadding(dp(14),0,0,dp(5));shell.addView(limit);setContentView(shell);
        composer.addTextChangedListener(new TextWatcher(){public void beforeTextChanged(CharSequence s,int a,int b,int c){}public void onTextChanged(CharSequence s,int a,int b,int c){ready();}public void afterTextChanged(Editable e){}});ready();
    }
    void rule(){View r=new View(this);r.setBackgroundColor(0xffe2e4e9);shell.addView(r,new LinearLayout.LayoutParams(-1,dp(1)));}
    void empty(){list.setGravity(Gravity.CENTER);TextView hello=label("Start the conversation",17,INK,true);hello.setGravity(Gravity.CENTER);list.addView(hello);TextView detail=label("Messages go through the Mac host over local PRNS links.",14,MUTED,false);detail.setGravity(Gravity.CENTER);list.addView(detail);}
    void ready(){String text=composer.getText().toString();int n=text.getBytes(StandardCharsets.UTF_8).length;boolean ok=(mask&1)!=0&&!text.trim().isEmpty()&&n<=125;send.setEnabled(ok);send.setAlpha(ok?1:.42f);limit.setVisibility(n>105?View.VISIBLE:View.GONE);limit.setText(n+" / 125 UTF-8 bytes");}
    void send(){byte[] text=composer.getText().toString().getBytes(StandardCharsets.UTF_8);if(!send.isEnabled())return;if(sendRoom(room,text)==0)composer.setText("");else status.setText("Couldn’t queue the message.");}
    void poll(){
        if(room==0)return;byte[] buf=new byte[9000];int n=viewRoom(room,buf);if(n<4)return;byte[] next=Arrays.copyOf(buf,n);if(Arrays.equals(before,next))return;before=next;
        mask=next[1]&255;status.setText(next[2]!=0?"Room limit or storage error":(mask&1)!=0?"●  Connected to Mac host":"Offline · reconnecting to Mac");ready();list.removeAllViews();
        int i=4, rows=next[3]&255;StringBuilder log=new StringBuilder();if(rows==0)empty();else list.setGravity(Gravity.BOTTOM);
        for(int r=0;r<rows;r++){
            if(i+6>n)break;int seq=next[i]&255, author=next[i+1]&255, size=next[i+5]&255;if(author>=4||i+6+size>n)break;
            String text=new String(next,i+6,size,StandardCharsets.UTF_8);i+=6+size;
            if(log.length()>0)log.append('|');log.append(seq).append(',').append(author).append(',').append(text);
            boolean mine=author==part;LinearLayout g=new LinearLayout(this);g.setOrientation(LinearLayout.VERTICAL);g.setGravity(mine?Gravity.END:Gravity.START);
            TextView who=label(mine?"You":NAMES[author],12,MUTED,true);g.addView(who);
            TextView message=label(text,16,mine?PAPER:INK,false);message.setPadding(dp(12),dp(9),dp(12),dp(9));message.setBackground(bg(mine?BLUE:0xffeef0f4));g.addView(message,new LinearLayout.LayoutParams(-2,-2));
            if(mine)g.addView(label(seq==0?"Waiting for host":"Accepted by Mac host",12,MUTED,false));
            LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(-1,-2);p.bottomMargin=dp(9);list.addView(g,p);
        }
        // Only the explicitly requested emulator QA launch emits the synthetic transcript.
        if((getApplicationInfo().flags&android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE)!=0&&getIntent().getBooleanExtra("room-check",false))
            android.util.Log.i("AxonRoom","member="+part+" mask="+mask+" rows="+log);
        scroll.post(()->scroll.fullScroll(View.FOCUS_DOWN));
    }
}
