#pragma once
#include "rhkeyboard.h"
#include "rhclipboard.h"
#include "rhclipboardsync.h"
#include <QObject>
#include <QCoreApplication>
#include <QJsonObject>
#include <QJsonDocument>
#include <QJsonArray>
#include <QMutex>
#include <QMutexLocker>
#include <QTcpServer>
#include <QTcpSocket>
#include <QScopedPointer>
#include <QHostAddress>
#include <QStringList>
#include <QThread>
#include <QDateTime>
#include <QPointer>
#include <QSaveFile>
#include <atomic>
#include <Limelight.h>
#include <SDL_events.h>
#include <QFile>
#include "rhhost.h"
#include "rhpreparation.h"
#include "rhkeys.h"
#include "rhstatistics.h"
#include "rhparentlifetime.h"
#include "rhlaunchattempt.h"
#include "rhcontrolaccept.h"
#include "rhrecoverybusy.h"
#include <memory>
#include <stdexcept>

// Shared with the decoder; never reads live renderer buffers from the HTTP thread.
struct RhRuntime {
    QMutex mutex;
    QJsonObject home,profile,lastCommand;
    QString stats;
    qint64 statsAt=0;
    bool streaming=false;
    QString phase,error;
    QString hostAddress;QSslCertificate hostCert;
    QJsonArray displays;QJsonObject selectedDisplay;QString displayError;int initialDisplay=0;
    std::atomic<bool> firstFrame{false};
    std::atomic<bool> ownerExited{false},ownerMonitorEnabled{false},sessionActive{false};
    std::atomic<bool> protocolStarted{false};
    std::atomic<quintptr> streamWindow{0};
#ifdef Q_OS_WIN32
    static constexpr int FullscreenToggleEvent = 0x52480003;
    static constexpr int ClipboardPasteEvent = 0x52480004;
    std::atomic<bool> fullscreen{false};
    quint16 gameStreamHttpsPort = 0;
#endif
    std::atomic<bool> localDisconnect{false},retryEligible{false},recoveryAdmissionBusy{false},routeRetryEligible{false},routeFatal{false},transportReleased{false};
    std::atomic<int> terminationCode{0};
    std::shared_ptr<RhLaunchAttempt> pendingLaunch;
    bool launchAdmissionClosed=false;
    QString launchCleanupStatus="none";
    std::atomic<bool> audioEnabled{true};std::atomic<int> volume{100};std::atomic<quint64> audioPackets{0};
    RhRuntime(){audioEnabled=qEnvironmentVariable("RHREMOTE_AUDIO_ENABLED")!="0";bool ok=false;int v=qEnvironmentVariableIntValue("RHREMOTE_AUDIO_VOLUME",&ok);if(ok)volume=qBound(0,v,100);}
    static RhRuntime& get(){static RhRuntime value;return value;}
    static void beginSession(){auto& r=get();QMutexLocker lock(&r.mutex);if(!r.ownerExited.load()&&!qEnvironmentVariableIsSet("RHREMOTE_CONTROL_PORT")){r.localDisconnect=false;r.launchAdmissionClosed=false;}r.sessionActive=true;}
    static bool installLaunch(const std::shared_ptr<RhLaunchAttempt>& attempt){
        auto& r=get();bool stop;{QMutexLocker lock(&r.mutex);if(r.pendingLaunch||r.launchAdmissionClosed)return false;r.pendingLaunch=attempt;r.launchCleanupStatus=attempt->query().isEmpty()?"unsupported":"pending";stop=r.ownerExited.load()||r.localDisconnect.load();}if(stop)attempt->cancel();return true;
    }
    static void cancelLaunch(){auto& r=get();std::shared_ptr<RhLaunchAttempt> attempt;{QMutexLocker lock(&r.mutex);r.launchAdmissionClosed=true;attempt=r.pendingLaunch;}if(attempt)attempt->cancel();}
    static void drainLaunch(){
        auto& r=get();std::shared_ptr<RhLaunchAttempt> attempt;{QMutexLocker lock(&r.mutex);r.launchAdmissionClosed=true;attempt=r.pendingLaunch;}
        if(attempt){RhStatistics::Scope scope("pending_launch_cleanup");const auto outcome=attempt->finish();RhStatistics::event("pending_launch_cleanup_result",-1,{{"outcome",RhLaunchAttempt::name(outcome)}});
            if(!RhLaunchAttempt::confirmed(outcome)){r.routeFatal=true;r.retryEligible=false;r.routeRetryEligible=false;status("error","待启动请求清理未确认，请稍后重试");}
            {QMutexLocker lock(&r.mutex);r.launchCleanupStatus=RhLaunchAttempt::name(outcome);if(r.pendingLaunch==attempt)r.pendingLaunch.reset();}}
        r.sessionActive=false;
    }
    static void status(const QString& phase,const QString& error=QString()){
        auto& r=get();QMutexLocker lock(&r.mutex);r.phase=phase;
        const QString detail=((phase=="cleanup_complete"||phase=="transport_closed")&&error.isEmpty())?r.error:error;r.error=detail;
        if(phase=="error"&&!r.routeRetryEligible.load()&&!r.retryEligible.load())r.routeFatal=true;
        if(phase=="transport_closed")r.transportReleased=true;
        const auto path=qEnvironmentVariable("RHREMOTE_SESSION_STATUS");
        if(!path.isEmpty()){QSaveFile file(path);if(file.open(QIODevice::WriteOnly)){file.write(QJsonDocument(QJsonObject{{"processId",QCoreApplication::applicationPid()},{"launchCleanupStatus",r.launchCleanupStatus},{"phase",phase},{"error",detail},{"streaming",r.streaming},{"firstFrame",r.firstFrame.load()},{"localDisconnect",r.localDisconnect.load()},{"retryEligible",r.retryEligible.load()},{"recoveryAdmissionBusy",r.recoveryAdmissionBusy.load()},{"routeRetryEligible",r.routeRetryEligible.load()},{"routeFatal",r.routeFatal.load()},{"terminationCode",r.terminationCode.load()},{"transportReleased",r.transportReleased.load()}}).toJson(QJsonDocument::Compact));file.commit();}}
    }
    static void terminated(int code){cancelLaunch();auto& r=get();r.terminationCode=code;if(r.localDisconnect.load()){r.retryEligible=false;r.routeRetryEligible=false;return;}if(code==ML_ERROR_GRACEFUL_TERMINATION){r.routeFatal=false;r.retryEligible=false;r.routeRetryEligible=false;status("disconnected");return;}r.routeFatal=code==ML_ERROR_PROTECTED_CONTENT||code==ML_ERROR_FRAME_CONVERSION;r.retryEligible=r.firstFrame.load()&&!r.localDisconnect.load()&&!r.routeFatal.load();r.routeRetryEligible=!r.firstFrame.load()&&!r.localDisconnect.load()&&(code==ML_ERROR_NO_VIDEO_TRAFFIC||code==ML_ERROR_NO_VIDEO_FRAME||code==ML_ERROR_UNEXPECTED_EARLY_TERMINATION);status("interrupted",QString("串流中断 (%1)").arg(code));}
    static void stageFailed(int stage,int code){cancelLaunch();auto& r=get();r.routeRetryEligible=!r.firstFrame.load()&&!r.localDisconnect.load()&&(stage==STAGE_RTSP_HANDSHAKE||stage==STAGE_CONTROL_STREAM_START||stage==STAGE_VIDEO_STREAM_START||stage==STAGE_AUDIO_STREAM_START||stage==STAGE_INPUT_STREAM_START);status("error",QString("%1 (%2)").arg(QString::fromLocal8Bit(LiGetStageName(stage))).arg(code));}
    static void stream(bool value){auto& r=get();std::shared_ptr<RhLaunchAttempt> launch;{QMutexLocker lock(&r.mutex);r.streaming=value;if(value){r.stats.clear();r.statsAt=0;launch=r.pendingLaunch;}}if(launch)launch->handedOff();
#ifdef Q_OS_WIN32
        // Two-way clipboard sync lives exactly as long as the stream; the host verifies the paired certificate and running session.
        if(value){QString address;QSslCertificate certificate;quint16 port;{QMutexLocker lock(&r.mutex);address=r.hostAddress;certificate=r.hostCert;port=r.gameStreamHttpsPort;}RhClipboardSync::get().start(address,certificate,port);}
        else RhClipboardSync::get().stop();
#endif
        if(value)status("connected");else{QString error;{QMutexLocker lock(&r.mutex);error=r.error;}status(error.isEmpty()?"disconnected":"error",error);}}
    static void performance(const QString& text){auto& r=get();QMutexLocker lock(&r.mutex);r.stats=text;r.statsAt=QDateTime::currentMSecsSinceEpoch();}
};

