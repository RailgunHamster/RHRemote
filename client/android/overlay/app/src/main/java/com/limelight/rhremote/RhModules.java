package com.limelight.rhremote;

import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import org.json.JSONObject;
import java.io.File;

/** Versioned policy modules run in the same interpreter on desktop and Android. */
final class RhModules {
    private static volatile String directory;
    private static boolean available;
    private static boolean loaded;
    private static boolean checking;
    private RhModules() {}
    static synchronized void initialize(Context context) {
        if (directory == null) directory = new File(context.getFilesDir(), "modules").getAbsolutePath();
    }
    private static synchronized boolean ready() {
        if (loaded) return available;
        loaded = true;
        try {
            System.loadLibrary("rhremote_transport");
            available = abiNative()==1;
        } catch (UnsatisfiedLinkError missing) {
            android.util.Log.w("RHRemote", "Module runtime is unavailable", missing);
        }
        return available;
    }
    static int startingRate(int width,int height,int fps,int route,int ceiling,int fallback) {
        String root = directory;
        return root == null || !ready() ? fallback : rateNative(root,width,height,fps,route,ceiling);
    }
    static int packetSize(int width,int height,int fps,int route,int ceiling) {
        String root=directory;
        return root==null||!ready() ? ceiling : packetNative(root,width,height,fps,route,ceiling);
    }
    private static native int packetNative(String root,int width,int height,int fps,int route,int ceiling);
    static JSONObject perform(Context context,String action,JSONObject args) throws Exception {
        initialize(context);
        if (!ready()) throw new IllegalStateException("模块运行时不可用");
        JSONObject response = new JSONObject(actionNative(directory,action,args.toString()));
        if (!response.getBoolean("ok")) throw new IllegalArgumentException(response.getString("error"));
        JSONObject result = response.getJSONObject("result");
        if (action.equals("modules.open")) {
            context.startActivity(new Intent(Intent.ACTION_VIEW,Uri.parse(result.getString("url")))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            return RhActions.obj("opened",true);
        }
        return result;
    }
    private static native int abiNative();
    static synchronized void scheduleOfficialChecks(Context context,RhUpdates updates) {
        initialize(context);
        if(checking) return;
        checking=true;
        java.util.concurrent.ScheduledExecutorService timer =
            java.util.concurrent.Executors.newSingleThreadScheduledExecutor(task->{
                Thread worker=new Thread(task,"rhremote-module-updates");
                worker.setDaemon(true);
                return worker;
            });
        timer.scheduleWithFixedDelay(()->{
            if(!ready()){timer.shutdown();return;}
            try { updates.refreshModules(); }
            catch(Exception e){android.util.Log.d("RHRemote","Module check unavailable",e);}
        },0,1,java.util.concurrent.TimeUnit.HOURS);
    }
    static org.json.JSONArray officialTargets(Context context) throws Exception {
        initialize(context);
        if(!ready())return new org.json.JSONArray();
        return new org.json.JSONArray(officialNative(directory,"",""));
    }
    static void applyOfficial(Context context,String id,String envelope) throws Exception {
        initialize(context);
        JSONObject result=new JSONObject(officialNative(directory,id,envelope));
        if(!result.optBoolean("ok"))throw new IllegalArgumentException(result.optString("error"));
    }
    private static native String officialNative(String root,String expectedId,String envelope);
    static native String actionNative(String root,String action,String args);
    private static native int rateNative(String root,int width,int height,int fps,int route,int ceiling);
}
