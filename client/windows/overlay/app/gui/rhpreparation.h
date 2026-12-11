#pragma once
#include "rhhost.h"
#include "rhstatistics.h"
#include "rhdisplaylaunch.h"
#include <future>
#ifdef Q_OS_WIN
#include <qt_windows.h>
#endif

namespace RhPreparation {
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
#endif
inline QJsonObject request(const QString& host,const QSslCertificate& certificate,QJsonObject body) {
#ifdef Q_OS_WIN
    if(body["mode"].toString()!="physical"){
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
        DEVMODEW mode{}; mode.dmSize=sizeof(mode);
        if(!monitor || !GetMonitorInfoW(monitor,&info) || !EnumDisplaySettingsW(info.szDevice,ENUM_CURRENT_SETTINGS,&mode))
            return {{"ok",false},{"sizeError",true},{"error","无法读取客户端屏幕的当前分辨率"}};
        body["width"]=int(mode.dmPelsWidth);
        body["height"]=int(mode.dmPelsHeight);
    }
#endif
    auto result=RhHost::request(host,certificate,"/v1/display/prepare",body);
    const auto selected=result["result"].toObject()["selected"].toObject();
    if(selected["virtual"].toBool() && (selected["width"]!=body["width"] || selected["height"]!=body["height"]))
        return {{"ok",false},{"sizeError",true},{"error","主机虚拟屏的分辨率与客户端屏幕不一致"}};
    return result;
}
// Keep preparation scoped to this connection. Each task owns immutable host and
// profile values so a failed initialization cannot dereference a deleted Session.
inline std::future<QJsonObject> start(const QString& host,const QSslCertificate& certificate,int width,int height) {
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
    const auto cached=QJsonDocument::fromJson(qgetenv("RHREMOTE_RESUME_SELECTION")).object();
    return std::async(std::launch::async,[host,certificate,width,height,mode,cached](){
        RhStatistics::Scope trace("host_display_prepare_worker");
        return request(host,certificate,RhDisplayLaunch::preparation(mode,cached,width,height));
    });
}
}
