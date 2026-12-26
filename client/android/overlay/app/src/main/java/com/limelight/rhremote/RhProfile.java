package com.limelight.rhremote;

import android.content.Context;
import android.content.SharedPreferences;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.nvstream.jni.MoonBridge;
import org.json.*;
import java.util.*;

/** Effective preferences for one client installation × Sunshine host. */
public final class RhProfile {
    public boolean packetSizeAuto=true,bitrateAuto=false;
    // Windows-only setting retained when Android reads or compares a shared profile.
    private boolean clipboardSync=true;
    public String networkMode="auto";
    public static final String[] ROUTES={"lan","public_direct","punch_direct","tailscale_direct","relay","tailscale_relay"};
    public static final String[] ROUTE_LABELS={"局域网","公网直连","内置打洞直连","Tailscale 直连","自建中继","Tailscale 中继 / 未确认路径"};
    public java.util.ArrayList<String> routeOrder=new java.util.ArrayList<>(java.util.Arrays.asList(ROUTES));
    public static final String DEFAULT_RELAY="https://101.43.203.147:33449/";
    public static final String LEGACY_DEFAULT_RELAY="http://101.43.203.147:33447/";
    public String relayUrl=DEFAULT_RELAY;
    static boolean upgradeDefaultRelay(JSONObject profile)throws JSONException {
        String url=profile.optString("relayUrl");
        if(url.equals(LEGACY_DEFAULT_RELAY)||url.equals(LEGACY_DEFAULT_RELAY.substring(0,LEGACY_DEFAULT_RELAY.length()-1))){profile.put("relayUrl",DEFAULT_RELAY);return true;}
        return false;
    }
    static JSONObject compatibleRelayUpgrade(JSONObject left,JSONObject right)throws JSONException {
        String secure=DEFAULT_RELAY.substring(0,DEFAULT_RELAY.length()-1);
        String l=left.optString("relayUrl"),r=right.optString("relayUrl");
        if(!l.equals(DEFAULT_RELAY)&&!l.equals(secure)&&!r.equals(DEFAULT_RELAY)&&!r.equals(secure))return null;
        JSONObject a=new JSONObject(left.toString()),b=new JSONObject(right.toString());
        for(JSONObject p:new JSONObject[]{a,b}){
            upgradeDefaultRelay(p);
            if(p.optString("relayUrl").equals(secure))p.put("relayUrl",DEFAULT_RELAY);
        }
        return RhShared.canonical(a).equals(RhShared.canonical(b))?a:null;
    }
    public int remoteBitrateMbps=0;
    public int width=2520,height=1680,fps=30,bitrateMbps=25,volume=100,packetSize=1392;
    public boolean swapButtons,trackpad,statistics,hdr,audioEnabled,reverseScroll,onScreenController,fullRange;
    public boolean gamepadEnabled=false,playHostAudio=true,muteOnFocusLoss=false,absoluteMouse=true,framePacing=true,vsync=true;
    public String codec="HEVC",audioConfig="stereo",captureSysKeys="fullscreen",decoder="hardware",windowMode="windowed";
    // Retain the desktop setting when round-tripping a Windows profile. Android uses its own size policy.
    private boolean manualDesktopResolution;
    public static final String[] KEYS={"width","height","resolutionMode","fps","bitrateMbps","bitrateAuto","clipboardSync","codec","swapButtons","trackpad","statistics","hdr","audioEnabled","volume","playHostAudio","audioConfig","muteOnFocusLoss","absoluteMouse","reverseScroll","captureSysKeys","framePacing","vsync","decoder","windowMode","packetSize","packetSizeAuto","networkMode","remoteBitrateMbps","routeOrder","relayUrl","onScreenController","gamepadEnabled","fullRange","displayMode"};
    private final String id;
    public String displayMode="auto";
    private RhProfile(String id){this.id=id==null?"default":id;}
    public static RhProfile load(Context context,String id){
        return load(context,RhShared.read(context),id);
    }
    /** Read one host's local preferences from the already validated UI snapshot. */
    static RhProfile load(Context context,JSONObject shared,String id){
        JSONObject group=shared.optJSONObject("profiles").optJSONObject(RhShared.clientId(context));RhProfile p=new RhProfile(id);
        try{if(group!=null&&group.has(id))p=fromClientJson(id,group.getJSONObject(id));}catch(JSONException e){throw new IllegalStateException("invalid local profile",e);}
        p.swapButtons=RhShared.swap(shared,id);return p;
    }
    static RhProfile loadLocal(Context context,String id){
        RhProfile p=new RhProfile(id);SharedPreferences s=context.getSharedPreferences("rhremote.devices",0);String k=p.id+".";
        p.width=s.getInt(k+"width",2520);p.height=s.getInt(k+"height",1680);p.fps=s.getInt(k+"fps",30);p.bitrateMbps=s.getInt(k+"bitrateMbps",25);
        p.swapButtons=s.getBoolean(k+"swapButtons",false);p.trackpad=s.getBoolean(k+"trackpad",false);p.statistics=s.getBoolean(k+"statistics",false);p.codec=s.getString(k+"codec","HEVC");return p;
    }
    public JSONObject json(){JSONObject result=RhActions.obj("width",width,"height",height,"fps",fps,"bitrateMbps",bitrateMbps,"bitrateAuto",bitrateAuto,"clipboardSync",clipboardSync,"codec",codec,"swapButtons",swapButtons,"trackpad",trackpad,"statistics",statistics,"hdr",hdr,"audioEnabled",audioEnabled,"volume",volume,"playHostAudio",playHostAudio,"audioConfig",audioConfig,"muteOnFocusLoss",muteOnFocusLoss,"absoluteMouse",absoluteMouse,"reverseScroll",reverseScroll,"captureSysKeys",captureSysKeys,"framePacing",framePacing,"vsync",vsync,"decoder",decoder,"windowMode",windowMode,"packetSize",packetSize,"packetSizeAuto",packetSizeAuto,"networkMode",networkMode,"remoteBitrateMbps",remoteBitrateMbps,"routeOrder",new JSONArray(routeOrder),"relayUrl",relayUrl,"onScreenController",onScreenController,"gamepadEnabled",gamepadEnabled,"fullRange",fullRange,"displayMode",displayMode);
        if(manualDesktopResolution)try{result.put("resolutionMode","manual");}catch(JSONException ex){throw new IllegalStateException(ex);}
        return result;
    }
    public JSONObject clientJson(){JSONObject p=json();p.remove("swapButtons");if(!bitrateAuto)p.remove("bitrateAuto");if(clipboardSync)p.remove("clipboardSync");return p;}
    public static RhProfile fromClientJson(String id,JSONObject value)throws JSONException{JSONObject p=new JSONObject(value.toString());p.put("swapButtons",false);return fromJson(id,p);}
    public static RhProfile fromJson(String id,JSONObject v)throws JSONException{
        if(v.has("clipboardSync") && !(v.get("clipboardSync") instanceof Boolean)) throw new IllegalArgumentException("invalid clipboardSync");
        RhProfile p=new RhProfile(id);p.clipboardSync=v.optBoolean("clipboardSync",true);p.width=v.getInt("width");p.height=v.getInt("height");p.fps=v.getInt("fps");p.bitrateMbps=v.getInt("bitrateMbps");p.codec=v.getString("codec");p.swapButtons=v.getBoolean("swapButtons");p.trackpad=v.getBoolean("trackpad");p.statistics=v.getBoolean("statistics");
        if(v.has("resolutionMode")){
            Object mode=v.get("resolutionMode");
            if(!"screen".equals(mode)&&!"manual".equals(mode))throw new IllegalArgumentException("invalid desktop resolution mode");
            p.manualDesktopResolution="manual".equals(mode);
        }
        if(v.has("bitrateAuto")&&!(v.get("bitrateAuto") instanceof Boolean))throw new IllegalArgumentException("invalid automatic bitrate mode");p.bitrateAuto=v.optBoolean("bitrateAuto",false);
        p.displayMode=v.optString("displayMode","auto");if(!Arrays.asList("auto","virtual").contains(p.displayMode))throw new IllegalArgumentException("invalid display mode");
        JSONArray order=v.optJSONArray("routeOrder");if(v.has("routeOrder")&&order==null)throw new IllegalArgumentException("invalid route order");
        if(order!=null){p.routeOrder.clear();for(int i=0;i<order.length();i++){String route=order.getString(i);if(!Arrays.asList(ROUTES).contains(route)||p.routeOrder.contains(route))throw new IllegalArgumentException("unknown or duplicate route");p.routeOrder.add(route);}if(p.routeOrder.isEmpty())throw new IllegalArgumentException("at least one route is required");}
        p.relayUrl=v.optString("relayUrl",p.relayUrl);
        try{java.net.URI relay=new java.net.URI(p.relayUrl);if(!Arrays.asList("http","https").contains(relay.getScheme())||relay.getHost()==null||relay.getUserInfo()!=null||relay.getQuery()!=null||relay.getFragment()!=null||!(relay.getPath().isEmpty()||relay.getPath().equals("/")))throw new IllegalArgumentException("invalid relay URL");}catch(java.net.URISyntaxException e){throw new IllegalArgumentException("invalid relay URL",e);}
        p.packetSizeAuto=v.optBoolean("packetSizeAuto",true);p.networkMode=v.optString("networkMode","auto");p.remoteBitrateMbps=v.optInt("remoteBitrateMbps",0);
        if(!Arrays.asList("auto","lan","tailscale","internet").contains(p.networkMode)||p.remoteBitrateMbps<0||p.remoteBitrateMbps>300)throw new IllegalArgumentException("invalid network policy");
        p.hdr=v.optBoolean("hdr");p.audioEnabled=v.optBoolean("audioEnabled");p.volume=v.optInt("volume",100);p.playHostAudio=v.optBoolean("playHostAudio",true);p.audioConfig=v.optString("audioConfig","stereo");p.muteOnFocusLoss=v.optBoolean("muteOnFocusLoss",false);p.absoluteMouse=v.optBoolean("absoluteMouse",true);p.reverseScroll=v.optBoolean("reverseScroll");p.captureSysKeys=v.optString("captureSysKeys","fullscreen");p.framePacing=v.optBoolean("framePacing",true);p.vsync=v.optBoolean("vsync",true);p.decoder=v.optString("decoder","hardware");p.windowMode=v.optString("windowMode","windowed");p.packetSize=v.optInt("packetSize",1392);p.onScreenController=v.optBoolean("onScreenController");p.gamepadEnabled=v.optBoolean("gamepadEnabled",false);p.fullRange=v.optBoolean("fullRange");
        if(p.width<320||p.width>8192||p.height<320||p.height>8192||p.width%2!=0||p.height%2!=0||(long)p.width*p.height>64000000||p.fps<10||p.fps>240||p.bitrateMbps<1||p.bitrateMbps>300||p.volume<0||p.volume>100||p.packetSize<1024||p.packetSize>1472||!Arrays.asList("auto","HEVC","H.264","AV1").contains(p.codec)||!Arrays.asList("stereo","5.1-surround","7.1-surround").contains(p.audioConfig)||!Arrays.asList("never","fullscreen","always").contains(p.captureSysKeys)||!Arrays.asList("auto","hardware","software").contains(p.decoder)||!Arrays.asList("windowed","borderless","fullscreen").contains(p.windowMode))throw new IllegalArgumentException("invalid stream profile");return p;
    }
    public int remoteConfiguration(String address){if(address.equals("127.77.0.2"))return com.limelight.nvstream.StreamConfiguration.STREAM_CFG_REMOTE;String network=networkMode.equals("auto")?RhNetwork.kind(address):networkMode;return network.equals("tailscale")||network.equals("internet")?com.limelight.nvstream.StreamConfiguration.STREAM_CFG_REMOTE:networkMode.equals("lan")?com.limelight.nvstream.StreamConfiguration.STREAM_CFG_LOCAL:com.limelight.nvstream.StreamConfiguration.STREAM_CFG_AUTO;}
    public int effectivePacketSize(String address){
        if(address.equals("127.77.0.2")) return 1024;
        if(!packetSizeAuto) return packetSize;
        boolean remote=remoteConfiguration(address)==com.limelight.nvstream.StreamConfiguration.STREAM_CFG_REMOTE;
        int ceiling=remote?1024:1392;
        return RhModules.packetSize(width,height,fps,remote?2:1,ceiling);
    }
    public int initialBitrateMbps(String address,String route){
        boolean remote=route==null?!RhNetwork.kind(address).equals("lan")||address.equals("127.77.0.2"):!route.equals("lan");long pixels=(long)width*height*fps;int nominal=(int)Math.max(1,Math.min(25,(pixels*25+1920L*1080*30-1)/(1920L*1080*30)));int cap=route!=null&&(route.equals("relay")||route.equals("tailscale_relay"))||route==null&&address.equals("127.77.0.2")?3:remote?6:25;int selected=bitrateAuto?Math.min(nominal,cap):bitrateMbps;int ceiling=remote&&remoteBitrateMbps>0?Math.min(selected,remoteBitrateMbps):selected;
        int maximum=remote&&remoteBitrateMbps>0?Math.min(cap,remoteBitrateMbps):cap;
        return bitrateAuto?RhModules.startingRate(width,height,fps,cap==3?3:remote?2:1,maximum,ceiling):ceiling;
    }
    public void applyNetwork(String address,PreferenceConfiguration p){apply(p);if(bitrateAuto){JSONObject network=RhNetwork.state();String route=id.equals(network.optString("uuid"))?network.optString("route",null):null;p.bitrate=initialBitrateMbps(address,route)*1000;}else if(remoteConfiguration(address)==com.limelight.nvstream.StreamConfiguration.STREAM_CFG_REMOTE&&remoteBitrateMbps>0)p.bitrate=Math.min(bitrateMbps,remoteBitrateMbps)*1000;}
    public void apply(PreferenceConfiguration p){
        p.width=width;p.height=height;p.fps=fps;p.bitrate=bitrateMbps*1000;p.touchscreenTrackpad=trackpad;p.enablePerfOverlay=statistics;
        p.framePacing=framePacing?PreferenceConfiguration.FRAME_PACING_BALANCED:PreferenceConfiguration.FRAME_PACING_MIN_LATENCY;
        p.videoFormat="auto".equals(codec)?PreferenceConfiguration.FormatOption.AUTO:"AV1".equals(codec)?PreferenceConfiguration.FormatOption.FORCE_AV1:"H.264".equals(codec)?PreferenceConfiguration.FormatOption.FORCE_H264:PreferenceConfiguration.FormatOption.FORCE_HEVC;
        p.audioConfiguration="5.1-surround".equals(audioConfig)?MoonBridge.AUDIO_CONFIGURATION_51_SURROUND:"7.1-surround".equals(audioConfig)?MoonBridge.AUDIO_CONFIGURATION_71_SURROUND:MoonBridge.AUDIO_CONFIGURATION_STEREO;
        p.playHostAudio=playHostAudio;p.enableHdr=hdr;p.onscreenController=onScreenController;p.fullRange=fullRange;p.absoluteMouseMode=absoluteMouse;
    }
    public String summary(){return width+" × "+height+" · "+fps+" 帧 · "+(bitrateAuto?"自动（连接时）":bitrateMbps+" Mbps");}
}