class RhControl : public QObject {
    Q_OBJECT
#if defined(Q_OS_WIN32) || defined(Q_OS_LINUX)
    std::unique_ptr<RhParentLifetime> parentLifetime;
    static void ownerLost(){
        auto& runtime=RhRuntime::get();runtime.ownerExited=true;runtime.localDisconnect=true;runtime.retryEligible=false;runtime.routeRetryEligible=false;
        RhRuntime::cancelLaunch();
        RhStatistics::event("owner_process_exited");
        LiInterruptConnection();
        SDL_Event event{};event.type=SDL_QUIT;SDL_PushEvent(&event);
        QMetaObject::invokeMethod(QCoreApplication::instance(),[]{
            if(!RhRuntime::get().sessionActive.load())QCoreApplication::quit();
        },Qt::QueuedConnection);
    }
#endif
    class Server final : public QThread {
    public:
        RhControl* owner;quint16 port;QByteArray token;quint64 requestSequence=0;
        Server(RhControl* o,quint16 p,QByteArray t):owner(o),port(p),token(t){}
        static void trace(const QString& event,quint64 request,QJsonObject fields={}){
            if(!RhStatistics::active())return;
            fields["request"]=double(request);RhStatistics::event(event,-1,fields);
        }
        void handle(QTcpSocket* owned,quint64 request){
            QScopedPointer<QTcpSocket> socket(owned);QElapsedTimer clock;clock.start();
            trace("control_request_begin",request);
                QByteArray data;int split=-1;bool valid=true;
                while((split=data.indexOf("\r\n\r\n"))<0){
                    if(clock.elapsed()>5000||(!socket->bytesAvailable()&&!socket->waitForReadyRead(1000))){valid=false;break;}
                    data+=socket->readAll();if(data.size()>16384){valid=false;break;}
                }
                if(!valid){trace("control_read_failed",request,{{"stage","headers"},{"elapsed_ms",double(clock.elapsed())},{"bytes",data.size()},{"socket_error",int(socket->error())}});return;}
                const auto lines=data.left(split).split('\n');const auto first=lines.value(0).trimmed().split(' ');
                const QString endpoint=first.value(1)=="/v1/state"?"state":first.value(1)=="/v1/disconnect"?"disconnect":"other";
                trace("control_headers_read",request,{{"endpoint",endpoint},{"elapsed_ms",double(clock.elapsed())},{"bytes",data.size()}});
                QByteArray auth;int length=0;bool origin=false;
                for(const auto& raw:lines){auto line=raw.trimmed();int colon=line.indexOf(':');if(colon<0)continue;auto key=line.left(colon).toLower();auto value=line.mid(colon+1).trimmed();if(key=="authorization")auth=value;if(key=="origin")origin=true;if(key=="content-length"){bool ok=false;length=value.toInt(&ok);if(!ok)valid=false;}if(key=="transfer-encoding")valid=false;}
                int status=200;QJsonObject result;
                if(auth!="Bearer "+token||origin){status=403;result={{"ok",false},{"error","unauthorized"}};}
                else if(!valid||length<0||length>8192||first.size()!=3){status=400;result={{"ok",false},{"error","invalid request"}};}
                else {
                    QByteArray body=data.mid(split+4);
                    while(body.size()<length){if(clock.elapsed()>5000||!socket->waitForReadyRead(1000)){valid=false;break;}body+=socket->readAll();if(body.size()>8192){valid=false;break;}}
                    QJsonParseError error;auto document=length?QJsonDocument::fromJson(body.left(length),&error):QJsonDocument(QJsonObject());
                    if(!valid||(length&&(error.error!=QJsonParseError::NoError||!document.isObject()))){status=400;result={{"ok",false},{"error","invalid JSON body"}};}
                    else {
                        trace("control_route_begin",request,{{"endpoint",endpoint},{"elapsed_ms",double(clock.elapsed())}});
                        result=owner->route(first[0],first[1],document.object(),status);
                        trace("control_route_end",request,{{"endpoint",endpoint},{"elapsed_ms",double(clock.elapsed())},{"status",status},
                            {"first_frame",result.value("firstFrame").toBool()},{"streaming",result.value("streaming").toBool()}});
                    }
                }
                auto payload=QJsonDocument(result).toJson(QJsonDocument::Compact);
                const auto queued=socket->write("HTTP/1.1 "+QByteArray::number(status)+" Result\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: "+QByteArray::number(payload.size())+"\r\n\r\n"+payload);
                const bool flushed=socket->waitForBytesWritten(1000);
                trace("control_write_end",request,{{"elapsed_ms",double(clock.elapsed())},{"queued",double(queued)},{"pending",double(socket->bytesToWrite())},
                    {"wait_completed",flushed},{"socket_error",int(socket->error())},{"status",status}});
                socket->disconnectFromHost();
        }
        void run() override {
            QTcpServer listener;QList<QThread*> workers;
            if(!listener.listen(QHostAddress::LocalHost,port)){trace("control_listen_failed",0,{{"port",port},{"socket_error",int(listener.serverError())}});qWarning("RHRemote control port unavailable");return;}
            trace("control_listening",0,{{"port",listener.serverPort()}});
            while(!isInterruptionRequested()){
                for(int i=workers.size()-1;i>=0;i--)if(workers[i]->isFinished()){auto thread=workers.takeAt(i);thread->wait();delete thread;}
                const bool pending=listener.hasPendingConnections();auto socket=RhControlAccept::next(listener);if(!socket)continue;
                const auto request=++requestSequence;
                trace("control_accepted",request,{{"pending",pending},{"workers",workers.size()},{"port",port}});
                if(workers.size()>=8){trace("control_worker_limit",request);delete socket;continue;}
                socket->setParent(nullptr);auto worker=QThread::create([this,socket,request]{handle(socket,request);});socket->moveToThread(worker);workers.append(worker);worker->start();
            }
            listener.close();for(auto worker:workers){worker->wait();delete worker;}
        }
    };
    Server* server=nullptr;std::atomic<quint64> nextId{0};
    QJsonObject route(const QByteArray& method,const QByteArray& path,QJsonObject body,int& status){
        auto& r=RhRuntime::get();
        if(method=="GET"&&(path=="/v1/state"||path=="/v1/stats")){
            QMutexLocker lock(&r.mutex);auto result=path=="/v1/state"?r.home:QJsonObject();
            result["ownerMonitorEnabled"]=r.ownerMonitorEnabled.load();result["ownerExited"]=r.ownerExited.load();
            result["displayPreparing"]=RhPreparation::activeDesktopRequests.load()!=0;
#ifdef Q_OS_WIN32
            if (r.streamWindow.load() != 0) {
                result["fullscreen"] = r.fullscreen.load();
            }
            result["clipboard"] = RhClipboardSync::get().state();
#endif
            result["processId"]=QCoreApplication::applicationPid();result["launchCleanupStatus"]=r.launchCleanupStatus;result["ok"]=true;result["streaming"]=r.streaming;result["activeProfile"]=r.profile;
            result["audioEnabled"]=r.audioEnabled.load();result["volume"]=r.volume.load();result["audioPackets"]=double(r.audioPackets.load());result["phase"]=r.phase;result["error"]=r.error;result["statistics"]=r.stats;result["statisticsAtMs"]=r.statsAt;result["lastCommand"]=r.lastCommand;result["firstFrame"]=r.firstFrame.load();result["displays"]=r.displays;result["selectedDisplay"]=r.selectedDisplay;result["displayError"]=r.displayError;result["streamWindow"]=QString::number(r.streamWindow.load());result["localDisconnect"]=r.localDisconnect.load();result["retryEligible"]=r.retryEligible.load();result["recoveryAdmissionBusy"]=r.recoveryAdmissionBusy.load();result["routeRetryEligible"]=r.routeRetryEligible.load();result["routeFatal"]=r.routeFatal.load();result["terminationCode"]=r.terminationCode.load();result["transportReleased"]=r.transportReleased.load();return result;
        }
        if(method!="POST"){status=404;return {{"ok",false},{"error","unknown endpoint"}};}
        bool streaming;QJsonObject profile;{QMutexLocker lock(&r.mutex);streaming=r.streaming;profile=r.profile;}
        if(path=="/v1/disconnect"){
            r.localDisconnect=true;r.retryEligible=false;r.routeRetryEligible=false;
            RhRuntime::cancelLaunch();LiInterruptConnection();
            if(!streaming&&!r.sessionActive.load()){
                QMetaObject::invokeMethod(QCoreApplication::instance(),[]{QCoreApplication::quit();},Qt::QueuedConnection);
                return {{"ok",true},{"accepted",true}};
            }
            SDL_Event event{};event.type=SDL_QUIT;
            if(SDL_PushEvent(&event)<0){
                if(!streaming&&!r.protocolStarted.load()){QMetaObject::invokeMethod(QCoreApplication::instance(),[]{QCoreApplication::quit();},Qt::QueuedConnection);return {{"ok",true},{"accepted",true}};}
                status=503;return {{"ok",false},{"error","disconnect queue failed"}};
            }
            return {{"ok",true},{"accepted",true}};
        }
        if(path=="/v1/test-interrupt"){
            if(!streaming||!qEnvironmentVariableIsSet("RHREMOTE_STATISTICS_FILE")){status=409;return {{"ok",false},{"error","requires an active test-mode stream"}};}
            SDL_Event event{};event.type=SDL_USEREVENT;event.user.code=0x52480002;
            if(SDL_PushEvent(&event)<0){status=503;return {{"ok",false},{"error","command queue failed"}};}
            return {{"ok",true},{"accepted",true},{"synthetic",true}};
        }
        if(path=="/v1/stats-toggle"){
            if(!streaming){status=409;return {{"ok",false},{"error","no active stream"}};}
            SDL_Event event{};event.type=SDL_USEREVENT;event.user.code=0x52480001;
            if(SDL_PushEvent(&event)<0){status=503;return {{"ok",false},{"error","command queue failed"}};}
            return {{"ok",true},{"accepted",true}};
        }
#ifdef Q_OS_WIN32
        if (path == "/v1/clipboard/cancel") {
            if (!streaming) {
                status = 409;
                return {{"ok", false}, {"error", "no active stream"}};
            }
            return {{"ok", RhClipboardSync::get().cancelTransfers()}, {"clipboard", RhClipboardSync::get().state()}};
        }
        if (path == "/v1/shortcut" && body["shortcut"] == "copy-remote-text") {
            const auto window = r.streamWindow.load();
            if (!streaming || !r.firstFrame.load() || !window || r.localDisconnect.load()) {
                status = 409;
                return {{"ok", false}, {"error", "没有可操作的远程窗口"}};
            }
            QString address;
            QSslCertificate certificate;
            quint16 port;
            {
                QMutexLocker lock(&r.mutex);
                address = r.hostAddress;
                certificate = r.hostCert;
                port = r.gameStreamHttpsPort;
            }
            if (!port) {
                status = 409;
                return {{"ok", false}, {"error", "缺少远端串流地址"}};
            }
            const auto result = RhHost::request(address, certificate, "/rhremote/clipboard/text", {{"version", 1}}, port);
            if (!result["ok"].toBool()) {
                status = 409;
                return {{"ok", false}, {"error", result["error"].toString("无法读取远端剪贴板，请检查 Sunshine 版本")}};
            }
            if (r.streamWindow.load() != window || r.localDisconnect.load()) {
                status = 409;
                return {{"ok", false}, {"error", "远程窗口已结束"}};
            }
            const auto text = result["result"].toObject()["text"].toString();
            if (!RhClipboard::writeText(window, text)) {
                status = 409;
                return {{"ok", false}, {"error", "写入本机剪贴板失败，请重试"}};
            }
            return {{"ok", true}, {"clipboardCopied", true}};
        }
        const bool pasteLocalText = path == "/v1/shortcut" && body["shortcut"] == "paste-local-text";
        if (path == "/v1/fullscreen-toggle" || pasteLocalText) {
            if (!streaming || !r.firstFrame.load() || r.streamWindow.load() == 0 || r.localDisconnect.load()) {
                status = 409;
                return {{"ok", false}, {"error", "no active stream window"}};
            }
            SDL_Event event{};
            event.type = SDL_USEREVENT;
            event.user.code = pasteLocalText ? RhRuntime::ClipboardPasteEvent : RhRuntime::FullscreenToggleEvent;
            if (SDL_PushEvent(&event) != 1) {
                status = 503;
                return {{"ok", false}, {"error", "command queue failed"}};
            }
            return {{"ok", true}, {"accepted", true}};
        }
#endif
        if(path=="/v1/audio"){
            if(!streaming){status=409;return {{"ok",false},{"error","no active stream"}};}
            bool enabled=r.audioEnabled.load();int volume=r.volume.load();
            if(body.contains("enabled")){if(!body["enabled"].isBool()){status=400;return {{"ok",false},{"error","enabled must be boolean"}};}enabled=body["enabled"].toBool();}
            if(body.contains("volume")){volume=body["volume"].toInt(-1);if(volume<0||volume>100){status=400;return {{"ok",false},{"error","volume must be 0..100"}};}}
            r.volume=volume;r.audioEnabled=enabled;
            return {{"ok",true},{"enabled",r.audioEnabled.load()},{"volume",r.volume.load()}};
        }
        if(path=="/v1/shortcut"||path=="/v1/keyboard"){
            if(!streaming){status=409;return {{"ok",false},{"error","no active stream"}};}
            QJsonObject shortcut;
            if(path=="/v1/keyboard"){shortcut=RhKeyboard::command(body);if(!shortcut["ok"].toBool()){status=400;return shortcut;}}
            else{QFile file(":/res/rhremote-shortcuts.json");file.open(QIODevice::ReadOnly);const auto shortcuts=QJsonDocument::fromJson(file.readAll()).array();
            for(const auto& entry:shortcuts)if(entry.toObject()["id"]==body["shortcut"]&&body["shortcut"].isString()){shortcut=entry.toObject();break;}}
            if(shortcut.isEmpty()){status=400;return {{"ok",false},{"error","unknown remote shortcut"}};}
            if(shortcut["secureAttention"].toBool()){
                QString address;QSslCertificate cert;{QMutexLocker lock(&r.mutex);address=r.hostAddress;cert=r.hostCert;}
                auto result=RhHost::request(address,cert,"/v1/input/secure-attention",QJsonObject{{"action","ctrl-alt-delete"}});if(!result["ok"].toBool())status=409;return result;
            }
            auto result=RhKeys::send(shortcut["keys"].toArray());if(!result["ok"].toBool())status=409;return result;
        }
        if(path=="/v1/displays"||path=="/v1/display"){
            if(!streaming){status=409;return {{"ok",false},{"error","no active stream"}};}
            {QMutexLocker lock(&r.mutex);if(r.selectedDisplay["kind"].toString()=="window"){status=409;return {{"ok",false},{"error","当前为窗口串流；请断开后选择其他窗口或桌面"}};}}
            QString address;QSslCertificate cert;{QMutexLocker lock(&r.mutex);address=r.hostAddress;cert=r.hostCert;}
            QJsonObject request;QString endpoint="/v1/displays";
            if(path=="/v1/display") {const auto id=body["displayId"].toString();if(id.isEmpty()||id.size()>512){status=400;return {{"ok",false},{"error","displayId required"}};}endpoint="/v1/display/prepare";request={{"mode",id=="auto"?"auto":id=="virtual"?"virtual":"physical"},{"displayId",id=="auto"||id=="virtual"?"":id},{"width",profile["width"]},{"height",profile["height"]}};}
            auto result=path=="/v1/display"?RhPreparation::request(address,cert,request):RhHost::request(address,cert,endpoint,request);if(!result["ok"].toBool()){status=409;return result;}
            auto data=result["result"].toObject();{QMutexLocker lock(&r.mutex);r.displays=data["displays"].toArray();r.displayError.clear();}
            if(path=="/v1/display"){auto selected=data["selected"].toObject();auto input=RhKeys::display(selected["captureIndex"].toInt());if(!input["ok"].toBool()){status=409;return input;}
                selected["explicitSelection"]=body["displayId"].toString()!="auto";
                {QMutexLocker lock(&r.mutex);r.selectedDisplay=selected;}data["accepted"]=true;}
            return {{"ok",true},{"result",data}};
        }
        if(path=="/v1/input"){
            if(!streaming){status=409;return {{"ok",false},{"error","no active stream"}};}
            const QString gesture=body.value("gesture").toString();
            if(gesture=="scroll"){int delta=body.value("delta").toInt();if(delta<-32767||delta>32767){status=400;return {{"ok",false},{"error","invalid delta"}};}int code=LiSendHighResScrollEvent(short(delta));if(code!=0)status=409;return {{"ok",code==0},{"sendResult",code},{"error",code==0?"":"input transport rejected scroll"}};}
            if(gesture!="tap"&&gesture!="secondary"&&gesture!="drag"){status=400;return {{"ok",false},{"error","unsupported gesture"}};}
            const int w=profile.value("width").toInt(),h=profile.value("height").toInt();
            int x=body.value("x").toInt(-1),y=body.value("y").toInt(-1),toX=body.value("toX").toInt(x),toY=body.value("toY").toInt(y);
            if(w<1||h<1||x<0||y<0||x>=w||y>=h||toX<0||toY<0||toX>=w||toY>=h){status=400;return {{"ok",false},{"error","coordinates outside the stream"}};}
            const int button=((gesture!="secondary")^profile.value("swapButtons").toBool())?BUTTON_LEFT:BUTTON_RIGHT;
            int position=LiSendMousePositionEvent(short(x),short(y),short(w),short(h));
            if(position!=0){status=409;return {{"ok",false},{"sendResult",position},{"error","input transport rejected position"}};}
            int press=LiSendMouseButtonEvent(BUTTON_ACTION_PRESS,button);
            if(press!=0){status=409;return {{"ok",false},{"sendResult",press},{"error","input transport rejected press"}};}
            if(gesture=="drag")for(int i=1;i<=12;i++){QThread::msleep(20);position=LiSendMousePositionEvent(short(x+(toX-x)*i/12),short(y+(toY-y)*i/12),short(w),short(h));if(position!=0)break;}
            else QThread::msleep(70);
            int release=LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE,button);bool ok=position==0&&release==0;if(!ok)status=409;
            return {{"ok",ok},{"positionResult",position},{"pressResult",press},{"releaseResult",release},{"buttonReleased",release==0},{"error",ok?"":"input transport rejected event"}};
        }
        const QString op=QString::fromUtf8(path.mid(4));
        if(!QStringList{"connect","settings","add","pair","view"}.contains(op)){status=404;return {{"ok",false},{"error","unknown endpoint"}};}
        if(streaming){status=409;return {{"ok",false},{"error","disconnect before changing connection state"}};}
        QString id=QString::number(++nextId);body["op"]=op;
        QMetaObject::invokeMethod(this,[this,id,body]{emit command(id,body.toVariantMap());},Qt::QueuedConnection);
        status=202;return {{"ok",true},{"accepted",true},{"id",id}};
    }
