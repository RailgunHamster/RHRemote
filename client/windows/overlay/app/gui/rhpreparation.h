#pragma once
#include "rhhost.h"
#include "rhstatistics.h"
#include "rhdisplaylaunch.h"
#include <QScopeGuard>
#include <atomic>
#include <future>
#ifdef Q_OS_WIN
#include <qt_windows.h>
#endif

namespace RhPreparation {
// Display setup can block in D3D device creation before a cancellable
// GameStream launch even exists. Do not use launch ownership as a proxy.
inline std::atomic_uint activeDesktopRequests{0};

#ifdef Q_OS_WIN
struct ClientWindow { DWORD pid; HWND window=nullptr; };
inline BOOL CALLBACK findClientWindow(HWND window,LPARAM parameter) {
    auto& client=*reinterpret_cast<ClientWindow*>(parameter);
    DWORD pid=0;
    GetWindowThreadProcessId(window,&pid);
    if(pid!=client.pid || !IsWindowVisible(window) || GetWindow(window,GW_OWNER) ||
            (GetWindowLongPtrW(window,GWL_EXSTYLE)&WS_EX_TOOLWINDOW))return TRUE;
    client.window=window;
    return FALSE;
}
inline HMONITOR clientMonitor() {
    ClientWindow engine{GetCurrentProcessId()};
    ClientWindow shell{qEnvironmentVariable("RHREMOTE_OWNER_PID").toULong()};
    const HWND foreground=GetForegroundWindow();
    DWORD foregroundPid=0;
    GetWindowThreadProcessId(foreground,&foregroundPid);
    if(foreground && (foregroundPid==engine.pid || foregroundPid==shell.pid))
        return MonitorFromWindow(foreground,MONITOR_DEFAULTTONEAREST);
    for(auto* client:{&engine,&shell}){
        if(client->pid)EnumWindows(findClientWindow,reinterpret_cast<LPARAM>(client));
        if(client->window)return MonitorFromWindow(client->window,MONITOR_DEFAULTTONEAREST);
    }
    return MonitorFromWindow(foreground,MONITOR_DEFAULTTOPRIMARY);
}
inline bool resolveDesktop(int& width,int& height,QString& displayOrigin) {
    // The current shell already resolved physical pixels before calculating
    // bitrate and packet size. A focus change must not select a second monitor.
    if(qEnvironmentVariableIsSet("RHREMOTE_LAUNCH_DISPLAY_ORIGIN")){
        displayOrigin=qEnvironmentVariable("RHREMOTE_LAUNCH_DISPLAY_ORIGIN");
        return RhDisplayLaunch::validDesktopSize(width,height);
    }
    // Standalone engines and older shells do not pass a resolved launch origin.
    const bool manual=qEnvironmentVariable("RHREMOTE_RESOLUTION_MODE")=="manual";
    HMONITOR monitor=nullptr;
    const auto origin=qEnvironmentVariable("RHREMOTE_CLIENT_DISPLAY_ORIGIN");
    if(!origin.isEmpty()){
        const auto coordinates=origin.split(',');
        bool xOk=false,yOk=false;
        POINT point{coordinates.value(0).toInt(&xOk),coordinates.value(1).toInt(&yOk)};
        if(coordinates.size()==2 && xOk && yOk)monitor=MonitorFromPoint(point,MONITOR_DEFAULTTONULL);
    }else{
        monitor=clientMonitor();
    }
    MONITORINFOEXW info{}; info.cbSize=sizeof(info);
    DEVMODEW current{}; current.dmSize=sizeof(current);
    if(monitor && GetMonitorInfoW(monitor,&info)){
        displayOrigin=QStringLiteral("%1,%2").arg(info.rcMonitor.left).arg(info.rcMonitor.top);
        if(!manual && !EnumDisplaySettingsW(info.szDevice,ENUM_CURRENT_SETTINGS,&current))return false;
    }else if(!origin.isEmpty() || !manual)return false;
    return RhDisplayLaunch::desktopSize(manual,int(current.dmPelsWidth),int(current.dmPelsHeight),width,height);
}
#endif
inline QJsonObject request(const QString& host,const QSslCertificate& certificate,const QJsonObject& body) {
    return RhDisplayLaunch::prepareDesktop(body,[&](const QJsonObject& target){
        return RhHost::request(host,certificate,"/v1/display/prepare",target);
    });
}
// Keep preparation scoped to this connection. Each task owns immutable host and
// profile values so a failed initialization cannot dereference a deleted Session.
inline std::future<QJsonObject> start(const QString& host,const QSslCertificate& certificate,int& width,int& height,QString& displayOrigin) {
    const auto mode=qEnvironmentVariable("RHREMOTE_DISPLAY_MODE");
    if(mode.isEmpty())return {};
    if(mode=="window"){
        const auto selected=QJsonDocument::fromJson(qgetenv("RHREMOTE_WINDOW_SELECTION")).object();
        return std::async(std::launch::deferred,[selected](){
            const auto source=selected["id"].toString();
            if(!RhWindowSource::valid(source))return RhWindowSource::failure("窗口选择无效，请重新选择");
            return QJsonObject{{"ok",true},{"result",QJsonObject{{"displays",QJsonArray{}},{"selected",QJsonObject{{"id",source},{"gdi",source},{"title",selected["title"]},{"kind","window"},{"captureIndex",0}}},{"initialCaptureIndex",0}}}};
        });
    }
#ifdef Q_OS_WIN
    // Window streaming keeps its own aspect ratio. Desktop video and the host
    // request share these resolved pixels, including on a fresh recovery.
    if(!resolveDesktop(width,height,displayOrigin)){
        return std::async(std::launch::deferred,[](){
            return QJsonObject{{"ok",false},{"sizeError",true},{"error","无法使用当前屏幕分辨率，请手动指定有效的偶数宽高"}};
        });
    }
#else
    Q_UNUSED(displayOrigin);
#endif
    const auto cached=QJsonDocument::fromJson(qgetenv("RHREMOTE_RESUME_SELECTION")).object();
    return std::async(std::launch::async,[host,certificate,width,height,mode,cached](){
        ++activeDesktopRequests;
        const auto done=qScopeGuard([] { --activeDesktopRequests; });
        RhStatistics::Scope trace("host_display_prepare_worker");
        const auto body=RhDisplayLaunch::preparation(mode,cached,width,height);
        auto reply=request(host,certificate,body);
        RhDisplayLaunch::rememberSelection(reply,mode=="auto" && body["mode"]!="auto");
        return reply;
    });
}
}
