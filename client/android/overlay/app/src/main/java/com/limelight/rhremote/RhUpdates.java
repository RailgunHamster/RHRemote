package com.limelight.rhremote;

import android.app.Activity;
import android.content.*;
import android.content.pm.*;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import androidx.core.content.FileProvider;
import org.json.*;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;

/** Public release metadata; user initiated installation opens Android's installer. */
public final class RhUpdates {
    private static final String CNB="https://cnb.cool/railgunhamster/RHRemote/-/releases/",GITHUB="https://github.com/RailgunHamster/RHRemote/releases/";
    private final Context context;
    private final File directory,apk,receipt;
    private File installationFile;
    private final SharedPreferences preferences,sourcePreferences;
    private volatile JSONObject available,latest;
    private volatile String message="尚未检查更新",phase="idle",provider="";
    private volatile String activeAction="",failedAction="";
    private volatile boolean ready,prepared;
    private volatile long downloadedBytes,totalBytes;
    private volatile JSONArray sourceFailures=new JSONArray();
    private static final java.util.concurrent.Executor CANCEL=java.util.concurrent.Executors.newSingleThreadExecutor(r->{Thread t=new Thread(r,"RHRemote-update-cancel");t.setDaemon(true);return t;});
    private static final class Operation {final long id;boolean cancelled;HttpURLConnection connection;Operation(long id){this.id=id;}}
    private volatile Operation operation=new Operation(0);
    void beginOperation(long id){operation=new Operation(id);}
    boolean isCancelled(){Operation value=operation;synchronized(value){return value.cancelled;}}
    private void checkCancelled()throws IOException{if(isCancelled())throw new IOException("更新操作已取消");}
    void requestCancel(long id){
        Operation value=operation;HttpURLConnection connection;
        synchronized(value){if(value.id!=id)throw new IllegalStateException("更新操作已变化，未执行取消");value.cancelled=true;connection=value.connection;}
        // disconnect() can wait for a platform lock; it must never block Views.
        if(connection!=null)CANCEL.execute(connection::disconnect);
    }
    void cancelled(String action){
        prepared=false;installationFile=null;failedAction="";activeAction=action;if(!ready)downloadedBytes=0;
        status("cancelled",ready?"操作已取消，APK 已保留":action.equals("updates.check")?"已取消检查更新":"已取消下载，未安装更新");
    }
    String cancellationAction(String requested){return requested.equals("updates.check")&&activeAction.equals("updates.download")?"updates.download":requested;}
    private byte[] readCancellable(InputStream in,int limit)throws IOException{
        ByteArrayOutputStream out=new ByteArrayOutputStream();byte[] bytes=new byte[8192];int count;
        while((count=in.read(bytes))!=-1){checkCancelled();if(out.size()+count>limit)throw new IOException("更新信息过大");out.write(bytes,0,count);}checkCancelled();return out.toByteArray();
    }
    private HttpURLConnection request(String url)throws IOException{
        checkCancelled();HttpURLConnection connection=connections.open(url);Operation value=operation;
        synchronized(value){if(value.cancelled){CANCEL.execute(connection::disconnect);throw new IOException("更新操作已取消");}value.connection=connection;}
        return connection;
    }
    private void release(HttpURLConnection connection){
        if(connection==null)return;Operation value=operation;synchronized(value){if(value.connection==connection)value.connection=null;}connection.disconnect();
    }
    private interface Commit {void run()throws Exception;}
    private void commit(Commit action)throws Exception {Operation value=operation;synchronized(value){checkCancelled();action.run();}}
    /** Package-local injection for device tests; production uses only the fixed HTTPS sources. */
    interface Connections{HttpURLConnection open(String url)throws IOException;}
    private Connections connections;
    public RhUpdates(Context c){
        context=c.getApplicationContext();connections=url->{if(RhProxy.url(context,"updates")==null)return open(url);if(!url.startsWith("https://"))throw new IOException("HTTPS required");HttpURLConnection connection=RhProxy.open(context,new URL(url),"updates");connection.setConnectTimeout(7000);connection.setReadTimeout(10000);return connection;};directory=new File(c.getFilesDir(),"updates");
        apk=new File(directory,"RHRemote-update.apk");receipt=new File(directory,"ready.json");
        preferences=context.getSharedPreferences("rhremote.updates",0);sourcePreferences=context.getSharedPreferences("rhremote.update-source",0);restore();pruneInstalledSnapshots();
    }
    String preferredSource(){return sourcePreferences.getString("preferredSource","cnb").equals("github")?"github":"cnb";}
    void setSource(String source){
        if(!source.equals("cnb")&&!source.equals("github"))throw new IllegalArgumentException("请选择 CNB 或 GitHub");
        if(!sourcePreferences.edit().putString("preferredSource",source).commit())throw new IllegalStateException("更新源未能保存，请重试");
        provider="";if(available==null&&!ready){failedAction="";sourceFailures=new JSONArray();status("idle","尚未检查更新");}
    }
    private String[] sources(){return preferredSource().equals("github")?new String[]{GITHUB,CNB}:new String[]{CNB,GITHUB};}
    void refreshModules() throws Exception {
        JSONArray ids=RhModules.officialTargets(context);
        for(int i=0;i<ids.length();i++) {
            String id=ids.getString(i);
            for(String base:sources()) {
                HttpURLConnection c=null;
                try {
                    c=connections.open(base+"download/cordis-v1/"+id+".rhmod");
                    if(c.getResponseCode()!=200 || !"https".equals(c.getURL().getProtocol())) continue;
                    try(InputStream in=c.getInputStream()) {
                        String envelope=new String(read(in,128*1024),java.nio.charset.StandardCharsets.UTF_8);
                        RhModules.applyOfficial(context,id,envelope);
                    }
                    break;
                } catch(Exception e) { android.util.Log.d("RHRemote","Module mirror unavailable: "+id); }
                finally { if(c!=null)c.disconnect(); }
            }
        }
    }
    private long currentCode()throws Exception{PackageInfo p=context.getPackageManager().getPackageInfo(context.getPackageName(),0);return Build.VERSION.SDK_INT>=28?p.getLongVersionCode():p.versionCode;}
    private String currentName(){try{return context.getPackageManager().getPackageInfo(context.getPackageName(),0).versionName;}catch(Exception e){return "";}}
    private boolean allowed(){return Build.VERSION.SDK_INT<26||context.getPackageManager().canRequestPackageInstalls();}
    private static Object candidateId(JSONObject candidate){return candidate==null?JSONObject.NULL:new JSONArray().put(candidate.optString("version")).put(candidate.optLong("versionCode")).put(candidate.optString("packageName")).put(candidate.optString("fileName")).put(candidate.optLong("size")).put(candidate.optString("sha256").toLowerCase(java.util.Locale.ROOT));}
    public JSONObject state(){JSONObject candidate=available,notes=candidate==null?latest:candidate;return RhActions.obj("managed",true,"currentVersion",currentName(),"availableVersion",candidate==null?JSONObject.NULL:candidate.optString("version"),"candidateId",candidateId(candidate),
        "notes",notes==null?"":notes.optString("notes"),"publishedAt",notes==null?"":notes.optString("publishedAt"),"pendingRestart",ready,"downloaded",ready,"canInstall",candidate!=null,"status",message,"phase",phase,"provider",provider,"preferredSource",preferredSource(),"failedAction",failedAction,"cancelledAction",phase.equals("cancelled")?activeAction:"",
        "downloadedBytes",downloadedBytes,"totalBytes",totalBytes,"sourceFailures",sourceFailures,"installPermissionGranted",allowed(),"installPermissionPending",preferences.getBoolean("permission",false));}
    public String primaryAction(){if(phase.equals("error")&&failedAction.equals("updates.check")||phase.equals("cancelled")&&activeAction.equals("updates.check"))return "updates.check";return available!=null||ready?"updates.install":"updates.check";}
    public String primaryLabel(boolean busy){
        if(busy){if(isCancelled())return "正在取消…";if(phase.equals("checking"))return "检查中…";if(phase.equals("downloading"))return "下载中 "+(totalBytes>0?Math.min(100,downloadedBytes*100/totalBytes):0)+"%";if(phase.equals("verifying"))return "正在校验…";return "正在准备…";}
        if(primaryAction().equals("updates.check"))return phase.equals("error")?"重新检查":"检查更新";
        if(ready)return phase.equals("error")?"重试安装":"安装更新";
        if(available!=null)return phase.equals("error")?"重试下载并安装":"下载并安装";
        return phase.equals("error")?"重新检查":"检查更新";
    }
    private void status(String phase,String text){this.phase=phase;message=text;}
    public void failure(String text){failedAction=activeAction;status("error",text==null||text.isEmpty()?"更新操作失败，请重试":text);}
    public void pending(String action){activeAction=action;failedAction="";status(action.equals("updates.check")?"checking":"preparing",action.equals("updates.check")?"正在检查更新":action.equals("updates.download")?"正在准备下载 APK":"正在准备安装更新");}
    private static byte[] read(InputStream in,int limit)throws IOException{ByteArrayOutputStream out=new ByteArrayOutputStream();byte[] b=new byte[8192];int n;while((n=in.read(b))!=-1){if(out.size()+n>limit)throw new IOException("更新信息过大");out.write(b,0,n);}return out.toByteArray();}
    private static HttpURLConnection open(String url)throws IOException{if(!url.startsWith("https://"))throw new IOException("HTTPS required");HttpURLConnection c=(HttpURLConnection)new URL(url).openConnection(Proxy.NO_PROXY);c.setConnectTimeout(7000);c.setReadTimeout(10000);return c;}
    private static void name(String value)throws IOException{if(value.isEmpty()||value.equals(".")||value.equals("..")||!value.matches("[A-Za-z0-9._-]+"))throw new IOException("更新文件名无效");}
    private void validate(JSONObject candidate)throws Exception{
        for(String key:new String[]{"version","fileName","tag"})name(candidate.getString(key));
        long code=candidate.getLong("versionCode"),size=candidate.getLong("size");
        if(!candidate.getString("packageName").equals(context.getPackageName())||!candidate.getString("tag").equals("v"+candidate.getString("version"))||
            !candidate.getString("sha256").matches("(?i)[0-9a-f]{64}")||code<1||code>2100000000||size<1||size>256L*1024*1024)throw new IOException("更新信息无效");
    }
    private void restore(){
        if(!receipt.isFile())return;
        try(InputStream in=new FileInputStream(receipt)){
            JSONObject saved=new JSONObject(new String(read(in,32768),StandardCharsets.UTF_8));validate(saved);
            if(saved.getLong("versionCode")<=currentCode()){receipt.delete();apk.delete();preferences.edit().clear().apply();return;}
            if(apk.isFile()&&apk.length()==saved.getLong("size")){available=saved;ready=true;downloadedBytes=totalBytes=apk.length();status("downloaded","APK 已下载，安装前将重新校验");}
        }catch(Exception invalid){receipt.delete();}
    }
    private void remember()throws Exception{
        if(!directory.exists()&&!directory.mkdirs())throw new IOException("更新目录不可用");
        File temporary=new File(directory,"ready.json.tmp");
        try(OutputStream out=new FileOutputStream(temporary)){out.write(available.toString().getBytes(StandardCharsets.UTF_8));}
        java.nio.file.Files.move(temporary.toPath(),receipt.toPath(),java.nio.file.StandardCopyOption.REPLACE_EXISTING);
    }
    public void check()throws Exception{
        checkCancelled();
        pending("updates.check");JSONObject manifest=null;JSONArray failures=new JSONArray();sourceFailures=failures;
        for(String base:sources()){
            String url=base+"latest/download/releases.android.json";
            provider=url.startsWith(CNB)?"CNB":"GitHub";status("checking","正在从 "+provider+" 检查更新");
            HttpURLConnection c=null;try{
                c=request(url);int response=c.getResponseCode();checkCancelled();if(response!=200)throw new IOException("HTTP "+response);
                try(InputStream in=c.getInputStream()){
                    JSONObject feed=new JSONObject(new String(readCancellable(in,2*1024*1024),StandardCharsets.UTF_8));
                    if(feed.getInt("schemaVersion")!=1)throw new IOException("更新信息格式不支持");JSONObject candidate=feed.getJSONObject("android");validate(candidate);manifest=candidate;break;
                }
            }catch(Exception error){checkCancelled();String reason=error.getClass().getSimpleName()+": "+(error.getMessage()==null?"请求失败":error.getMessage());failures.put(RhActions.obj("provider",provider,"reason",reason));android.util.Log.w("RHRemote updates",provider+" check failed: "+reason);}
            finally{release(c);}
        }
        if(manifest==null){StringBuilder detail=new StringBuilder("检查更新失败");for(int i=0;i<failures.length();i++){JSONObject item=failures.getJSONObject(i);detail.append(i==0?"：":"；").append(item.getString("provider")).append(' ').append(item.getString("reason"));}failure(detail.toString());throw new IOException(message);}
        final JSONObject found=manifest;commit(()->{latest=found;available=found.getLong("versionCode")>currentCode()?found:null;prepared=false;ready=false;});
        if(available==null){commit(()->{receipt.delete();apk.delete();preferences.edit().clear().apply();});status("current","已是最新版本");return;}
        totalBytes=available.getLong("size");
        if(apk.isFile()&&apk.length()==totalBytes)try{verifyFile(apk,available);commit(()->{remember();ready=true;downloadedBytes=totalBytes;});}catch(Exception invalid){checkCancelled();receipt.delete();}
        status(ready?"downloaded":"available",ready?"APK 已下载，可安装更新":"发现新版本");
    }
    private Signature[] signatures(PackageInfo p)throws IOException{
        Signature[] values=Build.VERSION.SDK_INT>=28?(p.signingInfo==null?null:p.signingInfo.getApkContentsSigners()):p.signatures;
        if(values==null||values.length==0)throw new IOException("无法读取 APK 签名");return values;
    }
    private void verifyPackage(File file,JSONObject expected)throws Exception{
        int flags=Build.VERSION.SDK_INT>=28?PackageManager.GET_SIGNING_CERTIFICATES:PackageManager.GET_SIGNATURES;
        PackageManager manager=context.getPackageManager();PackageInfo incoming=manager.getPackageArchiveInfo(file.getAbsolutePath(),flags),installed=manager.getPackageInfo(context.getPackageName(),flags);
        if(incoming==null||!context.getPackageName().equals(incoming.packageName)||(Build.VERSION.SDK_INT>=28?incoming.getLongVersionCode():incoming.versionCode)!=expected.getLong("versionCode"))throw new IOException("APK 包名或版本不符");
        Set<String> ours=new HashSet<>(),theirs=new HashSet<>();for(Signature s:signatures(installed))ours.add(s.toCharsString());for(Signature s:signatures(incoming))theirs.add(s.toCharsString());if(!ours.equals(theirs))throw new IOException("APK 签名与当前应用不一致");
    }
    private static String digest(byte[] bytes){StringBuilder text=new StringBuilder();for(byte b:bytes)text.append(String.format(Locale.ROOT,"%02x",b&255));return text.toString();}
    private void verifyFile(File file,JSONObject expected)throws Exception{
        checkCancelled();
        if(!file.isFile()||file.length()!=expected.getLong("size"))throw new IOException("APK 文件不完整，请重新下载");
        MessageDigest hash=MessageDigest.getInstance("SHA-256");try(InputStream in=new FileInputStream(file)){byte[] b=new byte[65536];int n;while((n=in.read(b))!=-1){checkCancelled();hash.update(b,0,n);}}
        checkCancelled();if(!digest(hash.digest()).equalsIgnoreCase(expected.getString("sha256")))throw new IOException("APK 校验失败，请重新下载");verifyPackage(file,expected);checkCancelled();
    }
    private void pruneInstalledSnapshots(){
        try{
            long installed=currentCode();File[] files=directory.listFiles();if(files==null)return;
            for(File file:files){java.util.regex.Matcher name=java.util.regex.Pattern.compile("RHRemote-installer-([0-9]+)-[0-9a-f]{64}\\.apk").matcher(file.getName());
                if(name.matches()&&Long.parseLong(name.group(1))<=installed&&file.isFile())file.delete();}
        }catch(Exception ignored){/* A cleanup failure must not prevent update checks. */}
    }
    /** The exported name/URI never changes contents between versions. Some OEM
     * installers retain a parsed copy keyed by the URI or display filename. */
    private File snapshotForInstaller(JSONObject expected)throws Exception{
        File snapshot=new File(directory,"RHRemote-installer-"+expected.getLong("versionCode")+"-"+expected.getString("sha256").toLowerCase(Locale.ROOT)+".apk");
        if(snapshot.isFile())try{verifyFile(snapshot,expected);return snapshot;}catch(Exception stale){/* Rebuild a corrupt private snapshot from the verified download. */}
        File temporary=new File(directory,snapshot.getName()+".partial");
        try{
            java.nio.file.Files.copy(apk.toPath(),temporary.toPath(),java.nio.file.StandardCopyOption.REPLACE_EXISTING);
            commit(()->java.nio.file.Files.move(temporary.toPath(),snapshot.toPath(),java.nio.file.StandardCopyOption.REPLACE_EXISTING));
            verifyFile(snapshot,expected);return snapshot;
        }finally{temporary.delete();}
    }
    public void download()throws Exception{
        checkCancelled();
        if(available==null)check();JSONObject selected=available;if(selected==null)return;
        pending("updates.download");
        if(!directory.exists()&&!directory.mkdirs())throw new IOException("更新目录不可用");
        ready=false;prepared=false;downloadedBytes=0;totalBytes=selected.getLong("size");status("downloading","正在下载 APK（0%）");
        File pending=new File(directory,"pending.apk");boolean downloaded=false;String lastError="APK 下载失败，请检查网络后重试";JSONArray failures=new JSONArray();sourceFailures=failures;
        for(String base:sources()){
            String url=base+"download/"+selected.getString("tag")+"/"+selected.getString("fileName");
            HttpURLConnection c=null;provider=url.startsWith(CNB)?"CNB":"GitHub";downloadedBytes=0;
            try{
                c=request(url);int response=c.getResponseCode();checkCancelled();if(response!=200)throw new IOException("更新源返回 HTTP "+response);
                long count=0,expected=selected.getLong("size");
                try(InputStream in=c.getInputStream();OutputStream out=new FileOutputStream(pending)){
                    byte[] b=new byte[65536];int n;while((n=in.read(b))!=-1){checkCancelled();count+=n;if(count>expected)throw new IOException("APK 长度不符");out.write(b,0,n);downloadedBytes=count;status("downloading","正在下载 APK（"+(count*100/expected)+"%）");}
                }
                status("verifying","正在校验 APK");verifyFile(pending,selected);
                commit(()->{java.nio.file.Files.move(pending.toPath(),apk.toPath(),java.nio.file.StandardCopyOption.REPLACE_EXISTING);remember();ready=true;});downloaded=true;break;
            }catch(Exception e){checkCancelled();lastError=provider+" "+e.getClass().getSimpleName()+": "+(e.getMessage()==null?"APK 下载或校验失败":e.getMessage());failures.put(RhActions.obj("provider",provider,"reason",lastError));android.util.Log.w("RHRemote updates",lastError);}finally{release(c);pending.delete();}
        }
        if(!downloaded){failure(lastError);throw new IOException(message);}ready=true;status("downloaded","APK 已下载，可安装更新");
    }
    /** Worker thread only: the primary install action downloads when necessary. */
    public boolean prepareInstall()throws Exception{
        checkCancelled();
        pending("updates.install");prepared=false;installationFile=null;if(available==null)check();if(available==null)return false;
        if(!ready)download();pending("updates.install");status("verifying","正在校验安装包");
        try{verifyFile(apk,available);installationFile=snapshotForInstaller(available);}catch(Exception invalid){checkCancelled();ready=false;receipt.delete();failure(invalid.getMessage());throw invalid;}
        prepared=true;status("ready","安装包校验完成");return true;
    }
    void deferInstall(){prepared=false;installationFile=null;if(ready)status("downloaded","APK 已下载，可安装更新");}
    /** UI thread: no APK parsing or hashing. Android still requires manual confirmation. */
    public void install(Activity activity)throws Exception{
        checkCancelled();
        if(!prepared||!ready||available==null||installationFile==null)throw new IOException("请先下载并校验更新");prepared=false;
        if(RhActions.hasStream())throw new IOException("请先断开当前连接再安装更新");
        if(!allowed()){
            preferences.edit().putBoolean("permission",true).apply();status("permission","请允许 RHRemote 安装应用，返回后继续安装");
            try{activity.startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,Uri.parse("package:"+context.getPackageName())));}
            catch(ActivityNotFoundException|SecurityException blocked){preferences.edit().remove("permission").apply();throw new IOException("无法打开安装权限设置，请在系统设置中允许 RHRemote 安装应用",blocked);}return;
        }
        Uri uri=FileProvider.getUriForFile(context,context.getPackageName()+".updates",installationFile);
        Intent intent=new Intent(Intent.ACTION_VIEW).setDataAndType(uri,"application/vnd.android.package-archive").addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        intent.setClipData(ClipData.newRawUri("RHRemote update",uri));
        try{activity.startActivity(intent);preferences.edit().putBoolean("installer",true).apply();status("installer","已打开系统安装界面，请手动确认");}
        catch(ActivityNotFoundException|SecurityException blocked){throw new IOException("系统安装界面未能打开，请在浏览器下载 APK 后安装",blocked);}
    }
    /** Called after returning from Android settings or the package installer. */
    public boolean resumeInstallRequest(){
        if(preferences.getBoolean("permission",false)){
            preferences.edit().remove("permission").apply();
            if(allowed()){status("verifying","正在继续安装更新");return true;}
            status("downloaded","尚未允许 RHRemote 安装应用，可点击“安装更新”重试");
        }else if(preferences.getBoolean("installer",false)){
            preferences.edit().remove("installer").apply();status("downloaded","安装尚未完成，可点击“安装更新”重试");
        }
        return false;
    }
}