public:
    explicit RhControl(QObject* parent=nullptr):QObject(parent){
#if defined(Q_OS_WIN32) || defined(Q_OS_LINUX)
        const auto owner=qEnvironmentVariable("RHREMOTE_OWNER_PID");
        if(!owner.isEmpty()){
            bool valid=false;const auto pid=owner.toUInt(&valid);
            try{if(!valid)throw std::invalid_argument("Invalid owner PID");parentLifetime=std::make_unique<RhParentLifetime>(pid,[]{ownerLost();});RhRuntime::get().ownerMonitorEnabled=true;}
            catch(const std::exception&){ownerLost();}
        }
#endif
        bool ok=false;int port=qEnvironmentVariableIntValue("RHREMOTE_CONTROL_PORT",&ok);auto token=qgetenv("RHREMOTE_CONTROL_TOKEN");
        if(ok&&port>1024&&port<65536&&token.size()>=32){server=new Server(this,quint16(port),token);server->start();}
        QObject::connect(QCoreApplication::instance(),&QCoreApplication::aboutToQuit,this,[this]{
            bool cleaned;{auto& r=RhRuntime::get();QMutexLocker lock(&r.mutex);cleaned=r.phase=="cleanup_complete"||(r.localDisconnect.load()&&!r.protocolStarted.load());}
            RhRuntime::drainLaunch();
            if(cleaned){RhStatistics::event("native_transport_closing");RhStatistics::finishNow();stopServer();RhRuntime::status("transport_closed");}
        });
    }
    void stopServer(){if(server){server->requestInterruption();server->wait();delete server;server=nullptr;}}
    ~RhControl(){
#if defined(Q_OS_WIN32) || defined(Q_OS_LINUX)
        parentLifetime.reset();
#endif
        RhRuntime::drainLaunch();
        stopServer();
    }
    Q_INVOKABLE void publish(const QVariantMap& value){auto& r=RhRuntime::get();QMutexLocker lock(&r.mutex);r.home=QJsonObject::fromVariantMap(value);}
    Q_INVOKABLE void complete(const QString& id,const QVariantMap& result){auto& r=RhRuntime::get();QMutexLocker lock(&r.mutex);r.lastCommand={{"id",id},{"result",QJsonObject::fromVariantMap(result)}};}
signals:
    void command(QString id,QVariantMap request);
};
